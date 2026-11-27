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

pub(crate) fn throw(env: &mut JNIEnv, msg: &str) {
    let _ = env.throw_new("dev/remotestudio/core/CoreException", msg);
}

pub(crate) fn jstring_from<'local>(env: &mut JNIEnv<'local>, s: &str) -> JString<'local> {
    match env.new_string(s) {
        Ok(s) => s,
        Err(_) => unsafe { JString::from_raw(std::ptr::null_mut() as jni::sys::jstring) },
    }
}

/// Starts the core runtime against `dataDir`. Returns a handle (> 0).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_nativeInit(
    env: &mut JNIEnv,
    _class: JClass,
    data_dir: JString,
) -> jlong {
    let dir: String = match env.get_string(&data_dir) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "nativeInit: bad dataDir string");
            return 0;
        }
    };
    let mut slot = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    if slot.is_some() {
        throw(env, "core already initialized");
        return 0;
    }
    match Runtime::init(&dir) {
        Ok(rt) => {
            *slot = Some(Arc::new(rt));
            1
        }
        Err(e) => {
            throw(env, &format!("core init failed: {e}"));
            0
        }
    }
}

/// Releases the runtime (process teardown; sessions are DB-recoverable).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_nativeClose(
    _env: &mut JNIEnv,
    _class: JClass,
) {
    *RUNTIME.lock().unwrap_or_else(|p| p.into_inner()) = None;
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
/// P1 keeps the bridge pull-based (single JSON batch per call); a
/// callback-based pump needs the JNI executor thread scheduled for P2 and
/// must not pretend to be async before it exists.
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
    let mut rx = rt.subscribe_all();
    let mut events = Vec::new();
    while let Some(Ok(ev)) = rx.try_recv() {
        events.push(serde_json::json!(format!("{ev:?}")));
        if events.len() >= 64 {
            break; // bounded per pump; next call drains the rest
        }
    }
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
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
    match svc.connect(&pid, rt.manager()) {
        Ok(sid) => jstring_from(env, &sid),
        Err(e) => {
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
        throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
        throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
        throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
        throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
        throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
        throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
        throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
        throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
        throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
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
