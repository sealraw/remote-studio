//! Jump chain (`-J`): dial a target SSH profile through one or more SSH
//! hop profiles. Every hop is a REAL SSH session with its own host-key
//! verification (TOFU/pinned per that hop's profile security config, D-021:
//! policy applies per hop) and its own auth. The next hop's TCP transport is
//! a `direct-tcpip` channel through the previous hop; the last hop in the
//! chain IS the target profile.

use crate::engine::{authenticate, SshEngine, SshHandler};
use app_errors::{AppError, AppResult, ErrorCode};
use connection_manager::profile::{ConnectionProfile, ProtocolType};
use credential_vault::Vault;
use russh::client::{self, Handle};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// Dials `target_profile` through `hops` (profile ids, in order; empty =
/// direct dial). Returns the live russh handle of the TARGET session; the
/// intermediate hop transports stay alive inside the target's connection.
///
/// Host-key handling per hop: the hop profile's own policy runs against the
/// host/port AS DIALED AT THAT HOP (hop 1 direct TCP, hop N+1 through the
/// tunnel). A first-sighting TOFU pend surfaces `HostKeyRejected` for the
/// whole chain; confirming the hop in known-hosts and re-running the chain
/// is the accept (same UX as a direct dial).
pub async fn connect_via_chain(
    db: &app_db::Db,
    vault: &Arc<Vault>,
    target_profile_id: &str,
    hops: &[String],
) -> AppResult<Handle<SshHandler>> {
    let store = connection_manager::profile_store::ProfileStore::new(db.clone());
    let target = store.get(target_profile_id)?.ok_or_else(|| {
        AppError::new(
            ErrorCode::NotFound,
            format!("unknown profile '{target_profile_id}'"),
        )
    })?;
    check_ssh(&target, target_profile_id)?;

    // Walk the chain, threading the previous handle as transport.
    let mut transport: Option<Handle<SshHandler>> = None;
    let mut chain: Vec<&str> = hops.iter().map(String::as_str).collect();
    chain.push(target_profile_id);

    for (i, id) in chain.iter().enumerate() {
        let profile = store
            .get(id)?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, format!("unknown profile '{id}'")))?;
        check_ssh(&profile, id)?;

        let handle = match transport.take() {
            // First hop: plain TCP to the hop's host:port.
            None => dial_hop(&profile, db.clone(), vault.clone(), None).await?,
            // Subsequent hops: TCP transported through the previous hop's
            // direct-tcpip channel.
            Some(prev) => {
                let channel = prev
                    .channel_open_direct_tcpip(
                        profile.host.as_str().to_string(),
                        profile.port as u32,
                        "127.0.0.1".to_string(),
                        0,
                    )
                    .await
                    .map_err(|e| {
                        AppError::new(
                            ErrorCode::ConnectFailed,
                            format!("hop {} forward through '{id}' failed: {e}", i + 1),
                        )
                    })?;
                dial_hop(&profile, db.clone(), vault.clone(), Some(channel)).await?
            }
        };
        transport = Some(handle);
    }

    Ok(transport.expect("chain walks at least the target"))
}

/// Verifies the profile is an SSH profile (jump chains are SSH-only).
fn check_ssh(profile: &ConnectionProfile, id: &str) -> AppResult<()> {
    if profile.protocol != ProtocolType::Ssh {
        return Err(AppError::new(
            ErrorCode::InvalidInput,
            format!("profile '{id}' is not ssh; jump chains are SSH-only"),
        ));
    }
    Ok(())
}

/// One hop dial: TCP either direct or through `through_channel`; identical
/// host-key verification + auth sequencing to `SshEngine::dial_for_profile`.
async fn dial_hop(
    profile: &ConnectionProfile,
    db: app_db::Db,
    vault: Arc<Vault>,
    through_channel: Option<russh::Channel<russh::client::Msg>>,
) -> AppResult<Handle<SshHandler>> {
    let verifier = crate::hostkey::verifier_for(
        profile.security.host_key_policy,
        profile.security.pinned_fingerprint.as_deref(),
        db.clone(),
    )?;

    let host = profile.host.as_str().to_string();
    let handler = SshHandler::new(verifier, profile.id.clone(), host.clone(), profile.port);

    let config = SshEngine::client_config(&profile.timeouts);
    let connect_timeout = Duration::from_millis(profile.timeouts.connect_ms as u64);
    let connect_fut: Pin<
        Box<dyn Future<Output = Result<Handle<SshHandler>, crate::engine::EngineError>> + Send>,
    > = match through_channel {
        None => Box::pin(client::connect(config, (host, profile.port), handler)),
        Some(channel) => Box::pin(client::connect_stream(
            config,
            channel.into_stream(),
            handler,
        )),
    };

    let mut handle = tokio::time::timeout(connect_timeout, connect_fut)
        .await
        .map_err(|_| {
            AppError::new(
                ErrorCode::Timeout,
                format!(
                    "hop connect timed out for '{}:{}'",
                    profile.host.as_str(),
                    profile.port
                ),
            )
        })?
        .map_err(|e| e.0)?;

    authenticate(&mut handle, profile, &vault).await?;
    Ok(handle)
}
