//! Bridge to the PaperForge-ocr CLI for bundle generation.

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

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
        let read = std::io::Read::read(&mut file, &mut buffer)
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
    let Some(pdf_path) = pdf_path else {
        return true;
    };
    let metadata = bundle_dir.join("trans_source.json");
    if !metadata.is_file() {
        return true;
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

/// Ordered PaperForge-ocr launch candidates shared by `translate` and `doctor`.
///
/// The release archive places the frozen OCR CLI under `ocr/` beside the Rust
/// binary; development installs use PATH or `python -m paperforge_ocr.cli`.
pub fn ocr_program_candidates() -> Vec<OcrProgram> {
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

    if let Ok(binary) = std::env::var("PAPERFORGE_OCR_BIN") {
        let trimmed = binary.trim();
        if !trimmed.is_empty() {
            push(PathBuf::from(trimmed), Vec::new());
        }
    }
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

/// Probe the first available OCR runtime; used by `doctor`.
pub fn probe_ocr_version() -> Option<String> {
    for candidate in ocr_program_candidates() {
        let Ok(output) = Command::new(&candidate.program)
            .args(&candidate.prefix_args)
            .arg("--version")
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Some(if text.is_empty() {
            "ok".to_string()
        } else {
            text
        });
    }
    None
}

fn make_command(
    program: &OcrProgram,
    pdf_path: &Path,
    bundle_dir: &Path,
    provider: &str,
    provider_config: Option<&Map<String, Value>>,
) -> Command {
    let mut command = Command::new(&program.program);
    command.args(&program.prefix_args);
    command.arg("parse").arg(pdf_path);
    command.arg("--bundle").arg(bundle_dir);
    command.arg("--pdf").arg(pdf_path);
    command.arg("--provider").arg(provider);
    if let Some(config) = provider_config {
        if !config.is_empty() {
            if let Ok(serialized) = serde_json::to_string(config) {
                command.arg("--provider-config").arg(serialized);
            }
        }
    }
    command.arg("--arbiter").arg("hybrid");
    command.arg("--pdf-backend").arg("pdfium");
    command.arg("--progress");
    command.arg("--json");
    command
}

pub fn ensure_bundle(
    pdf_path: &Path,
    bundle_dir: &Path,
    provider: &str,
    provider_config: Option<&Map<String, Value>>,
    progress: &mut dyn FnMut(&str, Map<String, Value>),
    cancel: Option<&AtomicBool>,
) -> Result<OcrEffect, String> {
    fs::create_dir_all(bundle_dir).map_err(|error| {
        format!(
            "failed to create bundle dir {}: {error}",
            bundle_dir.display()
        )
    })?;

    let attempts: Vec<Command> = ocr_program_candidates()
        .iter()
        .map(|program| make_command(program, pdf_path, bundle_dir, provider, provider_config))
        .collect();

    let mut child = None;
    let mut spawn_error = String::new();
    for mut command in attempts {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        match command.spawn() {
            Ok(process) => {
                child = Some(process);
                break;
            }
            Err(error) => {
                spawn_error = error.to_string();
            }
        }
    }
    let mut child = child.ok_or_else(|| {
        format!(
            "failed to launch PaperForge-ocr (install the CLI or set PAPERFORGE_OCR_BIN): {spawn_error}"
        )
    })?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "failed to capture PaperForge-ocr stdout".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "failed to capture PaperForge-ocr stderr".to_string())?;
    let (line_tx, line_rx) = mpsc::channel::<String>();
    let stdout_thread = thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });
    let stderr_thread = thread::spawn(move || {
        let reader = BufReader::new(stderr);
        let mut text = String::new();
        for line in reader.lines().map_while(Result::ok) {
            text.push_str(&line);
            text.push('\n');
        }
        text
    });

    let mut json_lines: Vec<String> = Vec::new();
    let mut cancelled = false;
    let mut status = None;
    loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            cancelled = true;
            let _ = child.kill();
            break;
        }
        match line_rx.recv_timeout(Duration::from_millis(80)) {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                    if let Some(event) = value.get("event").and_then(Value::as_str) {
                        if event == "ocr_progress" {
                            let mut payload = Map::new();
                            if let Some(object) = value.as_object() {
                                for (key, item) in object {
                                    if key != "event" {
                                        payload.insert(key.clone(), item.clone());
                                    }
                                }
                            }
                            progress(event, payload);
                        }
                        continue;
                    }
                }
                json_lines.push(line);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(exit_status)) = child.try_wait() {
                    status = Some(exit_status);
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if cancelled {
        let _ = child.wait();
        let _ = stdout_thread.join();
        let _ = stderr_thread.join();
        invalidate(bundle_dir);
        return Err(CANCELLED.to_string());
    }
    let exit_status = if let Some(status) = status {
        status
    } else {
        child
            .wait()
            .map_err(|error| format!("failed to wait for PaperForge-ocr: {error}"))?
    };
    let _ = stdout_thread.join();
    let stderr_text = stderr_thread.join().unwrap_or_default();

    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        invalidate(bundle_dir);
        return Err(CANCELLED.to_string());
    }
    if !exit_status.success() {
        invalidate(bundle_dir);
        let detail = stderr_text.trim();
        let detail = if detail.is_empty() {
            json_lines.join("\n")
        } else {
            detail.to_string()
        };
        return Err(format!(
            "PaperForge-ocr failed to parse {} (exit {}): {}",
            pdf_path.display(),
            exit_status.code().unwrap_or(-1),
            detail.trim()
        ));
    }

    let summary_text: String = json_lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let summary: Value = serde_json::from_str(&summary_text).map_err(|error| {
        let detail = stderr_text.trim();
        format!(
            "PaperForge-ocr did not emit a readable JSON summary: {error}{}",
            if detail.is_empty() {
                String::new()
            } else {
                format!(" ({detail})")
            }
        )
    })?;
    let consistency_passed = summary
        .get("consistency_passed")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !consistency_passed {
        let errors = summary
            .get("consistency_errors")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .unwrap_or_default();
        invalidate(bundle_dir);
        return Err(format!(
            "PaperForge-ocr produced an inconsistent bundle: {errors}"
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
    let temp = metadata_path.with_extension("json.tmp");
    fs::write(
        &temp,
        serde_json::to_string_pretty(&fingerprint).unwrap_or_else(|_| fingerprint.to_string()),
    )
    .map_err(|error| format!("failed to write {}: {error}", temp.display()))?;
    let _ = fs::rename(&temp, &metadata_path);

    let count = |key: &str| {
        summary
            .get(key)
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(0)
    };
    Ok(OcrEffect {
        provider: provider.to_string(),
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
    use std::io::Read;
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

pub fn check_cancel(cancel: Option<&AtomicBool>) -> Result<(), String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(CANCELLED.to_string());
    }
    Ok(())
}
