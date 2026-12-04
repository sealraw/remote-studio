//! JNI bridge (`dev.remotestudio.core.CoreCore` native methods).
//!
//! Android-only symbols; host builds compile this module but the `#[cfg]`
//! guard keeps every `#[no_mangle]` export behind `target_os = "android"`.
//! Every fn is pure orchestration of `runtime::Runtime` — no business logic.

#![cfg(target_os = "android")]
#![allow(clippy::needless_pass_by_value)] // JNI signature shape

use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jbyte, jint, jlong};
use jni::JNIEnv;
use std::sync::{Arc, Mutex};

use crate::runtime::{Runtime, SharedRuntime};
use connection_manager::profile::TimeoutConfig;

/// Global runtime slot; `nativeInit` fills it exactly once.
static RUNTIME: Mutex<Option<SharedRuntime>> = Mutex::new(None);

pub(crate) fn take_runtime() -> app_errors::AppResult<SharedRuntime> {
    RUNTIME
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .ok_or_else(|| {
            app_errors::AppError::new(app_errors::ErrorCode::Internal, "core not initialized")
        })
}

/// Last message passed to `throw()`, so a JVM-side fallback can fetch the
/// real Rust error text when the exception itself could not be thrown (bad
/// class name, OOM in NewStringUTF, …). Read via `Core.nativeLastError()`.
pub(crate) static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

pub(crate) fn throw(env: &mut JNIEnv, msg: &str) {
    *LAST_ERROR.lock().unwrap_or_else(|p| p.into_inner()) = Some(msg.to_string());
    let _ = env.throw_new("dev/remotestudio/core/CoreException", msg);
}

/// Returns (and clears) the last thrown message; null when none pending.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_nativeLastError<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    let msg = LAST_ERROR.lock().unwrap_or_else(|p| p.into_inner()).take();
    match msg {
        Some(m) => jstring_from(env, &m),
        None => null_jstring(),
    }
}

/// Throws `msg` AND publishes the raised error to the diagnostics bus (P8-02).
/// Profile/session attribution is unknown at the bridge boundary (the JNI
/// layer has no session registry access); rows carry `code` + `message` +
/// timestamp. No-op when the runtime is absent (pre-init failures).
pub(crate) fn throw_error(env: &mut JNIEnv, code: app_errors::ErrorCode, message: &str) {
    throw(env, &format!("[{}] {}", error_code_tag(code), message));
    if let Ok(rt) = take_runtime() {
        rt.bus()
            .publish(app_events::Event::Error(app_events::ErrorEvent::Raised {
                code: error_code_tag(code).into(),
                message: message.to_string(),
                profile_id: None,
                session_id: None,
            }));
    }
}

pub(crate) fn jstring_from<'local>(env: &mut JNIEnv<'local>, s: &str) -> JString<'local> {
    match env.new_string(s) {
        Ok(s) => s,
        Err(_) => unsafe { JString::from_raw(std::ptr::null_mut() as jni::sys::jstring) },
    }
}

/// Starts the core runtime against `dataDir`. Returns null on success;
/// on failure returns the error TEXT (never throws — a pending exception
/// breaks every subsequent JNI call, including diagnostics fetches).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_nativeInit<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    data_dir: JString,
) -> JString<'local> {
    eprintln!("RS-RUST: nativeInit entered");
    let dir: String = match env.get_string(&data_dir) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            return jstring_from(env, "core init failed: nativeInit: bad dataDir string");
        }
    };
    // v0.10.5: durable per-call diagnostics in <dataDir>/init.log. The
    // outcome line distinguishes on device: init never ran (no [jni] row),
    // init ran and failed ([jni] init_failed + [init] ERR rows), init ok
    // but vaultStatus still -1 ([jni] init_ok present → slot emptied
    // somewhere else / JVM-side issue, not an init failure).
    // begin() here (not only inside Runtime::init) guarantees the entry
    // row lands even when init itself crashes before its own begin().
    crate::init_trace::begin(&dir);
    crate::init_trace::note(&format!(
        "[jni] nativeInit entry ts={}s thread={:?}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        std::thread::current().name().unwrap_or("?")
    ));
    let mut slot = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    eprintln!("RS-RUST: nativeInit dir={dir} slot_filled={}", slot.is_some());
    if slot.is_some() {
        eprintln!("RS-RUST: nativeInit outcome=slot_already_filled");
        crate::init_trace::note(&format!(
            "[jni] nativeInit outcome=slot_already_filled thread={:?}",
            std::thread::current().name().unwrap_or("?")
        ));
        // Caller (error-screen retry) treats this exact text as success.
        return jstring_from(env, "core already initialized");
    }
    match Runtime::init(&dir) {
        Ok(rt) => {
            *slot = Some(Arc::new(rt));
            eprintln!("RS-RUST: nativeInit outcome=init_ok");
            crate::init_trace::note(&format!(
                "[jni] nativeInit outcome=init_ok ts={}s",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
            ));
            // Success: return null — Kotlin treats null as "no error".
            null_jstring()
        }
        Err(e) => {
            eprintln!("RS-RUST: nativeInit outcome=init_failed err={e:?}");
            // v0.10.3: return the error TEXT directly instead of throwing.
            // A pending exception at return made the Kotlin-side fallback
            // (`nativeLastError`) unusable (JNI calls fail while an
            // exception is pending) and was how the real message got
            // replaced by the generic "core init failed". Kotlin treats a
            // non-null return as the error and raises CoreException itself.
            let msg = format!("core init failed: {e:?}");
            crate::init_trace::note(&format!("[jni] nativeInit outcome=init_failed err={msg}"));
            *LAST_ERROR.lock().unwrap_or_else(|p| p.into_inner()) = Some(msg.clone());
            jstring_from(env, &msg)
        }
    }
}

/// v0.10.5 canary: proves THIS library's JNI is being called at all.
/// Returns 12345 — a value no other path can produce.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_jniCanary(
    _env: &mut JNIEnv<'local>,
    _class: JClass,
) -> jni::sys::jint {
    eprintln!("RS-RUST: jniCanary called");
    crate::init_trace::note("[jni] jniCanary called");
    12345
}

/// `coreVersion(): String`
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_coreVersion<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    match take_runtime() {
        Ok(_) => jstring_from(env, crate::runtime::core_version()),
        Err(e) => {
            throw(env, &e.to_string());
            null_jstring()
        }
    }
}

pub(crate) fn null_jstring<'local>() -> JString<'local> {
    unsafe { JString::from_raw(std::ptr::null_mut() as jni::sys::jstring) }
}

/// `settingsGet(id): String` — JSON envelope `{"id":..,"value":{tagged},"from":scope}`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_settingsGet<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    id: JString,
) -> JString<'local> {
    let id: String = match env.get_string(&id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "settingsGet: bad id");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match rt.settings().get_effective(None, None, &id) {
        Ok(eff) => {
            let payload =
                serde_json::json!({"id": eff.id, "value": eff.value, "from": eff.from.tag()});
            let s = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
            jstring_from(env, &s)
        }
        Err(e) => {
            throw(env, &e.to_string());
            null_jstring()
        }
    }
}

/// `settingsSet(id, json): void` — JSON tagged value validated in Rust.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_settingsSet(
    env: &mut JNIEnv,
    _class: JClass,
    id: JString,
    value_json: JString,
) {
    let (id, raw): (String, String) = match (env.get_string(&id), env.get_string(&value_json)) {
        (Ok(a), Ok(b)) => (
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
        ),
        _ => {
            throw(env, "settingsSet: bad arguments");
            return;
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    let result = serde_json::from_str::<serde_json::Value>(&raw).and_then(|tagged| {
        // Global scope ignores the key (match arm `(Global, _)`); Global has
        // no dedicated ScopeKey variant, so pass an inert Profile key.
        rt.settings()
            .set(
                settings_engine::def::Scope::Global,
                settings_engine::ScopeKey::Profile(String::new()),
                &id,
                &tagged,
            )
            .map_err(|e| serde_json::Error::io(std::io::Error::other(e.to_string())))
    });
    if let Err(e) = result {
        throw(env, &e.to_string());
    }
}

/// `vaultStatus(): Int` — 0 uninitialized, 1 unlocked, 2 locked.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vaultStatus(
    _env: &mut JNIEnv,
    _class: JClass,
) -> jint {
    match take_runtime() {
        Ok(rt) => rt.vault_status_code(),
        Err(_) => -1,
    }
}

/// `vaultUnlock(passphrase): void`
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vaultUnlock(
    env: &mut JNIEnv,
    _class: JClass,
    passphrase: JString,
) {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    match env.get_string(&passphrase) {
        Ok(p) => {
            if let Err(e) = rt.vault_unlock(&p.to_string_lossy()) {
                throw(env, &e.to_string());
            }
        }
        Err(_) => throw(env, "vaultUnlock: bad passphrase"),
    }
}

/// `eventPump(): String` — drains pending events into one JSON array.
///
/// The receiver is created ONCE per runtime and persisted in a static: a
/// fresh `subscribe_all()` per call would miss everything published between
/// calls (broadcast channels deliver only to receivers subscribed at send
/// time). Events serialize as real JSON (`{"type","payload"}`), not Debug
/// strings — the Kotlin pump parses typed payloads (P7-05 monitor alerts).
static PUMP_RX: Mutex<Option<app_events::Receiver>> = Mutex::new(None);

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_eventPump<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let mut guard = PUMP_RX.lock().unwrap_or_else(|p| p.into_inner());
    let rx = guard.get_or_insert_with(|| rt.subscribe_all());
    let mut events = Vec::new();
    while let Some(res) = rx.try_recv() {
        match res {
            Ok(ev) => match serde_json::to_value(&ev) {
                Ok(v) => events.push(v),
                Err(_) => events.push(serde_json::json!(format!("{ev:?}"))),
            },
            Err(_) => break, // bus closed
        }
        if events.len() >= 64 {
            break; // bounded per pump; next call drains the rest
        }
    }
    drop(guard);
    let s = serde_json::to_string(&events).unwrap_or_else(|_| "[]".into());
    jstring_from(env, &s)
}

