//! Framebuffer compositor (P5-02): thin wrapper over IronRDP's own
//! `ActiveStage` + `DecodedImage`.
//!
//! IronRDP already decodes every graphics update (fast-path bitmaps,
//! slow-path bitmaps, pointer shapes, RDP6 planar streams) straight into the
//! RGBA framebuffer; this module owns the stage + image pair and exposes the
//! pieces the app layer needs:
//! - `process_frame` / `process_slow_path`: feed server frames in, get
//!   damage regions + outgoing ResponseFrames back;
//! - `process_input`: encode client input through `ironrdp-input`'s
//!   `Database` (dedupe, lock-key state, wheel clamping) and through
//!   `ActiveStage::process_fastpath_input` (which also repaints the
//!   software pointer when enabled);
//! - `frame_rgba` / `frame_size` / `damage_regions`: read the composited
//!   RGBA buffer (RgbA32 = byte order R,G,B,A, top-down row-major);
//! - `take_bitmap_recovery_request`: the malformed-frame signal the caller
//!   turns into a Refresh Rect PDU when the server permits it.
//!
//! No second compositor is implemented here on purpose: keeping exactly one
//! (IronRDP's) is the spec requirement — a parallel decode path would be a
//! second source of truth for the framebuffer.
//!
//! Tests below drive REAL IronRDP codecs end-to-end: a wire-format
//! fast-path bitmap PDU is encoded with `ironrdp_pdu`, fed through
//! `ActiveStage::process`, and the composited RGBA pixels are verified
//! byte-for-byte (uncompressed 32/24/16 bpp, RLE-compressed 16 bpp,
//! RDP6 planar 32 bpp, out-of-bounds rejection, truncation recovery
//! request, input encoding round-trip).

use crate::cliprdr::ClipTextState;
use app_errors::{AppError, AppResult, ErrorCode};
use ironrdp_cliprdr::pdu::OwnedFormatDataResponse;
use ironrdp_cliprdr::CliprdrClient;
use ironrdp_connector::ConnectionResult;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_input::Database;
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput};

/// Composited server framebuffer + decode stage + input state, one per
/// connected RDP session.
///
/// Built from the finalized `ConnectionResult`; `static_channels` is
/// consumed by value (IronRDP's set is not `Clone`), which is fine because
/// the connector hands the result over exactly once.
pub struct SessionStage {
    stage: ActiveStage,
    image: DecodedImage,
    input: Database,
    /// Shared clipboard state bridge (P5-04). `None` when the session was
    /// connected without the CLIPRDR channel (cfg.cliprdr absent). The
    /// backend inside the channel holds a clone of the same `Arc`.
    clip: Option<std::sync::Arc<ClipTextState>>,
}

impl SessionStage {
    /// Builds the stage from the finalized connection result (the same
    /// fields IronRDP's own screenshot example passes to
    /// `ActiveStageBuilder`).
    pub fn new(result: ConnectionResult) -> Self {
        Self::new_with_clip(result, None)
    }

    /// As `new`, registering the shared clipboard state so the pump can
    /// drain backend-requested PDUs (`clipboard_drain`). The channel's
    /// backend holds another `Arc` to the same state (created by
    /// `ConnectorConfig.cliprdr`).
    pub fn new_with_clip(
        result: ConnectionResult,
        clip: Option<std::sync::Arc<ClipTextState>>,
    ) -> Self {
        let image = DecodedImage::new(
            PixelFormat::RgbA32,
            result.desktop_size.width,
            result.desktop_size.height,
        );
        let stage = ActiveStageBuilder {
            static_channels: result.static_channels,
            user_channel_id: result.user_channel_id,
            io_channel_id: result.io_channel_id,
            message_channel_id: result.message_channel_id,
            share_id: result.share_id,
            compression_type: result.compression_type,
            enable_server_pointer: result.enable_server_pointer,
            pointer_software_rendering: result.pointer_software_rendering,
        }
        .build();
        Self {
            stage,
            image,
            input: Database::new(),
            clip,
        }
    }

    /// The shared clipboard state, if clipboard was enabled for this session.
    pub fn clip_state(&self) -> Option<std::sync::Arc<ClipTextState>> {
        self.clip.clone()
    }

    /// Processes one server fast-path frame (as read via
    /// `Framed::read_pdu` with `Action::FastPath`). Returns the outgoing
    /// frames to write back (frame-ack / pointer QoE responses).
    pub fn process_frame(&mut self, frame: &[u8]) -> AppResult<Vec<Vec<u8>>> {
        self.process_inner(ironrdp_pdu::Action::FastPath, frame)
    }

