//! Bridge to the PaperForge-ocr CLI via `paperforge-sdk` for bundle generation.

use paperforge_sdk::{
    ClientConfig, PaperForgeClient, RunOptions, RunResult, ToolCommand, ToolRequest,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

fn ocr_rs_binary_name() -> &'static str {
    if cfg!(windows) {
        "paperforge-ocr-rs.exe"
    } else {
        "paperforge-ocr-rs"
    }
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
/// Otherwise discovery prefers the native Rust `paperforge-ocr-rs` binary
/// (beside the current executable first, then on `PATH`), falling back to
/// `paperforge-ocr` (beside the current executable, then on `PATH`).
pub fn ocr_program_candidates() -> Vec<OcrProgram> {
    if let Some(binary) = explicit_ocr_bin() {
        return vec![OcrProgram {
            program: binary,
            prefix_args: Vec::new(),
        }];
    }

    let mut programs: Vec<OcrProgram> = Vec::new();
    let mut push = |program: PathBuf| {
        if !program.as_os_str().is_empty() && !programs.iter().any(|item| item.program == program) {
            programs.push(OcrProgram {
                program,
                prefix_args: Vec::new(),
            });
        }
    };

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));

    for binary_name in [ocr_rs_binary_name(), ocr_binary_name()] {
        if let Some(ref directory) = exe_dir {
            let sibling = directory.join(binary_name);
            if sibling.is_file() {
                push(sibling);
            }
        }
        push(PathBuf::from(binary_name));
    }

    programs
}

fn client_for_candidate(candidate: &OcrProgram) -> PaperForgeClient {
    let command = ToolCommand::new(&candidate.program).with_args(candidate.prefix_args.clone());
    PaperForgeClient::with_config(ClientConfig::new().with_ocr_command(command))
}

fn resolve_ocr_program() -> Result<OcrProgram, String> {
    if let Some(binary) = explicit_ocr_bin() {
        let candidate = OcrProgram {
            program: binary.clone(),
            prefix_args: Vec::new(),
        };
        let client = client_for_candidate(&candidate);
        match client.capability("ocr") {
            Some(cap) if cap.available => return Ok(candidate),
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
                return Ok(candidate);
            }
            if let Some(reason) = cap.details.get("reason").and_then(Value::as_str) {
                last_reason = reason.to_string();
            }
        }
    }
    if last_reason.is_empty() {
        Err(
            "PaperForge-ocr CLI not available (install paperforge-ocr-rs or set PAPERFORGE_OCR_BIN)"
                .to_string(),
        )
    } else {
        Err(format!(
            "PaperForge-ocr CLI not available (install paperforge-ocr-rs or set PAPERFORGE_OCR_BIN): {last_reason}"
        ))
    }
}

fn resolve_ocr_client() -> Result<PaperForgeClient, String> {
    resolve_ocr_program().map(|candidate| client_for_candidate(&candidate))
}

fn format_sdk_error(result: &RunResult) -> String {
    match &result.error {
        Some(error) => error.message.clone(),
        None => format!("operation failed with status `{}`", result.status),
    }
}

#[cfg(windows)]
mod proc_tree {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    #[repr(C)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(job_attributes: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            job: *mut c_void,
            info_class: u32,
            info: *const c_void,
            info_len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
        fn CloseHandle(object: *mut c_void) -> i32;
    }

    pub(super) struct Guard {
        handle: *mut c_void,
    }

    impl Guard {
        pub(super) fn attach(child: &Child) -> Self {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                if job.is_null() {
                    return Self {
                        handle: std::ptr::null_mut(),
                    };
                }
                let mut info: JobObjectExtendedLimitInformation = std::mem::zeroed();
                info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    job,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
                );
                if ok == 0 {
                    let _ = CloseHandle(job);
                    return Self {
                        handle: std::ptr::null_mut(),
                    };
                }
                let assigned = AssignProcessToJobObject(job, child.as_raw_handle());
                if assigned == 0 {
                    let _ = CloseHandle(job);
                    return Self {
                        handle: std::ptr::null_mut(),
                    };
                }
                Self { handle: job }
            }
        }

        pub(super) fn terminate(&mut self, child: &mut Child) {
            if !self.handle.is_null() {
                unsafe {
                    let _ = TerminateJobObject(self.handle, 1);
                }
            }
            let _ = child.kill();
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
                self.handle = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(unix)]