// ---------------------------------------------------------------------------
// P2-04 additions: terminal sessions, profiles, vault bootstrap.
// Pull-based JSON like the P1 surface; the terminal service owns its tokio
// runtime because JNI callbacks are synchronous.
// ---------------------------------------------------------------------------

static TERMINAL: Mutex<Option<Arc<crate::terminal::TerminalService>>> = Mutex::new(None);

fn terminal_service() -> app_errors::AppResult<Arc<crate::terminal::TerminalService>> {
    // Lazy build on first use (runtime must exist first).
    {
        let guard = TERMINAL.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(svc) = guard.as_ref() {
            return Ok(svc.clone());
        }
    }
    let rt = take_runtime()?;
    let svc = Arc::new(crate::terminal::TerminalService::new(
        rt.ssh_engine().clone(),
    ));
    let mut guard = TERMINAL.lock().unwrap_or_else(|p| p.into_inner());
    if guard.is_none() {
        *guard = Some(svc.clone());
    }
    Ok(guard.clone().expect("just set"))
}

pub fn error_code_tag(code: app_errors::ErrorCode) -> &'static str {
    use app_errors::ErrorCode::*;
    match code {
        Internal => "Internal",
        InvalidInput => "InvalidInput",
        NotFound => "NotFound",
        AlreadyExists => "AlreadyExists",
        VaultLocked => "VaultLocked",
        VaultKeyCheckFailed => "VaultKeyCheckFailed",
        VaultIntegrity => "VaultIntegrity",
        ProfileInvalid => "ProfileInvalid",
        ConnectFailed => "ConnectFailed",
        AuthFailed => "AuthFailed",
        HostKeyRejected => "HostKeyRejected",
        Timeout => "Timeout",
        Cancelled => "Cancelled",
        ConnectionLost => "ConnectionLost",
        ProtocolViolation => "ProtocolViolation",
        Database => "Database",
        SessionLimit => "SessionLimit",
        IllegalTransition => "IllegalTransition",
        SettingsInvalid => "SettingsInvalid",
        ResourceLimit => "ResourceLimit",
        PermissionDenied => "PermissionDenied",
        SftpFailed => "SftpFailed",
        NotImplemented => "NotImplemented",
        _ => "Internal",
    }
}

/// `vaultCreate(passphrase): void` — first-run vault initialization.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vaultCreate(
    env: &mut JNIEnv,
    _class: JClass,
    passphrase: JString,
) {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    match env.get_string(&passphrase) {
        Ok(p) => {
            if let Err(e) = rt.vault_create(&p.to_string_lossy()) {
                throw(env, &e.to_string());
            }
        }
        Err(_) => throw(env, "vaultCreate: bad passphrase"),
    }
}

/// `profileList(): String` — JSON array of stored profiles (no secrets).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_profileList<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match rt.profiles().list() {
        Ok(list) => {
            let items: Vec<serde_json::Value> = list
                .iter()
                .map(|p| {
                    serde_json::json!({
                        "id": p.id,
                        "name": p.name,
                        "host": p.host.as_str(),
                        "port": p.port,
                        "protocol": p.protocol.tag(),
                        "username": p.username,
                    })
                })
                .collect();
            jstring_from(
                env,
                &serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()),
            )
        }
        Err(e) => {
            throw(env, &e.to_string());
            null_jstring()
        }
    }
}

/// `profileCreate(json): String` — creates a password-auth SSH profile.
///
/// Body: `{"name","host","port","username","password"}`. The password goes
/// into the vault as a real secret; only its id is referenced by the
/// profile. Returns the profile id. Locked vault → thrown VaultLocked.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_profileCreate<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    body: JString,
) -> JString<'local> {
    let raw = match env.get_string(&body) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "profileCreate: bad body");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let parsed: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            throw(env, &format!("profileCreate: bad JSON: {e}"));
            return null_jstring();
        }
    };
    let get = |k: &str| parsed.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let (name, host, username, password) =
        match (get("name"), get("host"), get("username"), get("password")) {
            (Some(n), Some(h), Some(u), Some(p)) => (n, h, u, p),
            _ => {
                throw(env, "profileCreate: name/host/username/password required");
                return null_jstring();
            }
        };
    let port = parsed.get("port").and_then(|v| v.as_u64()).unwrap_or(22);
    if port == 0 || port > 65535 {
        throw(env, "profileCreate: port out of range");
        return null_jstring();
    }
    let port = port as u16;

    let result = (|| -> app_errors::AppResult<String> {
        let secret_id = rt.vault().store("password", &name, password.as_bytes())?;
        use connection_manager::profile::{
            AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TransportConfig,
        };
        let profile = ConnectionProfile::new(
            new_profile_id(),
            name,
            HostSpec::parse(&host)?,
            port,
            ProtocolType::Ssh,
            username,
            AuthConfig::Password { secret_id },
            TransportConfig::Tcp,
            SecurityConfig::default(),
            Default::default(),
        )?;
        let id = profile.id.clone();
        rt.profiles().save(&profile)?;
        Ok(id)
    })();
    match result {
        Ok(id) => jstring_from(env, &id),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

fn new_profile_id() -> String {
    // UUID-ish id from the OS RNG (same source as session ids).
    let mut b = [0u8; 16];
    let _ = connection_manager::random_bytes(&mut b);
    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|x| format!("{x:02x}")).collect() };
    format!(
        "{}-{}-{}-{}-{}",
        hex(&b[0..4]),
        hex(&b[4..6]),
        hex(&b[6..8]),
        hex(&b[8..10]),
        hex(&b[10..16])
    )
}

/// `terminalConnect(profileId): String` — real connect + PTY open.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_terminalConnect<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
) -> JString<'local> {
    let pid = match env.get_string(&profile_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "terminalConnect: bad profile id");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let svc = match terminal_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.connect(&pid, rt.manager(), &rt) {
        Ok(sid) => jstring_from(env, &sid),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `terminalInput(sessionId, data): void` — UTF-8 keystrokes/paste.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_terminalInput(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
    data: JString,
) {
    let (sid, bytes) = match (env.get_string(&session_id), env.get_string(&data)) {
        (Ok(a), Ok(b)) => (
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned().into_bytes(),
        ),
        _ => {
            throw(env, "terminalInput: bad arguments");
            return;
        }
    };
    let svc = match terminal_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.input(&sid, bytes) {
        throw(env, &e.to_string());
    }
}

/// `terminalResize(sessionId, cols, rows): void`
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_terminalResize(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
    cols: jint,
    rows: jint,
) {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "terminalResize: bad session id");
            return;
        }
    };
    if cols < 2 || rows < 2 || cols > 500 || rows > 300 {
        throw(env, "terminalResize: size out of range");
        return;
    }
    let svc = match terminal_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.resize(&sid, cols as u32, rows as u32) {
        throw(env, &e.to_string());
    }
}

/// `terminalScreen(sessionId): String` — JSON `ScreenSnapshot`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_terminalScreen<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    session_id: JString,
) -> JString<'local> {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "terminalScreen: bad session id");
            return null_jstring();
        }
    };
    let svc = match terminal_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.snapshot(&sid) {
        Ok(snap) => match serde_json::to_string(&snap) {
            Ok(s) => jstring_from(env, &s),
            Err(e) => {
                throw(env, &format!("terminalScreen: encode: {e}"));
                null_jstring()
            }
        },
        Err(e) => {
            throw(env, &e.to_string());
            null_jstring()
        }
    }
}

/// `terminalClose(sessionId): void`
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_terminalClose(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
) {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "terminalClose: bad session id");
            return;
        }
    };
    let svc = match terminal_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    let r = svc.close(&sid);
    svc.remove(&sid);
    if let Err(e) = r {
        // Not found after a remote close is normal teardown — not fatal here.
        if !sid.is_empty() && e.code != app_errors::ErrorCode::NotFound {
            throw(env, &e.to_string());
        }
    }
}