    /// Processes one server slow-path frame (`Action::X224`).
    pub fn process_slow_path(&mut self, frame: &[u8]) -> AppResult<Vec<Vec<u8>>> {
        self.process_inner(ironrdp_pdu::Action::X224, frame)
    }

    fn process_inner(
        &mut self,
        action: ironrdp_pdu::Action,
        frame: &[u8],
    ) -> AppResult<Vec<Vec<u8>>> {
        let outputs = self
            .stage
            .process(&mut self.image, action, frame, None)
            .map_err(session_error)?;
        Ok(frames_from(outputs))
    }

    /// Encodes client input: operations go through `ironrdp-input`
    /// `Database` (press/release dedupe, repeat handling, wheel clamp),
    /// then through the stage so the software pointer is repainted when
    /// the session uses client-side pointer rendering. Returns the
    /// fast-path input frames to write to the server.
    pub fn process_input(
        &mut self,
        ops: impl IntoIterator<Item = ironrdp_input::Operation>,
    ) -> AppResult<Vec<Vec<u8>>> {
        let events: Vec<FastPathInputEvent> = self.input.apply(ops).into_iter().collect();
        let outputs = self
            .stage
            .process_fastpath_input(&mut self.image, &events)
            .map_err(session_error)?;
        Ok(frames_from(outputs))
    }

    /// Encodes one raw event batch (no `Database` state). Only for the
    /// lock-key sync event and tests; normal input goes through
    /// `process_input`.
    pub fn encode_raw_events(&mut self, events: &[FastPathInputEvent]) -> AppResult<Vec<Vec<u8>>> {
        let outputs = self
            .stage
            .process_fastpath_input(&mut self.image, events)
            .map_err(session_error)?;
        Ok(frames_from(outputs))
    }

    /// Announces client clipboard content to the server (`initiate_copy`):
    /// during channel Initialization this bundles Capabilities +
    /// TemporaryDirectory + FormatList; once Ready it is a bare FormatList.
    /// Returns the frames to write to the wire (empty when the channel is
    /// not attached / not yet in a sendable state — honest no-op).
    pub fn clipboard_send_text(&mut self) -> AppResult<Vec<Vec<u8>>> {
        let Some(clip) = self.stage.get_svc_processor_mut::<CliprdrClient>() else {
            return Ok(Vec::new());
        };
        let msgs = clip
            .initiate_copy(&crate::cliprdr::client_text_formats())
            .map_err(clip_pdu_error)?;
        Ok(frames_from_svc(msgs.into(), &mut self.stage))
    }

    /// Requests the remote clipboard text (`initiate_paste(CF_UNICODETEXT)`).
    /// The answer arrives asynchronously as a FormatDataResponse routed to
    /// the backend; core observes it via `ClipTextHandle`. Honest no-op when
    /// the channel is absent; `PduError` when not Ready yet (call again
    /// after the handshake completes).
    pub fn clipboard_request_text(&mut self) -> AppResult<Vec<Vec<u8>>> {
        let Some(clip) = self.stage.get_svc_processor_mut::<CliprdrClient>() else {
            return Ok(Vec::new());
        };
        let msgs = clip
            .initiate_paste(crate::cliprdr::CF_UNICODETEXT)
            .map_err(clip_pdu_error)?;
        Ok(frames_from_svc(msgs.into(), &mut self.stage))
    }

    /// Answers a server FormatDataRequest with the local text (UTF-16LE,
    /// CRLF, NUL-terminated — the CF_UNICODETEXT wire shape).
    pub fn clipboard_submit_text(&mut self, text: &str) -> AppResult<Vec<Vec<u8>>> {
        let Some(clip) = self.stage.get_svc_processor_mut::<CliprdrClient>() else {
            return Ok(Vec::new());
        };
        let win = text.replace('\n', "\r\n");
        let mut payload: Vec<u8> = win.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        payload.extend_from_slice(&[0, 0]);
        let msgs = clip
            .submit_format_data(OwnedFormatDataResponse::new_data(payload))
            .map_err(clip_pdu_error)?;
        Ok(frames_from_svc(msgs.into(), &mut self.stage))
    }

    /// Answers a server FormatDataRequest with an error (data unavailable).
    pub fn clipboard_submit_error(&mut self) -> AppResult<Vec<Vec<u8>>> {
        let Some(clip) = self.stage.get_svc_processor_mut::<CliprdrClient>() else {
            return Ok(Vec::new());
        };
        let msgs = clip
            .submit_format_data(OwnedFormatDataResponse::new_error())
            .map_err(clip_pdu_error)?;
        Ok(frames_from_svc(msgs.into(), &mut self.stage))
    }

