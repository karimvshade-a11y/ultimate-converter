<div align="center">

<img src="src-tauri/icons/128x128.png" alt="Ultimate Converter" width="112" />

# Ultimate Converter

**A privacy-first desktop file converter. Your files never leave your machine.**

[![Tauri](https://img.shields.io/badge/Tauri-2.0-FFC131?logo=tauri&logoColor=white)](https://tauri.app)
[![Rust](https://img.shields.io/badge/Rust-backend-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Vanilla JS](https://img.shields.io/badge/Frontend-Vanilla_JS-F7DF1E?logo=javascript&logoColor=black)](#)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Network calls](https://img.shields.io/badge/network_calls-0-success)](#privacy-is-a-feature-not-a-slogan)

[Why](#why-this-exists) · [Features](#features) · [Architecture](#architecture) · [Engineering](#engineering-highlights) · [Install](#installation) · [Roadmap](#roadmap)

<br>

<img src="docs/demo.gif" alt="Converting a screen recording to an animated GIF, entirely offline" width="800" />

<sub><b>This GIF was produced by the app itself</b> — a screen recording converted to GIF using the two-pass palette pipeline described below. 956 frames at 800×450 in 1.4 MB.<br>Recorded with <a href="https://github.com/karimvshade-a11y/CyclopsPro">CyclopsPro</a>, my screen capture tool. Neither step touched the internet.</sub>

</div>

---

## Why this exists

Converting a video to MP3 or a PNG to WebP usually leaves you two bad options:

1. **Upload it to a random website.** Your private documents get sent to someone else's server, behind an ad wall, with a queue and a file-size cap.
2. **Memorize CLI flags.** `ffmpeg` and `magick` are superb, but nobody wants to recall `-crf`, `-preset`, and `-pix_fmt` to convert a holiday video.

Ultimate Converter is the bridge: a drag-and-drop desktop app that acts as an **intelligent router** over the battle-tested engines that already power the internet. It writes no conversion algorithms of its own — it picks the right tool, builds the right command, and reports honest progress.

**Zero cloud. Zero telemetry. Zero network calls. Unlimited file size.**

---

## Features

- **Never destroys your files.** Output paths are collision-safe. Converting `photo.jpg` twice gives you `photo.png` and `photo (1).png` — it will not silently overwrite, and it will never read and write the same path.
- **Doesn't trust file extensions.** Format detection reads magic bytes, so a mislabelled `.jpg` that is really a PNG still routes correctly.
- **Real progress, not a spinner.** FFmpeg's `-progress` stream is parsed live; OCR reports `12 / 1200 pages`.
- **Quality you control.** A single slider maps onto per-codec settings — CRF for video, quality for images — instead of accepting defaults that quietly degrade your source.
- **Reads scanned PDFs.** If a PDF has no text layer, it falls back to OCR automatically. Works offline, in any installed language.
- **Honest failures.** Every error says what actually went wrong and what to do about it — never a blank file that pretends to have worked.

### Supported conversions

| Category | Input | Output | Engine |
| --- | --- | --- | --- |
| **Images** | PNG, JPG, WebP, TIFF, BMP, GIF, HEIC, AVIF | PNG, JPG, WebP, TIFF, BMP, GIF | ImageMagick |
| **Video** | MP4, MKV, MOV, AVI, WebM, M4V, FLV, WMV | MP4, MKV, MOV, AVI, WebM | FFmpeg |
| **Audio** | MP3, WAV, FLAC, AAC, OGG, M4A, WMA, OPUS | MP3, WAV, FLAC, AAC, OGG, M4A | FFmpeg |
| **Documents** | DOCX, XLSX, PPTX, ODT, ODS, ODP, RTF | PDF, DOCX, TXT | LibreOffice |
| **Markup** | MD, HTML, TXT | PDF, DOCX, TXT | Pandoc + LibreOffice |
| **PDF (text layer)** | PDF | TXT | Poppler |
| **PDF (scanned)** | PDF | TXT | Poppler + Tesseract OCR |

---

## Architecture

The core idea: **one router, many engines.** The frontend never knows which binary runs. The backend detects the true format, picks an engine, builds arguments appropriate to the *output container*, and streams progress back.

```mermaid
graph TD
    A[Frontend: Vanilla JS] -->|IPC| B[Rust Backend / Tauri]
    B --> C{Magic-byte detection}

    C -->|image/*| D[ImageMagick]
    C -->|video, audio| E[FFmpeg]
    C -->|office docs| F[LibreOffice --headless]
    C -->|md, html, txt| G[Pandoc]
    C -->|application/pdf| H{Has text layer?}

    H -->|yes| I[Poppler pdftotext]
    H -->|no| J[pdftoppm → Tesseract OCR]

    E -.->|stderr + -progress streamed| B
    J -.->|per-page progress| B
    B -.->|events| A
```

Engines are **optional and detected at runtime**. Missing one degrades that category gracefully instead of breaking the app — the Engines tab shows what is installed, where it was found, and how to get the rest.

---

## Engineering highlights

The interesting part of this project wasn't wiring up CLI tools. It was everything that turned out to be wrong once real files hit it.

<details>
<summary><b>Streaming OCR instead of batch rendering</b> — a 1,000-page PDF exposed a design flaw</summary>

<br>

The first OCR implementation rendered every page to a 300-DPI PNG, then recognised them. On a 1,000+ page scan that meant **18 minutes of CPU and ~1 GB of temp files before a single character was read**, with the progress bar frozen at 20% the entire time.

It now streams: render one page → OCR it → delete the image → next. Peak disk usage is a single page, progress advances from the first page onward, and the UI reports `12 / 1200 pages`. Page count comes from `pdfinfo` up front so the percentage is a real fraction rather than a guess.

Killed jobs used to strand their scratch directories, so stale ones are now reclaimed at startup.
</details>

<details>
<summary><b>Non-ASCII filenames and a 2017-era binary</b> — why paths get staged</summary>

<br>

An Arabic-named PDF failed with `I/O Error: Couldn't open file '??? ??????.pdf'`. The Xpdf build of `pdftotext` that ships with Git for Windows opens files through **ANSI APIs**, so every non-ASCII character is destroyed before it reaches the filesystem. No encoding flag fixes it — the path itself is mangled.

The fix stages each job in a scratch directory under plain ASCII names and passes *relative* paths, letting the working directory carry the real location through a wide API. This survives non-ASCII directories too. The same build also defaults to Latin-1 and silently discards Arabic text while exiting `0`, so `-enc UTF-8` is passed unconditionally.
</details>

<details>
<summary><b>Container-aware codec selection</b> — measured, not assumed</summary>

<br>

Passing no encoding flags hands you x264's default CRF 23, which visibly degrades the source. Measured on an AVI → MP4 conversion:

| | SSIM | Size |
| --- | --- | --- |
| FFmpeg defaults | 0.99250 | 937 KB |
| Quality 90 → CRF 16 | **0.99760** | 1.89 MB |

~3.1× less distortion, at a file-size cost the user now controls. Codecs are chosen per container — H.264 in a `.webm` produces a file nothing can play — and testing the full matrix caught a real bug: **libopus rejects bitrates above 256 kbit/s outright** rather than clamping, which broke WebM and Opus entirely.
</details>

<details>
<summary><b>Subprocess correctness</b> — deadlocks, false success, and useless errors</summary>

<br>

- **Pipe deadlock:** FFmpeg's stderr was piped but only read *after* the process exited. A verbose run fills the pipe buffer and blocks forever. stderr is now drained on its own task.
- **False success:** `soffice --headless` frequently exits `0` while producing nothing. Trusting the exit code reported a completed conversion for a file that was never written. Output existence is now verified.
- **Useless errors:** LibreOffice prints a Python bootstrap warning to stderr on *every* run, including successful ones. It was crowding out the real reason in the single line the UI has room for, so known noise is filtered.
- **Impossible routes:** LibreOffice opens PDFs in Draw, which has no text-document export filter — PDF → DOCX cannot work at any setting. Rather than fail cryptically, it is refused with an explanation.
</details>

<details>
<summary><b>Privacy is a feature, not a slogan</b></summary>

<br>

An early version linked Google Fonts from both the HTML and the CSS, meaning an app advertising "files never leave your machine" made a request to Google carrying the user's IP on every launch. Both were removed in favour of the platform UI font.

With nothing legitimate left to fetch, the app runs under a **strict Content-Security-Policy** (`default-src 'self'`), and every user-controlled string — filenames, engine stderr, paths — is escaped before reaching the DOM. Engine error text is genuinely untrusted input: Pandoc converting HTML will happily echo tags back in a failure message.
</details>

<details>
<summary><b>Engine discovery that matches reality</b></summary>

<br>

Installers routinely skip updating `PATH` on Windows. winget installs Poppler to a *version-numbered* directory and leaves its shim folder empty, so a fresh shell cannot find `pdftoppm` at all. Discovery therefore checks `PATH`, then known install locations, then globs winget's package layout for the newest version.

Tesseract language packs live in `Program Files` and need administrator rights to add — so a **user-level `%LOCALAPPDATA%\UltimateConverter\tessdata`** is supported instead, no elevation required. Tesseract silently ignores `--tessdata-dir` when it appears after the positional arguments, which made an installed language look missing; argument order is now explicit.

The Engines page and the converter share one lookup implementation, so the UI can never claim an engine is missing that conversions can actually find.
</details>

---

## Installation

### Prerequisites

Ultimate Converter is an orchestration layer, so it needs the engines it drives. **Install only what you need** — each is optional and detected at runtime.

| Engine | Unlocks | Install |
| --- | --- | --- |
| [FFmpeg](https://www.gyan.dev/ffmpeg/builds/) | Video & audio | `winget install Gyan.FFmpeg` |
| [ImageMagick](https://imagemagick.org/script/download.php) | Images | `winget install ImageMagick.ImageMagick` |
| [LibreOffice](https://www.libreoffice.org/download/) | Office docs → PDF | `winget install TheDocumentFoundation.LibreOffice` |
| [Pandoc](https://pandoc.org/installing.html) | Markdown & HTML | `winget install JohnMacFarlane.Pandoc` |
| [Poppler](https://github.com/oschwartz10612/poppler-windows/releases) | PDF → text | `winget install oschwartz10612.Poppler` |
| [Tesseract](https://github.com/UB-Mannheim/tesseract/wiki) | Scanned PDFs (OCR) | `winget install UB-Mannheim.TesseractOCR` |

> **OCR languages:** Tesseract ships with English only. Drop additional `.traineddata` files from [tessdata](https://github.com/tesseract-ocr/tessdata) into `%LOCALAPPDATA%\UltimateConverter\tessdata` — no administrator rights needed — then hit **Refresh** on the Engines page.

### Build from source

Requires [Node.js](https://nodejs.org/) and [Rust](https://rustup.rs/).

```bash
git clone https://github.com/karimvshade-a11y/ultimate-converter.git
cd ultimate-converter
npm install
npm run tauri dev      # development
npm run tauri build    # production installer
```

### Tests

```bash
cd src-tauri && cargo test
```

Covers collision-safe output paths (including the same-format case that would otherwise overwrite its own input) and engine discovery, asserting that any resolved engine path really exists on disk.

---

## Roadmap

Ultimate Converter already covers images, video, audio, office documents, markup, and scanned PDFs. The plan is to keep adding engines behind the same router.

**Next up**

- [ ] **Cancel button** — pages and frames are natural checkpoints, so a cancelled OCR job can keep the text recognised so far
- [ ] **Bundled engines as Tauri sidecars** — remove the install wall for non-technical users
- [ ] **Parallel conversions** — the queue is currently sequential
- [ ] **Persistent queue and settings** across restarts

**More engines**

| Category | Engine | Formats |
| --- | --- | --- |
| Archives | 7-Zip CLI / libarchive | `.zip` `.7z` `.rar` `.tar.gz` `.iso` |
| Vector & CAD | Inkscape CLI / FreeCAD | `.svg` `.eps` `.dxf` `.dwg` |
| 3D models | Assimp / Blender CLI | `.obj` `.stl` `.fbx` `.gltf` |
| E-books | Calibre `ebook-convert` | `.epub` `.mobi` `.azw3` |
| Fonts | FontForge CLI | `.ttf` `.otf` `.woff2` |
| Data | DuckDB / Polars | `.csv` `.json` `.parquet` `.sqlite` |

**Design constraints for the above**

Engines stay **optional and modular**. Bundling everything would push the installer past a gigabyte, so users download only the categories they use — the existing Engines tab is the delivery mechanism. Adding these also requires **dynamic per-format controls**: an image needs resolution and quality, a video needs codec and bitrate, an archive needs a compression level. The current single quality slider does not generalise, and that UI work is the real prerequisite.

---

## Tech stack

**Rust** (Tauri 2, tokio) for async subprocess orchestration — heavy 4K conversions never block the UI thread. **Vanilla JS and CSS** on the frontend, no framework and no build step. `infer` for magic-byte detection, `which` for engine discovery, `rfd` for native file dialogs.

## Related projects

Part of a set of tools built on the same principle — your data stays on your machine.

| Project | What it does |
| --- | --- |
| [CyclopsPro](https://github.com/karimvshade-a11y/CyclopsPro) | High-performance screen capture and live streaming for Windows. Recorded the demo above. |
| [gari](https://github.com/karimvshade-a11y/gari) | Graph-augmented repository intelligence — a fully offline AI software engineering workspace. |
| [AgeCraft](https://github.com/karimvshade-a11y/AgeCraft) | Local, private face re-aging for photos and video. |

## Contributing

Issues and pull requests are welcome. The most useful contributions right now are the roadmap engines above, each of which slots into the router as a single `convert_*` function.

## License

[MIT](LICENSE) © Karim Bouchiba

<div align="center">
<sub>Built because uploading your private files to a stranger's server to change a file extension is a bad deal.</sub>
</div>
