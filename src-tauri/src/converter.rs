use infer;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use std::process::Stdio;
use tauri::Emitter;

// ── Error type ────────────────────────────────────────────

#[derive(Error, Debug)]
pub enum ConverterError {
    #[error("Unsupported conversion: {0}")]
    Unsupported(String),
    #[error("Format detection failed — could not read file header")]
    DetectionFailed,
    #[error("Engine not found on PATH: {0}. Please install it and restart the app.")]
    EngineNotFound(String),
    #[error("Conversion failed (exit code {code}): {stderr}")]
    Failed { code: i32, stderr: String },
    #[error("Cancelled")]
    Cancelled,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Must match `identifier` in tauri.conf.json — it names the app's data folder.
pub const APP_IDENTIFIER: &str = "com.karim40.ultimate-converter";

// ── Bundled engines ───────────────────────────────────────

/// Where the engines shipped with the installer live, set once at startup.
static BUNDLED_ENGINES: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn set_bundled_engines_dir(dir: PathBuf) {
    let _ = BUNDLED_ENGINES.set(dir);
}

/// In a dev build nothing has been bundled yet, so fall back to the folder in
/// the source tree that the bundler will later copy.
const DEV_ENGINES_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/engines");

/// Resolve a path inside the bundled engines directory, if it exists.
fn bundled(relative: &str) -> Option<String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dir) = BUNDLED_ENGINES.get() {
        roots.push(dir.clone());
    }
    roots.push(PathBuf::from(DEV_ENGINES_DIR));

    roots
        .into_iter()
        .map(|root| root.join(relative))
        .find(|p| p.exists())
        .map(|p| p.to_string_lossy().to_string())
}

// ── Cancellation ──────────────────────────────────────────

/// Cooperative cancellation for a running job.
///
/// Killing the engine process is only half of it. A long OCR run should stop
/// *between pages* and keep the text it already recognised, so cancelling an
/// hour-long job does not throw away the hour.
pub struct CancelToken {
    tx: tokio::sync::watch::Sender<bool>,
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelToken {
    pub fn new() -> Self {
        Self { tx: tokio::sync::watch::channel(false).0 }
    }

    pub fn cancel(&self) {
        // send_replace, not send: `send` fails when no receiver exists yet and
        // would leave the flag unset, losing a cancellation issued between two
        // subprocess spawns.
        self.tx.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.tx.borrow()
    }

    /// Resolves once cancelled. Never resolves otherwise.
    pub async fn cancelled(&self) {
        let mut rx = self.tx.subscribe();
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
        // Sender gone: nothing can cancel us now.
        std::future::pending::<()>().await
    }
}

/// Spawn a command and wait for it, aborting if the job is cancelled.
///
/// stdout and stderr are drained concurrently — reading them only after exit
/// deadlocks as soon as a pipe buffer fills.
async fn run_cancellable(
    mut cmd: Command,
    token: &CancelToken,
) -> Result<std::process::Output, ConverterError> {
    if token.is_cancelled() {
        return Err(ConverterError::Cancelled);
    }

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = cmd.spawn()?;

    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();

    let out_task = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        if let Some(p) = out_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf).await;
        }
        buf
    });
    let err_task = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf).await;
        }
        buf
    });

    let status = tokio::select! {
        biased;
        _ = token.cancelled() => {
            let _ = child.kill().await;
            return Err(ConverterError::Cancelled);
        }
        status = child.wait() => status?,
    };

    Ok(std::process::Output {
        status,
        stdout: out_task.await.unwrap_or_default(),
        stderr: err_task.await.unwrap_or_default(),
    })
}

// ── Progress payload (sent to JS) ─────────────────────────

#[derive(serde::Serialize, Clone)]
struct ProgressPayload {
    #[serde(rename = "jobId")]
    job_id:  String,
    percent: f64,
    status:  String,
    /// Human-readable extra, e.g. "12 / 1200 pages".
    detail:  Option<String>,
}

fn emit_progress(app: &tauri::AppHandle, job_id: &str, percent: f64, status: &str) {
    emit_progress_detail(app, job_id, percent, status, None);
}

fn emit_progress_detail(
    app: &tauri::AppHandle,
    job_id: &str,
    percent: f64,
    status: &str,
    detail: Option<String>,
) {
    let _ = app.emit(
        "conversion-progress",
        ProgressPayload {
            job_id:  job_id.to_owned(),
            percent,
            status:  status.to_owned(),
            detail,
        },
    );
}

// ── Public request type ───────────────────────────────────

pub struct ConversionRequest {
    pub input:    PathBuf,
    pub output:   PathBuf,
    pub job_id:   String,
    /// Tesseract language code(s) for OCR, e.g. "ara" or "ara+eng".
    pub ocr_lang: Option<String>,
    /// Format-specific settings, declared by the frontend schema. Kept as a
    /// flat string map so adding an option needs no signature change here.
    pub options:  HashMap<String, String>,
    pub cancel:   std::sync::Arc<CancelToken>,
}

impl ConversionRequest {
    pub fn opt(&self, key: &str) -> Option<&str> {
        self.options.get(key).map(String::as_str)
    }

    pub fn opt_u8(&self, key: &str, fallback: u8) -> u8 {
        self.opt(key)
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(fallback)
    }

    pub fn opt_bool(&self, key: &str) -> bool {
        matches!(self.opt(key), Some("true") | Some("1"))
    }

    /// A select whose value must be one of `allowed` — anything else is
    /// discarded rather than passed to an engine's command line.
    pub fn opt_choice<'a>(&'a self, key: &str, allowed: &[&'a str], fallback: &'a str) -> &'a str {
        match self.opt(key) {
            Some(v) => allowed.iter().find(|a| **a == v).copied().unwrap_or(fallback),
            None => fallback,
        }
    }
}

// ── Entry point ───────────────────────────────────────────

pub async fn convert(
    app: tauri::AppHandle,
    req: ConversionRequest,
) -> Result<(), ConverterError> {
    emit_progress(&app, &req.job_id, 0.0, "converting");

    // Determine output extension
    let out_ext = req
        .output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    let in_ext = req
        .input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    // E-books and archives are resolved by extension, and before format
    // detection runs at all. Two reasons: the container does not identify them
    // — EPUB, AZW3 and CBZ are all ZIP files, so magic bytes would route every
    // one of them to the archiver — and detection outright fails for formats
    // `infer` does not know, such as FB2 and LIT, which would reject a valid
    // book before Calibre ever saw it.
    if is_ebook_ext(&in_ext) {
        convert_ebook(&app, &req).await?;
        emit_progress(&app, &req.job_id, 100.0, "done");
        return Ok(());
    }
    if is_archive_ext(&in_ext) {
        convert_archive(&app, &req, &out_ext).await?;
        emit_progress(&app, &req.job_id, 100.0, "done");
        return Ok(());
    }

    // Everything else is identified by its magic bytes rather than its name.
    let mime = detect_format(&req.input)?;

    // Route to correct engine
    match mime.as_str() {
        // ── Images → ImageMagick ─────────────────────────
        m if m.starts_with("image/") => {
            convert_image(&app, &req).await?;
        }

        // ── Video → FFmpeg ───────────────────────────────
        m if m.starts_with("video/") => {
            convert_ffmpeg(&app, &req).await?;
        }

        // ── Audio → FFmpeg ───────────────────────────────
        m if m.starts_with("audio/") => {
            convert_ffmpeg(&app, &req).await?;
        }

        // ── Documents → LibreOffice ──────────────────────
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        | "application/vnd.oasis.opendocument.text"
        | "application/vnd.oasis.opendocument.spreadsheet"
        | "application/vnd.oasis.opendocument.presentation"
        | "application/msword"
        | "application/vnd.ms-excel"
        | "application/vnd.ms-powerpoint"
        | "application/rtf"
        | "text/rtf" => {
            if out_ext == "pdf" || out_ext == "txt" || out_ext == "html" || out_ext == "docx" {
                convert_libreoffice(&app, &req).await?;
            } else {
                return Err(ConverterError::Unsupported(format!(
                    "{} → .{}", mime, out_ext
                )));
            }
        }

        // ── PDF as input ────────────────────────────────
        // LibreOffice imports PDFs into Draw, which has no text-document export
        // filter, so it cannot produce .txt or .docx no matter what is
        // installed. Text extraction goes through Poppler instead.
        "application/pdf" => match out_ext.as_str() {
            "txt" => convert_pdftotext(&app, &req).await?,
            other => {
                return Err(ConverterError::Unsupported(format!(
                    "PDF → .{} is not supported. LibreOffice opens PDFs in Draw, \
                     which cannot export text documents. Convert to TXT to extract the text.",
                    other
                )));
            }
        },

        // ── Plain text / Markdown / HTML ────────────────
        "text/plain" | "text/markdown" | "text/html" => {
            convert_text(&app, &req, &mime, &out_ext).await?;
        }

        _ => {
            return Err(ConverterError::Unsupported(format!(
                "Unrecognised MIME type: {}",
                mime
            )));
        }
    }

    emit_progress(&app, &req.job_id, 100.0, "done");
    Ok(())
}

