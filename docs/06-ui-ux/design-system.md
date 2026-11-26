# UI/UX — Design System — Remote Studio

Direction: premium technical tool; dark-first, high-contrast, restrained accent, precise hierarchy, no web-admin template look.

## Foundations
- Color (dark): surface #121417, elevated #1A1D21, border #2A2F35, fg #E8EAED, muted #9AA0A6, accent #4F8CC9 (single restrained blue), success/warn/error muted semantic tones. Light theme fully supported (Material You dynamic where available).
- Typography: Roboto/Inter; tabular figures for metrics; terminal uses monospace with user-configurable family/size (settings-driven, real effect).
- Density: comfortable/compact/spacious tokens (settings-driven).
- Icons: Material Symbols outlined; consistent 2dp stroke optical weight.
- Motion: meaningful only (state changes, session connect); animation speed setting honored; reduced-motion respects OS.

## Components (Phase 1 shell upward)
- Server card (status dot = real state only), protocol chips, connection status banner with live state machine state.
- Session tabs; split terminal (Phase 2+); floating remote-desktop toolbar (Phase 4) that never permanently obstructs (auto-hide).
- Empty states are honest: a feature not implemented is not shown as working; not-yet-landed sections appear disabled with explanation (spec §14.6 rule generalized).

## Accessibility
- Content descriptions; contrast ≥ WCAG AA; dynamic type respected (density tokens scale); TalkBack semantics on lists; keyboard nav complete.

Screen specs & navigation: screen-specifications.md / navigation-map.md (authored at shell phase with actual screens).
