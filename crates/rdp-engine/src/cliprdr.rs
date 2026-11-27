//! CLIPRDR static virtual channel: text exchange between the Android client
//! clipboard and the remote RDP session (rdp-spec §"Clipboard").
//!
//! Layering (D-031/D-032): the IronRDP `Cliprdr` state machine (wire PDUs,
//! capability negotiation, format-list bookkeeping) runs inside the engine;
//! the *policy* — what text the local clipboard holds, what the UI wants to
//! fetch — lives in core (`remote-studio-core::rdp`). The engine never sees
//! app-db; core drives it through [`ClipTextState`], a plain shared state
//! object both sides can inspect.
//!
//! Flow, all real IronRDP (`ironrdp-cliprdr` 0.9):
//! - Attach: `ClientConnector::with_static_channel(CliprdrClient::new(..))`
//!   before `connect_begin` (GCC advertises `cliprdr` — connection.rs:1350).
//! - Server → client paste: MonitorReady/FormatList/FormatDataRequest arrive
//!   as X.224-carried MCS data; `x224::Processor` routes them to
//!   `Cliprdr::process` automatically and encodes inline responses
//!   (FormatListResponse::Ok). `on_remote_copy`/`on_format_data_response`
//!   callbacks record state in [`ClipTextState`]; the backend NEVER calls
//!   `initiate_*` reentrantly (it would run inside `process()`), it sets
//!   flags that `SessionStage::clipboard_drain` turns into outbound PDUs.
//! - Client → server copy: `clipboard_send_text` → `initiate_copy`
//!   (Capabilities+TempDir+FormatList during Initialization, FormatList when
//!   Ready) → `on_format_data_request(CF_UNICODETEXT)` →
//!   `clipboard_submit_text` → `submit_format_data`.
//! - Client requests remote text: `clipboard_request_text` →
//!   `initiate_paste(CF_UNICODETEXT)`; the async answer lands in
//!   `on_format_data_response` → `ClipTextState.remote_text`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FormatDataRequest,
    FormatDataResponse, LockDataId,
};

/// Standard Windows clipboard format id for Unicode text ([MS-RDPECLIP]).
pub const CF_UNICODETEXT: ClipboardFormatId = ClipboardFormatId(13);

/// Text payload cap (bytes of UTF-16). Clipboard PDUs ride static virtual
/// channels chunked at 16 KiB; a multi-MB paste would stall the session pump
/// on thousands of channel chunks. 1 MiB of UTF-16 ≈ 512 Ki code points —
/// far past any interactive paste.
pub const MAX_CLIP_TEXT_BYTES: usize = 1024 * 1024;

/// Shared clipboard state between the engine backend (called from inside
/// `Cliprdr::process`, i.e. the pump task) and the service layer (core).
///
/// Invariants:
/// - The backend only ever *sets* flags/fields here; PDU emission happens
///   exclusively in `SessionStage::clipboard_*` methods (non-reentrant).
/// - `sequence` increments on every observed remote clipboard change, so a
///   `clip_get` can wait for "newer than X" without polling semantics.
///
/// Interior mutability via atomics/`Mutex` so backend (pump task) and core
/// (JNI threads) share one `Arc` without a coarse outer lock — state access
/// never blocks the stage lock.
#[derive(Debug, Default)]
pub struct ClipTextState {
    /// Local text the client clipboard holds (set by core before/after send).
    local_text: Mutex<String>,
    /// Latest text received from the remote (FormatDataResponse payload).
    remote_text: Mutex<Option<String>>,
    /// Monotonic counter of remote clipboard changes (FormatList seen).
    remote_sequence: AtomicU64,
    /// Set when the backend saw MonitorReady and needs the synthetic first
    /// `initiate_copy` (Capabilities + TemporaryDirectory + FormatList).
    advertise_pending: AtomicBool,
    /// Set when the server requested CF_UNICODETEXT data (on_format_data_request).
    submit_pending: AtomicBool,
    /// Set when a paste answer arrived (data recorded or error flagged).
    paste_done: AtomicBool,
    /// Set when a paste answer came back as an error / rejected payload.
    paste_failed: AtomicBool,
}

