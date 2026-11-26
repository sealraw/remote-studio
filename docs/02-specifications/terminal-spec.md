# Terminal Spec — Remote Studio (Phase 2 target)

## Emulator core (crate `ssh-terminal` for PTY glue; `terminal-renderer` for grid, Phase 2)
- Grid state machine: cells (char, fg, bg, flags), width/height dynamic (resize events), scrollback ring buffer (settings, default 10k lines, memory-capped).
- ANSI/ECMA-48 subset: cursor movement, erase (line/display), SGR (colors incl. 256 + truecolor), scroll regions, tab stops, alternate screen, bracketed paste, mode save/restore, UTF-8 decode with replacement on invalid (never panic).
- Mouse reporting modes (X10/SGR) when enabled by app + allowed by settings.
- Bounded input: emulator consumes from bounded channel; pathological output (flood) processed with backpressure — no unbounded buffering.
- Rendering: dirty-region flagging per frame; renderer pulls grid diff (Phase 2 Kotlin canvas renderer).

## Interaction
- IME: composition text → input bytes; hardware keyboard full mapping; extra keys row (Esc/Ctrl/Tab/arrows) configurable.
- Selection/copy (grid text), paste with confirmation option, clipboard redaction policy (no secrets to logs).
- Search in scrollback (Phase 2 UI), pinch font-size adjust optional.

## Testing
- Emulator unit suite: each escape sequence class, resize with reflow-less clamp, scrollback cap, UTF-8 edge (4-byte, combining, wide CJK), invalid UTF-8 recovery, mode toggles, flood backpressure.
- Real terminal session against local sshd running interactive programs (vim, top) — compatibility evidence recorded.
