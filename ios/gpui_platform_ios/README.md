# gpui_platform_ios (vendored)

Vendored from [zed-industries/gpui](https://github.com/zed-industries/gpui)
at rev `5a8fc770` (2026-12-12), `crates/gpui_platform_ios`, because the
sonorahq/gpui fork Sonora builds against does not carry an iOS backend yet.

Only `src/` and the Apache-2.0 license are vendored. `Cargo.toml` is adapted
to this repository's CI layout: the crate is injected into the gpui workspace
by the iOS workflow (the same way `android/gpui_android` is), so workspace
dependencies resolve against the fork. The upstream example and tests are not
vendored; the Sonora entry point lives in `../sonora_ios`.

Two small adaptations for the fork's older GPUI API: a no-op
`Platform::show_cursor` (required trait item in the fork) and dropping the
`WindowParams::window_bounds` handling (field absent in the fork; iOS
windows are fullscreen by nature).

Reviewed before vendoring (2026-12-17): no network I/O, no subprocesses, no
file deletion, no credential access. The platform surface is UIKit windowing,
Metal rendering through `gpui_platform_apple`, native text input, safe-area
and keyboard insets, clipboard read/write through the GPUI `Platform` trait,
and opening URLs (SFSafariViewController for http/https, system handler
otherwise).