/// `terminalSessions(): String` — JSON array of live session ids.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_terminalSessions<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    let svc = match terminal_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let ids = svc.list();
    jstring_from(
        env,
        &serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
    )
}

/// `knownHosts(): String` — JSON array of trust rows (no key blobs).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_knownHosts<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match crate::trust::KnownHostsService::new(rt.db().clone()).list() {
        Ok(rows) => {
            let s = serde_json::to_string(&rows).unwrap_or_else(|_| "[]".into());
            jstring_from(env, &s)
        }
        Err(e) => {
            throw(env, &e.to_string());
            null_jstring()
        }
    }
}

/// `knownHostConfirm(host, port): void` — explicit TOFU accept.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_knownHostConfirm(
    env: &mut JNIEnv,
    _class: JClass,
    host: JString,
    port: jint,
) {
    let h = match env.get_string(&host) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "knownHostConfirm: bad host");
            return;
        }
    };
    if port < 1 || port > 65535 {
        throw(env, "knownHostConfirm: port out of range");
        return;
    }
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = crate::trust::KnownHostsService::new(rt.db().clone()).confirm(&h, port as u16) {
        throw(env, &e.to_string());
    }
}

/// `knownHostForget(host, port): void` — user-initiated trust removal.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_knownHostForget(
    env: &mut JNIEnv,
    _class: JClass,
    host: JString,
    port: jint,
) {
    let h = match env.get_string(&host) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "knownHostForget: bad host");
            return;
        }
    };
    if port < 1 || port > 65535 {
        throw(env, "knownHostForget: port out of range");
        return;
    }
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = crate::trust::KnownHostsService::new(rt.db().clone()).forget(&h, port as u16) {
        throw(env, &e.to_string());
    }
}

// ---------------------------------------------------------------------------
// P4-05 additions: VNC bridge — vncConnect/vncFrame/vncPointer/vncKey/
// vncCut/vncClose on the dedicated vnc.rs runtime (D-019 pattern).
// ---------------------------------------------------------------------------

fn vnc_service() -> app_errors::AppResult<Arc<crate::vnc::VncService>> {
    crate::vnc::shared_service()
}

/// `vncConnect(profileId): String` — real connect (TCP dial + VNC handshake),
/// returns the session id.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vncConnect<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
) -> JString<'local> {
    let pid = match env.get_string(&profile_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "vncConnect: bad profile id");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let svc = match vnc_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.connect(&rt, &pid) {
        Ok(sid) => jstring_from(env, &sid),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `vncFrame(sessionId): byte[]` — full framebuffer snapshot (RGBA, 4 bytes
/// per pixel, row-major); dimensions via `vncSize`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vncFrame<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    session_id: JString,
) -> jni::objects::JByteArray<'local> {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "vncFrame: bad session id");
            return unsafe { JByteArray::from_raw(std::ptr::null_mut() as jni::sys::jbyteArray) };
        }
    };

    let svc = match vnc_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return unsafe { JByteArray::from_raw(std::ptr::null_mut() as jni::sys::jbyteArray) };
        }
    };
    match svc.frame(&sid) {
        Ok((fb, _w, _h)) => match env.new_byte_array(fb.len() as i32) {
            Ok(arr) => {
                let bytes: Vec<jbyte> = fb.iter().map(|&b| b as i8).collect();
                if env.set_byte_array_region(&arr, 0, &bytes).is_err() {
                    throw(env, "vncFrame: copy failed");
                    return unsafe {
                        JByteArray::from_raw(std::ptr::null_mut() as jni::sys::jbyteArray)
                    };
                }
                arr
            }
            Err(_) => {
                throw(env, "vncFrame: alloc failed");
                unsafe { JByteArray::from_raw(std::ptr::null_mut() as jni::sys::jbyteArray) }
            }
        },
        Err(e) => {
            throw_error(env, e.code, &e.message);
            unsafe { JByteArray::from_raw(std::ptr::null_mut() as jni::sys::jbyteArray) }
        }
    }
}

/// `vncSize(sessionId): String` — JSON `{"w":..,"h":..}` current dimensions.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vncSize<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    session_id: JString,
) -> JString<'local> {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "vncSize: bad session id");
            return null_jstring();
        }
    };
    let svc = match vnc_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.frame(&sid) {
        Ok((_, w, h)) => jstring_from(env, &format!("{{\"w\":{w},\"h\":{h}}}")),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `vncPointer(sessionId, buttonMask, x, y): void` — absolute pointer event.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vncPointer(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
    button_mask: jint,
    x: jint,
    y: jint,
) {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "vncPointer: bad session id");
            return;
        }
    };
    let svc = match vnc_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.pointer(&sid, button_mask as u8, x as u16, y as u16) {
        throw_error(env, e.code, &e.message);
    }
}

/// `vncKey(sessionId, down, keysym): void` — key event (X keysym).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vncKey(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
    down: jboolean,
    keysym: jint,
) {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "vncKey: bad session id");
            return;
        }
    };
    let svc = match vnc_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.key(&sid, down != 0, keysym as u32) {
        throw_error(env, e.code, &e.message);
    }
}

/// `vncCut(sessionId, text): void` — send clipboard text to the server.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vncCut(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
    text: JString,
) {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "vncCut: bad session id");
            return;
        }
    };
    let text = match env.get_string(&text) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "vncCut: bad text");
            return;
        }
    };
    let svc = match vnc_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.cut_text(&sid, &text) {
        throw_error(env, e.code, &e.message);
    }
}

/// `vncClose(sessionId): void` — real teardown (EOF, bus Ended, lifecycle).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vncClose(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
) {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "vncClose: bad session id");
            return;
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    let svc = match vnc_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.close(&rt, &sid) {
        throw_error(env, e.code, &e.message);
    }
}

/// `vncSessions(): String` — JSON array of live session ids.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vncSessions<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    let svc = match vnc_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let ids = svc.list_blocking();
    jstring_from(
        env,
        &serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
    )
}

// ---------------------------------------------------------------------------
// P5-03 additions: RDP bridge — rdpConnect/rdpFrame/rdpSize/rdpPointer/
// rdpKey/rdpCut/rdpClose/rdpSessions on the dedicated rdp.rs runtime
// (D-019 pattern, D-029 parity with the VNC static).
// ---------------------------------------------------------------------------

fn rdp_service() -> app_errors::AppResult<Arc<crate::rdp::RdpService>> {
    crate::rdp::shared_rdp_service()
}

/// `rdpConnect(profileId): String` — real connect (TCP dial + X.224 nego +
/// TLS TOFU + IronRDP handshake), returns the session id.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_rdpConnect<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
) -> JString<'local> {
    let pid = match env.get_string(&profile_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "rdpConnect: bad profile id");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let svc = match rdp_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.connect(&rt, &pid) {
        Ok(sid) => jstring_from(env, &sid),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `rdpFrame(sessionId): byte[]` — composited desktop snapshot (RGBA,
/// 4 bytes per pixel, row-major); dimensions via `rdpSize`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_rdpFrame<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    session_id: JString,
) -> jni::objects::JByteArray<'local> {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "rdpFrame: bad session id");
            return unsafe { JByteArray::from_raw(std::ptr::null_mut() as jni::sys::jbyteArray) };
        }
    };

    let svc = match rdp_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return unsafe { JByteArray::from_raw(std::ptr::null_mut() as jni::sys::jbyteArray) };
        }
    };
    match svc.frame(&sid) {
        Ok((fb, _w, _h)) => match env.new_byte_array(fb.len() as i32) {
            Ok(arr) => {
                let bytes: Vec<jbyte> = fb.iter().map(|&b| b as i8).collect();
                if env.set_byte_array_region(&arr, 0, &bytes).is_err() {
                    throw(env, "rdpFrame: copy failed");
                    return unsafe {
                        JByteArray::from_raw(std::ptr::null_mut() as jni::sys::jbyteArray)
                    };
                }
                arr
            }
            Err(_) => {
                throw(env, "rdpFrame: alloc failed");
                unsafe { JByteArray::from_raw(std::ptr::null_mut() as jni::sys::jbyteArray) }
            }
        },
        Err(e) => {
            throw_error(env, e.code, &e.message);
            unsafe { JByteArray::from_raw(std::ptr::null_mut() as jni::sys::jbyteArray) }
        }
    }
}