impl ClipTextState {
    /// Test peek at the advertise flag (drain pops it with `take_advertise`).
    #[cfg(test)]
    pub(crate) fn advertise_pending(&self) -> bool {
        self.advertise_pending.load(Ordering::SeqCst)
    }

    /// Test peek at the submit flag (drain pops it with `take_submit`).
    #[cfg(test)]
    pub(crate) fn submit_pending(&self) -> bool {
        self.submit_pending.load(Ordering::SeqCst)
    }

    /// Test peek at the failed-paste flag.
    #[cfg(test)]
    pub(crate) fn paste_failed(&self) -> bool {
        self.paste_failed.load(Ordering::SeqCst)
    }

    /// Marks a remote clipboard change (FormatList received).
    fn bump_remote_sequence(&self) {
        self.remote_sequence.fetch_add(1, Ordering::SeqCst);
    }

    /// Current remote clipboard sequence (0 = nothing seen yet).
    pub fn remote_seq(&self) -> u64 {
        self.remote_sequence.load(Ordering::SeqCst)
    }

    /// Replaces the local text snapshot (core policy write).
    pub fn set_local_text(&self, text: String) {
        *self.local_text.lock().unwrap() = text;
    }

    /// Snapshot of the local text (drain/submit reads).
    pub fn local_text(&self) -> String {
        self.local_text.lock().unwrap().clone()
    }

    /// Latest remote text, if any arrived.
    pub fn remote_text(&self) -> Option<String> {
        self.remote_text.lock().unwrap().clone()
    }

    /// Pops the advertise flag (drain): `true` exactly once per MonitorReady.
    pub fn take_advertise(&self) -> bool {
        self.advertise_pending.swap(false, Ordering::SeqCst)
    }

    /// Pops the submit flag (drain): `true` exactly once per data request.
    pub fn take_submit(&self) -> bool {
        self.submit_pending.swap(false, Ordering::SeqCst)
    }

    /// Paste finished? (peek; reset via [`Self::take_paste_result`].)
    pub fn paste_done(&self) -> bool {
        self.paste_done.load(Ordering::SeqCst)
    }

    /// Consumes a finished paste result: `Some(Ok(text))` on data,
    /// `Some(Err(()))` on error/oversized; `None` when no new result.
    pub fn take_paste_result(&self) -> Option<Result<String, ()>> {
        if !self.paste_done.swap(false, Ordering::SeqCst) {
            return None;
        }
        if self.paste_failed.load(Ordering::SeqCst) {
            return Some(Err(()));
        }
        Some(Ok(self
            .remote_text
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_default()))
    }

    /// Records the (successful or failed) paste outcome — backend only.
    fn record_paste(&self, text: Option<String>, failed: bool) {
        if let Some(t) = text {
            *self.remote_text.lock().unwrap() = Some(t);
        }
        self.paste_failed.store(failed, Ordering::SeqCst);
        self.paste_done.store(true, Ordering::SeqCst);
    }
}

/// Handle core keeps next to the session: inspect/await remote clipboard
/// state without touching the `SessionStage` lock.
#[derive(Debug, Clone)]
pub struct ClipTextHandle {
    pub state: Arc<ClipTextState>,
}

impl ClipTextHandle {
    pub fn new() -> Self {
        Self {
            state: Arc::new(ClipTextState::default()),
        }
    }

    /// Latest remote text, if any has arrived.
    pub fn remote_text(&self) -> Option<String> {
        self.state.remote_text()
    }

    /// Current remote-change sequence.
    pub fn remote_seq(&self) -> u64 {
        self.state.remote_seq()
    }
}

impl Default for ClipTextHandle {
    fn default() -> Self {
        Self::new()
    }
}

