//! Real sshd test fixture (D-011, D-016): spawns OpenSSH `sshd` as a
//! standalone process on 127.0.0.1 with a dedicated host key, tempdir-stored
//! authorized_keys and pid file, and an OS-assigned port. No mocks.
//!
//! Environment reconciliation (P8-00): the fixture owns two pieces of host
//! state that previous runs/other suites mutate — the dedicated test user and
//! the sshd privilege-separation directory. Concurrent spawns race on the
//! shared user (each checks `id` before any `useradd` finishes), and a
//! recreated account can inherit a home owned by a STALE uid (`useradd -m`
//! skips an existing directory) — sshd then silently chdirs every session to
//! `/`, SFTP `canonicalize(".")` returns `/`, and path-rooted operations
//! (`mkdir //x`) fail with PermissionDenied. Setup is therefore serialized,
//! the home is reconciled to the account's CURRENT uid, and a real chdir
//! probe must pass before the server is declared ready.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

/// A running sshd bound to loopback. Kill on drop.
pub struct SshdFixture {
    pub port: u16,
    pub dir: tempfile::TempDir,
    pub host_key_path: PathBuf,
    pub client_key_path: PathBuf,
    pub user: &'static str,
    pub password: String,
    child: Option<Child>,
}

impl SshdFixture {
    /// Spawns sshd. Requires sudo (D-016) + ssh-keygen.
    pub fn spawn() -> Result<Self, String> {
        // /tmp (not $TMPDIR): sshd reads authorized_keys as the target user
        // (uid 1003), so the dir must be traversable by others. $TMPDIR here
        // is 0700 agentuser → "Permission denied" on the AKF file.
        let dir = tempfile::TempDir::new_in("/tmp").map_err(|e| e.to_string())?;
        let dir_path = dir.path().to_path_buf();

        // Dedicated host + client keys (fresh per fixture).
        let host_key = dir_path.join("host_ed25519");
        let client_key = dir_path.join("client_key");
        run(
            &bin("ssh-keygen")?,
            &[
                "-t",
                "ed25519",
                "-f",
                &host_key.to_string_lossy(),
                "-N",
                "",
                "-q",
            ],
        )?;
        run(
            &bin("ssh-keygen")?,
            &[
                "-t",
                "ed25519",
                "-f",
                &client_key.to_string_lossy(),
                "-N",
                "",
                "-q",
            ],
        )?;
        std::fs::copy(
            dir_path.join("client_key.pub"),
            dir_path.join("authorized_keys"),
        )
        .map_err(|e| e.to_string())?;

        // Password: random per run (never committed).
        let password = format!("rs-{}", std::process::id());
        // sshd exits silently when the privilege-separation directory is
        // absent (tmpfs /run is wiped on reboot; on CI images the package's
        // tmpfiles.d entry may not have run). Provision it unconditionally.
        run(
            &PathBuf::from("sudo"),
            &["-n", "mkdir", "-p", "-m", "0755", "/run/sshd"],
        )?;

        // Password: random per run (never committed). User + home setup is
        // serialized process-wide: concurrent spawns each checked `id` and
        // saw no user on the CI runner, so three useradds raced.
        static USER_SETUP: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = USER_SETUP.lock().unwrap_or_else(|p| p.into_inner());
        reset_test_user(&password)?;
        reconcile_test_home()?;
        assert_test_user_chdir()?;

        let port = free_port()?;
        let port_s = port.to_string();
        let akf = dir_path.join("authorized_keys");
        let pidf = dir_path.join("sshd.pid");

        // Root-run sshd (D-016): password auth requires /etc/shadow access.
        let child = Command::new("sudo")
            .arg("-n")
            .arg("/usr/sbin/sshd")
            .args([
                "-D".to_string(),
                "-e".to_string(),
                "-p".to_string(),
                port_s.clone(),
                "-oListenAddress=127.0.0.1".to_string(),
                format!("-oHostKey={}", host_key.display()),
                format!("-oAuthorizedKeysFile={}", akf.display()),
                format!("-oPidFile={}", pidf.display()),
                "-oPasswordAuthentication=yes".to_string(),
                "-oPubkeyAuthentication=yes".to_string(),
                "-oKbdInteractiveAuthentication=yes".to_string(),
                // PAM is REQUIRED for kbd-int on OpenSSH 9.6: without PAM the
                // device list is empty (no internal "password" device), so
                // every keyboard-interactive exchange fails with devices ''.
                "-oUsePAM=yes".to_string(),
                "-oStrictModes=no".to_string(),
                "-oPermitRootLogin=no".to_string(),
                "-oLogLevel=ERROR".to_string(),
            ])
            .spawn()
            .map_err(|e| format!("sshd spawn: {e}"))?;

        let fixture = Self {
            port,
            dir,
            host_key_path: host_key,
            client_key_path: client_key,
            user: "rstest",
            password,
            child: Some(child),
        };

        // Wait for the listener; a spawn race would produce spurious
        // ConnectFailed in tests.
        for _ in 0..50 {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return Ok(fixture);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("sshd did not open its port in time");
    }

    /// The client key's OpenSSH public line (for authorized_keys assertions).
    pub fn client_public_key(&self) -> String {
        std::fs::read_to_string(self.client_key_path.with_extension("pub")).expect("client pub key")
    }
}

impl Drop for SshdFixture {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Single sshd instance per process; tests that need a changed host key use
/// [`spawn_with_host_key_fingerprint_swap`] semantics instead (second key +
/// restart), see integration tests.
fn bin(name: &str) -> Result<PathBuf, String> {
    which(name)
}

fn which(name: &str) -> Result<PathBuf, String> {
    let out = Command::new("which").arg(name).output();
    match out {
        Ok(o) if o.status.success() => {
            let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if p.is_empty() {
                Err(format!("{name} not found"))
            } else {
                Ok(PathBuf::from(p))
            }
        }
        _ => Err(format!("{name} not found")),
    }
}

fn run(cmd: &Path, args: &[&str]) -> Result<(), String> {
    let status = Command::new(cmd)
        .args(args)
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{cmd:?} {args:?} failed: {status}"))
    }
}

/// Creates/updates the dedicated test user with a fresh password.
fn reset_test_user(password: &str) -> Result<(), String> {
    let exists = Command::new("id")
        .arg("rstest")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !exists {
        run(
            &PathBuf::from("sudo"),
            &["-n", "useradd", "-m", "-s", "/bin/bash", "rstest"],
        )?;
    }
    // chpasswd takes the password on stdin (never in argv).
    use std::io::Write;
    let mut child = Command::new("sudo")
        .args(["-n", "chpasswd"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(format!("rstest:{password}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("chpasswd failed: {status}"))
    }
}

/// Brings /home/rstest in line with the account's CURRENT uid: when the
/// directory is missing or owned by a uid the account no longer has (the
/// concurrent-first-creation race that failed CI), it is wiped and recreated
/// with correct ownership. `useradd -m` never fixes an existing directory.
fn reconcile_test_home() -> Result<(), String> {
    fn id_of(flag: &str) -> Result<String, String> {
        let out = Command::new("id")
            .arg(flag)
            .arg("rstest")
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("id {flag} rstest failed: {}", out.status));
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.is_empty() {
            return Err(format!("id {flag} rstest returned empty"));
        }
        Ok(s)
    }
    let uid = id_of("-u")?;
    let gid = id_of("-g")?;

    let owned = Command::new("stat")
        .args(["-c", "%u", "/home/rstest"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == uid)
        .unwrap_or(false);
    if !owned {
        run(&PathBuf::from("sudo"), &["-n", "rm", "-rf", "/home/rstest"])?;
        run(
            &PathBuf::from("sudo"),
            &["-n", "mkdir", "-p", "-m", "0750", "/home/rstest"],
        )?;
    }
    run(
        &PathBuf::from("sudo"),
        &["-n", "chmod", "0750", "/home/rstest"],
    )?;
    run(
        &PathBuf::from("sudo"),
        &["-n", "chown", &format!("{uid}:{gid}"), "/home/rstest"],
    )
}

/// Fails loudly unless the test user can actually chdir into its home — the
/// precondition for sshd's per-session chdir; without it SFTP
/// `canonicalize(".")` resolves to `/` and path-rooted operations break with
/// an unrelated PermissionDenied far from the cause.
fn assert_test_user_chdir() -> Result<(), String> {
    let out = Command::new("sudo")
        .args([
            "-n",
            "-u",
            "rstest",
            "--",
            "/bin/sh",
            "-c",
            "cd /home/rstest && pwd",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    let ok = out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "/home/rstest";
    if ok {
        Ok(())
    } else {
        Err(format!(
            "test user cannot chdir to /home/rstest (ownership/mode mismatch): {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// Grabs an OS-assigned free port (bind :0, read, drop). std::net to avoid
/// nested-runtime problems when called from async tests.
fn free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    listener
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| e.to_string())
}
