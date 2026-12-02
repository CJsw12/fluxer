//! Update check, signed manifest verification and the apply helper of the Fluxer client.
//! Split out of the app crate (see `docs/UI_PARITY_ROADMAP.md`) so the app does not
//! recompile it; the app re-exports these modules at their old paths.

#[cfg(windows)]
pub mod update_apply;
pub mod update_manifest;
pub mod updater;