    /// Drives one pending backend request into wire PDUs (drain step run by
    /// the pump after `process_*`; the backend never emits reentrantly):
    /// - `advertise_pending` → synthetic first copy (Capabilities + TempDir
    ///   + FormatList, MS-RDPECLIP 3.2.5.1);
    /// - `submit_pending` → FormatDataResponse for the current local text.
    ///
    /// Returns the frames to write.
    pub fn clipboard_drain(&mut self, state: &ClipTextState) -> AppResult<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        if state.take_advertise() {
            out.extend(self.clipboard_send_text()?);
        }
        if state.take_submit() {
            // Submit what we have; an empty local clipboard answers with an
            // error response (spec: never leave the request unanswered).
            let text = state.local_text();
            if text.is_empty() {
                out.extend(self.clipboard_submit_error()?);
            } else {
                out.extend(self.clipboard_submit_text(&text)?);
            }
        }
        Ok(out)
    }

    /// Whether the CLIPRDR channel is attached to this session.
    pub fn has_clipboard(&mut self) -> bool {
        self.stage
            .get_svc_processor_mut::<CliprdrClient>()
            .is_some()
    }

    /// The composited RGBA framebuffer (RgbA32: R,G,B,A per pixel,
    /// top-down row-major, stride = width * 4).
    pub fn frame_rgba(&self) -> &[u8] {
        self.image.data()
    }

    /// Framebuffer dimensions in pixels.
    pub fn frame_size(&self) -> (u16, u16) {
        (self.image.width(), self.image.height())
    }

    /// Stride in bytes of one framebuffer row.
    pub fn stride(&self) -> usize {
        self.image.stride()
    }

    /// Tightly packed RGBA rows for one damaged rectangle (from
    /// `damage_regions`). Rows are NOT contiguous in the full buffer; this
    /// returns the packed per-rect slice IronRDP exposes.
    pub fn rect_rgba(&self, rect: &InclusiveRectangle) -> AppResult<&[u8]> {
        // data_for_rect indexes raw rows; validate first so a hostile
        // region surfaces as a typed error instead of a panic.
        let (w, h) = self.frame_size();
        if rect.left >= w || rect.top >= h || rect.right >= w || rect.bottom >= h {
            return Err(AppError::new(
                ErrorCode::ProtocolViolation,
                format!(
                    "rdp: damage rect {}x{}..{}x{} outside framebuffer {w}x{h}",
                    rect.left, rect.top, rect.right, rect.bottom
                ),
            ));
        }
        Ok(self.image.data_for_rect(rect))
    }

    /// Exact regions changed by the last `process_frame`/`process_input`
    /// call. Empty when nothing changed.
    pub fn damage_regions(&mut self) -> Vec<InclusiveRectangle> {
        self.stage.take_damage_regions()
    }

    /// True when a malformed fast-path bitmap was discarded and the caller
    /// should request full visual recovery (Refresh Rect PDU) if the
    /// server advertised support.
    pub fn take_bitmap_recovery_request(&mut self) -> bool {
        self.stage.take_bitmap_recovery_request()
    }

    /// Last pointer position reported through input events (client-side
    /// bookkeeping, mirrors `ironrdp-input`'s Database state).
    pub fn mouse_position(&self) -> (u16, u16) {
        let pos = self.input.mouse_position();
        (pos.x, pos.y)
    }
}

/// Encodes SVC processor messages (clipboard PDUs) into wire frames through
/// the stage (MCS channel routing + chunking + TPKT/X.224 headers).
fn frames_from_svc(
    messages: Vec<ironrdp_svc::SvcMessage>,
    stage: &mut ActiveStage,
) -> Vec<Vec<u8>> {
    match stage.process_svc_messages_by_name(&CLIPRDR_CHANNEL_NAME, messages) {
        Ok(frame) => vec![frame],
        // Clipboard failures must not kill the session pump: log-level
        // degradation, empty response (the channel re-handshakes from the
        // server side on the next copy).
        Err(e) => {
            tracing::warn!("cliprdr encode failed: {e}");
            Vec::new()
        }
    }
}

/// `PduError` from explicit clipboard calls (initiate/submit) → typed app
/// error (e.g. submit before Ready). Surface-level: pump-visible.
fn clip_pdu_error(e: ironrdp_pdu::PduError) -> AppError {
    AppError::new(ErrorCode::ProtocolViolation, format!("rdp: cliprdr: {e}"))
}

