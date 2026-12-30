# Changelog

## 0.1.5 (2026-12-30)

- **Multimodal Attachments & Media Outputs**: Added file attachments (images, audio, video) in Chat and dedicated Speech (TTS), Transcription (STT), Video, and Upscaling workflows driven by engine-announced capabilities, including spoken replies and image generation directly inside conversations.
- **Container Specialties Filtering**: Read, display, search, and filter model specialties from both the NeuroBrix Hub catalog and local container manifests across English, French, Spanish, and Arabic.
- **Unrestricted Weight & KV Cache Quantization**: Unlocked `int4` and exposed `int4_hadamard` runtime weight quantization (`--quantize-weights`) alongside KV cache quantization (`int8`, `fp8`, `int4_asymmetric`) across all execution backends (`auto`, `triton`, `compiled`) without artificial backend restrictions.
- **Code Tab Safety & Engine Integration**: Added write-approval prompts, explicit tool-refusal reporting in coding tasks, consistent engine API key propagation, and resilient handling of long-running daemon responses.
- **Engine Installer & Local Catalog Reliability**: Prevented in-place upgrades of editable or unmanaged external Python virtual environments, preserved Hub conversational classification for bare local cache entries, and kept files, answers, and defaults bound to their model and conversation.

## 0.1.4

- **NeuroBrix Studio Branding**: Updated the desktop application icon, favicon, and sidebar mark to use the NeuroBrix Studio logo.
- **Account Profile Avatar**: Hub, Google, GitHub, and X profile pictures are fetched at sign-in and may be refreshed on launch, validated and cached locally when within size and format limits (falling back to the direct URL if uncached and oversized), and removed on sign-out (with a warning surfaced if cleanup fails).
- **Sticky Sidebar & Window Size**: Kept the navigation sidebar and account footer visible at viewport height across all tabs (`1240×800` default window, `920×620` minimum).
- **Unified Model Controls**: Replaced separate load and unload controls in `Workspace` with unified `Start`, `Switch & Start`, and `Stop` actions while showing the active serving settings during a run, and added `Start`/`Stop` controls with lifecycle error reporting and recovery actions in `Models`.
- **NeuroBrix Engine 0.8 Support**: Aligned `Settings` and serve options with the options `NeuroBrix Engine 0.8` accepts (`--accept-slow`, `NBX_AUTOTUNE_CERTIFIED_ONLY`, `keep_archive`), and localized engine-readiness messages across English, French, Spanish, and Arabic.
- **Engine Discovery Reliability**: Studio now prefers its managed engine environment when no custom executable path is configured and skips broken `PATH` entries.
