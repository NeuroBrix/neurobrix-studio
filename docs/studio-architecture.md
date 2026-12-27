# NeuroBrix Studio - Architecture & Product Plan

_Status: Active direction approved by project owner (2026-11-30), targeting the `0.0.x` alpha series (`0.0.5`+). Supersedes the legacy binary-daemon parts of [studio-engine-integration-plan.md](studio-engine-integration-plan.md)._

## 1. Product Vision

NeuroBrix Studio is the official cross-platform desktop application (**macOS, Linux, Windows**) for the NeuroBrix ecosystem. It combines:

- A **modern desktop AI workspace** experience for every AI modality supported by the NeuroBrix engine (`neurobrix >= 0.8.0`).
- A **lightweight, native Rust shell** (Tauri 2) with a reactive static frontend (**Svelte 5 + SvelteKit 3 + Tailwind CSS 4**).
- **Zero-terminal operation** for end users, with automatic engine version detection and update workflow.
- **Native integration with `nibux` (NBX Code)** as a background coding agent without reimplementing any agent logic inside Studio.

## 2. Core Architectural Principles

1. **Single inference path (`neurobrix serve --http` by default)**
   - Studio manages a lightweight owned daemon lifecycle centered exclusively on `neurobrix serve --http` (OpenAI-compatible HTTP/SSE API on loopback).
   - No legacy binary wire-framing protocol is duplicated in Studio.
   - If an external daemon is already running, Studio detects and respects it without killing it.
   - Conversational models (LLM, Code, VLM, Multimodal, Audio-LLM) preserve warm KV-cache across turns. Stateless models (Image, Video, TTS, STT, Upscaler) keep weights warm in VRAM/unified memory while Studio sends stateless generation requests.
2. **Engine-driven, zero hardcoding**
   - Model families, capabilities, Hub catalogue (`https://neurobrix.org/api/models`), and engine flags are discovered dynamically.
   - Studio never imports Python engine internals and never invents fake inference outputs.
3. **Cross-platform by construction (macOS, Linux, Windows)**
   - All filesystem paths come from Tauri's platform path API (`appDataDir`, `appConfigDir`, `appLogDir`, `appCacheDir`) or `std::path::PathBuf`.
   - Process spawning, termination, and loopback HTTP transport use portable Rust APIs with explicit Windows/Unix handling.
   - Platform validation status is always stated honestly (e.g. Windows build verified in CI, runtime pending Windows hardware test).
4. **Dynamic Multilingual Interface (i18n)**
   - Every user-visible string is resolved through the i18n dictionary (`src/lib/i18n/`), never hardcoded in English.
   - Initial supported locales: **English (`en`)**, **French (`fr`)**, **Arabic (`ar`, with automatic `dir="rtl"` layout switching)**, and **Spanish (`es`)**. Adding a new language requires only adding a locale module.

## 3. User Experience Architecture (Hybrid Option)

### 3.1 Cascading Model Picker
- Located prominently in the workspace header / composer bar (`Model ▾`).
- Opening the picker lists **model families** discovered from the catalogue and local cache (LLM, Code, Vision/Multimodal, Image, Video, Speech/TTS, Transcription/STT, Upscaler).
- Hovering or keyboard-navigating a family opens a **submenu** listing all NeuroBrix-supported models in that family:
  - **Cached locally**: selectable immediately (starts/switches `neurobrix serve --http` on that model).
  - **Hub-only (not yet downloaded)**: displays a **cloud download icon**. Clicking it opens a **confirmation & guidance modal** explaining that the `.nbx` container will be downloaded from the NeuroBrix Model Hub (size, licence, storage location) before triggering `neurobrix import` with real progress and cancellation.