/// Well-known CLIPRDR channel name (NUL-terminated, MS-RDPECLIP).
const CLIPRDR_CHANNEL_NAME: ironrdp_pdu::gcc::ChannelName =
    ironrdp_pdu::gcc::ChannelName::from_static(b"cliprdr\0");

fn frames_from(outputs: Vec<ActiveStageOutput>) -> Vec<Vec<u8>> {
    outputs
        .into_iter()
        .filter_map(|o| match o {
            ActiveStageOutput::ResponseFrame(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

fn session_error(e: ironrdp_session::SessionError) -> AppError {
    let message = e.to_string();
    let code = match e.kind() {
        ironrdp_session::SessionErrorKind::Pdu(_)
        | ironrdp_session::SessionErrorKind::Encode(_)
        | ironrdp_session::SessionErrorKind::Decode(_) => ErrorCode::ProtocolViolation,
        // Transport/codec-level failures below the PDU layer: treat like a
        // failed connection rather than a protocol violation.
        ironrdp_session::SessionErrorKind::FastPathBulkDecompression(_)
        | ironrdp_session::SessionErrorKind::InvalidBitmapSourceLength => ErrorCode::ConnectFailed,
        // Reason/General/Custom + #[non_exhaustive] future kinds: keep the
        // conservative default used for connector errors (ConnectFailed),
        // never panic.
        _ => ErrorCode::ConnectFailed,
    };
    AppError::new(code, format!("rdp: {message}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_connector::connection_activation::ConnectionActivationFactory;
    use ironrdp_pdu::bitmap::{BitmapData, BitmapUpdateData, Compression};
    use ironrdp_pdu::fast_path::{
        EncryptionFlags, FastPathHeader, FastPathUpdatePdu, Fragmentation, UpdateCode,
    };
    use ironrdp_pdu::geometry::Rectangle as _;

    /// A minimal ConnectionResult carrying only what SessionStage::new
    /// reads; the activation factory only matters for Deactivation-
    /// Reactivation sequences, which the compositor never drives.
    fn test_result(width: u16, height: u16) -> ConnectionResult {
        let config = ironrdp_connector::Config {
            desktop_size: ironrdp_connector::DesktopSize { width, height },
            enable_tls: false,
            enable_credssp: true,
            enable_standard_rdp_security: false,
            support_dyn_vc_gfx_protocol: false,
            credentials: ironrdp_connector::Credentials::UsernamePassword {
                username: "u".into(),
                password: "p".into(),
            },
            client_name: "remote-studio-test".into(),
            keyboard_type: ironrdp_pdu::gcc::KeyboardType::IBM_ENHANCED,
            connection_type: ironrdp_pdu::gcc::ConnectionType::Autodetect,
            platform: ironrdp_pdu::rdp::capability_sets::MajorPlatformType::ANDROID,
            compression_type: None,
            enable_server_pointer: false,
            pointer_software_rendering: false,
            ..test_config_defaults(width, height)
        };
        ConnectionResult {
            io_channel_id: 1003,
            user_channel_id: 1002,
            message_channel_id: None,
            share_id: 0x6655_4433,
            static_channels: ironrdp_svc::StaticChannelSet::new(),
            desktop_size: ironrdp_connector::DesktopSize { width, height },
            input_flags: ironrdp_pdu::rdp::capability_sets::InputFlags::empty(),
            enable_server_pointer: false,
            pointer_software_rendering: false,
            refresh_rect_support: false,
            suppress_output_support: false,
            window_support_level: None,
            monitor_layout: None,
            activation_factory: ConnectionActivationFactory::new(config, 1003, 1002),
            compression_type: None,
        }
    }

    /// Fills the remaining `Config` fields that carry no compositor state.
    fn test_config_defaults(width: u16, height: u16) -> ironrdp_connector::Config {
        ironrdp_connector::Config {
            desktop_size: ironrdp_connector::DesktopSize { width, height },
            monitor_layout: None,
            desktop_scale_factor: 0,
            desktop_physical_size: None,
            desktop_orientation: None,
            device_scale_factor: None,
            monitor_extended_layout: None,
            relative_mouse_input: false,
            enable_tls: false,
            enable_credssp: true,
            enable_standard_rdp_security: false,
            support_dyn_vc_gfx_protocol: false,
            credentials: ironrdp_connector::Credentials::UsernamePassword {
                username: String::new(),
                password: String::new(),
            },
            domain: None,
            client_build: 0,
            client_name: String::new(),
            keyboard_type: ironrdp_pdu::gcc::KeyboardType::IBM_ENHANCED,
            keyboard_subtype: 0,
            keyboard_functional_keys_count: 12,
            keyboard_layout: 0,
            connection_type: ironrdp_pdu::gcc::ConnectionType::Autodetect,
            ime_file_name: String::new(),
            bitmap: None,
            dig_product_id: String::new(),
            client_dir: String::new(),
            alternate_shell: String::new(),
            work_dir: String::new(),
            remote_application_mode: false,
            rail_support_level: ironrdp_pdu::rdp::capability_sets::RailSupportLevel::empty(),
            platform: ironrdp_pdu::rdp::capability_sets::MajorPlatformType::ANDROID,
            hardware_id: None,
            request_data: None,
            autologon: false,
            enable_audio_playback: false,
            enable_audio_capture: false,
            performance_flags: ironrdp_pdu::rdp::client_info::PerformanceFlags::default(),
            license_cache: None,
            timezone_info: ironrdp_pdu::rdp::client_info::TimezoneInfo::default(),
            compression_type: None,
            enable_server_pointer: false,
            pointer_software_rendering: false,
            multitransport_flags: None,
        }
    }

    /// Wire bytes for a fast-path frame carrying one bitmap update PDU.
    fn wire_frame(bitmap_update: &BitmapUpdateData<'_>) -> Vec<u8> {
        let update = FastPathUpdatePdu {
            fragmentation: Fragmentation::Single,
            update_code: UpdateCode::Bitmap,
            compression_flags: None,
            compression_type: None,
            data: &ironrdp_core::encode_vec(bitmap_update).expect("encode bitmap update"),
        };
        let pdu = ironrdp_core::encode_vec(&update).expect("encode fast-path update pdu");

        let header = FastPathHeader::new(EncryptionFlags::empty(), pdu.len());
        let mut frame = ironrdp_core::encode_vec(&header).expect("encode fp header");
        frame.extend_from_slice(&pdu);
        frame
    }

    /// Uncompressed bottom-up wire rows per [MS-RDPBCGR]
    /// 2.2.9.1.1.3.1.2.2 (each row padded to 4 bytes), in BGR(A) wire
    /// order for 32/24 bpp and RGB565 LE for 16 bpp.
    fn uncompressed_rows(
        width: u16,
        height: u16,
        bpp: u16,
        fill: fn(u16, u16) -> [u8; 3],
    ) -> Vec<u8> {
        let bpp_bytes = usize::from(bpp) / 8;
        let row_bytes = usize::from(width) * bpp_bytes;
        let padded = (row_bytes + 3) & !3;
        let mut out = vec![0u8; padded * usize::from(height)];
        for row in 0..u32::from(height) {
            for col in 0..u32::from(width) {
                let [r, g, b] = fill(col as u16, row as u16);
                let off = usize::from(row as u16) * padded + usize::from(col as u16) * bpp_bytes;
                match bpp {
                    32 => {
                        out[off] = b;
                        out[off + 1] = g;
                        out[off + 2] = r;
                        out[off + 3] = 0xff;
                    }
                    24 => {
                        out[off] = b;
                        out[off + 1] = g;
                        out[off + 2] = r;
                    }
                    16 => {
                        let v = (u16::from(r >> 3) << 11)
                            | (u16::from(g >> 2) << 5)
                            | u16::from(b >> 3);
                        out[off] = (v & 0xff) as u8;
                        out[off + 1] = (v >> 8) as u8;
                    }
                    _ => unreachable!("test fills only 32/24/16"),
                }
            }
        }
        out
    }

    fn bitmap_data(width: u16, height: u16, bpp: u16, data: &[u8]) -> BitmapData<'_> {
        BitmapData {
            rectangle: InclusiveRectangle {
                left: 0,
                top: 0,
                right: width - 1,
                bottom: height - 1,
            },
            width,
            height,
            bits_per_pixel: bpp,
            compression_flags: Compression::empty(),
            compressed_data_header: None,
            bitmap_data: data,
        }
    }

    fn pixel(stage: &SessionStage, x: u16, y: u16) -> [u8; 4] {
        let stride = stage.stride();
        let off = usize::from(y) * stride + usize::from(x) * 4;
        let data = stage.frame_rgba();
        [data[off], data[off + 1], data[off + 2], data[off + 3]]
    }

    #[test]
    fn framebuffer_initializes_to_server_desktop_size() {
        let stage = SessionStage::new(test_result(320, 200));
        assert_eq!(stage.frame_size(), (320, 200));
        assert_eq!(stage.frame_rgba().len(), 320 * 200 * 4);
        assert_eq!(stage.stride(), 320 * 4);
    }

    #[test]
    fn uncompressed_32bpp_composites_pixel_exact() {
        let mut stage = SessionStage::new(test_result(16, 8));
        // Bottom-up: wire row 0 is the BOTTOM framebuffer row. Fill makes
        // each pixel distinct so orientation mistakes are visible.
        let data = uncompressed_rows(16, 8, 32, |x, y| [x as u8, y as u8, 0x40]);
        let frame = wire_frame(&BitmapUpdateData {
            rectangles: vec![bitmap_data(16, 8, 32, &data)],
        });

        // Processing must not error; any ResponseFrames (e.g. frame
        // acknowledgements) are caller-side wire output, not asserted here.
        let _replies = stage.process_frame(&frame).expect("process frame");

        // Damage covers the whole update rect.
        let damage = stage.damage_regions();
        assert_eq!(damage.len(), 1);
        assert_eq!(damage[0].left, 0);
        assert_eq!(damage[0].top, 0);
        assert_eq!(damage[0].right, 15);
        assert_eq!(damage[0].bottom, 7);

        // Top-left pixel = wire's LAST row's first pixel.
        assert_eq!(pixel(&stage, 0, 0), [0, 7, 0x40, 0xff]);
        // Top-right = last row's last pixel.
        assert_eq!(pixel(&stage, 15, 0), [15, 7, 0x40, 0xff]);
        // Bottom-left = wire's FIRST row.
        assert_eq!(pixel(&stage, 0, 7), [0, 0, 0x40, 0xff]);
        assert_eq!(pixel(&stage, 15, 7), [15, 0, 0x40, 0xff]);
    }

    #[test]
    fn uncompressed_24bpp_composites_pixel_exact() {
        let mut stage = SessionStage::new(test_result(16, 8));
        let data = uncompressed_rows(16, 8, 24, |x, y| [x as u8, y as u8, 0x10]);
        let frame = wire_frame(&BitmapUpdateData {
            rectangles: vec![bitmap_data(16, 8, 24, &data)],
        });
        stage.process_frame(&frame).expect("process frame");

        assert_eq!(pixel(&stage, 0, 0), [0, 7, 0x10, 0xff]);
        assert_eq!(pixel(&stage, 15, 7), [15, 0, 0x10, 0xff]);
    }

    #[test]
    fn uncompressed_16bpp_composites_pixel_exact() {
        let mut stage = SessionStage::new(test_result(16, 8));
        let data = uncompressed_rows(16, 8, 16, |x, y| [x as u8, y as u8, 0x20]);
        let frame = wire_frame(&BitmapUpdateData {
            rectangles: vec![bitmap_data(16, 8, 16, &data)],
        });
        stage.process_frame(&frame).expect("process frame");

        // 16 bpp is lossy: the framebuffer holds the decoded 5/6/5 value
        // expanded to 8 bits ((c*527+23)>>6 for r/b, (c*259+33)>>6 for g).
        // pixel(0,0): r5=0→0, g6=7>>2=1→4, b5=0x20>>3=4→33.
        assert_eq!(pixel(&stage, 0, 0), [0, 4, 33, 0xff]);
        // pixel(15,7): r5=15>>3=1→8, y=7 → wire bottom row → g=0, b5=4→33.
        assert_eq!(pixel(&stage, 15, 7), [8, 0, 33, 0xff]);
    }

    /// Builds a real Interleaved-RLE stream ([MS-RDPBCGR]
    /// 2.2.9.1.1.3.1.2.4) for a solid-color 16 bpp image, encoding each
    /// wire row as a single REGULAR_COLOR_RUN over the whole width
    /// (regular-form color run: header 0b011 << 5 | run; run 8 = no
    /// mega-extension byte; then the little-endian RGB565 pixel).
    ///
    /// `pixel_values[y][x]` is the RGB565 value of wire row y (bottom-up).
    fn rle_compress_16(pixel_values: &[Vec<u16>]) -> Vec<u8> {
        let width = pixel_values[0].len();
        let mut out = Vec::new();
        for row in pixel_values {
            let mut x = 0usize;
            while x < width {
                let value = row[x];
                let mut run = 1usize;
                while x + run < width && row[x + run] == value {
                    run += 1;
                }
                // REGULAR_COLOR_RUN = code 0x3, regular form: header
                // (0x3 << 5) | run_length; run_length 0 would be the
                // mega-mega escape, so split runs >= 32.
                let mut remaining = run;
                while remaining > 0 {
                    let chunk = remaining.min(31);
                    out.push(0x60 | chunk as u8);
                    out.push((value & 0xff) as u8);
                    out.push((value >> 8) as u8);
                    remaining -= chunk;
                }
                x += run;
            }
        }
        out
    }

    #[test]
    fn rle_compressed_16bpp_composites() {
        let mut stage = SessionStage::new(test_result(8, 8));
        // One solid 565 value per wire row: 0x3050 expands (via
        // rdp_16bit_to_rgb) to an R,G,B triple whose 5/6/5 re-quantization
        // round-trips exactly.
        let rows: Vec<Vec<u16>> = vec![vec![0x3050; 8]; 8];
        let compressed = rle_compress_16(&rows);

        let mut bd = bitmap_data(8, 8, 16, &compressed);
        bd.compression_flags =
            Compression::BITMAP_COMPRESSION | Compression::NO_BITMAP_COMPRESSION_HDR;
        let frame = wire_frame(&BitmapUpdateData {
            rectangles: vec![bd],
        });
        stage.process_frame(&frame).expect("process frame");

        let expected = ironrdp_graphics::color_conversion::rdp_16bit_to_rgb(0x3050);
        for (x, y) in [(0u16, 0u16), (7, 0), (0, 7), (7, 7), (3, 4)] {
            assert_eq!(
                pixel(&stage, x, y),
                [expected[0], expected[1], expected[2], 0xff],
                "pixel {x},{y}"
            );
        }
    }

    #[test]
    fn rdp6_planar_32bpp_compressed_composites() {
        use ironrdp_graphics::rdp6::{BitmapStreamEncoder, RgbChannels};
        let mut stage = SessionStage::new(test_result(4, 4));

        // Wire rows are bottom-up (like uncompressed bitmaps): row 0 on the
        // wire is the BOTTOM image row. IronRDP's planar decoder preserves
        // row order and `apply_rgb24(..., flip=true)` then reverses into the
        // top-down framebuffer.
        let bottom_up: Vec<u8> = (0..4u16)
            .rev()
            .flat_map(|y| (0..4u16).flat_map(move |x| [(x * 10) as u8, (y * 10) as u8, 0x77]))
            .collect();
        let mut stream = vec![0u8; bottom_up.len() + 8];
        let written = BitmapStreamEncoder::new(4, 4)
            .encode_bitmap::<RgbChannels>(&bottom_up, &mut stream, true)
            .expect("encode rdp6 stream");

        let mut bd = bitmap_data(4, 4, 32, &stream[..written]);
        // RDP6 planar streams carry no RLE compressed-data header, so the
        // wire must set NO_BITMAP_COMPRESSION_HDR alongside BITMAP_COMPRESSION
        // (what Windows sends); otherwise the PDU layer tries to parse a
        // CompressedDataHeader out of the planar stream.
        bd.compression_flags =
            Compression::BITMAP_COMPRESSION | Compression::NO_BITMAP_COMPRESSION_HDR;
        let frame = wire_frame(&BitmapUpdateData {
            rectangles: vec![bd],
        });
        stage.process_frame(&frame).expect("process frame");

        assert_eq!(pixel(&stage, 0, 0), [0, 0, 0x77, 0xff]);
        assert_eq!(pixel(&stage, 3, 0), [30, 0, 0x77, 0xff]);
        assert_eq!(pixel(&stage, 0, 3), [0, 30, 0x77, 0xff]);
        assert_eq!(pixel(&stage, 3, 3), [30, 30, 0x77, 0xff]);
    }

    #[test]
    fn truncated_bitmap_sets_recovery_request() {
        let mut stage = SessionStage::new(test_result(16, 8));
        let data = uncompressed_rows(16, 8, 32, |x, y| [x as u8, y as u8, 0]);
        let mut frame = wire_frame(&BitmapUpdateData {
            rectangles: vec![bitmap_data(16, 8, 32, &data)],
        });
        // Truncate so the declared bitmap length no longer fits.
        let cut = frame.len() - 10;
        frame.truncate(cut);

        assert!(!stage.take_bitmap_recovery_request());
        let _ = stage
            .process_frame(&frame)
            .expect("truncation is tolerated, not fatal");
        assert!(
            stage.take_bitmap_recovery_request(),
            "malformed fast-path bitmap must flag visual recovery"
        );
    }

    #[test]
    fn out_of_bounds_bitmap_is_dropped_not_fatal() {
        let mut stage = SessionStage::new(test_result(16, 8));
        let data = uncompressed_rows(16, 8, 32, |x, y| [x as u8, y as u8, 0]);
        let mut bd = bitmap_data(16, 8, 32, &data);
        // Destination entirely outside the framebuffer.
        bd.rectangle = InclusiveRectangle {
            left: 200,
            top: 200,
            right: 215,
            bottom: 207,
        };
        let frame = wire_frame(&BitmapUpdateData {
            rectangles: vec![bd],
        });
        stage.process_frame(&frame).expect("process frame");
        assert!(stage.damage_regions().is_empty());
    }

    #[test]
    fn damage_and_rect_slice_agree() {
        let mut stage = SessionStage::new(test_result(16, 8));
        // bitmap_destination requires the rect dims to equal the declared
        // width/height, so the update is an 8x4 bitmap placed at (2,2).
        let data = uncompressed_rows(8, 4, 32, |x, y| [x as u8, y as u8, 0]);
        let mut bd = bitmap_data(8, 4, 32, &data);
        bd.rectangle = InclusiveRectangle {
            left: 2,
            top: 2,
            right: 9,
            bottom: 5,
        };
        let frame = wire_frame(&BitmapUpdateData {
            rectangles: vec![bd],
        });
        let replies = stage.process_frame(&frame).expect("process frame");
        // ActiveStage::process always emits one ResponseFrame (the
        // accumulated WriteBuf) for fast-path input.
        assert_eq!(replies.len(), 1);
        let damage = stage.damage_regions();
        assert_eq!(
            damage.len(),
            1,
            "bitmap rect must produce one damage region"
        );
        assert_eq!(damage[0].left, 2);
        assert_eq!(damage[0].top, 2);
        assert_eq!(damage[0].right, 9);
        assert_eq!(damage[0].bottom, 5);
        // data_for_rect returns the raw buffer slice covering the rect
        // INCLUDING full-stride interior rows: first row width + (h-1) rows
        // at full stride.
        let slice = stage.rect_rgba(&damage[0]).expect("rect slice");
        let stride = stage.stride();
        let (w, h) = (
            usize::from(damage[0].width()),
            usize::from(damage[0].height()),
        );
        assert_eq!(slice.len(), w * 4 + (h - 1) * stride);
    }

    #[test]
    fn rect_rgba_rejects_out_of_bounds() {
        let stage = SessionStage::new(test_result(16, 8));
        let bad = InclusiveRectangle {
            left: 10,
            top: 10,
            right: 40,
            bottom: 12,
        };
        let err = stage.rect_rgba(&bad).unwrap_err();
        assert_eq!(err.code, ErrorCode::ProtocolViolation);
    }

    #[test]
    fn input_through_database_reaches_wire() {
        use ironrdp_input::{MouseButton, MousePosition, Operation, Scancode};
        let mut stage = SessionStage::new(test_result(1280, 1024));

        // Move + press: Database emits MOVE (0,0 -> 100,50) then DOWN at
        // the new position.
        let frames = stage
            .process_input([
                Operation::MouseMove(MousePosition { x: 100, y: 50 }),
                Operation::MouseButtonPressed(MouseButton::Left),
            ])
            .expect("encode input");
        // One ResponseFrame per call: the stage accumulates every event
        // into a single WriteBuf (header + both events).
        assert_eq!(frames.len(), 1);
        assert!(!frames[0].is_empty());
        assert_eq!(stage.mouse_position(), (100, 50));

        // Key press: Q = scancode 0x10 non-extended. The FastPathInput
        // header byte is action 0 + count in bits 2..6 + flags 0; the tail
        // is the keyboard event: header 0x00 (scancode, press) + code.
        let frames = stage
            .process_input([Operation::KeyPressed(Scancode::from_u16(0x0010))])
            .expect("encode key");
        assert_eq!(frames.len(), 1);
        let f = &frames[0];
        assert_eq!(f[0] >> 6, 0x00, "no encryption flags");
        assert_eq!(&f[f.len() - 2..], &[0x00, 0x10]);

        // Extended keys (R_ctrl = 0x1D extended) carry the EXTENDED flag
        // bit in the event header, not in the low code byte.
        let frames = stage
            .process_input([Operation::KeyPressed(Scancode::from_u16(0xE01D))])
            .expect("encode extended key");
        let last = &frames[0][frames[0].len() - 2..];
        assert_eq!(last[0], 0x02, "EXTENDED flag");
        assert_eq!(last[1], 0x1D);
    }

    #[test]
    fn session_decode_error_maps_to_protocol_violation() {
        let mut stage = SessionStage::new(test_result(16, 8));
        // Not a valid fast-path frame at all (length field lies).
        let junk = vec![0x00u8, 0x7f, 0x00, 0x01];
        let err = stage.process_frame(&junk).unwrap_err();
        assert_eq!(err.code, ErrorCode::ProtocolViolation);
        assert!(err.message.starts_with("rdp: "));
    }
}
