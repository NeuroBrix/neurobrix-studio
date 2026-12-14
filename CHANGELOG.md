# Changelog

## Unreleased

- **Text-to-Speech in Workspace**: Speech models can now be used in `Workspace`: pick one of the voices the model offers (its default is preselected; when it names none, Studio asks you to choose), type your text, then play the generated audio in the conversation or download it as a WAV file.

## 0.1.4

- **NeuroBrix Studio Branding**: Updated the desktop application icon, favicon, and sidebar mark to use the NeuroBrix Studio logo.
- **Account Profile Avatar**: Hub, Google, GitHub, and X profile pictures are fetched at sign-in and may be refreshed on launch, validated and cached locally when within size and format limits (falling back to the direct URL if uncached and oversized), and removed on sign-out (with a warning surfaced if cleanup fails).
- **Sticky Sidebar & Window Size**: Kept the navigation sidebar and account footer visible at viewport height across all tabs (`1240×800` default window, `920×620` minimum).
- **Unified Model Controls**: Replaced separate load and unload controls in `Workspace` with unified `Start`, `Switch & Start`, and `Stop` actions while showing the active serving settings during a run, and added `Start`/`Stop` controls with lifecycle error reporting and recovery actions in `Models`.
- **NeuroBrix Engine 0.8 Support**: Aligned `Settings` and serve options with the options `NeuroBrix Engine 0.8` accepts (`--accept-slow`, `NBX_AUTOTUNE_CERTIFIED_ONLY`, `keep_archive`), and localized engine-readiness messages across English, French, Spanish, and Arabic.
- **Engine Discovery Reliability**: Studio now prefers its managed engine environment when no custom executable path is configured and skips broken `PATH` entries.
