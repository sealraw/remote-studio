//! v0.10.3 init tracing: substep log for `Runtime::init`, written with
//! plain `std::fs` — deliberately NOT via the diagnostics bus/db, which
//! may themselves be the failing component on-device.
//!
//! Every line is appended and flushed immediately, so even a hard crash
//! mid-init leaves the last successful substep (and the first failure
//! with its `{e:?}` Debug format) on disk at `<data_dir>/init.log`.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static LOG_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

fn lock() -> std::sync::MutexGuard<'static, Option<PathBuf>> {
    LOG_PATH.lock().unwrap_or_else(|p| p.into_inner())
}

/// Points the tracer at `<data_dir>/init.log`; truncates prior content and
/// writes a header line. Never panics, never fails init.
pub fn begin(data_dir: &str) {
    let path = PathBuf::from(data_dir).join("init.log");
    // Ensure the log is writable from the very first line even when the
    // data dir does not exist yet (first launch on a fresh device).
    let _ = std::fs::create_dir_all(data_dir);
    *lock() = Some(path.clone());
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    write_line(&format!(
        "---- init begin ({secs}s epoch) dataDir={data_dir} ----"
    ));
}

/// Records one substep result: `[init] <name> ok (<ms> ms)` or
/// `[init] <name> ERR <debug>` where `debug` is the `{e:?}` text.
pub fn step(name: &str, result: &Result<(), String>, elapsed: std::time::Duration) {
    match result {
        Ok(()) => ok(name, elapsed),
        Err(debug) => err(name, debug),
    }
}

/// Records a successful (infallible) substep.
pub fn ok(name: &str, elapsed: std::time::Duration) {
    write_line(&format!("[init] {name} ok ({} ms)", elapsed.as_millis()));
}

/// Records a failed substep with the full Debug rendering of the error.
pub fn err(name: &str, debug: &str) {
    write_line(&format!("[init] {name} ERR {debug}"));
}

/// Records a free-form diagnostic line (values, paths, versions).
pub fn note(line: &str) {
    write_line(&format!("[init] {line}"));
}

fn write_line(line: &str) {
    let Some(path) = lock().clone() else { return };
    let write = || -> std::io::Result<()> {
        let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
        writeln!(f, "{line}")?;
        f.flush()
    };
    // Diagnostics must never break init — ignore write failures.
    let _ = write();
}

use std::fs::OpenOptions;