/// `rdpSize(sessionId): String` — JSON `{"w":..,"h":..}` current dimensions.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_rdpSize<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    session_id: JString,
) -> JString<'local> {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "rdpSize: bad session id");
            return null_jstring();
        }
    };
    let svc = match rdp_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.size(&sid) {
        Ok((w, h)) => jstring_from(env, &format!("{{\"w\":{w},\"h\":{h}}}")),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `rdpPointer(sessionId, buttonMask, x, y): void` — absolute pointer event
/// (mask bit 0x01 left / 0x02 right / 0x04 middle).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_rdpPointer(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
    button_mask: jint,
    x: jint,
    y: jint,
) {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "rdpPointer: bad session id");
            return;
        }
    };
    let svc = match rdp_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.pointer(&sid, button_mask as u8, x as u16, y as u16) {
        throw_error(env, e.code, &e.message);
    }
}

/// `rdpKey(sessionId, keycode, down): void` — Android keycode → XT scancode
/// via `rdp_engine::input::operations_for_key`; unmapped keycodes are an
/// honest no-op.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_rdpKey(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
    keycode: jint,
    down: jboolean,
) {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "rdpKey: bad session id");
            return;
        }
    };
    let svc = match rdp_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.key(&sid, keycode, down != 0) {
        throw_error(env, e.code, &e.message);
    }
}

/// `rdpCut(sessionId, text): void` — Unicode text input (IME path): one
/// press+release pair per char.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_rdpCut(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
    text: JString,
) {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "rdpCut: bad session id");
            return;
        }
    };
    let text = match env.get_string(&text) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "rdpCut: bad text");
            return;
        }
    };
    let svc = match rdp_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.unicode_text(&sid, &text) {
        throw_error(env, e.code, &e.message);
    }
}

/// `rdpClipSet(sessionId, text): void` — local clipboard → remote session
/// (announces CF_UNICODETEXT; the pump answers the server's data request
/// with the snapshotted text).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_rdpClipSet(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
    text: JString,
) {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "rdpClipSet: bad session id");
            return;
        }
    };
    let text = match env.get_string(&text) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "rdpClipSet: bad text");
            return;
        }
    };
    let svc = match rdp_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.clip_set(&sid, &text) {
        throw_error(env, e.code, &e.message);
    }
}

/// `rdpClipGet(sessionId, timeoutMs): String?` — remote session clipboard →
/// local (requests CF_UNICODETEXT from the server; waits for the
/// FormatDataResponse). `null` on timeout; throws on session/protocol
/// errors.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_rdpClipGet<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    session_id: JString,
    timeout_ms: jint,
) -> JString<'local> {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "rdpClipGet: bad session id");
            return null_jstring();
        }
    };
    let svc = match rdp_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.clip_get(&sid, timeout_ms.max(0) as u64) {
        Ok(Some(text)) => jstring_from(env, &text),
        Ok(None) => null_jstring(),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `rdpClose(sessionId): void` — real teardown (pump abort, bus Ended,
/// lifecycle disconnect).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_rdpClose(
    env: &mut JNIEnv,
    _class: JClass,
    session_id: JString,
) {
    let sid = match env.get_string(&session_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "rdpClose: bad session id");
            return;
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    let svc = match rdp_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.close(&rt, &sid) {
        throw_error(env, e.code, &e.message);
    }
}

/// `rdpSessions(): String` — JSON array of live session ids.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_rdpSessions<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    let svc = match rdp_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let ids = svc.list_blocking();
    jstring_from(
        env,
        &serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
    )
}

// P6-02 additions: tunnel rule CRUD + one-shot open/close via the ssh
// engine's parked sessions. JNI callbacks are synchronous, so async engine
// calls run on a dedicated runtime (same D-019 pattern as SFTP).

static TUNNEL_RT: Mutex<Option<tokio::runtime::Runtime>> = Mutex::new(None);

fn tunnel_rt() -> &'static tokio::runtime::Runtime {
    {
        let guard = TUNNEL_RT.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(rt) = guard.as_ref() {
            // Static leak: the runtime must outlive all JNI calls.
            return unsafe {
                std::mem::transmute::<&tokio::runtime::Runtime, &'static tokio::runtime::Runtime>(
                    rt,
                )
            };
        }
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("tunnel runtime");
    let mut guard = TUNNEL_RT.lock().unwrap_or_else(|p| p.into_inner());
    if guard.is_none() {
        *guard = Some(rt);
    }
    let guard = guard.as_ref().expect("just set");
    unsafe {
        std::mem::transmute::<&tokio::runtime::Runtime, &'static tokio::runtime::Runtime>(guard)
    }
}

fn rule_json(r: &app_db::repo::tunnel_rules::TunnelRule) -> serde_json::Value {
    let kind = match r.kind {
        app_db::repo::tunnel_rules::RuleKind::Local => "local",
        app_db::repo::tunnel_rules::RuleKind::Remote => "remote",
        app_db::repo::tunnel_rules::RuleKind::Dynamic => "dynamic",
    };
    serde_json::json!({
        "id": r.id,
        "profileId": r.profile_id,
        "kind": kind,
        "bindAddress": r.bind_address,
        "bindPort": r.bind_port,
        "targetHost": r.target_host,
        "targetPort": r.target_port,
        "enabled": r.enabled,
    })
}

fn live_json(l: &tunnel_manager::LiveTunnel) -> serde_json::Value {
    serde_json::json!({
        "ruleId": l.rule_id,
        "boundPort": l.bound_port,
    })
}

/// `tunnelRules(profileId): String` — JSON array of rules for a profile.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_tunnelRules<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
) -> JString<'local> {
    let pid = match env.get_string(&profile_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "tunnelRules: bad profile id");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    use app_db::repo::WithDb;
    let repo = app_db::repo::tunnel_rules::TunnelRulesRepo::new(rt.db().clone());
    match repo.list_for_profile(&pid) {
        Ok(rules) => {
            let items: Vec<serde_json::Value> = rules.iter().map(rule_json).collect();
            jstring_from(
                env,
                &serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()),
            )
        }
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `tunnelRuleSave(bodyJson): String` — insert or update one rule; returns
/// the row id. Body: `{"id"?,"profileId","kind","bindAddress","bindPort",
/// "targetHost","targetPort","enabled"}`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_tunnelRuleSave<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    body: JString,
) -> JString<'local> {
    let raw = match env.get_string(&body) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "tunnelRuleSave: bad body");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let parsed: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            throw(env, &format!("tunnelRuleSave: bad JSON: {e}"));
            return null_jstring();
        }
    };
    let get_s = |k: &str| parsed.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let (profile_id, kind) = match (get_s("profileId"), get_s("kind")) {
        (Some(p), Some(k)) => (p, k),
        _ => {
            throw(env, "tunnelRuleSave: profileId/kind required");
            return null_jstring();
        }
    };
    let rule_kind = match kind.as_str() {
        "local" => app_db::repo::tunnel_rules::RuleKind::Local,
        "remote" => app_db::repo::tunnel_rules::RuleKind::Remote,
        "dynamic" => app_db::repo::tunnel_rules::RuleKind::Dynamic,
        _ => {
            throw(env, "tunnelRuleSave: kind must be local/remote/dynamic");
            return null_jstring();
        }
    };
    let bind_port = parsed.get("bindPort").and_then(|v| v.as_u64()).unwrap_or(0);
    let target_port = parsed
        .get("targetPort")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if bind_port > 65535 || target_port > 65535 {
        throw(env, "tunnelRuleSave: port out of range");
        return null_jstring();
    }
    let mut rule = app_db::repo::tunnel_rules::TunnelRule {
        id: parsed.get("id").and_then(|v| v.as_i64()),
        profile_id,
        kind: rule_kind,
        bind_address: get_s("bindAddress").unwrap_or_else(|| "127.0.0.1".into()),
        bind_port: bind_port as u16,
        target_host: get_s("targetHost").unwrap_or_default(),
        target_port: target_port as u16,
        enabled: parsed
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
    };
    use app_db::repo::WithDb;
    let repo = app_db::repo::tunnel_rules::TunnelRulesRepo::new(rt.db().clone());
    match repo.save(&mut rule) {
        Ok(id) => jstring_from(env, &id.to_string()),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `tunnelRuleDelete(id): void`
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_tunnelRuleDelete(
    env: &mut JNIEnv,
    _class: JClass,
    rule_id: jlong,
) {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    use app_db::repo::WithDb;
    let repo = app_db::repo::tunnel_rules::TunnelRulesRepo::new(rt.db().clone());
    if let Err(e) = repo.delete(rule_id) {
        throw_error(env, e.code, &e.message);
    }
}

/// `tunnelOpen(profileId): String` — opens every enabled rule of the
/// profile. Local/dynamic rules reuse the engine's parked SSH session
/// (first rule takes the handle); remote rules dial fresh (D-033).
/// Returns JSON array of live tunnels `{"ruleId","boundPort"}`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_tunnelOpen<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
) -> JString<'local> {
    let pid = match env.get_string(&profile_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "tunnelOpen: bad profile id");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let open = || -> app_errors::AppResult<Vec<serde_json::Value>> {
        let rules = {
            use app_db::repo::WithDb;
            let repo = app_db::repo::tunnel_rules::TunnelRulesRepo::new(rt.db().clone());
            repo.list_for_profile(&pid)?
        };
        let mut live: Vec<serde_json::Value> = Vec::new();
        // Local/dynamic rules reuse the engine's parked SSH session (the
        // first enabled rule takes the handle); remote rules dial fresh
        // per D-033. Both manager calls already iterate every enabled rule.
        let has_local = rules
            .iter()
            .any(|r| r.enabled && r.kind != app_db::repo::tunnel_rules::RuleKind::Remote);
        if has_local {
            let Some(h) = tunnel_rt().block_on(rt.ssh_engine().take_session_for_profile(&pid))
            else {
                return Ok(live);
            };
            for opened in tunnel_rt().block_on(rt.tunnels().open_for_handle(&pid, h))? {
                live.push(live_json(&opened));
            }
        }
        if rules
            .iter()
            .any(|r| r.enabled && r.kind == app_db::repo::tunnel_rules::RuleKind::Remote)
        {
            for opened in
                tunnel_rt().block_on(rt.tunnels().open_remote_for_profile(&pid, rt.vault_arc()))?
            {
                live.push(live_json(&opened));
            }
        }
        Ok(live)
    };
    match open() {
        Ok(items) => jstring_from(
            env,
            &serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()),
        ),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `tunnelCloseAll(): void` — stops every live forward this runtime opened.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_tunnelCloseAll(
    env: &mut JNIEnv,
    _class: JClass,
) {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    tunnel_rt().block_on(rt.tunnels().close_all());
}