#[cfg(test)]
mod option_tests {
    use super::*;

    fn req_with(pairs: &[(&str, &str)]) -> ConversionRequest {
        ConversionRequest {
            input:    PathBuf::from("in.mp4"),
            output:   PathBuf::from("out.mp4"),
            job_id:   "test".into(),
            ocr_lang: None,
            options:  pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            cancel:   std::sync::Arc::new(CancelToken::new()),
        }
    }

    #[test]
    fn a_fresh_token_is_not_cancelled_and_flips_once_cancelled() {
        let token = CancelToken::new();
        assert!(!token.is_cancelled());
        token.cancel();
        assert!(token.is_cancelled());
    }

    #[tokio::test]
    async fn cancelled_resolves_immediately_when_already_cancelled() {
        let token = CancelToken::new();
        token.cancel();
        // Would hang if the already-cancelled case were not short-circuited.
        tokio::time::timeout(std::time::Duration::from_secs(2), token.cancelled())
            .await
            .expect("cancelled() must return immediately for an already-cancelled token");
    }

    #[tokio::test]
    async fn cancelled_wakes_a_waiter_signalled_from_elsewhere() {
        let token = std::sync::Arc::new(CancelToken::new());
        let other = std::sync::Arc::clone(&token);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            other.cancel();
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), token.cancelled())
            .await
            .expect("a waiter must wake when another task cancels");
    }

    #[tokio::test]
    async fn a_cancelled_job_kills_the_process_it_is_waiting_on() {
        let token = std::sync::Arc::new(CancelToken::new());
        let other = std::sync::Arc::clone(&token);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            other.cancel();
        });

        // A command that would otherwise run far longer than the test.
        let mut cmd = Command::new("ping");
        cmd.args(["-n", "30", "127.0.0.1"]);

        let started = std::time::Instant::now();
        let result  = run_cancellable(cmd, &token).await;

        assert!(matches!(result, Err(ConverterError::Cancelled)));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "cancellation should return promptly, took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn missing_options_fall_back_to_defaults() {
        let req = req_with(&[]);
        assert_eq!(req.opt_u8("quality", 90), 90);
        assert!(!req.opt_bool("mute"));
        assert_eq!(req.opt_choice("preset", &["fast", "medium"], "medium"), "medium");
    }

    #[test]
    fn values_arrive_as_strings_and_are_parsed() {
        let req = req_with(&[("quality", "42"), ("mute", "true"), ("preset", "fast")]);
        assert_eq!(req.opt_u8("quality", 90), 42);
        assert!(req.opt_bool("mute"));
        assert_eq!(req.opt_choice("preset", &["fast", "medium"], "medium"), "fast");
    }

    /// Option values reach engine command lines, so anything not on the
    /// allow-list must be discarded rather than passed through.
    #[test]
    fn unexpected_choice_values_are_rejected() {
        let req = req_with(&[("preset", "medium; rm -rf /")]);
        assert_eq!(req.opt_choice("preset", &["fast", "medium"], "medium"), "medium");

        let junk = req_with(&[("quality", "not-a-number")]);
        assert_eq!(junk.opt_u8("quality", 90), 90);
    }

    #[test]
    fn quality_maps_onto_crf_and_a_slower_preset_is_honoured() {
        let hi = req_with(&[("quality", "90"), ("preset", "slow")]);
        let args = encoding_args("mp4", &hi);
        let crf = args.iter().position(|a| a == "-crf").map(|i| args[i + 1].clone());
        assert_eq!(crf.as_deref(), Some("16"), "quality 90 should map to CRF 16");
        assert!(args.windows(2).any(|w| w[0] == "-preset" && w[1] == "slow"));
    }

    #[test]
    fn scale_and_mute_reach_the_command_line() {
        let req  = req_with(&[("scale", "720"), ("mute", "true")]);
        let args = encoding_args("mp4", &req);
        assert!(args.iter().any(|a| a.contains("scale=-2:min(720")), "got {:?}", args);
        assert!(args.iter().any(|a| a == "-an"));
    }

    #[test]
    fn lossless_audio_ignores_bitrate() {
        let req  = req_with(&[("abr", "320")]);
        let args = encoding_args("flac", &req);
        assert!(!args.iter().any(|a| a == "-b:a"), "FLAC must not take a bitrate");
    }

    #[test]
    fn opus_bitrate_stays_within_the_codec_limit() {
        // libopus refuses anything above 256 kbit/s outright.
        let req  = req_with(&[("abr", "320")]);
        let args = encoding_args("opus", &req);
        let bitrate = args.iter().position(|a| a == "-b:a").map(|i| args[i + 1].clone());
        assert_eq!(bitrate.as_deref(), Some("256k"));
    }
}

#[cfg(test)]
mod engine_tests {
    use super::*;

    /// Engine discovery must never hand back a path that is not really there —
    /// especially the Poppler lookup, which globs winget's versioned layout.
    #[test]
    fn discovered_engines_exist_on_disk() {
        for (name, found) in [
            ("pdftotext", find_pdftotext()),
            ("pdftoppm",  find_pdftoppm()),
            ("tesseract", find_tesseract()),
            ("7-zip",     find_7zip()),
            ("calibre",   find_calibre()),
        ] {
            if let Some(path) = found {
                assert!(
                    Path::new(&path).exists(),
                    "{} resolved to a non-existent path: {}",
                    name,
                    path
                );
                eprintln!("{:>10}: {}", name, path);
            } else {
                eprintln!("{:>10}: not installed", name);
            }
        }
    }

    /// EPUB, AZW3 and CBZ are ZIP containers, so classification cannot be left
    /// to the container type — an e-book must never be treated as an archive.
    #[test]
    fn zip_based_ebooks_are_classified_as_books_not_archives() {
        for ext in ["epub", "azw3", "cbz", "mobi", "fb2"] {
            assert!(is_ebook_ext(ext), "{} should be an e-book", ext);
            assert!(!is_archive_ext(ext), "{} must not be treated as an archive", ext);
        }
        for ext in ["zip", "7z", "rar", "tar", "iso"] {
            assert!(is_archive_ext(ext), "{} should be an archive", ext);
            assert!(!is_ebook_ext(ext), "{} must not be treated as an e-book", ext);
        }
    }

