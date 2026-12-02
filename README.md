<p align="center">
  <img src="https://raw.githubusercontent.com/NeuroBrix/neurobrix/main/assets/logo_NeuroBrix.png" alt="NeuroBrix" width="200"/>
</p>

<h1 align="center">NeuroBrix Studio</h1>

<p align="center">
  <strong>The official desktop application for the NeuroBrix inference engine.</strong><br/>
  Run local AI models across Chat, Code, Vision, Image, Video, and Audio — on macOS, Linux, and Windows.
</p>

<p align="center">
  <a href="https://neurobrix.org">Website</a> &nbsp;|&nbsp;
  <a href="https://github.com/NeuroBrix/neurobrix">Engine</a> &nbsp;|&nbsp;
  <a href="https://neurobrix.org/models">Model Hub</a> &nbsp;|&nbsp;
  <a href="https://github.com/NeuroBrix/neurobrix-studio/releases">Releases</a> &nbsp;|&nbsp;
  <a href="docs/studio-architecture.md">Architecture</a>
</p>

---

## Highlights (`v0.1.0`)

- **Cross-platform native installers** — built with Tauri 2 (Rust) and Svelte 5 for **macOS** (Apple Silicon `aarch64` & Intel `x86_64`), **Linux** (`.deb`, `.AppImage`, and `.rpm`), and **Windows** (Microsoft Store `.msix`, NSIS `.exe`, and `.msi`), published with `SHA256SUMS.txt` on [GitHub Releases](https://github.com/NeuroBrix/neurobrix-studio/releases).
- **NeuroBrix Hub sign-in** — secure browser-based PKCE authentication (`neurobrix.org`) with local session persistence and one-click sign-out.
- **Local `neurobrix serve --http` lifecycle** — Studio manages a local loopback `neurobrix serve --http` daemon for the selected model, respects any external daemon already running on the port without terminating it, and cleanly stops all Studio-owned processes on exit.
- **Multi-family AI workspace** — cascading Family → Model picker combining locally cached `.nbx` containers with the NeuroBrix Model Hub catalog (with explicit download confirmation and live import progress):
  - **Chat** (LLM, Reasoning, Vision/Multimodal, Audio-LLM) with streaming responses and collapsible reasoning blocks.
  - **Code** tab integrating the local `nibux` coding agent with live streaming output and shared project memory (`nibux.md`).
  - **Image, Video, Speech (TTS), Transcription (STT), and Upscaler** families with adaptive workspace views and asset download.
- **Multilingual interface (i18n)** — **English (`en`)**, **French (`fr`)**, **Arabic (`ar` with automatic RTL layout)**, and **Spanish (`es`)**.

## Installation

Download the installer for your platform from the [Releases](https://github.com/NeuroBrix/neurobrix-studio/releases) page (or install from the Microsoft Store on Windows) and verify direct downloads against `SHA256SUMS.txt`:

| Platform | Architecture | Installer Formats |
| --- | --- | --- |
| **Windows (recommended)** | `x86_64` | [Microsoft Store (`9PN7J2XD0BV1`)](https://apps.microsoft.com/detail/9PN7J2XD0BV1) — Store-signed `.msix`, automatic updates, no SmartScreen prompt |
| **Windows (direct download)** | `x86_64` | Unsigned NSIS `.exe` (per-user install, no UAC prompt) and `.msi` |
| **Linux** | `x86_64` | `.deb`, `.AppImage`, `.rpm` |
| **macOS** | Apple Silicon (`aarch64`) & Intel (`x86_64`, Studio UI only — local engine requires Apple Silicon) | `.dmg`, `.app.tar.gz` |

### Code signing and verification

Always verify downloaded installers against `SHA256SUMS.txt` before installing:

- **Windows (recommended — Microsoft Store):** Install [NeuroBrix Studio (`9PN7J2XD0BV1`)](https://apps.microsoft.com/detail/9PN7J2XD0BV1) from the Microsoft Store for a Store-signed build with automatic updates and no SmartScreen prompt.
- **Windows (direct download — SmartScreen):** Direct-download NSIS `.exe` (`installMode: currentUser`, no UAC administrator prompt) and `.msi` installers are unsigned. When Windows Defender SmartScreen prompts on the installer, click **More info** → **Run anyway**.
- **Linux:** `.deb`, `.AppImage`, and `.rpm` packages are attached to [GitHub Releases](https://github.com/NeuroBrix/neurobrix-studio/releases) with checksums in `SHA256SUMS.txt`.
- **macOS (Gatekeeper):** macOS `.dmg` Developer ID signing and notarization are in progress and will be documented once verified on a clean Mac (`spctl -a -vv`). For unsigned builds, clear quarantine after dragging **NeuroBrix Studio.app** to `/Applications`: `xattr -cr "/Applications/NeuroBrix Studio.app"`.

### Engine Requirement

NeuroBrix Studio is a client of the [`NeuroBrix/neurobrix`](https://github.com/NeuroBrix/neurobrix) engine and never imports Python internals or fabricates inference results.

- **Tested engine range:** `>=0.7.0,<0.8` (speaking `neurobrix.info/2`, `neurobrix serve --http`, and container format `v0.2`).
- **Installing the engine:** Run `pip install --upgrade "neurobrix[pytorch]>=0.7.4,<0.8"` followed by `neurobrix setup` (which picks the PyTorch build for your GPU).
- **macOS note:** The Studio UI runs on both Apple Silicon and Intel Macs; running the local NeuroBrix engine on macOS requires Apple Silicon.
- **Engine upgrades:** Studio checks `https://neurobrix.org/api/release/latest` from **Settings** and lets you inspect or trigger engine updates without leaving the app.

## Architecture & Working Rules

- **Single inference path:** Studio communicates with the engine exclusively through the `neurobrix` CLI and its local loopback endpoints (`neurobrix serve --http` and the typed daemon protocol).
- **Explicit states and failures:** Missing, incompatible, or failing engine processes are surfaced with bounded diagnostics rather than swallowed or simulated.
- **Clean process ownership:** Studio only stops daemon processes it started, falls back to forced termination when a Studio-owned child is unreachable or wedged, and cleans up all owned children on application exit.

## Development

### Prerequisites

- Node.js satisfying `engines.node` in [package.json](package.json) (`>=22.17.0`).
- Corepack (`corepack enable pnpm`) for the pinned `pnpm` version.
- Rust toolchain and [Tauri 2 system prerequisites](https://tauri.app/start/prerequisites/).

### Setup & Verification

```sh
corepack enable pnpm
pnpm install --frozen-lockfile

# Frontend quality gates
pnpm lint
pnpm check
pnpm test
pnpm build

# Rust quality gates
cargo fmt --manifest-path src-tauri/Cargo.toml --all --check
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --locked
```

### Local Desktop Development

```sh
pnpm tauri dev
```

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