// P6-03 additions (M17): net diagnostics. Stateless probes — a shared
// diagnostics runtime (D-019 pattern) runs the async functions; ICMP ping/
// traceroute are blocking syscalls off-thread via spawn_blocking.

fn net_rt() -> &'static tokio::runtime::Runtime {
    static NET_RT: Mutex<Option<tokio::runtime::Runtime>> = Mutex::new(None);
    {
        let guard = NET_RT.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(rt) = guard.as_ref() {
            return unsafe {
                std::mem::transmute::<&tokio::runtime::Runtime, &'static tokio::runtime::Runtime>(
                    rt,
                )
            };
        }
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("net diagnostics runtime");
    let mut guard = NET_RT.lock().unwrap_or_else(|p| p.into_inner());
    if guard.is_none() {
        *guard = Some(rt);
    }
    let guard = guard.as_ref().expect("just set");
    unsafe {
        std::mem::transmute::<&tokio::runtime::Runtime, &'static tokio::runtime::Runtime>(guard)
    }
}

use crate::runtime::net_diag;

/// Runs a blocking probe on the diagnostics runtime's blocking pool.
fn tunnel_spawn_blocking<F, T>(f: F) -> app_errors::AppResult<T>
where
    F: FnOnce() -> app_errors::AppResult<T> + Send + 'static,
    T: Send + 'static,
{
    net_rt().block_on(async move {
        tokio::task::spawn_blocking(f).await.map_err(|e| {
            app_errors::AppError::new(
                app_errors::ErrorCode::Internal,
                format!("net probe join: {e}"),
            )
        })?
    })
}

