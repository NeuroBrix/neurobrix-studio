# Changelog

## 0.1.4

- **NeuroBrix Studio Branding**: Updated the desktop application icon, favicon, and sidebar mark to use the NeuroBrix Studio logo.
- **Account Profile Avatar**: Hub and Google profile pictures are fetched once, validated, cached locally, and removed on sign-out (with a warning surfaced if cleanup fails).
- **Sticky Sidebar & Window Size**: Kept the navigation sidebar and account footer visible at viewport height across all tabs (`1240×800` default window, `920×620` minimum).
- **Unified Model Controls**: Replaced separate load and unload controls with unified `Start`, `Switch & Start`, and `Stop` actions in `Workspace` and `Models`, showing the active serving settings while a model runs and reporting lifecycle errors with recovery actions.
- **NeuroBrix Engine 0.8 Support**: Aligned `Settings` and serve options with the options `NeuroBrix Engine 0.8` accepts (`--accept-slow`, `NBX_AUTOTUNE_CERTIFIED_ONLY`, `keep_archive`), and localized engine-readiness messages across English, French, Spanish, and Arabic.
