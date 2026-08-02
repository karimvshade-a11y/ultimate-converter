mod converter;

use converter::{CancelToken, ConversionRequest};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Cancellation tokens for jobs that are currently running.
///
/// A job registers on start and removes itself on finish, so the map only ever
/// holds live work and `cancel_job` on a finished id is simply a no-op.
#[derive(Default)]
struct JobRegistry {
    running: Mutex<HashMap<String, Arc<CancelToken>>>,
}

impl JobRegistry {
    fn register(&self, job_id: &str) -> Arc<CancelToken> {
        let token = Arc::new(CancelToken::new());
        if let Ok(mut map) = self.running.lock() {
            map.insert(job_id.to_string(), Arc::clone(&token));
        }
        token
    }

    fn finish(&self, job_id: &str) {
        if let Ok(mut map) = self.running.lock() {
            map.remove(job_id);
        }
    }

    fn cancel(&self, job_id: &str) -> bool {
        let token = self.running.lock().ok().and_then(|m| m.get(job_id).cloned());
        match token {
            Some(t) => {
                t.cancel();
                true
            }
            None => false,
        }
    }

    fn cancel_all(&self) -> usize {
        let tokens: Vec<Arc<CancelToken>> = self
            .running
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        for t in &tokens {
            t.cancel();
        }
        tokens.len()
    }
}

/// Pick an output path that never clobbers an existing file.
///
/// `photo.jpg` → PNG becomes `photo.png`, or `photo (1).png` if that is taken.
/// This also covers converting a file to its own format: the input already
/// exists, so the candidate is skipped and we never read and write one path.
fn unique_output_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{}.{}", stem, ext));
    if !first.exists() {
        return first;
    }
    for n in 1..10_000 {
        let candidate = dir.join(format!("{} ({}).{}", stem, n, ext));
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

// ── Commands ─────────────────────────────────────────────

/// Open a native file-picker and return the selected file paths.
#[tauri::command]
async fn pick_files() -> Result<Vec<String>, String> {
    let handles = rfd::AsyncFileDialog::new()
        .add_filter(
            "All Supported",
            &[
                // Images
                "png", "jpg", "jpeg", "webp", "tiff", "tif", "bmp", "gif", "heic", "avif",
                // Video
                "mp4", "mkv", "mov", "avi", "webm", "m4v", "flv", "wmv",
                // Audio
                "mp3", "wav", "flac", "aac", "ogg", "m4a", "wma", "opus",
                // Documents
                "docx", "doc", "xlsx", "xls", "pptx", "ppt", "odt", "ods", "odp",
                "pdf", "rtf", "txt", "md",
                // E-books
                "epub", "mobi", "azw", "azw3", "fb2", "lit", "pdb", "cbz", "cbr",
                // Archives
                "zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "iso", "cab",
            ],
        )
        .pick_files()
        .await;

    Ok(match handles {
        Some(files) => files
            .iter()
            .map(|f| f.path().to_string_lossy().to_string())
            .collect(),
        None => vec![],
    })
}

/// Open a native folder-picker and return the chosen folder path.
#[tauri::command]
async fn pick_output_folder() -> Result<Option<String>, String> {
    Ok(rfd::AsyncFileDialog::new()
        .pick_folder()
        .await
        .map(|f| f.path().to_string_lossy().to_string()))
}

/// Main conversion command called from JS.
#[tauri::command]
async fn convert_file(
    app: tauri::AppHandle,
    registry: tauri::State<'_, JobRegistry>,
    input: String,
    output_format: String,
    output_dir: Option<String>,
    job_id: String,
    ocr_lang: Option<String>,
    options: Option<std::collections::HashMap<String, String>>,
) -> Result<String, String> {
    let input_path = PathBuf::from(&input);

    // The extension becomes a filename — reject anything that could escape the
    // output directory.
    if output_format.is_empty()
        || output_format.len() > 8
        || !output_format.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return Err(format!("Invalid output format: {}", output_format));
    }

    let stem = input_path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();

    let out_dir = match &output_dir {
        Some(dir) => PathBuf::from(dir),
        None => input_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf(),
    };

    let output_path = unique_output_path(&out_dir, &stem, &output_format);

    let cancel = registry.register(&job_id);

    let req = ConversionRequest {
        input:  input_path,
        output: output_path.clone(),
        job_id: job_id.clone(),
        ocr_lang,
        options: options.unwrap_or_default(),
        cancel,
    };

    let result = converter::convert(app, req).await;
    registry.finish(&job_id);

    result.map_err(|e| e.to_string())?;

    Ok(output_path.to_string_lossy().to_string())
}

