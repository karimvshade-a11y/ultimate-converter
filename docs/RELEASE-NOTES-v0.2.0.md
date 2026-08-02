# Ultimate Converter v0.2.0

**First release.** A privacy-first desktop file converter — your files never leave your machine, and the app makes no network requests at all.

## Install

Download **`ultimate-converter_0.2.0_x64-setup.exe`** (17 MB) and run it. Windows x64.

Images, archives and PDF-to-text work immediately — **ImageMagick, Poppler and 7-Zip ship inside the installer**. Nothing else to set up.

For video, office documents, e-books or OCR, install what you need; the Engines page shows what's present and where it was found:

```powershell
winget install Gyan.FFmpeg                      # video and audio
winget install TheDocumentFoundation.LibreOffice # office documents to PDF
winget install calibre.calibre                   # e-books
winget install UB-Mannheim.TesseractOCR          # OCR for scanned PDFs
```

## What it converts

| Category | Formats |
| --- | --- |
| **Images** | PNG, JPG, WebP, TIFF, BMP, GIF, HEIC, AVIF |
| **Video** | MP4, MKV, MOV, AVI, WebM — and **animated GIF** |
| **Audio** | MP3, WAV, FLAC, AAC, OGG, M4A, Opus |
| **Documents** | DOCX, XLSX, PPTX, ODT, RTF, MD, HTML → PDF, DOCX, TXT |
| **PDF** | → TXT, including **scanned PDFs via OCR** in any installed language |
| **E-books** | EPUB, MOBI, AZW3, FB2, CBZ → EPUB, MOBI, AZW3, PDF, TXT |
| **Archives** | ZIP, RAR, 7z, TAR, GZ, ISO → ZIP, 7z, TAR |

## Highlights

- **Never overwrites your files.** Converting twice gives `photo.png` and `photo (1).png`.
- **Cancel anything.** Cancelling an OCR run keeps the pages it already read rather than discarding the work.
- **Real quality control.** One slider maps onto per-codec settings — CRF for video, quality for images — instead of accepting defaults that quietly degrade the source.
- **Reads scanned PDFs.** No text layer? It falls back to OCR automatically, offline, with per-file language choice.
- **Video to GIF done properly.** A two-pass palette, ~3× smaller than naive conversion with *more* colours retained.
- **Honest failures.** Errors say what went wrong and what to do — never a blank file that pretends to have worked.

## Known limitations

- **Windows x64 only** for now.
- **Sequential queue** — conversions run one at a time.
- **Queue and settings reset** when the app closes.
- **PDF → DOCX is not supported.** No free local engine can do it; PDF → TXT extracts the text instead.
- **DRM-protected e-books** cannot be converted, and will say so.
- Arabic and other non-Latin OCR is **less accurate than Latin** — expect to proofread.

## Verify your download

```
SHA-256  c5c8eea38828ae76288158ca83c5dbb4eda3c40fef001ce9a670cdd579e8742d
         ultimate-converter_0.2.0_x64-setup.exe
```

```powershell
Get-FileHash .\ultimate-converter_0.2.0_x64-setup.exe -Algorithm SHA256
```

The installer is unsigned, so Windows SmartScreen will warn on first run — choose **More info → Run anyway**, or verify the hash above first.

## Licences

Ultimate Converter is MIT. The bundled engines keep their own licences, including GPL for Poppler — see [THIRD-PARTY-LICENSES.md](../THIRD-PARTY-LICENSES.md).
