# UI/UX — Interaction Guidelines — Remote Studio

- Touch: 48dp minimum targets; gestures in terminal/desktop follow mode settings (touch/trackpad/mouse); pinch-zoom local viewport vs remote gesture distinguishes per mode.
- Feedback: haptics per settings (real hook); connection state changes announced (TalkBack) + banner.
- IME: terminal input uses IME correctly (composition, backspace); hardware keyboard shortcuts (Ctrl-Shift-C/V etc.) implemented not listed.
- Copy/paste: grid selection copy; paste confirmation option; clipboard actions never write secrets to system clipboard from vault views.
- Density/theme changes apply immediately (settings-engine immediate hooks).
- Long operations (transfer, connect) show real progress/cancellation; cancellation is honored by core (no fake spinners).