### 3.2 Hybrid Multi-Family Canvas & Unified Bottom Composer
- **One bottom prompt bar** for every family. What is offered beside it follows what the engine announces for the served model (`/health`, `capabilities`), never a model name:
  - **Chat models**: an attach button for the kinds of file the model reads (image, sound, video). The files leave in the message, as `image_url`, `input_audio`, and `video_url` parts, and stay in the conversation. A family that answers in text and in sound also offers a spoken reply (`modalities`, with a voice, a reference recording, a language, a task): the sound is saved like any generated file and plays under the text. A model that answers in text and in image offers the reply as an image: the message then goes to `/v1/images/generations` with the image options, and the chat comes back when the choice is undone.
  - **Media models**: an options panel with the input files and the options of the model's route. An empty field is not sent, so the model keeps its own value. A missing input, or a number that is not one, is said before anything leaves. The model must be started first: until then Studio does not know what it takes, and says so.
- **One route per family** (`src/lib/services/media-options.ts`, `mediaRoute`), all through the native command `inference_generate_media`:
  - **Image** and **Upscaler**: `/v1/images/generations`. The image size, steps, and guidance of the settings apply to image models only.
  - **Video**: `/v1/videos/generations`, with a start image or a source video when the model reads one.
  - **Speech**: `/v1/audio/speech`, with the model's voices, or a reference recording when it clones one.
  - **Transcription**: `/v1/audio/transcriptions`, with the sound file; the answer is text.
- **Answers in the conversation**: streamed Markdown with a collapsible reasoning block for chat models; an image, a sound player, or a video player for the others, each with a download button.

### 3.3 Top-Right `Chat` | `Code` Switcher (`nibux` Integration)
- Two top-right mode tabs: **`Chat`** (direct inference via `neurobrix serve --http`) and **`Code`** (coding agent powered by `nibux`).
- Before each **`Code`** task, Studio shows the task and its project folder and asks what the task may do: read only, write files, or write files and run commands. The answer goes to `nibux exec` as `--sandbox` and `--approve` and is good for that task only. A run that ends with a non-zero exit code is shown as not done, and so is one in which NBX Code refused a call (a `decision` line of its JSON stream with the verdict `ask` or `deny`), whatever its exit code: the last line names the tools refused.
- In **`Code`** mode, Studio spawns `nibux exec "<task>" --base-url <serve-http-url> --model <slug>` in the background via Rust, streaming its newline-delimited JSON (NDJSON) events and terminal output into Studio via Tauri channels.
- Multiple background `nibux` tasks can be monitored and inspected, with history read directly from `.nibux/sessions/*.jsonl`.

### 3.4 History, Projects & File-Based Memory
- **Conversation & generation history**: stored locally on disk (managed by Rust under `appDataDir`) with search, reload, export, and deletion.
- **Projects & shared file memory**: each Project maps to a workspace directory containing `nibux.md` and `.nibux/memory/*.md` - the exact same convention used by `nibux`, so project memory is natively shared between `Chat` and `Code` modes.

### 3.5 Dynamic Settings & Engine Auto-Update
- **Language selector**: `en`, `fr`, `ar` (RTL), `es`.
- **Engine runtime & auto-update**: checks `https://neurobrix.org/api/release/latest` against the installed engine version; surfaces one-click update (upgrading `neurobrix`, `nbxtensor`, and dependencies cleanly and restarting the daemon).
- **Engine flags**: structured basic & advanced settings mapped to `neurobrix serve` flags (backend Triton vs PyTorch, device selection, port, generation parameters).

## 4. Incremental Delivery Plan

1. **Increment A - Lightweight `serve --http` lifecycle & `0.8.x` discovery**: update `SUPPORTED_ENGINE_RANGE` to `>=0.8.0,<0.9`, implement Rust `serve --http` process manager + `/v1/models` healthcheck + Hub catalogue & local cache merger + `neurobrix import` runner.
2. **Increment B - i18n core (EN/FR/AR/ES + RTL) & Hybrid UI shell**: cascading Family → Model picker with Hub cloud download confirmation modal, unified bottom composer, adaptive multi-family canvas, top-right `Chat` | `Code` switcher.
3. **Increment C - History, Projects/Memory (`NEUROBRIX.md`), Dynamic Settings & Engine Updater**: local disk persistence for conversations and projects, Settings mapped to engine flags, release check against `neurobrix.org/api/release/latest`.
4. **Increment D - `nibux` background runner & Packaging**: live NDJSON terminal streaming in `Code` tab, embedded `uv` + isolated Python runtime installer across macOS, Linux, and Windows.