    /// Formats `infer` cannot identify must still reach their engine. Detection
    /// runs after the extension checks precisely so FB2 and LIT are not
    /// rejected before Calibre sees them.
    #[test]
    fn formats_unknown_to_magic_byte_detection_still_route() {
        let scratch = std::env::temp_dir().join("uc-route-test");
        let _ = std::fs::create_dir_all(&scratch);
        let book = scratch.join("sample.fb2");
        std::fs::write(&book, b"<?xml version=\"1.0\"?><FictionBook/>").unwrap();

        // Magic bytes never identify this as a book: detection either fails
        // outright or reports the generic container type it happens to use.
        let detected = detect_format(&book).ok();
        eprintln!("  fb2 detected as: {:?}", detected);
        assert_ne!(
            detected.as_deref(),
            Some("application/epub+zip"),
            "detection must not be what classifies an e-book"
        );

        // The extension is what routes it, and it does so before detection runs.
        assert!(is_ebook_ext("fb2"));

        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// The bundled engines are fetched rather than committed, so a partial or
    /// missing bundle must be loud — an installer built without them would
    /// silently ship an app that only works on machines that already have the
    /// engines installed.
    #[test]
    fn bundled_engine_set_is_complete_when_present() {
        let expected = [
            "magick.exe",
            "7z.exe",
            "7z.dll",
            "poppler/pdftotext.exe",
            "poppler/pdftoppm.exe",
            "poppler/pdfinfo.exe",
        ];

        if !Path::new(DEV_ENGINES_DIR).exists() {
            eprintln!(
                "  engines not fetched — run scripts/fetch-engines.ps1 before building a release"
            );
            return;
        }

        for rel in expected {
            assert!(
                bundled(rel).is_some(),
                "bundled engine missing: {} (run scripts/fetch-engines.ps1)",
                rel
            );
        }
        eprintln!("  bundled engines: all {} present", expected.len());
    }

    #[test]
    fn user_tessdata_dir_is_only_used_when_it_holds_languages() {
        match user_tessdata_dir() {
            Some(dir) => {
                let has = std::fs::read_dir(&dir)
                    .unwrap()
                    .flatten()
                    .any(|e| e.path().extension().and_then(|x| x.to_str()) == Some("traineddata"));
                assert!(has, "returned a tessdata dir with no language packs");
                eprintln!("  tessdata: {} -> {:?}", dir.display(), list_ocr_languages());
            }
            None => eprintln!("  tessdata: no user directory"),
        }
    }
}

// ── E-books (Calibre) ─────────────────────────────────────

fn is_ebook_ext(ext: &str) -> bool {
    matches!(ext, "epub" | "mobi" | "azw" | "azw3" | "fb2" | "lit" | "pdb" | "cbz" | "cbr" | "lrf")
}

async fn convert_ebook(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
) -> Result<(), ConverterError> {
    let ebook_convert = find_calibre().ok_or_else(|| {
        ConverterError::EngineNotFound(
            "Calibre, whose ebook-convert tool handles EPUB, MOBI and AZW3".into(),
        )
    })?;

    emit_progress(app, &req.job_id, 20.0, "converting");

    // ebook-convert writes exactly the path it is given, so the collision-safe
    // output name is preserved.
    let mut cmd = Command::new(&ebook_convert);
    cmd.arg(req.input.to_string_lossy().as_ref())
        .arg(req.output.to_string_lossy().as_ref());

    let output = run_cancellable(cmd, &req.cancel).await?;

    emit_progress(app, &req.job_id, 90.0, "converting");

    if !output.status.success() {
        // Calibre reports the useful part on stdout, not stderr.
        let detail = last_lines(&String::from_utf8_lossy(&output.stderr), 2);
        let detail = if detail == "no error output" {
            last_lines(&String::from_utf8_lossy(&output.stdout), 2)
        } else {
            detail
        };
        return Err(ConverterError::Failed {
            code: output.status.code().unwrap_or(-1),
            stderr: detail,
        });
    }

    if !req.output.exists() {
        return Err(ConverterError::Failed {
            code: 0,
            stderr: "Calibre reported success but wrote no file. The book may be DRM-protected."
                .to_string(),
        });
    }

    Ok(())
}

// ── Archives (7-Zip) ──────────────────────────────────────

fn is_archive_ext(ext: &str) -> bool {
    matches!(
        ext,
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "iso" | "cab" | "wim"
    )
}

/// Convert one archive format to another by unpacking and repacking.
///
/// 7-Zip can read far more formats than it can write — RAR and ISO among them —
/// so the writable targets are deliberately limited to ZIP, 7z and TAR.
async fn convert_archive(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
    out_ext: &str,
) -> Result<(), ConverterError> {
    let seven_zip = find_7zip().ok_or_else(|| {
        ConverterError::EngineNotFound("7-Zip, which reads and writes archive formats".into())
    })?;

    if !matches!(out_ext, "zip" | "7z" | "tar") {
        return Err(ConverterError::Unsupported(format!(
            "Archives can be written as ZIP, 7z or TAR — not .{}. \
             7-Zip can read formats like RAR and ISO but cannot create them.",
            out_ext
        )));
    }

    let work_dir = scratch_dir(&req.job_id)?;
    let result = archive_passes(app, req, &seven_zip, out_ext, &work_dir).await;
    let _ = std::fs::remove_dir_all(&work_dir);
    result
}

async fn archive_passes(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
    seven_zip: &str,
    out_ext: &str,
    work_dir: &Path,
) -> Result<(), ConverterError> {
    let unpacked = work_dir.join("unpacked");
    std::fs::create_dir_all(&unpacked)?;

    emit_progress(app, &req.job_id, 15.0, "converting");

    // x preserves directory structure; e would flatten it.
    let mut extract = Command::new(seven_zip);
    extract.args([
        "x",
        req.input.to_string_lossy().as_ref(),
        &format!("-o{}", unpacked.to_string_lossy()),
        "-y",
    ]);
    let out = run_cancellable(extract, &req.cancel).await?;

    if !out.status.success() {
        return Err(ConverterError::Failed {
            code: out.status.code().unwrap_or(-1),
            stderr: last_lines(&String::from_utf8_lossy(&out.stdout), 3),
        });
    }

    let is_empty = std::fs::read_dir(&unpacked)?.next().is_none();
    if is_empty {
        return Err(ConverterError::Failed {
            code: 0,
            stderr: "The archive unpacked to nothing. It may be empty, corrupt, or password-protected."
                .to_string(),
        });
    }

    emit_progress(app, &req.job_id, 55.0, "converting");

    // -mx0 stores without compressing, -mx9 squeezes hardest.
    let level = req.opt_choice("level", &["0", "1", "5", "9"], "5");

    // Run from inside the unpacked directory and pass "*", so the archive holds
    // the contents rather than one nested folder.
    let mut pack = Command::new(seven_zip);
    pack.current_dir(&unpacked).args([
        "a",
        &format!("-t{}", out_ext),
        &format!("-mx{}", level),
        req.output.to_string_lossy().as_ref(),
        "*",
        "-y",
    ]);
    let out = run_cancellable(pack, &req.cancel).await?;

    emit_progress(app, &req.job_id, 92.0, "converting");

    if !out.status.success() {
        return Err(ConverterError::Failed {
            code: out.status.code().unwrap_or(-1),
            stderr: last_lines(&String::from_utf8_lossy(&out.stdout), 3),
        });
    }

    Ok(())
}

// ── Format Detection ──────────────────────────────────────

fn detect_format(path: &Path) -> Result<String, ConverterError> {
    use std::io::Read;
    let mut buf = [0u8; 4096];
    let n = std::fs::File::open(path)
        .map_err(ConverterError::Io)?
        .read(&mut buf)
        .map_err(ConverterError::Io)?;

    // Try infer (magic bytes)
    if let Some(kind) = infer::get(&buf[..n]) {
        return Ok(kind.mime_type().to_string());
    }

    // Fallback: guess from extension
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    let guessed = match ext.as_str() {
        "md" | "markdown" => "text/markdown",
        "txt"             => "text/plain",
        "html" | "htm"    => "text/html",
        "docx"            => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx"            => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx"            => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt"             => "application/vnd.oasis.opendocument.text",
        "ods"             => "application/vnd.oasis.opendocument.spreadsheet",
        "odp"             => "application/vnd.oasis.opendocument.presentation",
        "rtf"             => "application/rtf",
        "pdf"             => "application/pdf",
        _                 => return Err(ConverterError::DetectionFailed),
    };

    Ok(guessed.to_string())
}

// ── Engine helpers ────────────────────────────────────────

fn find_engine(candidates: &[&str], fallback_paths: &[&str]) -> Option<String> {
    // 1. Check PATH
    for name in candidates {
        if let Ok(path) = which::which(name) {
            return Some(path.to_string_lossy().to_string());
        }
    }
    // 2. Check explicit fallback paths (useful on Windows where installers don't always update PATH)
    for path in fallback_paths {
        if Path::new(path).exists() {
            return Some(path.to_string());
        }
    }
    None
}

// Installers frequently skip updating PATH on Windows, so every engine has an
// explicit fallback location. These are shared with the Engines page so the UI
// can never disagree with what the converter actually finds.

pub fn find_imagemagick() -> Option<String> {
    // A system install wins, so a user's own newer ImageMagick is respected;
    // the bundled copy guarantees the app still works with nothing installed.
    find_engine(
        &["magick", "convert"],
        &[
            r"C:\Program Files\ImageMagick-7.1.2-Q16\magick.exe",
            r"C:\Program Files\ImageMagick-7.1.1-Q16-HDRI\magick.exe",
            r"C:\Program Files\ImageMagick-7.1.1-Q16\magick.exe",
        ],
    )
    .or_else(|| bundled("magick.exe"))
}

pub fn find_ffmpeg() -> Option<String> {
    find_engine(&["ffmpeg"], &[])
}

pub fn find_libreoffice() -> Option<String> {
    find_engine(
        &["soffice", "libreoffice"],
        &[
            r"C:\Program Files\LibreOffice\program\soffice.exe",
            r"C:\Program Files (x86)\LibreOffice\program\soffice.exe",
        ],
    )
}

pub fn find_pandoc() -> Option<String> {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let candidate = format!(r"{}\Pandoc\pandoc.exe", local);
    find_engine(&["pandoc"], &[&candidate])
}

/// winget installs Poppler to a version-numbered directory and does not put it
/// on PATH, so the exact location has to be discovered rather than hard-coded.
fn find_winget_poppler(exe: &str) -> Option<String> {
    let local = std::env::var("LOCALAPPDATA").ok()?;
    let packages = PathBuf::from(local).join(r"Microsoft\WinGet\Packages");

    let mut found: Vec<PathBuf> = std::fs::read_dir(&packages)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.contains("Poppler"))
                .unwrap_or(false)
        })
        .flat_map(|pkg| std::fs::read_dir(pkg).into_iter().flatten().flatten())
        .map(|e| e.path().join("Library").join("bin").join(exe))
        .filter(|p| p.exists())
        .collect();

    // Several versions can coexist; the highest directory name is the newest.
    found.sort();
    found.pop().map(|p| p.to_string_lossy().to_string())
}

