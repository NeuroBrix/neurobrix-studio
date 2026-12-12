# Changelog

## 0.1.4

- **Brand Logo & Icons**: Integrated the exact 1:1 NeuroBrix logo across desktop app icons (`src-tauri/icons/*`), `static/favicon.png`, and the sidebar (`static/studio-logo.png`).
- **Hub / OAuth Avatar Cache**: Added Rust-side fetching, redirect-free streaming (`<= 2 MB`), magic-byte validation, and local caching for Hub and trusted OAuth profile avatars, with sign-out cleanup warnings surfaced to the user.
- **Sticky Sidebar & Window Layout**: Kept the navigation sidebar and account footer sticky at viewport height (`1240×800` default window, `920×620` minimum).
- **Unified `Start` / `Stop` Lifecycle**: Replaced separate load/unload controls with unified `Start`, `Switch & Start`, and `Stop` controls in `Workspace` and `Models`, tracking the applied serving configuration (`activeServeConfig`), preventing start/stop races, and surfacing lifecycle errors with recovery actions.
- **NeuroBrix Engine 0.8 Alignment**: Aligned `Settings` and `serve.rs` with `NeuroBrix Engine 0.8` (`--accept-slow`, `NBX_AUTOTUNE_CERTIFIED_ONLY`, `keep_archive`), pruned unsupported flags from `extra_args`, localized `engineNotReady` across `en`/`fr`/`es`/`ar`, and made `preview_model_plan` non-loopback tests deterministic without `neurobrix` on `PATH`.
