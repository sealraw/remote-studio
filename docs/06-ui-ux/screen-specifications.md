# UI/UX — Screen Specifications — Remote Studio

Authored per phase as screens actually land; never a wishlist of fake screens.

## Phase 1 (shell)
1. **Home/Dashboard v1**: greeting, recent connections (from session_history), favorite servers, "Add server" primary action. Widgets render only real data; no metric placeholders.
2. **Servers list**: profile cards (name, host, protocol chip, last connected); create/edit profile form with per-field validation mirroring Rust validators (errors surfaced from core).
3. **Settings v1**: categories + search; each item bound to settings-engine (no static toggles); per-item reset; unsupported items visible-disabled with explanation.

## Interaction guidelines
- Connect button reflects the real state machine (Connecting…/Connected/Failed+reason) — no optimistic fake success.
- Destructive ops confirm (profile delete, host-key replace, vault export).
- Error surfaces: typed error code + human message + retry/context action when applicable.

Further screens (terminal, desktop, files, monitor) are specified at their phases.