/// Poppler's build is preferred over the Xpdf one that ships with Git for
/// Windows: Xpdf mangles non-ASCII paths and defaults to Latin-1 output, both of
/// which matter for non-Latin documents.
pub fn find_pdftotext() -> Option<String> {
    find_winget_poppler("pdftotext.exe")
        .or_else(|| {
            find_engine(&[], &[r"C:\Program Files\poppler\bin\pdftotext.exe"])
        })
        .or_else(|| {
            find_engine(&["pdftotext"], &[r"C:\Program Files\Git\mingw64\bin\pdftotext.exe"])
        })
        .or_else(|| bundled("poppler/pdftotext.exe"))
}

/// Reports page count, so OCR progress can be a real fraction.
pub fn find_pdfinfo() -> Option<String> {
    find_winget_poppler("pdfinfo.exe")
        .or_else(|| find_engine(&["pdfinfo"], &[r"C:\Program Files\poppler\bin\pdfinfo.exe"]))
        .or_else(|| bundled("poppler/pdfinfo.exe"))
}

/// Renders PDF pages to images — the first half of the OCR pipeline.
pub fn find_pdftoppm() -> Option<String> {
    find_winget_poppler("pdftoppm.exe").or_else(|| {
        find_engine(
            &["pdftoppm"],
            &[
                r"C:\Program Files\poppler\bin\pdftoppm.exe",
                r"C:\Program Files\Git\mingw64\bin\pdftoppm.exe",
            ],
        )
    })
    .or_else(|| bundled("poppler/pdftoppm.exe"))
}

/// A user-writable language directory, so adding a language pack does not
/// require administrator rights to write into Program Files.
pub fn user_tessdata_dir() -> Option<PathBuf> {
    user_tessdata_candidates().into_iter().find(|d| dir_has_traineddata(d))
}

/// Every place a user-installed language pack might live. LOCALAPPDATA is the
/// normal answer, but it is not guaranteed to be set in every process
/// environment, so USERPROFILE gives a second route to the same folder.
fn user_tessdata_candidates() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        // The app's own data directory, named after the bundle identifier.
        // Preferred because it is the one folder the app is guaranteed to be
        // able to read: a hand-made folder alongside it proved invisible to the
        // app process even though the shell could see it.
        dirs.push(
            PathBuf::from(&local)
                .join(APP_IDENTIFIER)
                .join("tessdata"),
        );
        dirs.push(PathBuf::from(&local).join("UltimateConverter").join("tessdata"));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        dirs.push(
            PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("UltimateConverter")
                .join("tessdata"),
        );
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        dirs.push(
            PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join(APP_IDENTIFIER)
                .join("tessdata"),
        );
    }

    dirs
}

fn dir_has_traineddata(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries.flatten().any(|e| {
                e.path().extension().and_then(|x| x.to_str()) == Some("traineddata")
            })
        })
        .unwrap_or(false)
}

/// The folder this app looks in for language packs — shown to the user so
/// adding a language does not require guessing where it goes.
pub fn recommended_tessdata_dir() -> Option<PathBuf> {
    user_tessdata_dir().or_else(|| user_tessdata_candidates().into_iter().next())
}

pub fn find_tesseract() -> Option<String> {
    find_engine(
        &["tesseract"],
        &[
            r"C:\Program Files\Tesseract-OCR\tesseract.exe",
            r"C:\Program Files (x86)\Tesseract-OCR\tesseract.exe",
        ],
    )
}

/// Language packs Tesseract actually has installed.
pub fn list_ocr_languages() -> Vec<String> {
    let Some(tesseract) = find_tesseract() else {
        return vec![];
    };
    let mut cmd = std::process::Command::new(tesseract);
    if let Some(dir) = user_tessdata_dir() {
        cmd.arg("--tessdata-dir").arg(dir);
    }
    cmd.arg("--list-langs");
    let Ok(out) = cmd.output() else {
        return vec![];
    };
    // The first line is a header; the rest are language codes.
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .map(str::to_string)
        .collect()
}

pub fn find_7zip() -> Option<String> {
    find_engine(
        &["7z", "7za"],
        &[
            r"C:\Program Files\7-Zip\7z.exe",
            r"C:\Program Files (x86)\7-Zip\7z.exe",
        ],
    )
    .or_else(|| bundled("7z.exe"))
}

