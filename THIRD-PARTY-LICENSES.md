# Third-party engines

Ultimate Converter is MIT licensed, but it does not convert anything itself — it
drives external programs. Those programs keep their own licences, and some of
them are shipped inside the installer.

Every engine runs as a **separate process**, communicating only through command
line arguments and files. Nothing is linked into this application, so the app's
MIT licence is unaffected by the licences below.

---

## Bundled with the installer

These ship inside the installer so the app works on a machine with nothing
installed. They are unmodified official builds.

| Engine | Licence | Source |
| --- | --- | --- |
| **ImageMagick** | ImageMagick Licence (Apache-2.0 style, permissive) | <https://github.com/ImageMagick/ImageMagick> |
| **Poppler** | **GPL-2.0-or-later** | <https://gitlab.freedesktop.org/poppler/poppler> |
| **7-Zip** | LGPL-2.1-or-later, with the unRAR code under its own restriction | <https://www.7-zip.org/download.html> |

### What the GPL means here

Poppler is GPL licensed. Distributing it inside an installer carries an
obligation to make its corresponding source available to anyone who receives the
binary. The links above point to the upstream source for the exact versions
shipped, which is how that obligation is met for unmodified official builds.

This does **not** make Ultimate Converter GPL. Poppler is invoked as a separate
program, which is aggregation rather than linking.

The unRAR component of 7-Zip may not be used to create a RAR compressor. This
app only ever reads RAR archives and writes ZIP, 7z or TAR, so that restriction
is respected.

---

## Detected at runtime, never bundled

Too large to ship, or licensed in a way that makes shipping impractical. The app
finds them if installed and degrades gracefully if not.

| Engine | Licence | Why not bundled |
| --- | --- | --- |
| **FFmpeg** | LGPL-2.1-or-later (GPL for some builds) | ~430 MB for ffmpeg + ffprobe |
| **Tesseract OCR** | Apache-2.0 | ~240 MB with language data |
| **LibreOffice** | MPL-2.0 | 300 MB+ |
| **Calibre** | GPL-3.0-or-later | 500 MB+ |
| **Pandoc** | GPL-2.0-or-later | Optional; used only for markup |

> If you build an FFmpeg-bundling fork, prefer an **LGPL** build. The GPL builds
> (those including x264/x265) would require the whole distribution to be GPL.

---

## Rebuilding the bundle

The bundled binaries are not committed to this repository — they would bloat
every clone and they are not this project's source. Fetch them with:

```powershell
.\scripts\fetch-engines.ps1
```

This is required before `npm run tauri build`. The test suite fails loudly if
the bundle is incomplete, so an installer cannot silently ship without engines.