/// `netPing(host, count, timeoutMs): String` — real ICMP echo (DGRAM socket).
/// Honest `PermissionDenied` when the OS refuses unprivileged ICMP.
/// `[{"from":"…","rttMs":1.2,"seq":1,"size":56}]`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_netPing<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    host: JString,
    count: jint,
    timeout_ms: jlong,
) -> JString<'local> {
    let host = match env.get_string(&host) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "netPing: bad host");
            return null_jstring();
        }
    };
    let run = move || {
        let addr: std::net::Ipv4Addr = host.parse().map_err(|_| {
            app_errors::AppError::new(
                app_errors::ErrorCode::InvalidInput,
                format!("netPing: `{host}` is not an IPv4 address"),
            )
        })?;
        net_diag::icmp::ping(
            addr,
            count.clamp(1, 64) as u32,
            std::time::Duration::from_millis(timeout_ms.clamp(100, 10_000) as u64),
            std::time::Duration::from_millis(200),
        )
    };
    match tunnel_spawn_blocking(run) {
        Ok(replies) => {
            let items: Vec<serde_json::Value> = replies
                .iter()
                .map(|r| {
                    serde_json::json!({
                        "from": r.from.to_string(),
                        "rttMs": r.rtt.as_secs_f64() * 1000.0,
                        "seq": r.seq,
                        "size": r.size,
                    })
                })
                .collect();
            jstring_from(
                env,
                &serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()),
            )
        }
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `netTrace(host, maxHops, timeoutMs): String` — ICMP traceroute.
/// `[{"ttl":1,"from":"…|null","reached":bool,"note":"…|null"}]`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_netTrace<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    host: JString,
    max_hops: jint,
    timeout_ms: jlong,
) -> JString<'local> {
    let host = match env.get_string(&host) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "netTrace: bad host");
            return null_jstring();
        }
    };
    let run = move || {
        let addr: std::net::Ipv4Addr = host.parse().map_err(|_| {
            app_errors::AppError::new(
                app_errors::ErrorCode::InvalidInput,
                format!("netTrace: `{host}` is not an IPv4 address"),
            )
        })?;
        net_diag::icmp::traceroute(
            addr,
            max_hops.clamp(1, 30) as u8,
            std::time::Duration::from_millis(timeout_ms.clamp(100, 10_000) as u64),
        )
    };
    match tunnel_spawn_blocking(run) {
        Ok(hops) => {
            let items: Vec<serde_json::Value> = hops
                .iter()
                .map(|h| {
                    serde_json::json!({
                        "ttl": h.ttl,
                        "from": h.from.map(|a| a.to_string()),
                        "reached": h.reached,
                        "note": h.note,
                    })
                })
                .collect();
            jstring_from(
                env,
                &serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()),
            )
        }
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `netMdns(serviceType, collectMs): String` — DNS-SD browse (PTR/SRV/TXT/A).
/// `[{"instance":…,"serviceType":…,"host":…,"port":…,"txt":[…],"responder":…}]`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_netMdns<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    service_type: JString,
    collect_ms: jlong,
) -> JString<'local> {
    let st = match env.get_string(&service_type) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "netMdns: bad service type");
            return null_jstring();
        }
    };
    let run = async move {
        net_diag::mdns::browse(
            &st,
            std::time::Duration::from_millis(collect_ms.clamp(200, 10_000) as u64),
        )
        .await
    };
    match net_rt().block_on(run) {
        Ok(services) => {
            let items: Vec<serde_json::Value> = services
                .iter()
                .map(|s| {
                    serde_json::json!({
                        "instance": s.instance,
                        "serviceType": s.service_type,
                        "host": s.host,
                        "port": s.port,
                        "txt": s.txt,
                        "responder": s.responder.to_string(),
                    })
                })
                .collect();
            jstring_from(
                env,
                &serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()),
            )
        }
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `netScan(host, fromPort, toPort, timeoutMs): String` — bounded TCP scan.
/// All ports in range (open AND closed) in ascending order.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_netScan<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    host: JString,
    from_port: jint,
    to_port: jint,
    timeout_ms: jlong,
) -> JString<'local> {
    let host = match env.get_string(&host) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "netScan: bad host");
            return null_jstring();
        }
    };
    let run = async move {
        net_diag::scan::scan_range(
            &host,
            from_port.clamp(1, 65535) as u16,
            to_port.clamp(1, 65535) as u16,
            64,
            std::time::Duration::from_millis(timeout_ms.clamp(50, 10_000) as u64),
        )
        .await
    };
    match net_rt().block_on(run) {
        Ok(ports) => {
            let items: Vec<serde_json::Value> = ports
                .iter()
                .map(|p| {
                    serde_json::json!({
                        "port": p.port,
                        "open": p.open,
                        "service": p.service,
                    })
                })
                .collect();
            jstring_from(
                env,
                &serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()),
            )
        }
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `netDns(name): String` — system resolver lookup.
/// `{"name":…,"addrs":["…"]}`; NXDOMAIN → typed NotFound error.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_netDns<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    name: JString,
) -> JString<'local> {
    let name = match env.get_string(&name) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "netDns: bad name");
            return null_jstring();
        }
    };
    let run = async move { net_diag::dns::resolve(&name).await };
    match net_rt().block_on(run) {
        Ok(r) => {
            let addrs: Vec<String> = r.addrs.iter().map(|a| a.to_string()).collect();
            jstring_from(
                env,
                &serde_json::to_string(&serde_json::json!({
                    "name": r.name,
                    "addrs": addrs,
                }))
                .unwrap_or_else(|_| "{}".into()),
            )
        }
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `netTls(host, port, strict, timeoutMs): String` — TLS handshake + facts.
/// Strict requires the app CA bundle path (2nd JSON arg `{"rootsPem":…}`).
/// `{"verified":bool,"subjectCn":…,"issuerCn":…,"notBefore":…,"notAfter":…,
///   "spkiSha256":"SHA256:…","chainLen":1}`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_netTls<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    host: JString,
    port: jint,
    opts_json: JString,
) -> JString<'local> {
    let host = match env.get_string(&host) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "netTls: bad host");
            return null_jstring();
        }
    };
    let opts_raw = match env.get_string(&opts_json) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => "{}".to_string(),
    };
    let opts: serde_json::Value = serde_json::from_str(&opts_raw).unwrap_or(serde_json::json!({}));
    let strict = opts
        .get("strict")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let roots_pem = opts
        .get("rootsPem")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let timeout_ms = opts
        .get("timeoutMs")
        .and_then(|v| v.as_i64())
        .unwrap_or(5000);
    let server_name = host.clone();
    let run = async move {
        let verification = if strict {
            net_diag::tls::Verification::Strict
        } else {
            net_diag::tls::Verification::TrustFirst
        };
        net_diag::tls::inspect(
            &server_name,
            port.clamp(1, 65535) as u16,
            verification,
            &roots_pem,
            std::time::Duration::from_millis(timeout_ms.clamp(100, 15_000) as u64),
        )
        .await
    };
    match net_rt().block_on(run) {
        Ok(info) => jstring_from(
            env,
            &serde_json::to_string(&serde_json::json!({
                "verified": info.verified,
                "subjectCn": info.subject_cn,
                "issuerCn": info.issuer_cn,
                "notBefore": info.not_before,
                "notAfter": info.not_after,
                "spkiSha256": info.spki_sha256,
                "chainLen": info.chain_len,
            }))
            .unwrap_or_else(|_| "{}".into()),
        ),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

// ---------------------------------------------------------------------------
// P7-01 additions: monitoring (composite poll over the parked SSH session).
// Provenance-honest JSON: every metric carries its class tag; Unavailable
// is rendered as such — the bridge never fabricates numbers.
// ---------------------------------------------------------------------------

static MONITOR: Mutex<Option<Arc<crate::monitor::MonitorService>>> = Mutex::new(None);

fn monitor_service() -> app_errors::AppResult<Arc<crate::monitor::MonitorService>> {
    {
        let guard = MONITOR.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(svc) = guard.as_ref() {
            return Ok(svc.clone());
        }
    }
    let rt = take_runtime()?;
    let svc = Arc::new(
        crate::monitor::MonitorService::new(rt.db().clone(), rt.vault_arc())
            .with_bus(rt.bus().clone()),
    );
    let mut guard = MONITOR.lock().unwrap_or_else(|p| p.into_inner());
    if guard.is_none() {
        *guard = Some(svc.clone());
    }
    Ok(guard.clone().expect("just set"))
}

/// Serializes one snapshot to provenance-honest JSON.
fn snapshot_json(s: &monitor_engine::Snapshot) -> serde_json::Value {
    let cls = |c: &Option<(f64, monitor_engine::Provenance)>| {
        c.as_ref()
            .map(|(v, p)| serde_json::json!({"v": v, "prov": p.tag()}))
    };
    serde_json::json!({
        "cpuPct": cls(&s.cpu_pct),
        "load1": cls(&s.load1),
        "memUsedPct": cls(&s.mem_used_pct),
        "netRxBps": cls(&s.net_rx_bps),
        "disks": s.disk_rows.iter().map(|d| serde_json::json!({
            "fs": d.fs, "totalKib": d.total_kib, "usedKib": d.used_kib,
            "freeKib": d.free_kib, "capacityPct": d.capacity_pct,
            "mount": d.mount, "prov": d.provenance.tag(),
        })).collect::<Vec<_>>(),
        "collectedAtMs": s.collected_at.elapsed().as_millis() as u64,
        "ageMs": s.collected_at.elapsed().as_millis() as u64,
    })
}

/// `monitorPoll(profileId): String` — one provenance-classified snapshot.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_monitorPoll<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
) -> JString<'local> {
    let pid = match env.get_string(&profile_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "monitorPoll: bad profile id");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let svc = match monitor_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.poll(&pid, &session_timeouts_for(&rt, &pid)) {
        Ok(snap) => {
            // P7-05: publish alert transitions after every successful poll.
            // Evaluation is self-contained; events reach Kotlin via eventPump.
            svc.evaluate_alerts(&pid, &snap, &alert_thresholds_for(&pid));
            jstring_from(
                env,
                &serde_json::to_string(&snapshot_json(&snap)).unwrap_or_else(|_| "{}".into()),
            )
        }
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `monitorProcesses(profileId): String` — fresh `procs`-only exec, JSON
/// array of process rows (deliberately NOT the suppression cache: a kill
/// must be followed by a list that reflects post-kill state).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_monitorProcesses<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
) -> JString<'local> {
    let pid = match env.get_string(&profile_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "monitorProcesses: bad profile id");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let svc = match monitor_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.processes(&pid, &session_timeouts_for(&rt, &pid)) {
        Ok(rows) => jstring_from(
            env,
            &serde_json::to_string(
                &rows
                    .iter()
                    .map(|p| {
                        serde_json::json!({
                            "pid": p.pid, "ppid": p.ppid, "user": p.user,
                            "cpuPct": p.cpu_pct, "memPct": p.mem_pct, "comm": p.comm,
                            "prov": p.provenance.tag(),
                        })
                    })
                    .collect::<Vec<_>>(),
            )
            .unwrap_or_else(|_| "[]".into()),
        ),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `monitorKill(profileId, pid)` — `kill -TERM <pid>` over the parked
/// handle. Success is silent; failure throws with the typed error tag.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_monitorKill<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
    pid: i32,
) {
    let pid_s = match env.get_string(&profile_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "monitorKill: bad profile id");
            return;
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    let svc = match monitor_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.kill_process(&pid_s, pid as u32, &session_timeouts_for(&rt, &pid_s)) {
        throw_error(env, e.code, &e.message);
    }
}
// ---------------------------------------------------------------------------
// P7-03 additions: automation snippets (CRUD + bounded one-tap SSH run).
// Snippets must be persisted before `run()` (history carries an FK); the
// service rejects unsaved ids up front so the UI flow stays CRUD → tap-run.
// ---------------------------------------------------------------------------

static AUTOMATION: Mutex<Option<Arc<crate::automation::AutomationService>>> = Mutex::new(None);

fn automation_service() -> app_errors::AppResult<Arc<crate::automation::AutomationService>> {
    {
        let guard = AUTOMATION.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(svc) = guard.as_ref() {
            return Ok(svc.clone());
        }
    }
    let rt = take_runtime()?;
    let svc = Arc::new(
        crate::automation::AutomationService::new(rt.db().clone(), rt.vault_arc())
            .with_settings(rt.settings().clone()),
    );
    let mut guard = AUTOMATION.lock().unwrap_or_else(|p| p.into_inner());
    if guard.is_none() {
        *guard = Some(svc.clone());
    }
    Ok(guard.clone().expect("just set"))
}

/// P7-05 alert thresholds from settings (`monitoring.alert.{cpu,mem,disk}_pct`).
/// Per-profile effective value with Global fallback; defaults on any error —
/// evaluation must never fail a poll over settings plumbing.
fn alert_thresholds_for(profile_id: &str) -> crate::monitor::AlertThresholds {
    let defaults = crate::monitor::AlertThresholds::default();
    let get = |id: &str, fb: f64| -> f64 {
        take_runtime()
            .ok()
            .and_then(|rt| {
                rt.settings()
                    .get_effective(Some(profile_id), None, id)
                    .ok()
                    .and_then(|eff| eff.value.get("v").and_then(serde_json::Value::as_f64))
            })
            .unwrap_or(fb)
    };
    crate::monitor::AlertThresholds {
        cpu_pct: get("monitoring.alert.cpu_pct", defaults.cpu_pct),
        mem_pct: get("monitoring.alert.mem_pct", defaults.mem_pct),
        disk_pct: get("monitoring.alert.disk_pct", defaults.disk_pct),
    }
}

/// Session defaults over a profile's `TimeoutConfig`: settings `connections.*`
/// override only fields with a stored row (M28). Falls back to the profile
/// value (or `TimeoutConfig::default()` when the profile cannot be read).
fn session_timeouts_for(rt: &SharedRuntime, profile_id: &str) -> TimeoutConfig {
    let base = rt
        .profiles()
        .get(profile_id)
        .ok()
        .flatten()
        .map(|p| p.timeouts)
        .unwrap_or_default();
    settings_engine::session_defaults::effective_timeouts(
        rt.settings(),
        Some(profile_id),
        Some("ssh"),
        &base,
    )
    .map(|eff| eff.timeouts)
    .unwrap_or(base)
}

/// Configured per-run timeout (`automation.timeout_ms`, Global scope).
fn automation_timeout_ms(rt: &SharedRuntime) -> u64 {
    rt.settings()
        .get_effective(None, None, "automation.timeout_ms")
        .ok()
        .and_then(|eff| eff.value.get("v").and_then(serde_json::Value::as_u64))
        .unwrap_or(30_000)
}

