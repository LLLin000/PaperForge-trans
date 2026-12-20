//! Bridge to the PaperForge-ocr CLI via `paperforge-sdk` for bundle generation.

use paperforge_sdk::{
    ClientConfig, Event, PaperForgeClient, RunOptions, RunResult, ToolCommand, ToolRequest,
    EVENT_STATE_PROGRESS, STATUS_CANCELLED, STATUS_SUCCEEDED,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const CANCELLED: &str = "cancelled";

#[derive(Clone, Debug, Default)]
pub struct OcrEffect {
    pub provider: String,
    pub bundle_dir: PathBuf,
    pub pages: usize,
    pub blocks: usize,
    pub figures: usize,
    pub tables: usize,
    pub cached: bool,
}

impl OcrEffect {
    pub fn to_json(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("provider".into(), json!(self.provider));
        map.insert(
            "bundle_dir".into(),
            json!(self.bundle_dir.to_string_lossy()),
        );
        map.insert("pages".into(), json!(self.pages));
        map.insert("blocks".into(), json!(self.blocks));
        map.insert("figures".into(), json!(self.figures));
        map.insert("tables".into(), json!(self.tables));
        map.insert("cached".into(), json!(self.cached));
        map
    }
}

pub fn source_fingerprint(pdf_path: &Path) -> Result<Value, String> {
    let mut file = fs::File::open(pdf_path)
        .map_err(|error| format!("failed to read PDF {}: {error}", pdf_path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("failed to read PDF {}: {error}", pdf_path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let size = fs::metadata(pdf_path)
        .map_err(|error| format!("failed to stat PDF {}: {error}", pdf_path.display()))?
        .len();
    Ok(json!({
        "sha256": format!("{:x}", hasher.finalize()),
        "size": size,
    }))
}

pub fn bundle_is_ready(bundle_dir: &Path, pdf_path: Option<&Path>) -> bool {
    let resolved = bundle_dir.join("derived").join("resolved_document.json");
    if !resolved.is_file() {
        return false;
    }
    let metadata = bundle_dir.join("trans_source.json");
    let Some(pdf_path) = pdf_path else {
        return bundle_dir.join("bundle.manifest.json").is_file();
    };
    if !metadata.is_file() {
        return bundle_dir.join("bundle.manifest.json").is_file();
    }
    if !bundle_dir.join("bundle.manifest.json").is_file() {
        return false;
    }
    let Ok(recorded_text) = fs::read_to_string(&metadata) else {
        return false;
    };
    let Ok(recorded) = serde_json::from_str::<Value>(&recorded_text) else {
        return false;
    };
    match source_fingerprint(pdf_path) {
        Ok(current) => recorded == current,
        Err(_) => false,
    }
}

fn invalidate(bundle_dir: &Path) {
    let _ = fs::remove_file(bundle_dir.join("trans_source.json"));
    let _ = fs::remove_file(bundle_dir.join("derived").join("resolved_document.json"));
}

#[derive(Clone, Debug)]
pub struct OcrProgram {
    pub program: PathBuf,
    pub prefix_args: Vec<String>,
}

fn ocr_binary_name() -> &'static str {
    if cfg!(windows) {
        "paperforge-ocr.exe"
    } else {
        "paperforge-ocr"
    }
}

fn explicit_ocr_bin() -> Option<PathBuf> {
    std::env::var("PAPERFORGE_OCR_BIN")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Ordered PaperForge-ocr launch candidates shared by `translate` and `doctor`.
///
/// When `PAPERFORGE_OCR_BIN` is explicitly set and non-empty, it is returned
/// as the sole candidate so misconfigured overrides fail fast instead of
/// silently falling through to another installation.
///
/// Otherwise the release archive places the frozen OCR CLI under `ocr/` beside
/// the Rust binary; development installs use PATH or `python -m paperforge_ocr.cli`.
pub fn ocr_program_candidates() -> Vec<OcrProgram> {
    if let Some(binary) = explicit_ocr_bin() {
        return vec![OcrProgram {
            program: binary,
            prefix_args: Vec::new(),
        }];
    }

    let mut programs: Vec<OcrProgram> = Vec::new();
    let mut push = |program: PathBuf, prefix_args: Vec<String>| {
        if !program.as_os_str().is_empty()
            && !programs
                .iter()
                .any(|item| item.program == program && item.prefix_args == prefix_args)
        {
            programs.push(OcrProgram {
                program,
                prefix_args,
            });
        }
    };

    if let Ok(exe) = std::env::current_exe() {
        if let Some(directory) = exe.parent() {
            let binary_name = ocr_binary_name();
            for candidate in [
                directory.join(binary_name),
                directory.join("ocr").join(binary_name),
            ] {
                if candidate.is_file() {
                    push(candidate, Vec::new());
                }
            }
        }
    }
    push(PathBuf::from(ocr_binary_name()), Vec::new());
    if let Ok(python) = std::env::var("PAPERFORGE_TRANS_PYTHON") {
        let trimmed = python.trim();
        if !trimmed.is_empty() {
            push(
                PathBuf::from(trimmed),
                vec!["-m".into(), "paperforge_ocr.cli".into()],
            );
        }
    }
    push(
        PathBuf::from("python"),
        vec!["-m".into(), "paperforge_ocr.cli".into()],
    );
    push(
        PathBuf::from("python3"),
        vec!["-m".into(), "paperforge_ocr.cli".into()],
    );
    programs
}

fn client_for_candidate(candidate: &OcrProgram) -> PaperForgeClient {
    let command = ToolCommand::new(&candidate.program).with_args(candidate.prefix_args.clone());
    PaperForgeClient::with_config(ClientConfig::new().with_ocr_command(command))
}

fn resolve_ocr_client() -> Result<PaperForgeClient, String> {
    if let Some(binary) = explicit_ocr_bin() {
        let candidate = OcrProgram {
            program: binary.clone(),
            prefix_args: Vec::new(),
        };
        let client = client_for_candidate(&candidate);
        match client.capability("ocr") {
            Some(cap) if cap.available => return Ok(client),
            Some(cap) => {
                let reason = cap
                    .details
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("executable probe failed");
                return Err(format!(
                    "PAPERFORGE_OCR_BIN ({}) is not usable: {reason}",
                    binary.display()
                ));
            }
            None => {
                return Err(format!(
                    "PAPERFORGE_OCR_BIN ({}) is not usable: OCR capability unavailable",
                    binary.display()
                ));
            }
        }
    }

    let mut last_reason = String::new();
    for candidate in ocr_program_candidates() {
        let client = client_for_candidate(&candidate);
        if let Some(cap) = client.capability("ocr") {
            if cap.available {
                return Ok(client);
            }
            if let Some(reason) = cap.details.get("reason").and_then(Value::as_str) {
                last_reason = reason.to_string();
            }
        }
    }
    if last_reason.is_empty() {
        Err(
            "PaperForge-ocr CLI not available (install the CLI or set PAPERFORGE_OCR_BIN)"
                .to_string(),
        )
    } else {
        Err(format!(
            "PaperForge-ocr CLI not available (install the CLI or set PAPERFORGE_OCR_BIN): {last_reason}"
        ))
    }
}

fn format_sdk_error(result: &RunResult) -> String {
    match &result.error {
        Some(error) => error.message.clone(),
        None => format!("operation failed with status `{}`", result.status),
    }
}

fn consistency_error_summary(result: &RunResult) -> String {
    let items = result
        .metadata
        .get("consistency_errors")
        .and_then(Value::as_array)
        .or_else(|| {
            result
                .error
                .as_ref()
                .and_then(|err| err.details.get("consistency_errors"))
                .and_then(Value::as_array)
        });
    items
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default()
}

fn unique_temp_path(target: &Path, suffix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("trans_source.json");
    target.with_file_name(format!(
        "{file_name}.{}.{}.{suffix}",
        std::process::id(),
        nanos
    ))
}

/// Ask the OCR CLI for its unified provider-status snapshot via `ocr.providers`.
/// Returns the `providers` JSON array `[...]` to match Python `doctor --json`.
pub fn ocr_provider_statuses() -> Result<Value, String> {
    let client = resolve_ocr_client()?;
    let result = client.run(&ToolRequest::new("ocr.providers"), RunOptions::new());
    if !result.is_ok() {
        return Err(format_sdk_error(&result));
    }
    match result.metadata.get("providers") {
        Some(Value::Array(items)) => Ok(Value::Array(items.clone())),
        _ => Err("ocr.providers response missing `providers` JSON array".to_string()),
    }
}

/// Probe the first available OCR runtime via `paperforge-sdk`; used by `doctor`.
pub fn probe_ocr_version() -> Option<String> {
    let client = resolve_ocr_client().ok()?;
    let cap = client.capability("ocr")?;
    if !cap.available {
        return None;
    }
    let version = cap.tool_version.trim();
    Some(if version.is_empty() {
        "ok".to_string()
    } else {
        version.to_string()
    })
}

fn forward_progress_event(event: &Event, progress: &mut dyn FnMut(&str, Map<String, Value>)) {
    if event.state != EVENT_STATE_PROGRESS {
        return;
    }
    let event_name = event
        .payload
        .get("legacy_event")
        .and_then(Value::as_str)
        .unwrap_or("ocr_progress");
    let mut payload = Map::new();
    for (key, item) in &event.payload {
        if key != "event" && key != "legacy_event" {
            payload.insert(key.clone(), item.clone());
        }
    }
    progress(event_name, payload);
}

pub fn ensure_bundle(
    pdf_path: &Path,
    bundle_dir: &Path,
    provider: Option<&str>,
    provider_config: Option<&Map<String, Value>>,
    progress: &mut dyn FnMut(&str, Map<String, Value>),
    cancel: Option<&AtomicBool>,
) -> Result<OcrEffect, String> {
    check_cancel(cancel)?;
    fs::create_dir_all(bundle_dir).map_err(|error| {
        format!(
            "failed to create bundle dir {}: {error}",
            bundle_dir.display()
        )
    })?;

    let client = resolve_ocr_client()?;
    let mut request = ToolRequest::ocr_parse(pdf_path, bundle_dir)
        .option("arbiter_mode", "hybrid")
        .option("pdf_backend", "pdfium")
        .option("pdf_path", pdf_path.to_string_lossy().into_owned());
    if let Some(provider) = provider.filter(|value| !value.trim().is_empty()) {
        request = request.option("provider", provider.trim());
    }
    if let Some(config) = provider_config {
        if !config.is_empty() {
            request = request.option("provider_config", Value::Object(config.clone()));
        }
    }

    let result = if let Some(flag) = cancel {
        let mirror = Arc::new(AtomicBool::new(flag.load(Ordering::SeqCst)));
        let done = Arc::new(AtomicBool::new(false));
        thread::scope(|scope| {
            let mirror_watch = mirror.clone();
            let done_watch = done.clone();
            scope.spawn(move || {
                while !done_watch.load(Ordering::Relaxed) {
                    if flag.load(Ordering::SeqCst) {
                        mirror_watch.store(true, Ordering::SeqCst);
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            });
            let mut on_event = |event: &Event| forward_progress_event(event, progress);
            let options = RunOptions::new().cancel(mirror).on_event(&mut on_event);
            let res = client.run(&request, options);
            done.store(true, Ordering::Relaxed);
            res
        })
    } else {
        let mut on_event = |event: &Event| forward_progress_event(event, progress);
        let options = RunOptions::new().on_event(&mut on_event);
        client.run(&request, options)
    };

    if result.status == STATUS_CANCELLED
        || result
            .error
            .as_ref()
            .is_some_and(|error| error.code == "cancelled")
        || cancel.is_some_and(|flag| flag.load(Ordering::SeqCst))
    {
        invalidate(bundle_dir);
        return Err(CANCELLED.to_string());
    }

    let consistency_passed = result
        .metadata
        .get("consistency_passed")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let verification_failed = result
        .error
        .as_ref()
        .is_some_and(|error| error.code == "verification_failed");
    if !consistency_passed || verification_failed {
        let errors = consistency_error_summary(&result);
        invalidate(bundle_dir);
        return Err(format!(
            "PaperForge-ocr produced an inconsistent bundle: {errors}"
        ));
    }

    if result.status != STATUS_SUCCEEDED {
        invalidate(bundle_dir);
        return Err(format!(
            "PaperForge-ocr failed to parse {}: {}",
            pdf_path.display(),
            format_sdk_error(&result)
        ));
    }

    let resolved = bundle_dir.join("derived").join("resolved_document.json");
    if !resolved.is_file() {
        invalidate(bundle_dir);
        return Err(format!(
            "PaperForge-ocr did not produce {}",
            resolved.display()
        ));
    }

    let fingerprint = source_fingerprint(pdf_path)?;
    let metadata_path = bundle_dir.join("trans_source.json");
    let temp = unique_temp_path(&metadata_path, "tmp");
    let payload =
        serde_json::to_string_pretty(&fingerprint).unwrap_or_else(|_| fingerprint.to_string());
    fs::write(&temp, payload)
        .map_err(|error| format!("failed to write {}: {error}", temp.display()))?;
    if let Err(error) = fs::rename(&temp, &metadata_path) {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "failed to save {}: {error}",
            metadata_path.display()
        ));
    }

    let count = |key: &str| {
        result
            .metadata
            .get(key)
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(0)
    };
    let resolved_provider = result
        .metadata
        .get("provider")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .or_else(|| provider.map(ToString::to_string))
        .unwrap_or_else(|| "paperforge-ocr".to_string());
    Ok(OcrEffect {
        provider: resolved_provider,
        bundle_dir: bundle_dir.to_path_buf(),
        pages: count("page_count"),
        blocks: count("block_count"),
        figures: count("figure_count"),
        tables: count("table_count"),
        cached: false,
    })
}

pub fn ensure_pdf_header(pdf_path: &Path) -> Result<(), String> {
    let mut file = fs::File::open(pdf_path)
        .map_err(|error| format!("PDF file not found: {} ({error})", pdf_path.display()))?;
    let mut header = [0u8; 5];
    file.read_exact(&mut header)
        .map_err(|_| format!("Input is not a readable PDF: {}", pdf_path.display()))?;
    if &header != b"%PDF-" {
        return Err(format!(
            "Input is not a readable PDF: {}",
            pdf_path.display()
        ));
    }
    Ok(())
}

fn is_encryption_error(error: &lopdf::Error) -> bool {
    let lower = error.to_string().to_ascii_lowercase();
    lower.contains("encrypt") || lower.contains("decrypt") || lower.contains("password")
}

/// Fast PDF preflight checking the `%PDF-` header and rejecting unreadable or
/// password-protected PDFs before invoking OCR or translation providers.
pub fn preflight_pdf(pdf_path: &Path) -> Result<(), String> {
    ensure_pdf_header(pdf_path)?;
    let bytes = fs::read(pdf_path)
        .map_err(|_| format!("Input is not a readable PDF: {}", pdf_path.display()))?;
    let mut doc = match lopdf::Document::load_mem(&bytes) {
        Ok(doc) => doc,
        Err(first_err) if is_encryption_error(&first_err) => {
            match lopdf::Document::load_mem_with_options(
                &bytes,
                lopdf::LoadOptions::with_password(""),
            ) {
                Ok(doc) => doc,
                Err(second_err) if is_encryption_error(&second_err) => {
                    return Err(format!(
                        "encrypted PDF requires a password: {}",
                        pdf_path.display()
                    ));
                }
                Err(second_err) => {
                    return Err(format!(
                        "Input is not a readable PDF: {} ({second_err})",
                        pdf_path.display()
                    ));
                }
            }
        }
        Err(first_err) => {
            return Err(format!(
                "Input is not a readable PDF: {} ({first_err})",
                pdf_path.display()
            ));
        }
    };
    if doc.is_encrypted() && doc.decrypt("").is_err() {
        return Err(format!(
            "encrypted PDF requires a password: {}",
            pdf_path.display()
        ));
    }
    Ok(())
}

pub fn check_cancel(cancel: Option<&AtomicBool>) -> Result<(), String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(CANCELLED.to_string());
    }
    Ok(())
}