/// Calibre's CLI converter. The GUI installer does not add it to PATH.
pub fn find_calibre() -> Option<String> {
    find_engine(
        &["ebook-convert"],
        &[
            r"C:\Program Files\Calibre2\ebook-convert.exe",
            r"C:\Program Files\Calibre\ebook-convert.exe",
            r"C:\Program Files (x86)\Calibre2\ebook-convert.exe",
        ],
    )
}

/// Any typesetter Pandoc can drive to produce a PDF directly.
pub fn find_pdf_typesetter() -> Option<String> {
    find_engine(
        &["pdflatex", "xelatex", "lualatex", "tectonic", "typst", "wkhtmltopdf"],
        &[],
    )
}

// ── ImageMagick ───────────────────────────────────────────

async fn convert_image(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
) -> Result<(), ConverterError> {
    let magick = find_imagemagick()
        .ok_or_else(|| ConverterError::EngineNotFound("ImageMagick (magick)".into()))?;

    emit_progress(app, &req.job_id, 20.0, "converting");

    let mut args: Vec<String> = vec![req.input.to_string_lossy().to_string()];

    args.push("-quality".into());
    args.push(req.opt_u8("quality", 90).clamp(1, 100).to_string());

    // "50" means half size; "1920" means fit inside that width. `>` keeps
    // ImageMagick from upscaling anything already smaller.
    match req.opt("resize") {
        Some("original") | None => {}
        Some(v) if v.chars().all(|c| c.is_ascii_digit()) && !v.is_empty() => {
            args.push("-resize".into());
            args.push(match v {
                "25" | "50" | "75" => format!("{}%", v),
                width => format!("{}x{}>", width, width),
            });
        }
        Some(_) => {}
    }

    // Drops EXIF, including GPS coordinates — a privacy win, not just bytes.
    if req.opt_bool("strip") {
        args.push("-strip".into());
    }

    args.push(req.output.to_string_lossy().to_string());

    let mut cmd = Command::new(&magick);
    cmd.args(&args);
    let output = run_cancellable(cmd, &req.cancel).await?;

    emit_progress(app, &req.job_id, 90.0, "converting");

    if output.status.success() {
        Ok(())
    } else {
        Err(ConverterError::Failed {
            code:   output.status.code().unwrap_or(-1),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        })
    }
}

// ── FFmpeg (Video / Audio) with real progress ──────────────

async fn get_media_duration(path: &str) -> Option<f64> {
    let ffprobe = find_engine(&["ffprobe"], &[])?;
    let out = tokio::process::Command::new(&ffprobe)
        .args([
            "-v", "quiet",
            "-print_format", "json",
            "-show_format",
            path,
        ])
        .output()
        .await
        .ok()?;

    let json: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    json["format"]["duration"]
        .as_str()?
        .parse::<f64>()
        .ok()
}

/// Per-container encoding settings derived from the 1–100 quality slider.
///
/// Without these, FFmpeg falls back to its own defaults — x264 at CRF 23 — which
/// visibly degrades the source. The mapping targets CRF 14 (best) to 30 (small),
/// so the default of 90 lands on CRF 16: effectively indistinguishable from the
/// input for most footage.
///
/// Codec choice is container-driven, not one-size-fits-all: putting H.264 in a
/// .webm produces a file nothing will play.
fn encoding_args(out_ext: &str, req: &ConversionRequest) -> Vec<String> {
    let q = req.opt_u8("quality", 90).clamp(1, 100) as f32;

    let crf = (30.0 - (q / 100.0) * 16.0).round() as i32;

    // Audio targets carry an explicit bitrate; video derives one from quality.
    let abr = match req.opt("abr").and_then(|v| v.parse::<i32>().ok()) {
        Some(v) => v.clamp(64, 320),
        None => (128.0 + (q / 100.0) * 192.0).round().clamp(64.0, 320.0) as i32,
    };
    // libopus rejects anything above 256 kbit/s outright rather than clamping.
    let abr_opus = abr.min(256);

    let preset = req.opt_choice("preset", &["veryfast", "fast", "medium", "slow"], "medium");

    let s = |v: &str| v.to_string();

    // Scale to a target height, keeping aspect ratio. -2 keeps the width even,
    // which H.264 requires; `min(iw,...)` avoids upscaling smaller sources.
    let mut extra: Vec<String> = Vec::new();
    if let Some(h) = req.opt("scale").and_then(|v| v.parse::<u32>().ok()) {
        extra.push(s("-vf"));
        extra.push(format!("scale=-2:min({}\\,ih)", h));
    }
    if req.opt_bool("mute") {
        extra.push(s("-an"));
    }

    let with_extra = |mut base: Vec<String>| -> Vec<String> {
        base.extend(extra.iter().cloned());
        base
    };

    match out_ext {
        "mp4" | "m4v" | "mov" => with_extra(vec![
            s("-c:v"), s("libx264"), s("-crf"), crf.to_string(),
            s("-preset"), s(preset), s("-pix_fmt"), s("yuv420p"),
            s("-c:a"), s("aac"), s("-b:a"), format!("{}k", abr),
            // Lets the file start playing before it is fully downloaded.
            s("-movflags"), s("+faststart"),
        ]),
        "mkv" => with_extra(vec![
            s("-c:v"), s("libx264"), s("-crf"), crf.to_string(),
            s("-preset"), s(preset), s("-pix_fmt"), s("yuv420p"),
            s("-c:a"), s("aac"), s("-b:a"), format!("{}k", abr),
        ]),
        "webm" => with_extra(vec![
            s("-c:v"), s("libvpx-vp9"), s("-crf"), crf.to_string(), s("-b:v"), s("0"),
            s("-c:a"), s("libopus"), s("-b:a"), format!("{}k", abr_opus),
        ]),
        "avi" => with_extra(vec![
            s("-c:v"), s("mpeg4"), s("-vtag"), s("xvid"), s("-qscale:v"), s("3"),
            s("-c:a"), s("libmp3lame"), s("-q:a"), s("2"),
        ]),
        // Audio-only targets: drop the video stream. FLAC and WAV are lossless,
        // so bitrate does not apply to them.
        "mp3"         => vec![s("-vn"), s("-c:a"), s("libmp3lame"), s("-b:a"), format!("{}k", abr)],
        "m4a" | "aac" => vec![s("-vn"), s("-c:a"), s("aac"), s("-b:a"), format!("{}k", abr)],
        "ogg"         => vec![s("-vn"), s("-c:a"), s("libvorbis"), s("-b:a"), format!("{}k", abr)],
        "opus"        => vec![s("-vn"), s("-c:a"), s("libopus"), s("-b:a"), format!("{}k", abr_opus)],
        "flac"        => vec![s("-vn"), s("-c:a"), s("flac")],
        "wav"         => vec![s("-vn"), s("-c:a"), s("pcm_s16le")],
        _ => with_extra(vec![]),
    }
}

/// FFmpeg and friends can emit walls of text; keep the tail, which is where the
/// actual reason lives, so the UI has something readable to show.
fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !is_engine_noise(l))
        .collect();
    if lines.is_empty() {
        return "no error output".to_string();
    }
    lines[lines.len().saturating_sub(n)..].join(" | ")
}

/// LibreOffice writes Python bootstrap warnings to stderr on every single run,
/// including successful ones. Left in, they crowd out the actual failure reason
/// in the one line of error text the UI has room for.
fn is_engine_noise(line: &str) -> bool {
    line.contains("Could not find platform independent libraries")
        || line.contains("Could not find platform dependent libraries")
        || line.contains("Consider setting $PYTHONHOME")
        || line.contains("Python path configuration")
        || line.contains("Fontconfig")
}