fn snippet_json(s: &app_db::repo::automation::Snippet) -> serde_json::Value {
    serde_json::json!({
        "id": s.id, "name": s.name, "command": s.command,
        "variables": s.variables, "tags": s.tags, "dangerous": s.dangerous,
        "createdAtMs": s.created_at, "updatedAtMs": s.updated_at,
    })
}

fn run_json(r: &app_db::repo::automation::RunRow) -> serde_json::Value {
    serde_json::json!({
        "id": r.id, "snippetId": r.snippet_id, "profileId": r.profile_id,
        // Unix seconds (`now_unix` = as_secs); `AtS` names match the unit.
        "startedAtS": r.started_at, "finishedAtS": r.finished_at,
        "exitCode": r.exit_code, "output": r.output, "truncated": r.truncated,
        "outcome": r.outcome.tag(),
    })
}
/// `automationSnippets(): String` — all snippets, newest first by update.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_automationSnippets<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    let svc = match automation_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.repo().snippets() {
        Ok(mut rows) => {
            rows.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
            jstring_from(
                env,
                &serde_json::to_string(&rows.iter().map(snippet_json).collect::<Vec<_>>())
                    .unwrap_or_else(|_| "[]".into()),
            )
        }
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `automationSnippetSave(json): String` — upsert; returns the saved row.
/// Wire contract: `{id?, name, command, variables[], tags[], dangerous}`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_automationSnippetSave<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    value_json: JString,
) -> JString<'local> {
    let raw: String = match env.get_string(&value_json) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "automationSnippetSave: bad json");
            return null_jstring();
        }
    };
    let svc = match automation_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let parsed: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            throw(env, &format!("automationSnippetSave: bad json: {e}"));
            return null_jstring();
        }
    };
    let str_arr = |v: &serde_json::Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let get_str = |v: &serde_json::Value, k: &str| -> Option<String> {
        v.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let snip = app_db::repo::automation::Snippet {
        id: get_str(&parsed, "id"),
        name: get_str(&parsed, "name").unwrap_or_default(),
        command: get_str(&parsed, "command").unwrap_or_default(),
        variables: str_arr(parsed.get("variables").unwrap_or(&serde_json::Value::Null)),
        tags: str_arr(parsed.get("tags").unwrap_or(&serde_json::Value::Null)),
        dangerous: parsed
            .get("dangerous")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        created_at: 0,
        updated_at: 0,
    };
    match svc.repo().snippet_save(&snip) {
        Ok(id) => match svc.repo().snippet_get(&id) {
            Ok(Some(saved)) => jstring_from(
                env,
                &serde_json::to_string(&snippet_json(&saved)).unwrap_or_else(|_| "{}".into()),
            ),
            _ => {
                throw(env, "automationSnippetSave: save vanished");
                null_jstring()
            }
        },
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `automationSnippetDelete(id): void`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_automationSnippetDelete(
    env: &mut JNIEnv,
    _class: JClass,
    snippet_id: JString,
) {
    let id: String = match env.get_string(&snippet_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "automationSnippetDelete: bad id");
            return;
        }
    };
    let svc = match automation_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.repo().snippet_delete(&id) {
        throw_error(env, e.code, &e.message);
    }
}

/// `automationRun(profileId, snippetId, varsJson, confirmDangerous): String`
/// — runs a SAVED snippet over a fresh dial (bounded output, recorded run).
/// `varsJson` is a plain `{ "name": "value" }` object.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_automationRun<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
    snippet_id: JString,
    vars_json: JString,
    confirm_dangerous: jboolean,
) -> JString<'local> {
    let (pid, sid, raw_vars): (String, String, String) = match (
        env.get_string(&profile_id),
        env.get_string(&snippet_id),
        env.get_string(&vars_json),
    ) {
        (Ok(a), Ok(b), Ok(c)) => (
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
            c.to_string_lossy().into_owned(),
        ),
        _ => {
            throw(env, "automationRun: bad arguments");
            return null_jstring();
        }
    };
    let svc = match automation_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let vars: std::collections::HashMap<String, String> =
        serde_json::from_str(&raw_vars).unwrap_or_default();
    let timeout_ms = match take_runtime() {
        Ok(rt) => automation_timeout_ms(&rt),
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.repo().snippet_get(&sid) {
        Ok(Some(snip)) => {
            match svc.run_sync(&pid, &snip, &vars, timeout_ms, confirm_dangerous != 0) {
                Ok(r) => {
                    let payload = serde_json::json!({
                        "output": r.output,
                        "truncated": r.truncated,
                        "exitCode": r.exit_code,
                    });
                    jstring_from(
                        env,
                        &serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into()),
                    )
                }
                Err(e) => {
                    throw_error(env, e.code, &e.message);
                    null_jstring()
                }
            }
        }
        Ok(None) => {
            throw(
                env,
                "[invalid_input] snippet not saved yet (missing or unknown id)",
            );
            null_jstring()
        }
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `automationHistory(limit): String` — recent runs, newest first.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_automationHistory<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    limit: jint,
) -> JString<'local> {
    let svc = match automation_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let limit = limit.clamp(1, 200) as u32;
    match svc.repo().runs_recent(limit) {
        Ok(rows) => jstring_from(
            env,
            &serde_json::to_string(&rows.iter().map(run_json).collect::<Vec<_>>())
                .unwrap_or_else(|_| "[]".into()),
        ),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}
// ----- P7-04: scheduled tasks -----

fn task_json(t: &crate::automation::ScheduledTask) -> serde_json::Value {
    serde_json::json!({
        "id": t.id, "snippetId": t.snippet_id, "profileId": t.profile_id,
        "intervalS": t.interval_s, "enabled": t.enabled,
        "allowScheduledDangerous": t.allow_scheduled_dangerous,
        // Unix SECONDS (repo/scheduler arithmetic is seconds — D-044); the
        // `AtS` suffix matches `intervalS`. The old `*AtMs` names lied
        // about the unit.
        "lastRunAtS": t.last_run_at, "nextRunAtS": t.next_run_at,
    })
}

/// `automationTasks(): String` — every scheduled task, soonest first.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_automationTasks<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    let svc = match automation_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match svc.repo().tasks() {
        Ok(rows) => jstring_from(
            env,
            &serde_json::to_string(&rows.iter().map(task_json).collect::<Vec<_>>())
                .unwrap_or_else(|_| "[]".into()),
        ),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `automationTaskSave(json): String` — upsert; returns the saved row and
/// starts the interval scheduler (idempotent) so the task actually fires.
/// Wire contract: `{id?, snippetId, profileId, intervalS, enabled,
/// allowScheduledDangerous}` (`lastRunAtS`/`nextRunAtS` are engine-owned,
/// unix seconds).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_automationTaskSave<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    value_json: JString,
) -> JString<'local> {
    let raw: String = match env.get_string(&value_json) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "automationTaskSave: bad json");
            return null_jstring();
        }
    };
    let svc = match automation_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let parsed: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            throw(env, &format!("automationTaskSave: bad json: {e}"));
            return null_jstring();
        }
    };
    let get_str = |v: &serde_json::Value, k: &str| -> Option<String> {
        v.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let Some(snippet_id) = get_str(&parsed, "snippetId") else {
        throw(
            env,
            "[invalid_input] automationTaskSave: snippetId required",
        );
        return null_jstring();
    };
    let Some(profile_id) = get_str(&parsed, "profileId") else {
        throw(
            env,
            "[invalid_input] automationTaskSave: profileId required",
        );
        return null_jstring();
    };
    let interval_s = parsed
        .get("intervalS")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let mut task = app_db::repo::automation::ScheduledTask {
        id: get_str(&parsed, "id"),
        snippet_id,
        profile_id,
        interval_s,
        enabled: parsed
            .get("enabled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        allow_scheduled_dangerous: parsed
            .get("allowScheduledDangerous")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        // Engine-owned fields (unix seconds): repo persists these as given,
        // so pass the supplied values only when editing an existing row.
        last_run_at: parsed.get("lastRunAtS").and_then(serde_json::Value::as_i64),
        next_run_at: parsed
            .get("nextRunAtS")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0),
    };
    if task.next_run_at <= 0 {
        // New task (or invalid carryover): first boundary = now + interval.
        task.next_run_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
            + task.interval_s.clamp(1, 86_400);
    }
    match svc.repo().task_save(&task) {
        Ok(id) => {
            // First saved task also boots the ticker (idempotent). A spawn
            // failure must not fail the save: saving any task again retries.
            let _ = svc.start_scheduler();
            match svc.repo().task_get(&id) {
                Ok(Some(saved)) => jstring_from(
                    env,
                    &serde_json::to_string(&task_json(&saved)).unwrap_or_else(|_| "{}".into()),
                ),
                _ => {
                    throw(env, "automationTaskSave: save vanished");
                    null_jstring()
                }
            }
        }
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `automationTaskDelete(id): void` — also unschedules immediately.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_automationTaskDelete(
    env: &mut JNIEnv,
    _class: JClass,
    task_id: JString,
) {
    let id: String = match env.get_string(&task_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "automationTaskDelete: bad id");
            return;
        }
    };
    let svc = match automation_service() {
        Ok(s) => s,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    if let Err(e) = svc.repo().task_delete(&id) {
        throw_error(env, e.code, &e.message);
    }
}

// ----- P8-01 Settings Center -----

/// `settingsAll(): String` — every registered definition + current global
/// effective value. Wire contract (SettingsRow):
/// `{id, valueType, default:{t,v}, range:{min,max}|null,
///   enumVariants:[..]|null, scopes:["global"|..], description,
///   keywords:[..], applies, value:{t,v}|null, favorite, changedAtMs|null}`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_settingsAll<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    settings_rows(env, None)
}