/// `CliprdrBackend` implementation bridging IronRDP clipboard callbacks to
/// [`ClipTextState`]. Deliberately the smallest surface: text only (file
/// redirection stays unsupported per rdp-spec), no filesystem use
/// (`temporary_directory` reports an empty path; the file PDU paths are
/// unreachable because we never advertise/stream file formats).
#[derive(Debug)]
pub struct ClipTextBackend {
    state: Arc<ClipTextState>,
}

impl ClipTextBackend {
    pub fn new(state: Arc<ClipTextState>) -> Self {
        Self { state }
    }
}

ironrdp_core::impl_as_any!(ClipTextBackend);

impl CliprdrBackend for ClipTextBackend {
    fn temporary_directory(&self) -> &str {
        // No file redirection: the path is only encoded into the
        // CLIPRDR_TEMP_DIRECTORY PDU during the synthetic first copy.
        ""
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        // Text-only: no STREAM_FILECLIP / locks / huge-file flags.
        ClipboardGeneralCapabilityFlags::empty()
    }

    fn on_ready(&mut self) {
        tracing::debug!("cliprdr: channel ready");
    }

    fn on_request_format_list(&mut self) {
        // MonitorReady arrived: the synthetic first copy must be emitted by
        // the stage loop (never reentrantly from inside process()).
        self.state.advertise_pending.store(true, Ordering::SeqCst);
    }

    fn on_process_negotiated_capabilities(&mut self, _flags: ClipboardGeneralCapabilityFlags) {
        // Server caps were downgraded into the processor; text needs nothing
        // beyond the default (USE_LONG_FORMAT_NAMES is always set).
    }

    fn on_remote_copy(&mut self, _available_formats: &[ClipboardFormat]) {
        // Remote advertised formats (a copy happened on the remote side).
        // The actual data request is issued explicitly via initiate_paste.
        self.state.bump_remote_sequence();
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        if request.format == CF_UNICODETEXT {
            // Server wants our text: pump must submit it.
            self.state.submit_pending.store(true, Ordering::SeqCst);
        }
        // Other formats: we advertise only CF_UNICODETEXT; a well-behaved
        // server asks for what we listed. (An error response would need the
        // stage loop; ignoring a spurious id is safer than crashing.)
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        if response.is_error() {
            self.state.record_paste(None, true);
            return;
        }
        let data = response.data();
        if data.len() > MAX_CLIP_TEXT_BYTES {
            self.state.record_paste(None, true);
            return;
        }
        // CF_UNICODETEXT payload: UTF-16LE, CRLF line endings, NUL-terminated.
        let text = decode_utf16_payload(data).unwrap_or_default();
        // Normalize Windows CRLF to the platform-neutral LF.
        let text = if text.contains('\r') {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text
        };
        self.state.record_paste(Some(text), false);
    }

    fn on_file_contents_request(&mut self, _request: ironrdp_cliprdr::pdu::FileContentsRequest) {
        // File redirection unsupported (spec + capabilities): no-op.
    }

    fn on_file_contents_response(
        &mut self,
        _response: ironrdp_cliprdr::pdu::FileContentsResponse<'_>,
    ) {
        // We never issue file requests: no-op.
    }

    fn on_lock(&mut self, _data_id: LockDataId) {
        // Lock PDUs only matter for file streams: no-op.
    }

    fn on_unlock(&mut self, _data_id: LockDataId) {
        // No-op (see on_lock).
    }
}

/// Builds the client clipboard formats advertised to the server.
pub fn client_text_formats() -> Vec<ClipboardFormat> {
    vec![ClipboardFormat::new(CF_UNICODETEXT)]
}

