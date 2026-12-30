<p align="center">
  <img src="https://raw.githubusercontent.com/NeuroBrix/neurobrix/main/assets/logo_NeuroBrix.png" alt="NeuroBrix" width="200"/>
</p>

<h1 align="center">NeuroBrix Studio</h1>

<p align="center">
  <strong>Part of the NeuroBrix AI ecosystem - the official desktop application for the NeuroBrix inference engine.</strong><br/>
  Run local AI models across Chat, Code, Vision, Image, Video, and Audio - on macOS, Linux, and Windows.
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/NeuroBrix/neurobrix-studio/main/docs/assets/studio-demo.gif" alt="NeuroBrix Studio: choosing a model from the model menu, asking a question and the answer streaming" width="720" />
</p>

<p align="center">
  <a href="https://neurobrix.org">Website</a> &nbsp;|&nbsp;
  <a href="https://neurobrix.org/models">Model Hub</a> &nbsp;|&nbsp;
  <a href="https://docs.neurobrix.org">Documentation</a> &nbsp;|&nbsp;
  <a href="https://github.com/NeuroBrix/neurobrix">Engine</a> &nbsp;|&nbsp;
  <a href="https://github.com/NeuroBrix/nbx-code">NBX Code</a> &nbsp;|&nbsp;
  <a href="https://github.com/NeuroBrix/neurobrix-studio/releases">Releases</a> &nbsp;|&nbsp;
  <a href="docs/studio-architecture.md">Architecture</a>
</p>

<p align="center">
  <a href="https://github.com/sponsors/NeuroBrix"><img src="https://img.shields.io/badge/Sponsor-%E2%9D%A4-ea4aaa?logo=githubsponsors&logoColor=white" alt="Sponsor NeuroBrix"/></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Source--Available%201.0-blue" alt="License: Source-Available 1.0"/></a>
</p>

---

## Highlights (NeuroBrix Studio 0.1)

