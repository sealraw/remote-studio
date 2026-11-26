//! JNI bridge (`dev.remotestudio.core.CoreCore` native methods).
//!
//! Android-only symbols; host builds compile this module but the `#[cfg]`
//! guard keeps every `#[no_mangle]` export behind `target_os = "android"`.
//! Every fn is pure orchestration of `runtime::Runtime` — no business logic.

#![cfg(target_os = "android")]
#![allow(clippy::needless_pass_by_value)] // JNI signature shape

use jni::objects::{JClass, JString};
use jni::sys::{jint, jlong};
use jni::JNIEnv;
use std::sync::{Arc, Mutex};

use crate::runtime::{Runtime, SharedRuntime};

/// Global runtime slot; `nativeInit` fills it exactly once.
static RUNTIME: Mutex<Option<SharedRuntime>> = Mutex::new(None);

fn take_runtime() -> app_errors::AppResult<SharedRuntime> {
    RUNTIME
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .ok_or_else(|| {
            app_errors::AppError::new(app_errors::ErrorCode::Internal, "core not initialized")
        })
}

fn throw(env: &mut JNIEnv, msg: &str) {
    let _ = env.throw_new("dev/remotestudio/core/CoreException", msg);
}

fn jstring_from<'local>(env: &mut JNIEnv<'local>, s: &str) -> JString<'local> {
    match env.new_string(s) {
        Ok(s) => s,
        Err(_) => unsafe { JString::from_raw(std::ptr::null_mut() as jni::sys::jstring) },
    }
}

/// Starts the core runtime against `dataDir`. Returns a handle (> 0).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_CoreCore_nativeInit(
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
pub extern "system" fn Java_dev_remotestudio_core_CoreCore_nativeClose(
    _env: &mut JNIEnv,
    _class: JClass,
) {
    *RUNTIME.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

/// `coreVersion(): String`
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_CoreCore_coreVersion<'local>(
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

fn null_jstring<'local>() -> JString<'local> {
    unsafe { JString::from_raw(std::ptr::null_mut() as jni::sys::jstring) }
}

/// `settingsGet(id): String` — JSON envelope `{"id":..,"value":{tagged},"from":scope}`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_CoreCore_settingsGet<'local>(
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
pub extern "system" fn Java_dev_remotestudio_core_CoreCore_settingsSet(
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
pub extern "system" fn Java_dev_remotestudio_core_CoreCore_vaultStatus(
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
pub extern "system" fn Java_dev_remotestudio_core_CoreCore_vaultUnlock(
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
pub extern "system" fn Java_dev_remotestudio_core_CoreCore_eventPump<'local>(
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