/// Decodes a CF_UNICODETEXT payload the same way the backend does (test
/// parity + potential reuse); `None` on empty/error payloads.
pub fn decode_utf16_payload(data: &[u8]) -> Option<String> {
    if data.is_empty() {
        return None;
    }
    let u16s: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect();
    let end = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
    let text = String::from_utf16_lossy(&u16s[..end]);
    Some(if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_cliprdr::pdu::{
        Capabilities as CapsPdu, ClipboardPdu, FormatList, OwnedFormatDataResponse,
    };

    use ironrdp_cliprdr::CliprdrClient;
    use ironrdp_core::encode_vec;
    use ironrdp_core::IntoOwned as _;
    use ironrdp_svc::SvcProcessor as _;

    fn backend_with_state() -> (Arc<ClipTextState>, Box<ClipTextBackend>) {
        let state = Arc::new(ClipTextState::default());
        let backend = Box::new(ClipTextBackend::new(state.clone()));
        (state, backend)
    }

    fn utf16_payload(text: &str) -> Vec<u8> {
        // CRLF line endings + NUL terminator, exactly what a Windows server
        // sends inside FormatDataResponse for CF_UNICODETEXT.
        let win = text.replace('\n', "\r\n");
        let mut v: Vec<u8> = win.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        v.extend_from_slice(&[0, 0]);
        v
    }

    /// Server → client handshake exactly as a real Windows server drives it:
    /// Capabilities, then Monitor Ready (both encoded as raw CLIPRDR PDUs and
    /// fed through `Cliprdr::process`).
    #[test]
    fn handshake_monitor_ready_sets_advertise_flag() {
        let (state, backend) = backend_with_state();
        let mut clip = CliprdrClient::new(backend);

        let caps = CapsPdu::new(
            ironrdp_cliprdr::pdu::ClipboardProtocolVersion::V2,
            ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES,
        );
        let caps_bytes = encode_vec(&ClipboardPdu::Capabilities(caps)).expect("encode caps");
        let out = clip.process(&caps_bytes).expect("process caps");
        assert!(out.is_empty(), "caps must not generate output");

        let ready_bytes = encode_vec(&ClipboardPdu::MonitorReady).expect("encode monitor ready");
        let out = clip.process(&ready_bytes).expect("process monitor ready");
        assert!(
            out.is_empty(),
            "MonitorReady handling defers to the backend"
        );
        assert!(
            state.advertise_pending(),
            "synthetic first copy must be requested"
        );
    }

    /// `initiate_copy` during Initialization bundles Capabilities +
    /// TemporaryDirectory + FormatList (MS-RDPECLIP 3.2.5.1) and the produced
    /// FormatList round-trips to exactly CF_UNICODETEXT.
    #[test]
    fn synthetic_first_copy_bundles_caps_tempdir_formatlist() {
        let (_state, backend) = backend_with_state();
        let mut clip = CliprdrClient::new(backend);

        let msgs = clip
            .initiate_copy(&client_text_formats())
            .expect("initiate copy in Initialization state");
        let raw: Vec<ironrdp_svc::SvcMessage> = msgs.into();
        assert_eq!(raw.len(), 3, "caps + tempdir + format list");

        let mut saw_caps = false;
        let mut saw_tempdir = false;
        let mut format_list: Option<FormatList<'static>> = None;
        for m in &raw {
            let bytes = m.encode_unframed_pdu().expect("encode pdu");
            let pdu = ironrdp_core::decode::<ClipboardPdu<'_>>(&bytes).expect("decode pdu");
            match pdu {
                ClipboardPdu::Capabilities(c) => {
                    saw_caps = true;
                    assert_eq!(
                        c.version(),
                        ironrdp_cliprdr::pdu::ClipboardProtocolVersion::V2
                    );
                }
                ClipboardPdu::TemporaryDirectory(_) => saw_tempdir = true,
                ClipboardPdu::FormatList(f) => format_list = Some(f.into_owned()),
                other => panic!("unexpected pdu in init batch: {}", other.message_name()),
            }
        }
        assert!(saw_caps && saw_tempdir);
        let formats = format_list
            .expect("format list present")
            .get_formats(true)
            .expect("parse formats");
        assert_eq!(formats.len(), 1);
        assert_eq!(formats[0].id, CF_UNICODETEXT);
    }

    /// Remote copy: a FormatList PDU from the server yields an inline
    /// FormatListResponse::Ok, bumps the remote sequence, and notifies the
    /// backend (`on_remote_copy`).
    #[test]
    fn remote_format_list_acknowledged_and_bumps_sequence() {
        let (state, backend) = backend_with_state();
        let mut clip = CliprdrClient::new(backend);

        let fl = FormatList::new_unicode(
            &[ClipboardFormat::new(CF_UNICODETEXT)],
            false, // short format names (server without USE_LONG_FORMAT_NAMES)
        )
        .expect("build format list");
        let bytes = encode_vec(&ClipboardPdu::FormatList(fl)).expect("encode format list");

        assert_eq!(state.remote_seq(), 0);
        let out = clip.process(&bytes).expect("process format list");
        assert_eq!(out.len(), 1, "inline FormatListResponse");
        let resp_bytes = out[0].encode_unframed_pdu().expect("encode response");
        match ironrdp_core::decode::<ClipboardPdu<'_>>(&resp_bytes).expect("decode response") {
            ClipboardPdu::FormatListResponse(r) => {
                assert_eq!(r, ironrdp_cliprdr::pdu::FormatListResponse::Ok);
            }
            other => panic!("expected FormatListResponse, got {}", other.message_name()),
        }
        assert_eq!(state.remote_seq(), 1, "remote clipboard change counted");
    }

    /// Paste request → server answer with text: backend records decoded text.
    #[test]
    fn paste_response_records_remote_text() {
        let (state, backend) = backend_with_state();
        let mut clip = CliprdrClient::new(backend);

        // initiate_paste requires Ready state (require_ready) — drive the
        // minimal handshake first: caps + monitor ready + our format list
        // acked. We reuse the handshake test helpers.
        let caps = CapsPdu::new(
            ironrdp_cliprdr::pdu::ClipboardProtocolVersion::V2,
            ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES,
        );
        clip.process(&encode_vec(&ClipboardPdu::Capabilities(caps)).expect("enc"))
            .expect("caps");
        clip.process(&encode_vec(&ClipboardPdu::MonitorReady).expect("enc"))
            .expect("monitor ready");
        assert!(state.advertise_pending());
        let msgs = clip
            .initiate_copy(&client_text_formats())
            .expect("synthetic copy");
        let _raw: Vec<ironrdp_svc::SvcMessage> = msgs.into();
        // Server acks our format list → channel becomes Ready.
        let ack = encode_vec(&ClipboardPdu::FormatListResponse(
            ironrdp_cliprdr::pdu::FormatListResponse::Ok,
        ))
        .expect("enc");
        clip.process(&ack).expect("format list response");
        assert!(
            clip.is_ready(),
            "channel ready after FormatListResponse::Ok"
        );

        // Now a real paste request.
        let msgs = clip.initiate_paste(CF_UNICODETEXT).expect("initiate paste");
        let raw: Vec<ironrdp_svc::SvcMessage> = msgs.into();
        assert_eq!(raw.len(), 1);
        match ironrdp_core::decode::<ClipboardPdu<'_>>(&raw[0].encode_unframed_pdu().expect("enc"))
            .expect("decode")
        {
            ClipboardPdu::FormatDataRequest(req) => assert_eq!(req.format, CF_UNICODETEXT),
            other => panic!("expected FormatDataRequest, got {}", other.message_name()),
        }

        // Server answers with UTF-16 text (CRLF + NUL as Windows does).
        let resp = OwnedFormatDataResponse::new_data(utf16_payload("héllo\nworld"));
        let bytes = encode_vec(&ClipboardPdu::FormatDataResponse(resp)).expect("enc");
        clip.process(&bytes).expect("process response");
        assert!(state.paste_done());
        assert!(!state.paste_failed());
        let text = state.remote_text().expect("text recorded");
        assert_eq!(text, "héllo\nworld", "CRLF→LF normalized, unicode intact");
    }

    /// Error paste response (server lost the data) → paste_failed, no text.
    #[test]
    fn paste_error_response_marks_failure() {
        let (state, backend) = backend_with_state();
        let mut clip = CliprdrClient::new(backend);
        let resp = OwnedFormatDataResponse::new_error();
        let bytes = encode_vec(&ClipboardPdu::FormatDataResponse(resp)).expect("enc");
        clip.process(&bytes).expect("process error response");
        assert!(state.paste_done());
        assert!(state.paste_failed());
        assert!(state.remote_text().is_none());
    }

    /// Server requests our text after a client copy: submit_format_data
    /// encodes the exact UTF-16 payload (round-trip through decode).
    #[test]
    fn submit_format_data_roundtrip() {
        let (state, backend) = backend_with_state();
        state.set_local_text("périphérique".to_string());
        let mut clip = CliprdrClient::new(backend);

        // Drive to Ready (caps + monitor ready + synthetic copy + ack).
        let caps = CapsPdu::new(
            ironrdp_cliprdr::pdu::ClipboardProtocolVersion::V2,
            ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES,
        );
        clip.process(&encode_vec(&ClipboardPdu::Capabilities(caps)).expect("enc"))
            .expect("caps");
        clip.process(&encode_vec(&ClipboardPdu::MonitorReady).expect("enc"))
            .expect("monitor ready");
        let _raw: Vec<ironrdp_svc::SvcMessage> = clip
            .initiate_copy(&client_text_formats())
            .expect("synthetic copy")
            .into();
        let ack = encode_vec(&ClipboardPdu::FormatListResponse(
            ironrdp_cliprdr::pdu::FormatListResponse::Ok,
        ))
        .expect("enc");
        clip.process(&ack).expect("format list response");
        assert!(clip.is_ready());

        // Server asks for CF_UNICODETEXT.
        let req = FormatDataRequest {
            format: CF_UNICODETEXT,
        };
        let bytes = encode_vec(&ClipboardPdu::FormatDataRequest(req)).expect("enc");
        let out = clip.process(&bytes).expect("process request");
        assert!(out.is_empty(), "data submission is explicit");
        assert!(state.submit_pending(), "pump must submit the payload");

        // Pump submits (what SessionStage::clipboard_submit_text does).
        let payload = utf16_payload(&state.local_text());
        let msgs = clip
            .submit_format_data(OwnedFormatDataResponse::new_data(payload.clone()))
            .expect("submit");
        let raw: Vec<ironrdp_svc::SvcMessage> = msgs.into();
        assert_eq!(raw.len(), 1);
        match ironrdp_core::decode::<ClipboardPdu<'_>>(&raw[0].encode_unframed_pdu().expect("enc"))
            .expect("decode")
        {
            ClipboardPdu::FormatDataResponse(r) => {
                assert!(!r.is_error());
                assert_eq!(
                    decode_utf16_payload(r.data()).as_deref(),
                    Some("périphérique")
                );
            }
            other => panic!("expected FormatDataResponse, got {}", other.message_name()),
        }
    }

    /// Oversized remote payload is rejected (bounded memory, D-032).
    #[test]
    fn oversized_payload_rejected() {
        let (state, backend) = backend_with_state();
        let mut backend = backend;
        let big = vec![0x41u8; MAX_CLIP_TEXT_BYTES + 2];
        let resp = FormatDataResponse::new_data(big);
        backend.on_format_data_response(resp);
        assert!(state.paste_failed() && state.paste_done());
        assert!(state.remote_text().is_none());
    }

    /// CF_UNICODETEXT constant equals the wire value 13.
    #[test]
    fn cf_unicodetext_is_13() {
        assert_eq!(CF_UNICODETEXT.value(), 13);
    }
}
