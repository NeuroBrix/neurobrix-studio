# Microsoft Store Listing - NeuroBrix Studio

This document holds the submission metadata and store copy for the Microsoft Store package of **NeuroBrix Studio**, derived strictly from [README.md](../README.md).

## Store Identity

| Field | Value |
| --- | --- |
| **Store ID** | `9PN7J2XD0BV1` |
| **Store URL** | `https://apps.microsoft.com/detail/9PN7J2XD0BV1` |
| **Package Identity Name** | `NeuroBrix.NeuroBrixStudio` |
| **Publisher** | `CN=7EAABE5B-4A38-4FCA-95C7-77C71A8AF5FF` |
| **Publisher Display Name** | `NeuroBrix` |
| **Display Name** | `NeuroBrix Studio` |
| **Architecture** | `x64` |
| **Minimum OS Version** | Windows 10 version 2004 (`10.0.19041.0`) or later |
| **Category** | Developer tools |
| **License** | NeuroBrix Studio Source-Available License, version 1.0 (`LicenseRef-NeuroBrix-Studio-1.0`, see `LICENSE`) |
| **Website** | `https://neurobrix.org` |
| **Source Repository** | `https://github.com/NeuroBrix/neurobrix-studio` |

## Packaging & Policy Notes

- **Store-managed updates:** The Store build overlays [`src-tauri/tauri.store.conf.json`](../src-tauri/tauri.store.conf.json), which disables Tauri updater artifacts (`createUpdaterArtifacts: false`) and gives the in-app updater plugin no endpoint and no public key (`plugins.updater.endpoints: []`, `pubkey: ""`). The plugin is still registered, but Studio reads that configuration as updates disabled and never checks or downloads anything. Application updates are delivered exclusively through the Microsoft Store.
- **Signing:** CI produces an unsigned `.msix` archive (`NeuroBrix-Studio_<version>_x64_store.msix`) using `scripts/package-msix.ps1` and Windows SDK `makeappx.exe`. The Microsoft Store signs the package during certification so Windows users receive a Store-signed install with no SmartScreen warning.
- **Capabilities:** `internetClient` (for NeuroBrix Hub PKCE sign-in, catalog access, and loopback communication with `neurobrix serve --http`) and `runFullTrust` (desktop bridge application).

## Short Description

Official desktop application for the NeuroBrix inference engine. Run local AI models across Chat, Code, Vision, Image, Video, and Audio on your machine.

## Full Description

NeuroBrix Studio is the official desktop client for the NeuroBrix inference engine (`NeuroBrix/neurobrix`). Built with Tauri 2 (Rust) and Svelte 5, Studio provides a native, lightweight desktop workspace to manage and run local AI models without leaving your machine.

### Key Features

- **Local `neurobrix serve --http` lifecycle:** Studio manages a local loopback `neurobrix serve --http` daemon for your selected model, respects any external daemon already running on the port without terminating it, and cleanly stops all Studio-owned processes on exit.
- **Multi-family AI workspace:** Cascading Family → Model picker combining locally cached `.nbx` containers with the NeuroBrix Model Hub catalog, with explicit download confirmation and live import progress:
  - **Chat** (LLM, Reasoning, Vision/Multimodal, Audio-LLM) with streaming responses and collapsible reasoning blocks, and with images, sounds, or videos attached to a message when the model reads them, a reply said aloud when the model speaks, and a reply drawn as an image when the model draws.
  - **Code** tab integrating the local `nibux` coding agent with live streaming output and shared project memory (`nibux.md`).
  - **Image, Video, Speech (TTS), Transcription (STT), and Upscaler** families, each with the input files (a start image, a recording, the image to enlarge) and the options the engine announces for the model, and with asset download.
- **NeuroBrix Hub sign-in:** Browser-based PKCE authentication (`neurobrix.org`) with local session persistence and one-click sign-out.
- **Multilingual interface:** English (`en`), French (`fr`), Arabic (`ar` with automatic RTL layout), and Spanish (`es`).
- **Explicit states and diagnostics:** Missing, incompatible, or failing engine processes are surfaced with bounded diagnostics rather than hidden or simulated.

### System Requirements

- Windows 10 (version 2004 / build 19041) or Windows 11 (`x64`).
- Local inference requires the [`NeuroBrix/neurobrix`](https://github.com/NeuroBrix/neurobrix) engine (`>=0.8.3,<0.9`), installed via:
  `pip install neurobrix` followed by `neurobrix setup`.

## Release Notes Template

- Managed local `neurobrix serve --http` lifecycle with graceful shutdown and explicit start-on-send confirmation.
- Multi-family workspace supporting Chat, Code (`nibux`), and adaptive media views with EN/FR/AR/ES localization.
- Store-packaged Windows build with automatic Microsoft Store updates.