What changed in each version is in [CHANGELOG.md](CHANGELOG.md) and on [GitHub Releases](https://github.com/NeuroBrix/neurobrix-studio/releases).

- **Cross-platform native installers** - built with Tauri 2 (Rust) and Svelte 5 for **macOS** (`.dmg`), **Linux** (`.deb`, `.AppImage`, and `.rpm`, for glibc 2.35 and newer: Ubuntu 22.04+, Debian 12+), and **Windows** (per-user NSIS `.exe` for x86_64 and arm64), published with `SHA256SUMS.txt` on [GitHub Releases](https://github.com/NeuroBrix/neurobrix-studio/releases).
- **65 certified models** - 65 certified `.nbx` `v0.2` containers covering 7 families (Chat, Code, Image, Video, Speech, Transcription, and Upscaler) on [neurobrix.org/models](https://neurobrix.org/models), downloaded in one click.
- **NeuroBrix Hub sign-in** - a free NeuroBrix Hub account ([neurobrix.org](https://neurobrix.org)) is required to sign in to Studio and download models; no Hugging Face account is needed. Secure browser-based PKCE authentication with local session persistence and one-click sign-out.
- **Local `neurobrix serve --http` lifecycle** - Studio manages a local loopback `neurobrix serve --http` daemon for the selected model, respects any external daemon already running on the port without terminating it, and cleanly stops all Studio-owned processes on exit.
- **Multi-family AI workspace** - cascading Family → Model picker combining locally cached `.nbx` containers with the NeuroBrix Model Hub catalog (with explicit download confirmation and live import progress):
  - **Chat** (LLM, Reasoning, Vision/Multimodal, Audio-LLM) with streaming responses and collapsible reasoning blocks, and with images, sounds, or videos attached to a message when the model reads them, a reply said aloud when the model speaks, and a reply drawn as an image when the model draws.
  - **Code** tab integrating the local `nibux` coding agent with live streaming output and shared project memory (`nibux.md`).
  - **Image, Video, Speech (TTS), Transcription (STT), and Upscaler** families, each with the input files (a start image, a recording, the image to enlarge) and the options the engine announces for the model, and with asset download.
- **Model catalog & specialty filters** - browse locally cached `.nbx` containers alongside the NeuroBrix Model Hub catalog with specialty filters (`specialties`) and search localized across English, French, Spanish, and Arabic.
- **Model control** - unified **Start**, **Switch & Start**, and **Stop** actions beside the model selector and in the Models library with live serving state; a message starts its model in the conversation, and a model download can be stopped and later resumed where it stopped.
- **Runtime weight & KV cache quantization** - freely configure runtime weight quantization (`none`, `int8`, `int4`, `int4_hadamard`) with optional original-weight disk cleanup (`--drop-original-weights`) and KV cache quantization (`none`, `int8`, `fp8`, `int4_asymmetric`) across all execution backends (`auto`, `triton`, `compiled`).
- **Models kept current** - a model in an older container format is offered **Update this model**, and one newer than the engine runs is offered the engine update.
- **Settings > Storage** - the space taken by downloaded `.nbx` archives and by installed models, **Clear store** and **Clear cache** with a confirmation, and the **Keep downloaded model archives (.nbx)** setting.
- **NBX Code installed from Studio** - one click in the Code panel installs or updates NBX Code in an environment of its own.
- **Multilingual interface (i18n)** - **English (`en`)**, **French (`fr`)**, **Arabic (`ar` with automatic RTL layout)**, and **Spanish (`es`)**.

## Installation

Download the installer for your platform from the [Releases](https://github.com/NeuroBrix/neurobrix-studio/releases) page and verify direct downloads against `SHA256SUMS.txt`:

| Platform | Installer Formats |
| --- | --- |
| **Windows** | NSIS `.exe` for `x86_64` and `arm64`, installed per user by design (no administrator prompt) |
| **Linux** | `.deb`, `.AppImage`, `.rpm` - glibc 2.35 or newer (Ubuntu 22.04+, Debian 12+) |
| **macOS** | `.dmg` |

### Code signing and verification

Always verify downloaded installers against `SHA256SUMS.txt` before installing:

- **Windows (direct download - SmartScreen):** The direct-download NSIS `.exe` installs per user by design (`installMode: currentUser`, no administrator prompt) and is not code-signed. From the download folder (or using the full installer path), verify the `x64` or `arm64` installer against its matching entry in `SHA256SUMS.txt` (`Get-FileHash .\<installer>.exe -Algorithm SHA256`, case-insensitive) and do not install it if the hashes differ; when Windows Defender SmartScreen prompts on the verified installer, click **More info** → **Run anyway**.
- **Linux:** `.deb`, `.AppImage`, and `.rpm` packages are attached to [GitHub Releases](https://github.com/NeuroBrix/neurobrix-studio/releases) with checksums in `SHA256SUMS.txt`. The packages declare their glibc 2.35 floor. Continuous integration builds the `.deb` on Ubuntu 22.04, checks the glibc symbols it needs, and installs and starts it on clean Ubuntu 22.04 and Debian 12 images; release builds run the same glibc check.
- **macOS (Gatekeeper):** The `.dmg` and the app are signed with a Developer ID, notarized and stapled; check the downloaded disk image with `spctl -a -t open --context context:primary-signature -v NeuroBrix-Studio*.dmg`.

### Engine Requirement

NeuroBrix Studio is a client of the [`NeuroBrix/neurobrix`](https://github.com/NeuroBrix/neurobrix) engine and never imports Python internals or fabricates inference results.

- **Engine range:** `neurobrix >= 0.8.2, < 0.9` on [PyPI](https://pypi.org/project/neurobrix/) (speaking `neurobrix.info/2`, `neurobrix serve --http`, and `.nbx` `v0.2` unified containers).
- **Engine branches:** the Triton branch runs without PyTorch, on `nbxtensor 0.2`; the PyTorch branch is installed with `neurobrix setup --branch pytorch`.
- **Installing the engine:** At start-up, when no engine is found, Studio installs the latest `neurobrix` from PyPI into an environment it keeps in its own data folder (Python 3.10 or newer is needed), with a progress notice and its outcome. **Settings → Install the engine** does the same on demand. You can also install it yourself with `pip install --upgrade neurobrix`.
- **Engine updates:** At start-up, Studio compares the installed engine with the latest version on PyPI and updates it when it is older, never while a model is running (it waits until the model stops). **Settings → Update engine now** does it on demand. Studio upgrades the engine with the tool that installed it (`pip install --upgrade --upgrade-strategy eager neurobrix` in its environment, `uv pip` for an environment without pip, `uv tool upgrade`, or `pipx upgrade` with the eager strategy). An engine found outside any Python environment Studio can identify is left untouched: Studio installs its own copy in its data folder and uses that one. Your pip configuration (`PIP_INDEX_URL`, `PIP_FIND_LINKS`, `PIP_PRE`, …) applies as it does in a terminal.
- **Engine options:** every flag, with the options of each model, is listed in the engine's [flags reference](https://github.com/NeuroBrix/neurobrix/blob/main/docs/reference/flags.md) and [CLI reference](https://github.com/NeuroBrix/neurobrix/blob/main/docs/reference/cli.md).
- **Using the engine in your own tools:** the [embedding guide](https://github.com/NeuroBrix/neurobrix/blob/main/docs/guide/embedding.md) shows how to call the same local `neurobrix serve --http` daemon from another application.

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

## Support NeuroBrix

NeuroBrix Studio is developed in public, and the engine it runs is open source. If NeuroBrix saves you time or runs your models on the GPU you already own, you can help it grow through [GitHub Sponsors](https://github.com/sponsors/NeuroBrix).
Questions about supporting the project: contact@neurobrix.org

## License

NeuroBrix Studio is **source-available** under the [NeuroBrix Studio Source-Available License, version 1.0](LICENSE).

- **Readable and auditable:** the code is public on [GitHub](https://github.com/NeuroBrix/neurobrix-studio) and [GitLab](https://gitlab.com/neurobrix/neurobrix-studio).
- **Free of charge** for personal and academic use, and for internal use by commercial companies with up to EUR 1,000,000 in annual gross revenue, affiliates included. Above that threshold, a commercial licence is required.
- **Written commercial licence required** from NeuroBrix for any modification, rebranding, resale, or cloud offering: contact@neurobrix.org.

The [LICENSE](LICENSE) file is the text that applies. Versions 0.1.5 and earlier were published under the [Apache License 2.0](LICENSES/Apache-2.0.txt); see [NOTICE](NOTICE).

The [NeuroBrix engine](https://github.com/NeuroBrix/neurobrix), [nbxtensor](https://github.com/NeuroBrix/nbxtensor), [nbxgrammar](https://github.com/NeuroBrix/nbxgrammar), and [NBX Code](https://github.com/NeuroBrix/nbx-code) remain open source under the Apache License 2.0.

---

© 2025–2026 Hocine Benkelaya. NeuroBrix Studio released under the NeuroBrix Studio Source-Available License 1.0.
