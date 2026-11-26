# RDP Spec — Remote Studio (Phase 5 target)

Status: PLANNED (evaluation-gated). Library candidate: IronRDP 0.17 / ironrdp-tokio 0.12 (D-005). **Gate at Phase 5 entry:** compile ironrdp-tokio for aarch64-linux-android; if the build fails on Android toolchain, document failure and re-evaluate (alternatives or self-implemented subset would be a new decision, never a fake engine).

## Core pipeline (to implement/verify)
- X.224 connection negotiation (requested protocols: TLS | CredSSP/NLA per profile+settings; never silently downgrade).
- TLS security (rustls; server cert validation with explicit trust UI, pinning option).
- NLA via CredSSP where supported (credentials from vault).
- MCS/TDS channels; virtual channels as needed.
- Session establishment (ClientInfo PDU), license negotiation passthrough.
- Bitmap updates → framebuffer compositor; graphics capabilities negotiated (order/BM caches as IronRDP supports — capability matrix recorded from **verified** behavior, not library claims).

## Input / clipboard
- Keyboard: Android IME → scancode/vk mapping table (tested set: ASCII, modifiers, arrows, F-keys).
- Pointer: touch modes (direct/trackpad), scroll, right-click.
- Clipboard: static virtual channel (`cliprdr`) text exchange where IronRDP support verified; file redirection unsupported unless verified — status explicit.

## Capability matrix policy (spec §9.2)
Each advanced capability (dynamic resolution, multi-monitor, audio, drive/printer/smartcard redirection, gateway) carries explicit status: Implemented / Partially implemented / Experimental / Unsupported — determined only after a real Windows target test (currently unavailable; documented). Until tested: **Unsupported/Unverified** in FEATURE-MATRIX.

## Security
- No plaintext Windows credentials (vault only); NLA failures typed (bad username/password vs domain issue).
- Server cert info (subject, issuer, SHA-256 fingerprint) shown on first connect; mismatch → hard fail.

## Testing gates
- Protocol-level: against IronRDP's own test assets where usable; against a real Windows host when available (external blocker recorded).
- Loopback RDP proxy cannot truthfully emulate a Windows endpoint; we will NOT build a fake RDP server claiming verification. Integration evidence limited to negotiation/TLS handshake levels until a Windows host exists.