/// Run FFmpeg, streaming `-progress` output onto a slice of the progress bar.
///
/// `base` and `span` let a multi-pass conversion map each pass onto its own
/// portion — a GIF's palette pass owns 2–45%, the encode owns 45–95%.
async fn run_ffmpeg_streaming(
    app: &tauri::AppHandle,
    job_id: &str,
    ffmpeg: &str,
    args: &[String],
    duration: f64,
    base: f64,
    span: f64,
    cancel: &CancelToken,
) -> Result<(), ConverterError> {
    if cancel.is_cancelled() {
        return Err(ConverterError::Cancelled);
    }

    let mut child = Command::new(ffmpeg)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    // Drain stderr on its own task. FFmpeg blocks once the pipe buffer fills,
    // so reading it only after the process exits can deadlock the conversion —
    // and leaves us with an empty error message when it doesn't.
    let stderr_handle = child.stderr.take();
    let stderr_task = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut buf = String::new();
        if let Some(mut se) = stderr_handle {
            let _ = se.read_to_string(&mut buf).await;
        }
        buf
    });

    if let Some(stdout) = child.stdout.take() {
        let mut lines = BufReader::new(stdout).lines();
        loop {
            let line = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    let _ = child.kill().await;
                    return Err(ConverterError::Cancelled);
                }
                next = lines.next_line() => match next {
                    Ok(Some(l)) => l,
                    _ => break,
                },
            };

            if let Some(rest) = line.strip_prefix("out_time_us=") {
                if let Ok(us) = rest.trim().parse::<f64>() {
                    let pct = if duration > 0.0 {
                        base + (us / (duration * 1_000_000.0) * span).clamp(0.0, span)
                    } else {
                        base + span / 2.0
                    };
                    emit_progress(app, job_id, pct, "converting");
                }
            }
        }
    }

    let status = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            let _ = child.kill().await;
            return Err(ConverterError::Cancelled);
        }
        s = child.wait() => s?,
    };
    let stderr_buf = stderr_task.await.unwrap_or_default();

    if status.success() {
        Ok(())
    } else {
        Err(ConverterError::Failed {
            code:   status.code().unwrap_or(-1),
            stderr: last_lines(&stderr_buf, 3),
        })
    }
}

async fn convert_ffmpeg(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
) -> Result<(), ConverterError> {
    let ffmpeg = find_ffmpeg()
        .ok_or_else(|| ConverterError::EngineNotFound("FFmpeg".into()))?;

    let input_str  = req.input.to_string_lossy().to_string();
    let output_str = req.output.to_string_lossy().to_string();

    let out_ext = req
        .output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    // Duration drives the progress fraction; absent, the bar parks mid-way.
    let duration = get_media_duration(&input_str).await.unwrap_or(0.0);

    emit_progress(app, &req.job_id, 2.0, "converting");

    // Animated GIF is not just another codec — it needs its own two-pass path.
    if out_ext == "gif" {
        return convert_to_gif(app, req, &ffmpeg, &input_str, &output_str, duration).await;
    }

    // Global options first, then the input, then per-codec encoding options,
    // then the output path.
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-loglevel".into(),
        "error".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-i".into(),
        input_str.clone(),
    ];
    args.extend(encoding_args(&out_ext, req));
    args.push(output_str.clone());

    run_ffmpeg_streaming(app, &req.job_id, &ffmpeg, &args, duration, 2.0, 94.0, &req.cancel).await
}

/// Video to animated GIF, using the two-pass palette method.
///
/// GIF is limited to 256 colours. Letting FFmpeg pick them with its default
/// palette produces heavy banding and a needlessly large file; generating a
/// palette from the actual footage first, then dithering against it, is
/// dramatically better on both counts for the same input.
async fn convert_to_gif(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
    ffmpeg: &str,
    input: &str,
    output: &str,
    duration: f64,
) -> Result<(), ConverterError> {
    let fps = req.opt_choice("fps", &["8", "10", "12", "15", "20", "24"], "12");

    // Width in pixels; -1 keeps the aspect ratio. Lanczos resampling keeps text
    // and UI edges legible, which matters for screen recordings.
    let scale = match req.opt("width").and_then(|v| v.parse::<u32>().ok()) {
        Some(w) => format!(",scale={}:-1:flags=lanczos", w),
        None => String::new(),
    };
    let filters = format!("fps={}{}", fps, scale);

    let work_dir = scratch_dir(&req.job_id)?;
    let result = gif_passes(app, req, ffmpeg, input, output, duration, &filters, &work_dir).await;
    let _ = std::fs::remove_dir_all(&work_dir);
    result
}

#[allow(clippy::too_many_arguments)]
async fn gif_passes(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
    ffmpeg: &str,
    input: &str,
    output: &str,
    duration: f64,
    filters: &str,
    work_dir: &Path,
) -> Result<(), ConverterError> {
    let palette = work_dir.join("palette.png");
    let palette_str = palette.to_string_lossy().to_string();

    // Pass 1 — derive a 256-colour palette from the footage itself.
    // stats_mode=diff weights colours in moving areas, which suits screen
    // recordings where most of the frame is static.
    let pass1: Vec<String> = vec![
        "-y".into(), "-loglevel".into(), "error".into(),
        "-progress".into(), "pipe:1".into(),
        "-i".into(), input.to_string(),
        "-vf".into(), format!("{},palettegen=stats_mode=diff", filters),
        palette_str.clone(),
    ];
    run_ffmpeg_streaming(app, &req.job_id, ffmpeg, &pass1, duration, 2.0, 43.0, &req.cancel).await?;

    if !palette.exists() {
        return Err(ConverterError::Failed {
            code:   0,
            stderr: "Could not build a colour palette from this video.".to_string(),
        });
    }

    // Pass 2 — encode against that palette.
    let loop_flag = if req.opt("loop").map(|v| v == "false").unwrap_or(false) {
        "-1" // play once
    } else {
        "0"  // loop forever
    };

    let pass2: Vec<String> = vec![
        "-y".into(), "-loglevel".into(), "error".into(),
        "-progress".into(), "pipe:1".into(),
        "-i".into(), input.to_string(),
        "-i".into(), palette_str,
        "-lavfi".into(),
        format!("{} [x]; [x][1:v] paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle", filters),
        "-loop".into(), loop_flag.into(),
        output.to_string(),
    ];
    run_ffmpeg_streaming(app, &req.job_id, ffmpeg, &pass2, duration, 45.0, 50.0, &req.cancel).await
}

// ── LibreOffice ───────────────────────────────────────────

async fn convert_libreoffice(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
) -> Result<(), ConverterError> {
    let soffice = find_libreoffice()
        .ok_or_else(|| ConverterError::EngineNotFound("LibreOffice (soffice)".into()))?;

    emit_progress(app, &req.job_id, 10.0, "converting");

    let out_ext = req
        .output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("pdf")
        .to_string();

    // LibreOffice ignores the output filename — it always writes
    // <input-stem>.<ext> into --outdir, overwriting whatever is already there.
    // Give it a private scratch directory, then move the result to the
    // collision-safe path the caller picked.
    let work_dir = scratch_dir(&req.job_id)?;

    emit_progress(app, &req.job_id, 30.0, "converting");

    let result =
        libreoffice_convert(&soffice, &req.input, &out_ext, &req.output, &work_dir, &req.cancel)
            .await;

    let _ = std::fs::remove_dir_all(&work_dir);

    emit_progress(app, &req.job_id, 90.0, "converting");
    result
}

/// Remove scratch directories left behind by jobs that never finished.
///
/// A killed or crashed conversion never reaches its own cleanup, and an
/// interrupted OCR run can strand a gigabyte of page images. Safe to call at
/// startup, when no job can be using one.
pub fn clean_stale_scratch_dirs() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        let is_ours = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.starts_with("ultimate-converter-"))
            .unwrap_or(false);
        if is_ours && path.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// Create a private scratch directory for a job, clearing any stale one.
