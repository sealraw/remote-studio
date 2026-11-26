# UI/UX — Navigation Map — Remote Studio

## Top-level (adaptive)
- Phone: bottom navigation, 5 primary + overflow drawer: **Home · Servers · Terminal · Files · Tools** (+Settings via app bar; Terminal/Remote Desktop accessible contextually).
- Tablet/landscape: navigation rail with full set: Home, Servers, Terminal, Remote Desktop, Files, Monitor, Tools, Settings.

## Flows
- First run → no profiles → Home shows guided "Add server" (honest empty state).
- Servers → list (groups, favorites) → server detail (identity, protocol availability, real status, OS info when collected, quick actions) → connect.
- Terminal → session tabs; new tab picker = compatible profiles.
- Remote Desktop → session viewer (VNC/RDP) with floating toolbar.
- Files → per-profile SFTP browser (Phase 3).
- Monitor → servers with real metrics only; unavailable metrics shown as Unavailable.
- Tools → diagnostics, network tools (Phase 6).
- Settings → categories per settings-catalog; search across all; per-item reset.

## State restoration
- Launch restores last workspace (settings), tabs recreated from session_history where reconnectable — actual reconnect attempts follow connection-manager policy; statuses shown honestly (no fake "restored" claims).

Statuses: maps real screens only; screens appear here as they are implemented (Phase 1 shell first).
