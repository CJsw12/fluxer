# Local crate patches

`gpui-pre-windows` is the registry crate `gpui-pre-windows 0.3.12` with one change in
`src/events.rs` (`handle_move_msg`): a pure window move (same monitor) no longer runs the
`moved` callback, because gpui's `bounds_changed` calls `Window::refresh()` and re-rendered the
whole window for every `WM_MOVE`, which throttled the OS title-bar drag loop. Wired in through
`[patch.crates-io]` in `../Cargo.toml`. Drop the patch once upstream fixes this.