fn scratch_dir(job_id: &str) -> Result<PathBuf, ConverterError> {
    let dir = std::env::temp_dir()
        .join(format!("ultimate-converter-{}", sanitize_job_id(job_id)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

async fn libreoffice_convert(
    soffice: &str,
    input: &Path,
    out_ext: &str,
    final_output: &Path,
    work_dir: &Path,
    cancel: &CancelToken,
) -> Result<(), ConverterError> {
    let mut cmd = Command::new(soffice);
    cmd.args([
        "--headless",
        "--convert-to",
        out_ext,
        "--outdir",
        work_dir.to_string_lossy().as_ref(),
        input.to_string_lossy().as_ref(),
    ]);
    let output = run_cancellable(cmd, cancel).await?;

    if !output.status.success() {
        return Err(ConverterError::Failed {
            code:   output.status.code().unwrap_or(-1),
            stderr: last_lines(&String::from_utf8_lossy(&output.stderr), 3),
        });
    }

    // LibreOffice exits 0 even when it converted nothing, so trusting the exit
    // code alone reports success for a file that was never written.
    let produced = std::fs::read_dir(work_dir)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_file())
        .ok_or_else(|| ConverterError::Failed {
            code:   0,
            stderr: format!(
                "LibreOffice reported success but produced no .{} file. \
                 The input may be corrupt, password-protected, or unsupported for this target.",
                out_ext
            ),
        })?;

    move_file(&produced, final_output)
}

/// The job id arrives from the frontend and is used as a directory name.
fn sanitize_job_id(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "job".to_string()
    } else {
        cleaned
    }
}

/// `rename` fails across volumes (temp is usually on C:, output often is not),
/// so fall back to copy-and-delete.
fn move_file(from: &Path, to: &Path) -> Result<(), ConverterError> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    std::fs::copy(from, to)?;
    let _ = std::fs::remove_file(from);
    Ok(())
}

// ── PDF text extraction (Poppler) ─────────────────────────

async fn convert_pdftotext(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
) -> Result<(), ConverterError> {
    let work_dir = scratch_dir(&req.job_id)?;
    let result = pdf_to_text(app, req, &work_dir).await;
    let _ = std::fs::remove_dir_all(&work_dir);
    result
}

/// Two-stage extraction: read the embedded text layer if there is one, and fall
/// back to OCR when there is not. A scanned PDF has no text to read, so without
/// the second stage the only honest answer is an error.
async fn pdf_to_text(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
    work_dir: &Path,
) -> Result<(), ConverterError> {
    let staged_in = work_dir.join("input.pdf");
    std::fs::copy(&req.input, &staged_in)?;

    if let Some(pdftotext) = find_pdftotext() {
        emit_progress(app, &req.job_id, 15.0, "converting");
        if let Some(text) = extract_text_layer(&pdftotext, work_dir, &req.cancel).await? {
            std::fs::write(&req.output, text)?;
            emit_progress(app, &req.job_id, 95.0, "converting");
            return Ok(());
        }
    }

    ocr_pdf(app, req, work_dir).await
}

/// Returns the extracted text, or None when the PDF has no text layer.
async fn extract_text_layer(
    pdftotext: &str,
    work_dir: &Path,
    cancel: &CancelToken,
) -> Result<Option<String>, ConverterError> {
    let staged_out = work_dir.join("layer.txt");

    // Relative, ASCII names: the common Windows build is Xpdf, which opens files
    // through ANSI APIs and cannot see a path containing non-ASCII characters.
    let mut cmd = Command::new(pdftotext);
    cmd.current_dir(work_dir).args(["-enc", "UTF-8", "input.pdf", "layer.txt"]);
    let output = run_cancellable(cmd, cancel).await?;

    if !output.status.success() || !staged_out.exists() {
        return Ok(None);
    }

    let text = String::from_utf8_lossy(&std::fs::read(&staged_out)?).into_owned();

    // A PDF without a text layer still "succeeds" here, producing page-shaped
    // whitespace and form feeds. Letters are the only reliable signal.
    if text.chars().any(|c| c.is_alphanumeric()) {
        Ok(Some(text))
    } else {
        Ok(None)
    }
}

/// Render each page to a 300-DPI image, then OCR the images and join the pages.
async fn ocr_pdf(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
    work_dir: &Path,
) -> Result<(), ConverterError> {
    let pdftoppm = find_pdftoppm().ok_or_else(|| {
        ConverterError::EngineNotFound(
            "Poppler (pdftoppm). This PDF has no text layer, so its pages must be rendered \
             to images before they can be read"
                .into(),
        )
    })?;

    let tesseract = find_tesseract().ok_or_else(|| {
        ConverterError::EngineNotFound(
            "Tesseract OCR. This PDF is scanned images with no text layer, which can only be \
             read by optical character recognition"
                .into(),
        )
    })?;

    // Reaches Tesseract as a command-line argument; keep it to codes only.
    let lang: String = req
        .ocr_lang
        .as_deref()
        .unwrap_or("eng")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '_')
        .take(64)
        .collect();
    let lang = if lang.is_empty() { "eng".to_string() } else { lang };

    // Page count up front, so progress is real rather than a guess.
    let total_pages = match find_pdfinfo() {
        Some(pdfinfo) => pdf_page_count(&pdfinfo, work_dir).await,
        None => None,
    };

    emit_progress_detail(
        app,
        &req.job_id,
        20.0,
        "ocr",
        total_pages.map(|t| format!("0 / {} pages", t)),
    );

    // One page at a time: render it, read it, delete it.
    //
    // Rendering the whole document first meant a 1,000-page scan sat at 20% for
    // twenty minutes while filling the temp directory with gigabytes of PNGs
    // before a single character was recognised. Streaming keeps peak disk usage
    // at one page and moves the progress bar from the first page onward.
    let mut combined    = String::new();
    let mut page_no     = 1usize;
    let mut pages_done  = 0usize;

    loop {
        if let Some(total) = total_pages {
            if page_no > total {
                break;
            }
        }

        // Stop on a page boundary and keep what has been read. Cancelling an
        // hour-long scan should not discard the hour.
        if req.cancel.is_cancelled() {
            if pages_done == 0 {
                return Err(ConverterError::Cancelled);
            }
            break;
        }

        let page_arg = page_no.to_string();
        let mut render_cmd = Command::new(&pdftoppm);
        render_cmd.current_dir(work_dir).args([
            "-r", "300", "-png",
            "-f", &page_arg, "-l", &page_arg,
            "input.pdf", "page",
        ]);
        // Cancelling mid-page must not discard the pages already read, so
        // `?` would be wrong here: it would carry Cancelled past the
        // accumulated text and out of the function before anything is written.
        let render = match run_cancellable(render_cmd, &req.cancel).await {
            Ok(out) => out,
            Err(ConverterError::Cancelled) if pages_done > 0 => break,
            Err(e) => return Err(e),
        };

        if !render.status.success() {
            if page_no == 1 {
                return Err(ConverterError::Failed {
                    code:   render.status.code().unwrap_or(-1),
                    stderr: last_lines(&String::from_utf8_lossy(&render.stderr), 3),
                });
            }
            break; // Ran past the last page.
        }

        let Some(page_png) = take_rendered_page(work_dir)? else {
            break; // No image produced: past the end of the document.
        };

        if req.cancel.is_cancelled() && pages_done > 0 {
            let _ = std::fs::remove_file(&page_png);
            break;
        }

        let page_name = page_png.file_name().unwrap_or_default().to_string_lossy().to_string();
        let stem      = format!("ocr-{}", page_no);

        let mut cmd = Command::new(&tesseract);
        cmd.current_dir(work_dir);
        // --tessdata-dir must precede the positional arguments. Placed after
        // them, Tesseract silently ignores it and reads the system directory
        // instead, so a language installed here would appear to be missing.
        if let Some(dir) = user_tessdata_dir() {
            cmd.arg("--tessdata-dir").arg(dir);
        }
        // No "txt" config argument: .txt is the default output, and that config
        // lives in the system tessdata folder, which a custom dir does not have.
        cmd.args([&page_name, &stem, "-l", &lang]);
        let out = match run_cancellable(cmd, &req.cancel).await {
            Ok(out) => out,
            Err(ConverterError::Cancelled) if pages_done > 0 => {
                let _ = std::fs::remove_file(&page_png);
                break;
            }
            Err(e) => {
                let _ = std::fs::remove_file(&page_png);
                return Err(e);
            }
        };

        // Reclaim the page image immediately rather than at the end.
        let _ = std::fs::remove_file(&page_png);

        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            // The most common failure by far is a language pack that was never
            // installed; Tesseract's own wording for it is not obvious.
            if stderr.contains("Failed loading language") || stderr.contains("Could not initialize tesseract") {
                return Err(ConverterError::Failed {
                    code:   out.status.code().unwrap_or(-1),
                    stderr: format!(
                        "Tesseract has no '{}' language pack. Drop {}.traineddata into {} \
                         — that folder needs no administrator rights.",
                        lang,
                        lang,
                        recommended_tessdata_dir()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "the app's tessdata folder".into())
                    ),
                });
            }
            return Err(ConverterError::Failed {
                code:   out.status.code().unwrap_or(-1),
                stderr: last_lines(&stderr, 3),
            });
        }

        let page_txt = work_dir.join(format!("{}.txt", stem));
        if let Ok(bytes) = std::fs::read(&page_txt) {
            combined.push_str(&String::from_utf8_lossy(&bytes));
            combined.push('\n');
        }
        let _ = std::fs::remove_file(&page_txt);

        pages_done += 1;
        page_no    += 1;

        let percent = match total_pages {
            Some(total) if total > 0 => 20.0 + (pages_done as f64 / total as f64) * 75.0,
            // Unknown length: approach 95% without ever claiming to arrive.
            _ => 95.0 - 75.0 / (1.0 + pages_done as f64 / 10.0),
        };
        let detail = match total_pages {
            Some(total) => format!("{} / {} pages", pages_done, total),
            None => format!("{} pages read", pages_done),
        };
        emit_progress_detail(app, &req.job_id, percent, "ocr", Some(detail));
    }

    if pages_done == 0 {
        return Err(ConverterError::Failed {
            code:   0,
            stderr: "Could not render any pages from this PDF.".to_string(),
        });
    }

    if !combined.chars().any(|c| c.is_alphanumeric()) {
        return Err(ConverterError::Failed {
            code:   0,
            stderr: format!(
                "OCR ran over {} page(s) but recognised no text.                  The scan may be too low-resolution, or '{}' may be the wrong language.",
                pages_done, lang
            ),
        });
    }

    std::fs::write(&req.output, combined)?;
    Ok(())
}