/// `settingsSearch(query): String` — ranked setting ids (see `settingsAll`
/// row contract).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_settingsSearch<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    query: JString,
) -> JString<'local> {
    let q: String = match env.get_string(&query) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "settingsSearch: bad query");
            return null_jstring();
        }
    };
    settings_rows(env, Some(&q))
}

/// Shared row assembly for `settingsAll`/`settingsSearch`.
fn settings_rows<'local>(env: &mut JNIEnv<'local>, query: Option<&str>) -> JString<'local> {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let ui =
        <app_db::repo::settings_ui::SettingsUiRepo as app_db::repo::WithDb>::new(rt.db().clone());
    let favorites = ui.favorites().unwrap_or_default();
    let recent = ui.recent_with_ts(50).unwrap_or_default();
    let engine = rt.settings();
    let rows: Vec<serde_json::Value> = match query {
        None => engine
            .defs()
            .iter()
            .map(|d| settings_row(engine, &ui, d, &favorites, &recent))
            .collect(),
        Some(q) => match engine.search(q) {
            Ok(hits) => {
                let ids: std::collections::HashSet<&str> =
                    hits.iter().map(|h| h.id.as_str()).collect();
                engine
                    .defs()
                    .iter()
                    .filter(|d| ids.contains(d.id.as_str()))
                    .map(|d| settings_row(engine, &ui, d, &favorites, &recent))
                    .collect()
            }
            Err(e) => {
                throw_error(env, e.code, &e.message);
                return null_jstring();
            }
        },
    };
    jstring_from(
        env,
        &serde_json::to_string(&rows).unwrap_or_else(|_| "[]".into()),
    )
}

/// One settings row for the UI (see `settingsAll` contract).
fn settings_row(
    engine: &settings_engine::SettingsEngine,
    _ui: &app_db::repo::settings_ui::SettingsUiRepo,
    def: &settings_engine::SettingDef,
    favorites: &[String],
    recent: &[(String, i64)],
) -> serde_json::Value {
    let value = engine
        .get_effective(None, None, &def.id)
        .ok()
        .map(|eff| eff.value)
        .unwrap_or_else(|| def.default.clone());
    let changed_at = recent
        .iter()
        .find(|(id, _)| id == &def.id)
        .map(|(_, ts)| *ts);
    let range = def
        .range
        .map(|r| serde_json::json!({"min": r.min, "max": r.max}));
    serde_json::json!({
        "id": def.id,
        "valueType": def.value_type.tag(),
        "default": def.default,
        "range": range,
        "enumVariants": def.enum_variants,
        "scopes": def.allowed_scopes.iter().map(|s| s.tag()).collect::<Vec<_>>(),
        "description": def.description,
        "keywords": def.keywords,
        "applies": format!("{:?}", def.applies),
        "value": value,
        "favorite": favorites.iter().any(|f| f == &def.id),
        "changedAtMs": changed_at,
    })
}

/// `settingsFavoriteToggle(id): boolean` — new favorite state.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_settingsFavoriteToggle<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    setting_id: JString,
) -> jboolean {
    let id: String = match env.get_string(&setting_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "settingsFavoriteToggle: bad id");
            return 0;
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return 0;
        }
    };
    let ui =
        <app_db::repo::settings_ui::SettingsUiRepo as app_db::repo::WithDb>::new(rt.db().clone());
    match ui.favorite_toggle(&id) {
        Ok(on) => u8::from(on),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            0
        }
    }
}

/// `settingsFavorites(): String` — favorited ids, sorted.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_settingsFavorites<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let ui =
        <app_db::repo::settings_ui::SettingsUiRepo as app_db::repo::WithDb>::new(rt.db().clone());
    match ui.favorites() {
        Ok(ids) => jstring_from(
            env,
            &serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
        ),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `settingsRecent(limit): String` — recently changed ids, newest first.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_settingsRecent<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    limit: jint,
) -> JString<'local> {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let ui =
        <app_db::repo::settings_ui::SettingsUiRepo as app_db::repo::WithDb>::new(rt.db().clone());
    match ui.recent(limit.max(0) as u32) {
        Ok(ids) => jstring_from(
            env,
            &serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
        ),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `settingsResetCategory(prefix): int` — rows removed.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_settingsResetCategory<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    prefix: JString,
) -> jint {
    let p: String = match env.get_string(&prefix) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "settingsResetCategory: bad prefix");
            return -1;
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return -1;
        }
    };
    match rt.settings().reset_category(&p) {
        Ok(n) => n as jint,
        Err(e) => {
            throw_error(env, e.code, &e.message);
            -1
        }
    }
}

/// `settingsExport(): String` — portable JSON doc (SecretRef-free).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_settingsExport<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
) -> JString<'local> {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    match rt.settings().export() {
        Ok(doc) => jstring_from(
            env,
            &serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".into()),
        ),
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `settingsImport(json): int` — rows applied; validates all before applying.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_settingsImport<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    doc_json: JString,
) -> jint {
    let raw: String = match env.get_string(&doc_json) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "settingsImport: bad json");
            return -1;
        }
    };
    let doc: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            throw(env, &format!("settingsImport: bad json: {e}"));
            return -1;
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return -1;
        }
    };
    match rt.settings().import(&doc) {
        Ok(n) => n as jint,
        Err(e) => {
            throw_error(env, e.code, &e.message);
            -1
        }
    }
}

/// `diagnosticsLogs(filterJson, limit): String` — JSON array of rows,
/// newest-first. `filterJson` is `{"sinceMs":123,"code":"Timeout","profileId":"p"}`;
/// null/omitted fields are wildcards.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_diagnosticsLogs<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    filter_json: JString,
    limit: jint,
) -> JString<'local> {
    #[derive(serde::Deserialize, Default)]
    struct Filter {
        #[serde(default, rename = "sinceMs")]
        since_ms: Option<i64>,
        #[serde(default)]
        code: Option<String>,
        #[serde(default, rename = "profileId")]
        profile_id: Option<String>,
    }
    let filter: Filter = match env.get_string(&filter_json) {
        Ok(s) => match serde_json::from_str::<Filter>(&s.to_string_lossy()) {
            Ok(f) => f,
            Err(e) => {
                throw(env, &format!("diagnosticsLogs: bad filter json: {e}"));
                return null_jstring();
            }
        },
        Err(_) => {
            throw(env, "diagnosticsLogs: bad filter string");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let lf = app_db::repo::diagnostics::LogFilter {
        since_ms: filter.since_ms,
        code: filter.code,
        profile_id: filter.profile_id,
    };
    match rt.diagnostics().logs(&lf, limit.max(1) as u32) {
        Ok(rows) => match serde_json::to_string(&rows) {
            Ok(s) => jstring_from(env, &s),
            Err(e) => {
                throw(env, &format!("diagnosticsLogs: encode: {e}"));
                null_jstring()
            }
        },
        Err(e) => {
            throw_error(env, e.code, &e.message);
            null_jstring()
        }
    }
}

/// `diagnosticsClear(): int` — rows deleted.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_diagnosticsClear(
    env: &mut JNIEnv,
    _class: JClass,
) -> jint {
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return -1;
        }
    };
    match rt.diagnostics().clear() {
        Ok(n) => n as jint,
        Err(e) => {
            throw_error(env, e.code, &e.message);
            -1
        }
    }
}

/// `vaultLock(): void` — explicit lock from the UI (M29); the Rust
/// auto-lock timer (`security.lock.auto_lock_s`) locks on its own.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_vaultLock(
    _env: &mut JNIEnv,
    _class: JClass,
) {
    if let Ok(rt) = take_runtime() {
        rt.vault().lock();
    }
}

/// `noteVaultActivity(): void` — UI activity feed for the auto-lock timer
/// (M29): any secret-adjacent UI touch resets the idle deadline.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_noteVaultActivity(
    _env: &mut JNIEnv,
    _class: JClass,
) {
    if let Ok(rt) = take_runtime() {
        rt.note_vault_activity();
    }
}