/// Stop a running conversion. Unknown or already-finished ids are a no-op.
#[tauri::command]
async fn cancel_job(registry: tauri::State<'_, JobRegistry>, job_id: String) -> Result<bool, String> {
    Ok(registry.cancel(&job_id))
}

/// Stop every running conversion; returns how many were signalled.
#[tauri::command]
async fn cancel_all_jobs(registry: tauri::State<'_, JobRegistry>) -> Result<usize, String> {
    Ok(registry.cancel_all())
}

/// Check which conversion engines are on PATH.
#[tauri::command]
async fn get_engine_status() -> serde_json::Value {
    // Uses the converter's own lookups, including the Windows fallback paths, so
    // this page can never claim an engine is missing that conversions can find.
    let im = converter::find_imagemagick();
    let ff = converter::find_ffmpeg();
    let lo = converter::find_libreoffice();
    let pd = converter::find_pandoc();
    let pt = converter::find_pdftotext();
    let pp = converter::find_pdftoppm();
    let ts = converter::find_tesseract();
    let sz = converter::find_7zip();
    let cl = converter::find_calibre();

    serde_json::json!({
        "imagemagick":      im.is_some(),
        "imagemagick_path": im,
        "ffmpeg":           ff.is_some(),
        "ffmpeg_path":      ff,
        "libreoffice":      lo.is_some(),
        "libreoffice_path": lo,
        "pandoc":           pd.is_some(),
        "pandoc_path":      pd,
        // Poppler counts as present only when it can also render pages, since
        // that is what OCR depends on.
        "poppler":          pt.is_some() && pp.is_some(),
        "poppler_path":     pp.clone().or(pt),
        "tesseract":        ts.is_some(),
        "tesseract_path":   ts,
        "sevenzip":         sz.is_some(),
        "sevenzip_path":    sz,
        "calibre":          cl.is_some(),
        "calibre_path":     cl,
    })
}

/// Language packs available to Tesseract, for the OCR language picker.
#[tauri::command]
async fn get_ocr_languages() -> Vec<String> {
    converter::list_ocr_languages()
}

/// Where to drop a `.traineddata` file so this app will find it.
#[tauri::command]
async fn ocr_language_folder() -> String {
    converter::recommended_tessdata_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Open a folder in Explorer (Windows) / Finder (macOS) / Nautilus (Linux).
#[tauri::command]
async fn open_folder(path: String) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Open a URL in the system default browser.
#[tauri::command]
async fn open_url(url: String) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/c", "start", "", &url])
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&url)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&url)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ── Tests ────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::unique_output_path;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("uc-test-{}", name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn uses_plain_name_when_nothing_is_in_the_way() {
        let dir = scratch("plain");
        assert_eq!(
            unique_output_path(&dir, "photo", "png"),
            dir.join("photo.png")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn never_overwrites_an_existing_file() {
        let dir = scratch("collide");
        std::fs::write(dir.join("photo.png"), b"original").unwrap();

        let picked = unique_output_path(&dir, "photo", "png");
        assert_eq!(picked, dir.join("photo (1).png"));

        // The original must still be intact.
        assert_eq!(std::fs::read(dir.join("photo.png")).unwrap(), b"original");

        std::fs::write(&picked, b"second").unwrap();
        assert_eq!(
            unique_output_path(&dir, "photo", "png"),
            dir.join("photo (2).png")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_format_conversion_does_not_target_its_own_input() {
        let dir = scratch("selfsame");
        let input = dir.join("image.png");
        std::fs::write(&input, b"input").unwrap();

        // Re-encoding a PNG as a PNG must not read and write the same path.
        let picked = unique_output_path(&dir, "image", "png");
        assert_ne!(picked, input);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ── Tauri entry-point ────────────────────────────────────

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Reclaim space from any conversion that was killed before it could tidy up.
    converter::clean_stale_scratch_dirs();

    tauri::Builder::default()
        .setup(|app| {
            // Engines shipped with the installer, so a fresh machine converts
            // images, archives and PDFs with nothing else installed.
            use tauri::Manager;
            if let Ok(dir) = app.path().resource_dir() {
                converter::set_bundled_engines_dir(dir.join("engines"));
            }
            Ok(())
        })
        .manage(JobRegistry::default())
        .invoke_handler(tauri::generate_handler![
            pick_files,
            pick_output_folder,
            convert_file,
            cancel_job,
            cancel_all_jobs,
            get_engine_status,
            get_ocr_languages,
            ocr_language_folder,
            open_folder,
            open_url,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}