/// Claims the single page image pdftoppm just wrote, whatever it named it.
fn take_rendered_page(work_dir: &Path) -> Result<Option<PathBuf>, ConverterError> {
    Ok(std::fs::read_dir(work_dir)?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("page-") && n.ends_with(".png"))
                .unwrap_or(false)
        }))
}

async fn pdf_page_count(pdfinfo: &str, work_dir: &Path) -> Option<usize> {
    let out = Command::new(pdfinfo)
        .current_dir(work_dir)
        .arg("input.pdf")
        .output()
        .await
        .ok()?;

    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("Pages:"))
        .and_then(|rest| rest.trim().parse().ok())
}

// ── Text / Markdown / HTML routing ────────────────────────

/// Targeting PDF from a text format is the interesting case: Pandoc cannot
/// write PDF without a LaTeX typesetter, but LibreOffice can, and is far more
/// likely to already be installed. Prefer it.
async fn convert_text(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
    mime: &str,
    out_ext: &str,
) -> Result<(), ConverterError> {
    if out_ext != "pdf" {
        return convert_pandoc(app, req).await;
    }

    let soffice = find_libreoffice();

    // Markdown must go through Pandoc first — handed straight to LibreOffice it
    // would be rendered as literal `#` and `*` characters.
    if mime == "text/markdown" {
        return match soffice {
            Some(so) => convert_markdown_to_pdf(app, req, &so).await,
            None => convert_pandoc(app, req).await,
        };
    }

    match soffice {
        Some(_) => convert_libreoffice(app, req).await,
        None => convert_pandoc(app, req).await,
    }
}

/// Markdown → DOCX (Pandoc) → PDF (LibreOffice). Produces a formatted PDF with
/// no LaTeX toolchain installed.
async fn convert_markdown_to_pdf(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
    soffice: &str,
) -> Result<(), ConverterError> {
    let pandoc = find_pandoc().ok_or_else(|| ConverterError::EngineNotFound("Pandoc".into()))?;

    let work_dir = scratch_dir(&req.job_id)?;
    let result = markdown_to_pdf_inner(app, req, soffice, &pandoc, &work_dir).await;
    let _ = std::fs::remove_dir_all(&work_dir);
    result
}

async fn markdown_to_pdf_inner(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
    soffice: &str,
    pandoc: &str,
    work_dir: &Path,
) -> Result<(), ConverterError> {
    let intermediate = work_dir.join("step.docx");

    emit_progress(app, &req.job_id, 25.0, "converting");

    let mut cmd = Command::new(pandoc);
    cmd.arg(req.input.to_string_lossy().as_ref())
        .arg("-o")
        .arg(intermediate.to_string_lossy().as_ref());
    let output = run_cancellable(cmd, &req.cancel).await?;

    if !output.status.success() {
        return Err(ConverterError::Failed {
            code:   output.status.code().unwrap_or(-1),
            stderr: last_lines(&String::from_utf8_lossy(&output.stderr), 3),
        });
    }

    emit_progress(app, &req.job_id, 60.0, "converting");

    let lo_dir = work_dir.join("pdf");
    std::fs::create_dir_all(&lo_dir)?;
    libreoffice_convert(soffice, &intermediate, "pdf", &req.output, &lo_dir, &req.cancel).await
}

// ── Pandoc ────────────────────────────────────────────────

async fn convert_pandoc(
    app: &tauri::AppHandle,
    req: &ConversionRequest,
) -> Result<(), ConverterError> {
    let pandoc = find_pandoc().ok_or_else(|| ConverterError::EngineNotFound("Pandoc".into()))?;

    // Pandoc cannot write PDF on its own — it shells out to a typesetter. Say so
    // up front rather than surfacing a wall of LaTeX errors.
    let out_ext = req
        .output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    if out_ext == "pdf" && find_pdf_typesetter().is_none() {
        return Err(ConverterError::EngineNotFound(
            "LibreOffice or a PDF typesetter. Installing LibreOffice is the easiest fix — \
             it converts text to PDF with no LaTeX toolchain"
                .into(),
        ));
    }

    emit_progress(app, &req.job_id, 20.0, "converting");

    let mut cmd = Command::new(&pandoc);
    cmd.args([
        req.input.to_string_lossy().as_ref(),
        "-o",
        req.output.to_string_lossy().as_ref(),
    ]);
    let output = run_cancellable(cmd, &req.cancel).await?;

    emit_progress(app, &req.job_id, 90.0, "converting");

    if output.status.success() {
        Ok(())
    } else {
        Err(ConverterError::Failed {
            code:   output.status.code().unwrap_or(-1),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        })
    }
}