mod proc_tree {
    use std::process::Child;

    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }

    const SIGKILL: i32 = 9;

    pub(super) struct Guard {
        pgid: i32,
    }

    impl Guard {
        pub(super) fn attach(child: &Child) -> Self {
            Self {
                pgid: child.id() as i32,
            }
        }

        pub(super) fn terminate(&mut self, child: &mut Child) {
            if self.pgid > 0 {
                unsafe {
                    let _ = kill(-self.pgid, SIGKILL);
                }
            }
            let _ = child.kill();
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod proc_tree {
    use std::process::Child;

    pub(super) struct Guard;

    impl Guard {
        pub(super) fn attach(_child: &Child) -> Self {
            Self
        }

        pub(super) fn terminate(&mut self, child: &mut Child) {
            let _ = child.kill();
        }
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

enum PipeItem {
    Stdout(String),
    Stderr(String),
    Eof { is_stdout: bool },
}

fn drain_pipe<R: Read>(reader: R, is_stdout: bool, tx: mpsc::Sender<PipeItem>) {
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                while matches!(buf.last(), Some(b'\n') | Some(b'\r')) {
                    buf.pop();
                }
                let line = String::from_utf8_lossy(&buf).into_owned();
                let item = if is_stdout {
                    PipeItem::Stdout(line)
                } else {
                    PipeItem::Stderr(line)
                };
                if tx.send(item).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let _ = tx.send(PipeItem::Eof { is_stdout });
}

fn ocr_supports_provider_config_file(program: &OcrProgram) -> bool {
    let mut cmd = Command::new(&program.program);
    cmd.args(&program.prefix_args)
        .arg("parse")
        .arg("--help")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.output() {
        Ok(out) => {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            text.contains("--provider-config-file")
        }
        Err(_) => false,
    }
}

fn write_secret_provider_config(
    bundle_dir: &Path,
    config: &Map<String, Value>,
) -> Result<(PathBuf, TempFileGuard), String> {
    let target = unique_temp_path(&bundle_dir.join("ocr-provider-config"), "json");
    let body = serde_json::to_string(&Value::Object(config.clone()))
        .map_err(|error| format!("failed to serialize OCR provider config: {error}"))?;
    fs::write(&target, body)
        .map_err(|error| format!("failed to write {}: {error}", target.display()))?;
    Ok((target.clone(), TempFileGuard(target)))
}

fn summary_consistency_errors(summary: &Map<String, Value>) -> String {
    summary
        .get("consistency_errors")
        .and_then(Value::as_array)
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

    let program = resolve_ocr_program()?;
    let is_pdf = pdf_path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"));
    let requested_provider = provider
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(if is_pdf { "paddleocr" } else { "preparsed" });

    // Intentionally do NOT pass `--cancel-stdin` to `paperforge-ocr`:
    // PaperForge-ocr v0.1.6 spawns a daemon thread blocked on `sys.stdin` that
    // deadlocks CPython shutdown on Windows whenever the parent leaves stdin open.
    // Instead, we cancel cleanly via stdin signal (for compatible stubs) + OS
    // process-tree termination (Job Object on Windows / PGID on Unix), and close
    // stdin as soon as stdout completes or cancellation is requested.
    let mut command = Command::new(&program.program);
    command
        .args(&program.prefix_args)
        .arg("parse")
        .arg(pdf_path)
        .arg("--bundle")
        .arg(bundle_dir)
        .arg("--provider")
        .arg(requested_provider)
        .arg("--json")
        .arg("--progress")
        .arg("--pdf")
        .arg(pdf_path)
        .arg("--arbiter")
        .arg("hybrid")
        .arg("--pdf-backend")
        .arg("pdfium")
        .env("PYTHONUNBUFFERED", "1")
        .stdin(if cancel.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut _cfg_guard: Option<TempFileGuard> = None;
    if let Some(config) = provider_config {
        if !config.is_empty() {
            if ocr_supports_provider_config_file(&program) {
                let (cfg_path, guard) = write_secret_provider_config(bundle_dir, config)?;
                command.arg("--provider-config-file").arg(&cfg_path);
                _cfg_guard = Some(guard);
            } else {
                command
                    .arg("--provider-config")
                    .arg(Value::Object(config.clone()).to_string());
            }
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    let mut child = command.spawn().map_err(|error| {
        format!(
            "failed to launch PaperForge-ocr ({}): {error}",
            program.program.display()
        )
    })?;
    let mut tree_guard = proc_tree::Guard::attach(&child);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut stdin: Option<ChildStdin> = child.stdin.take();

    let (tx, rx) = mpsc::channel::<PipeItem>();
    let tx_out = tx.clone();
    let out_thread = thread::spawn(move || {
        if let Some(stream) = stdout {
            drain_pipe(stream, true, tx_out);
        } else {
            let _ = tx_out.send(PipeItem::Eof { is_stdout: true });
        }
    });
    let err_thread = thread::spawn(move || {
        if let Some(stream) = stderr {
            drain_pipe(stream, false, tx);
        } else {
            let _ = tx.send(PipeItem::Eof { is_stdout: false });
        }
    });

    let mut summary_lines: Vec<String> = Vec::new();
    let mut stderr_tail: VecDeque<String> = VecDeque::with_capacity(100);
    let mut stdout_eof = false;
    let mut stderr_eof = false;
    let mut cancelled = false;
    let mut cancel_deadline: Option<Instant> = None;
    let mut post_exit_deadline: Option<Instant> = None;

    loop {
        if !cancelled && cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            cancelled = true;
            if let Some(mut handle) = stdin.take() {
                let _ = handle.write_all(b"cancel\n");
                let _ = handle.flush();
            }
            cancel_deadline = Some(Instant::now() + Duration::from_millis(800));
        }
        if let Some(deadline) = cancel_deadline {
            if Instant::now() >= deadline {
                tree_guard.terminate(&mut child);
                cancel_deadline = None;
            }
        }
        if stdout_eof && stderr_eof {
            break;
        }
        if let Some(deadline) = post_exit_deadline {
            if Instant::now() >= deadline {
                break;
            }
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(PipeItem::Stdout(line)) => {
                if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(&line) {
                    if let Some(ev_name) = object.get("event").and_then(Value::as_str) {
                        let mut payload = Map::new();
                        for (k, v) in &object {
                            if k != "event" {
                                payload.insert(k.clone(), v.clone());
                            }
                        }
                        if ev_name != "ocr_progress" {
                            payload
                                .entry("ocr_event".to_string())
                                .or_insert_with(|| json!(ev_name));
                        }
                        progress("ocr_progress", payload);
                        continue;
                    }
                }
                summary_lines.push(line);
                if stdin.is_some() {
                    let joined = summary_lines.join("\n");
                    if serde_json::from_str::<Value>(joined.trim())
                        .is_ok_and(|value| value.is_object())
                    {
                        drop(stdin.take());
                    }
                }
            }
            Ok(PipeItem::Stderr(line)) => {
                if stderr_tail.len() == 100 {
                    stderr_tail.pop_front();
                }
                stderr_tail.push_back(line);
            }
            Ok(PipeItem::Eof { is_stdout }) => {
                if is_stdout {
                    stdout_eof = true;
                    drop(stdin.take());
                } else {
                    stderr_eof = true;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if post_exit_deadline.is_none() && child.try_wait().ok().flatten().is_some() {
                    drop(stdin.take());
                    post_exit_deadline = Some(Instant::now() + Duration::from_millis(500));
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(stdin);
    drop(rx);
    if cancelled {
        tree_guard.terminate(&mut child);
    }
    let reap_deadline = Instant::now() + Duration::from_secs(3);
    let exit_code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {
                if Instant::now() >= reap_deadline {
                    tree_guard.terminate(&mut child);
                    break child.wait().ok().and_then(|s| s.code());
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break None,
        }
    };
    if stdout_eof {
        let _ = out_thread.join();
    }
    if stderr_eof {
        let _ = err_thread.join();
    }

    if cancelled || exit_code == Some(130) || cancel.is_some_and(|flag| flag.load(Ordering::SeqCst))
    {
        invalidate(bundle_dir);
        return Err(CANCELLED.to_string());
    }

    let summary_text = summary_lines.join("\n");
    let parsed_summary = serde_json::from_str::<Value>(summary_text.trim())
        .ok()
        .and_then(|v| v.as_object().cloned());
    let stderr_joined = stderr_tail.into_iter().collect::<Vec<_>>().join("\n");

    let Some(summary) = parsed_summary else {
        invalidate(bundle_dir);
        let detail = if !stderr_joined.trim().is_empty() {
            stderr_joined.trim().to_string()
        } else {
            format!("exit code {:?}", exit_code)
        };
        return Err(format!(
            "PaperForge-ocr failed to parse {}: {detail}",
            pdf_path.display()
        ));
    };

    let consistency_passed = summary
        .get("consistency_passed")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !consistency_passed || exit_code == Some(2) {
        let errors = summary_consistency_errors(&summary);
        invalidate(bundle_dir);
        return Err(format!(
            "PaperForge-ocr produced an inconsistent bundle: {errors}"
        ));
    }

    if exit_code != Some(0) {
        invalidate(bundle_dir);
        let detail = if !stderr_joined.trim().is_empty() {
            stderr_joined.trim().to_string()
        } else {
            format!("exit code {:?}", exit_code)
        };
        return Err(format!(
            "PaperForge-ocr failed to parse {}: {detail}",
            pdf_path.display()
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
        summary
            .get(key)
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(0)
    };
    let resolved_provider = summary
        .get("provider")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .or_else(|| provider.map(ToString::to_string))
        .unwrap_or_else(|| requested_provider.to_string());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_candidates_prefer_native_rs_with_zero_python_fallback() {
        let prev = std::env::var_os("PAPERFORGE_OCR_BIN");
        std::env::remove_var("PAPERFORGE_OCR_BIN");
        let candidates = ocr_program_candidates();
        if let Some(value) = prev {
            std::env::set_var("PAPERFORGE_OCR_BIN", value);
        }

        let names: Vec<String> = candidates
            .iter()
            .map(|item| item.program.to_string_lossy().to_string())
            .collect();
        assert!(
            names.iter().all(|name| !name.contains("python")),
            "unexpected python fallback in OCR candidates: {names:?}"
        );
        let rs_idx = names
            .iter()
            .position(|name| name.ends_with(ocr_rs_binary_name()))
            .expect("paperforge-ocr-rs candidate missing");
        let legacy_idx = names
            .iter()
            .position(|name| name.ends_with(ocr_binary_name()))
            .expect("paperforge-ocr fallback candidate missing");
        assert!(
            rs_idx < legacy_idx,
            "paperforge-ocr-rs must precede paperforge-ocr: {names:?}"
        );
    }
}
