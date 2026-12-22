use serde_json::Value;
use std::process::Command;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_paperforge-trans")
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("test-tmp")
        .join(format!(
            "paperforge-trans-test-{name}-{}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn setup_non_interactive_json_contract() {
    let dir = temp_dir("setup");
    let config = dir.join("config.toml");
    let output = Command::new(binary())
        .args([
            "setup",
            "--non-interactive",
            "--skip-test",
            "--json",
            "--api-key",
            "secret-should-not-leak",
            "--config",
        ])
        .arg(&config)
        .env_remove("PADDLEOCR_ACCESS_TOKEN")
        .env_remove("PADDLEOCR_API_TOKEN")
        .env_remove("PAPERFORGE_TRANS_CONFIG")
        .env_remove("PAPERFORGE_TRANS_BASE_URL")
        .env_remove("PAPERFORGE_TRANS_MODEL")
        .env_remove("PAPERFORGE_TRANS_OCR_PROVIDER")
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("secret-should-not-leak"));
    let payload: Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["api_key_set"], true);
    assert!(payload.get("ocr_provider").is_none());
    assert!(payload.get("ocr_token_set").is_none());
    assert_eq!(payload["tested"], false);
    assert_eq!(
        payload["config_path"].as_str().unwrap().replace('\\', "/"),
        config.to_string_lossy().replace('\\', "/")
    );
    assert!(config.is_file());
    let saved = std::fs::read_to_string(&config).unwrap();
    assert!(saved.contains("should-not-leak"));
    assert!(!saved.contains("[ocr]"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn setup_succeeds_without_ocr_credentials() {
    let dir = temp_dir("no-ocr-creds");
    let config = dir.join("config.toml");
    let output = Command::new(binary())
        .args(["setup", "--non-interactive", "--skip-test", "--config"])
        .arg(&config)
        .env_remove("PADDLEOCR_ACCESS_TOKEN")
        .env_remove("PADDLEOCR_API_TOKEN")
        .env_remove("MINERU_API_KEY")
        .env_remove("MINERU_ACCESS_KEY")
        .env_remove("MINERU_SECRET_KEY")
        .env_remove("PAPERFORGE_TRANS_CONFIG")
        .env_remove("PAPERFORGE_TRANS_OCR_PROVIDER")
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    assert!(config.is_file());
    let saved = std::fs::read_to_string(&config).unwrap();
    assert!(saved.contains("[translation]"));
    assert!(!saved.contains("[ocr]"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn doctor_not_ready_when_ocr_and_preview_runtime_missing() {
    let dir = temp_dir("doctor-missing");
    let config = dir.join("config.toml");
    std::fs::write(
        &config,
        r#"[translation]
base_url = "http://127.0.0.1:11434/v1"
model = "hy-mt2-translate:latest"
api_key = ""

[ocr]
provider = "paddleocr"
token = "dummy-token"
"#,
    )
    .unwrap();
    let output = Command::new(binary())
        .args(["doctor", "--json", "--config"])
        .arg(&config)
        .env_remove("PAPERFORGE_OCR_BIN")
        .env_remove("PAPERFORGE_TRANS_CONFIG")
        .env_remove("PAPERFORGE_TRANS_FONT")
        .env_remove("PAPERFORGE_TRANS_FONT_DIR")
        .env_remove("PAPERFORGE_TRANS_PDFIUM")
        .env("PAPERFORGE_TRANS_PYTHON", "definitely-not-a-python")
        .env("PATH", "")
        .output()
        .unwrap();
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(payload["checks"]["paperforge_ocr"], Value::Null);
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["ready_to_translate"], false);
    let warnings = payload["warnings"].as_array().unwrap();
    assert!(warnings.iter().any(|warning| warning
        .as_str()
        .unwrap_or("")
        .contains("PaperForge-ocr runtime")));
    let _ = std::fs::remove_dir_all(&dir);
}

fn find_python() -> String {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var("PAPERFORGE_TRANS_PYTHON") {
        if !explicit.trim().is_empty() {
            candidates.push(explicit.trim().to_string());
        }
    }
    candidates.push("python".to_string());
    candidates.push("python3".to_string());
    for candidate in candidates {
        if Command::new(&candidate)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
        {
            return candidate;
        }
    }
    panic!("python interpreter required for OCR stub contract tests");
}

fn write_minimal_pdf(path: &std::path::Path) {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = vec![0usize];
    let objects = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>\nendobj\n",
    ];
    for obj in objects {
        offsets.push(bytes.len());
        bytes.extend_from_slice(obj.as_bytes());
    }
    let xref_offset = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    bytes.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    std::fs::write(path, bytes).unwrap();
}

fn write_ocr_stub(dir: &std::path::Path) -> std::path::PathBuf {
    let py_path = dir.join("ocr_stub.py");
    let py_code = r#"import json, os, pathlib, sys

args = sys.argv[1:]
mode = os.environ.get("STUB_MODE", "ok")

if "--version" in args:
    print("paperforge-ocr 0.1.0-stub")
    sys.exit(0)

if args and args[0] == "providers":
    if mode == "providers_fail":
        sys.stderr.write("stub provider failure\n")
        sys.exit(1)
    print(json.dumps({
        "providers": [
            {"name": "stub-ocr", "ready": True}
        ]
    }))
    sys.exit(0)

if args and args[0] == "parse" and "--help" in args:
    print("usage: paperforge-ocr parse [--cancel-stdin] [--provider-config-file PATH]")
    sys.exit(0)

if args and args[0] == "parse":
    record_path = os.environ.get("STUB_RECORD_PATH")
    cfg_payload = None
    if "--provider-config-file" in args:
        idx = args.index("--provider-config-file")
        if idx + 1 < len(args):
            cfg_payload = json.loads(pathlib.Path(args[idx + 1]).read_text(encoding="utf-8"))
    if record_path:
        pathlib.Path(record_path).write_text(
            json.dumps({"argv": args, "provider_config": cfg_payload}),
            encoding="utf-8",
        )
    if mode == "wait_cancel":
        print(json.dumps({"event": "ocr_progress", "done": 0, "total": 2}), flush=True)
        for line in sys.stdin:
            if line.strip().lower() in ("cancel", "stop", "q"):
                print(json.dumps({"cancelled": True}), flush=True)
                sys.exit(130)
        sys.exit(1)
    print(json.dumps({
        "consistency_passed": False,
        "consistency_errors": ["stub stop after config check"],
    }), flush=True)
    sys.exit(2)

sys.stderr.write(f"unexpected stub args: {args}\n")
sys.exit(1)
"#;
    std::fs::write(&py_path, py_code).unwrap();
    let python = find_python();
    #[cfg(windows)]
    {
        let launcher = dir.join("ocr_stub.cmd");
        let content = format!("@echo off\r\n\"{python}\" \"{}\" %*\r\n", py_path.display());
        std::fs::write(&launcher, content).unwrap();
        launcher
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let launcher = dir.join("ocr_stub.sh");
        let content = format!(
            "#!/bin/sh\nexec \"{python}\" \"{}\" \"$@\"\n",
            py_path.display()
        );
        std::fs::write(&launcher, content).unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        launcher
    }
}

#[test]
fn doctor_emits_ocr_provider_status_as_array() {
    let dir = temp_dir("doctor-provider-array");
    let config = dir.join("config.toml");
    std::fs::write(
        &config,
        "[translation]\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"m\"\napi_key = \"\"\n",
    )
    .unwrap();
    let stub = write_ocr_stub(&dir);
    let output = Command::new(binary())
        .args(["doctor", "--json", "--config"])
        .arg(&config)
        .env("PAPERFORGE_OCR_BIN", &stub)
        .env("STUB_MODE", "ok")
        .env_remove("PAPERFORGE_TRANS_CONFIG")
        .output()
        .unwrap();
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    let providers = payload["checks"]["ocr_provider_status"]
        .as_array()
        .expect("checks.ocr_provider_status must be a JSON array");
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0]["name"], "stub-ocr");
    assert_eq!(providers[0]["ready"], true);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn doctor_fails_when_ocr_providers_command_fails() {
    let dir = temp_dir("doctor-providers-fail");
    let config = dir.join("config.toml");
    std::fs::write(
        &config,
        "[translation]\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"m\"\napi_key = \"\"\n",
    )
    .unwrap();
    let stub = write_ocr_stub(&dir);
    let output = Command::new(binary())
        .args(["doctor", "--json", "--config"])
        .arg(&config)
        .env("PAPERFORGE_OCR_BIN", &stub)
        .env("STUB_MODE", "providers_fail")
        .env_remove("PAPERFORGE_TRANS_CONFIG")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["checks"]["ocr_provider_status"], Value::Null);
    assert!(payload["checks"]["ocr_provider_status_error"]
        .as_str()
        .is_some_and(|text| !text.is_empty()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn legacy_ocr_config_section_warns_without_leaking_token() {
    let dir = temp_dir("legacy-ocr-warn");
    let config = dir.join("config.toml");
    let secret = "super-secret-ocr-token-999";
    std::fs::write(
        &config,
        format!(
            "[translation]\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"m\"\napi_key = \"\"\n\n[ocr]\nprovider = \"paddleocr\"\ntoken = \"{secret}\"\n"
        ),
    )
    .unwrap();
    let output = Command::new(binary())
        .args(["doctor", "--json", "--config"])
        .arg(&config)
        .env_remove("PAPERFORGE_OCR_BIN")
        .env_remove("PAPERFORGE_TRANS_CONFIG")
        .env("PAPERFORGE_TRANS_PYTHON", "definitely-not-a-python")
        .env("PATH", "")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("deprecated [ocr]"),
        "expected deprecation warning in stderr, got: {stderr}"
    );
    assert!(!stderr.contains(secret), "token leaked to stderr: {stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn translate_ocr_config_file_keeps_secret_out_of_argv() {
    let dir = temp_dir("ocr-config-file");
    let pdf = dir.join("sample.pdf");
    write_minimal_pdf(&pdf);
    let out_dir = dir.join("out");
    let cfg_file = dir.join("ocr_cfg.json");
    let secret = "top-secret-ocr-key-42";
    std::fs::write(
        &cfg_file,
        format!("{{\"token\": \"{secret}\", \"endpoint\": \"https://example.invalid\"}}"),
    )
    .unwrap();
    let stub = write_ocr_stub(&dir);
    let record = dir.join("record.json");
    let output = Command::new(binary())
        .args(["translate"])
        .arg(&pdf)
        .args(["--output"])
        .arg(&out_dir)
        .args([
            "--provider",
            "mock",
            "--no-preview",
            "--ocr-provider",
            "stub-ocr",
            "--ocr-config-file",
        ])
        .arg(&cfg_file)
        .env("PAPERFORGE_OCR_BIN", &stub)
        .env("STUB_MODE", "record")
        .env("STUB_RECORD_PATH", &record)
        .env_remove("PAPERFORGE_TRANS_CONFIG")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("stub stop after config check"),
        "unexpected stderr: {stderr}"
    );
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
    let argv = recorded["argv"].as_array().unwrap();
    assert!(
        !argv
            .iter()
            .any(|item| item.as_str().unwrap_or("").contains(secret)),
        "secret appeared in argv: {argv:?}"
    );
    assert_eq!(recorded["provider_config"]["token"], secret);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn translate_cancel_stdin_propagates_to_ocr_and_exits_130() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    let dir = temp_dir("ocr-cancel-stdin");
    let pdf = dir.join("sample.pdf");
    write_minimal_pdf(&pdf);
    let out_dir = dir.join("out");
    let stub = write_ocr_stub(&dir);
    let mut child = Command::new(binary())
        .args(["translate"])
        .arg(&pdf)
        .args(["--output"])
        .arg(&out_dir)
        .args([
            "--provider",
            "mock",
            "--no-preview",
            "--events",
            "--cancel-stdin",
        ])
        .env("PAPERFORGE_OCR_BIN", &stub)
        .env("STUB_MODE", "wait_cancel")
        .env_remove("PAPERFORGE_TRANS_CONFIG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let stdout = child.stdout.take().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut saw_progress = false;
    let mut saw_cancelled = false;
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if line.contains("\"ocr_progress\"") && !saw_progress {
            saw_progress = true;
            writeln!(stdin, "cancel").unwrap();
            stdin.flush().unwrap();
        }
        if line.contains("\"cancelled\"") {
            saw_cancelled = true;
        }
    }
    let status = child.wait().unwrap();
    assert!(
        saw_progress,
        "expected ocr_progress event before cancelling"
    );
    assert!(saw_cancelled, "expected cancelled event on stdout");
    assert_eq!(status.code(), Some(130));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn layout_cli_dry_run_stream_and_incremental_cache() {
    let dir = temp_dir("layout-cli-stream");
    let derived = dir.join("derived");
    std::fs::create_dir_all(&derived).unwrap();
    let jsonl = [
        r#"{"block_id":"p1_b1","page":1,"reading_order":1,"role":"body_paragraph","bbox":{"space":"page_normalized","x0":0.08,"y0":0.10,"x1":0.48,"y1":0.22},"text":"First page intro."}"#,
        r#"{"block_id":"p1_fig","page":1,"reading_order":2,"role":"figure","bbox":[0.52,0.10,0.92,0.35],"text":"ROC curve"}"#,
        r#"{"block_id":"p2_b1","page":2,"reading_order":1,"role":"body_paragraph","bbox":[0.08,0.10,0.92,0.22],"text":"Second page results."}"#,
    ]
    .join("\n");
    std::fs::write(derived.join("blocks.structured.jsonl"), jsonl).unwrap();
    let out_path = dir.join("trans-layout.json");

    let run1 = Command::new(binary())
        .args(["layout", "--bundle"])
        .arg(&dir)
        .args(["--pages", "1", "--target-lang", "zh", "--out"])
        .arg(&out_path)
        .args(["--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(run1.status.success(), "{:?}", run1);
    let doc1: Value = serde_json::from_slice(&run1.stdout).unwrap();
    assert_eq!(doc1["schema_version"], 1);
    assert_eq!(doc1["translated_pages"], serde_json::json!([1]));
    let b1 = doc1["blocks"].as_array().unwrap();
    assert_eq!(b1[0]["status"], "translated");
    assert_eq!(b1[1]["preserve_original_mask"], true);
    assert_eq!(b1[1]["status"], "preserved");
    assert_eq!(b1[2]["status"], "pending");

    let run2 = Command::new(binary())
        .args(["layout", "--bundle"])
        .arg(&dir)
        .args(["--pages", "1,2", "--target-lang", "zh", "--out"])
        .arg(&out_path)
        .args(["--dry-run", "--stream"])
        .output()
        .unwrap();
    assert!(run2.status.success(), "{:?}", run2);
    let stdout2 = String::from_utf8_lossy(&run2.stdout);
    let lines: Vec<Value> = stdout2
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0]["event"], "block");
    assert_eq!(lines[0]["block"]["status"], "cached");
    assert_eq!(lines[1]["block"]["preserve_original_mask"], true);
    assert_eq!(lines[2]["block"]["status"], "translated");
    assert_eq!(lines[3]["event"], "done");
    assert_eq!(lines[3]["stats"]["cached"], 1);
    assert_eq!(lines[3]["stats"]["translated"], 1);
    assert_eq!(lines[3]["stats"]["preserved"], 1);
    let _ = std::fs::remove_dir_all(&dir);
}

fn write_minimal_bundle(dir: &std::path::Path) {
    let derived = dir.join("derived");
    std::fs::create_dir_all(&derived).unwrap();
    std::fs::write(dir.join("bundle.manifest.json"), "{}").unwrap();
    let resolved = serde_json::json!({
        "doc_id": "contract_sample",
        "pages": [
            {
                "page": 1,
                "width": 200.0,
                "height": 200.0,
                "blocks": [
                    {
                        "block_id": "p1_b1",
                        "page": 1,
                        "reading_order": 1,
                        "role": "body_paragraph",
                        "bbox": [20.0, 30.0, 180.0, 90.0],
                        "text": "Attention mechanisms enable parallel sequence modeling.",
                        "font_size": 10.0
                    }
                ]
            }
        ]
    });
    std::fs::write(
        derived.join("resolved_document.json"),
        serde_json::to_string_pretty(&resolved).unwrap(),
    )
    .unwrap();
    let structured = r#"{"block_id":"p1_b1","page":1,"reading_order":1,"role":"body_paragraph","bbox":[20.0,30.0,180.0,90.0],"text":"Attention mechanisms enable parallel sequence modeling.","font_size":10.0}"#;
    std::fs::write(
        derived.join("blocks.structured.jsonl"),
        format!("{structured}\n"),
    )
    .unwrap();
}

#[test]
fn translate_layout_only_exports_canonical_cache_without_pdf() {
    let dir = temp_dir("scheme-a-cache-out");
    let pdf = dir.join("sample.pdf");
    let bundle = dir.join("bundle");
    let out_dir = dir.join("out");
    let cache_out = dir.join("trans-cache.zh.json");
    write_minimal_pdf(&pdf);
    write_minimal_bundle(&bundle);

    let output = Command::new(binary())
        .args(["translate"])
        .arg(&pdf)
        .args(["-b"])
        .arg(&bundle)
        .args(["-o"])
        .arg(&out_dir)
        .args([
            "--provider",
            "mock",
            "--from",
            "en",
            "--to",
            "zh",
            "--layout-only",
            "--no-preview",
            "--cache-out",
        ])
        .arg(&cache_out)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!out_dir.join("translated.pdf").exists());
    assert!(!out_dir.join(".translation_cache.json").exists());
    assert!(cache_out.is_file());

    let raw = std::fs::read(&cache_out).unwrap();
    assert!(
        raw.len() < 64 * 1024,
        "expected compact cache <64KB, got {}",
        raw.len()
    );
    let cache: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(cache["schema_version"], 1);
    assert_eq!(cache["source_lang"], "en");
    assert_eq!(cache["target_lang"], "zh");
    assert_eq!(cache["model"], "mock");
    assert_eq!(cache["source_pdf_sha256"].as_str().unwrap().len(), 64);
    assert!(cache["updated_at"].as_u64().unwrap() > 0);
    let entries = cache["entries"].as_object().unwrap();
    assert!(!entries.is_empty());

    // Resume via --cache-in into a second canonical cache file must hit 100% cache.
    let cache_out_2 = dir.join("trans-cache.zh.resumed.json");
    let out_dir_2 = dir.join("out2");
    let run2 = Command::new(binary())
        .args(["translate"])
        .arg(&pdf)
        .args(["-b"])
        .arg(&bundle)
        .args(["-o"])
        .arg(&out_dir_2)
        .args([
            "--provider",
            "mock",
            "--from",
            "en",
            "--to",
            "zh",
            "--layout-only",
            "--no-preview",
            "--events",
            "--cache-in",
        ])
        .arg(&cache_out)
        .args(["--cache-out"])
        .arg(&cache_out_2)
        .output()
        .unwrap();
    assert!(
        run2.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run2.stdout),
        String::from_utf8_lossy(&run2.stderr)
    );
    assert!(!out_dir_2.join("translated.pdf").exists());
    assert!(cache_out_2.is_file());
    let events_stdout = String::from_utf8_lossy(&run2.stdout);
    let translated_event = events_stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|ev| ev["event"] == "translated")
        .expect("expected translated event");
    assert_eq!(translated_event["effect"]["provider_calls"], 0);
    assert_eq!(translated_event["effect"]["cache_hits"], entries.len());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_stdout_streams_valid_pdf_with_zero_disk_writes() {
    let dir = temp_dir("scheme-a-render-stdout");
    let pdf = dir.join("sample.pdf");
    let bundle = dir.join("bundle");
    let out_dir = dir.join("out");
    let cache_out = dir.join("trans-cache.zh.json");
    write_minimal_pdf(&pdf);
    write_minimal_bundle(&bundle);

    let export = Command::new(binary())
        .args(["translate"])
        .arg(&pdf)
        .args(["-b"])
        .arg(&bundle)
        .args(["-o"])
        .arg(&out_dir)
        .args([
            "--provider",
            "mock",
            "--from",
            "en",
            "--to",
            "zh",
            "--layout-only",
            "--no-preview",
            "--cache-out",
        ])
        .arg(&cache_out)
        .output()
        .unwrap();
    assert!(
        export.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&export.stderr)
    );

    // Snapshot an isolated render cwd to verify ZERO disk files are created.
    let render_cwd = dir.join("render_cwd");
    std::fs::create_dir_all(&render_cwd).unwrap();

    let render = Command::new(binary())
        .current_dir(&render_cwd)
        .args(["render"])
        .arg(&pdf)
        .args(["-b"])
        .arg(&bundle)
        .args(["--cache"])
        .arg(&cache_out)
        .args(["--from", "en", "--to", "zh", "--stdout"])
        .output()
        .unwrap();
    assert!(
        render.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&render.stderr)
    );
    assert!(
        render.stdout.starts_with(b"%PDF-"),
        "expected raw %PDF- bytes on stdout, got {} bytes starting with {:?}",
        render.stdout.len(),
        &render.stdout[..render.stdout.len().min(16)]
    );
    assert!(
        render.stdout.windows(5).any(|w| w == b"%%EOF"),
        "expected %%EOF marker in rendered PDF stream"
    );
    assert!(
        std::fs::read_dir(&render_cwd).unwrap().next().is_none(),
        "expected zero files written in render cwd"
    );
    let stderr = String::from_utf8_lossy(&render.stderr);
    assert!(
        !stderr.contains("missed"),
        "expected 100% cache hit with zero missing units, stderr: {stderr}"
    );

    // Also verify legacy flat `.translation_cache.json` map format works seamlessly.
    let envelope: Value = serde_json::from_slice(&std::fs::read(&cache_out).unwrap()).unwrap();
    let legacy_cache = dir.join("legacy_flat_cache.json");
    std::fs::write(
        &legacy_cache,
        serde_json::to_string(&envelope["entries"]).unwrap(),
    )
    .unwrap();
    let render_legacy = Command::new(binary())
        .current_dir(&render_cwd)
        .args(["render"])
        .arg(&pdf)
        .args(["-b"])
        .arg(&bundle)
        .args(["--cache"])
        .arg(&legacy_cache)
        .args(["--from", "en", "--to", "zh", "--stdout"])
        .output()
        .unwrap();
    assert!(
        render_legacy.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&render_legacy.stderr)
    );
    assert!(render_legacy.stdout.starts_with(b"%PDF-"));
    assert!(
        !String::from_utf8_lossy(&render_legacy.stderr).contains("missed"),
        "expected 100% legacy flat cache hit, stderr: {}",
        String::from_utf8_lossy(&render_legacy.stderr)
    );

    // Also verify `-o <OUT_PDF>` writes an identical valid PDF to disk.
    let out_pdf = dir.join("rendered_out.pdf");
    let render_file = Command::new(binary())
        .args(["render"])
        .arg(&pdf)
        .args(["-b"])
        .arg(&bundle)
        .args(["--cache"])
        .arg(&cache_out)
        .args(["--from", "en", "--to", "zh", "-o"])
        .arg(&out_pdf)
        .output()
        .unwrap();
    assert!(
        render_file.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&render_file.stderr)
    );
    let written = std::fs::read(&out_pdf).unwrap();
    assert!(written.starts_with(b"%PDF-"));
    assert!(written.windows(5).any(|w| w == b"%%EOF"));
    assert_eq!(written.len(), render.stdout.len());

    // Verify `-o <OUT_PDF> --json` emits the machine-readable summary JSON contract.
    let out_pdf_json = dir.join("rendered_out_json.pdf");
    let render_json = Command::new(binary())
        .args(["render"])
        .arg(&pdf)
        .args(["-b"])
        .arg(&bundle)
        .args(["--cache"])
        .arg(&cache_out)
        .args(["--from", "en", "--to", "zh", "-o"])
        .arg(&out_pdf_json)
        .args(["--json"])
        .output()
        .unwrap();
    assert!(
        render_json.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&render_json.stderr)
    );
    let summary: Value = serde_json::from_slice(&render_json.stdout).unwrap_or_else(|err| {
        panic!(
            "expected valid JSON on stdout: {err}; stdout={}",
            String::from_utf8_lossy(&render_json.stdout)
        )
    });
    assert_eq!(summary["ok"], true);
    assert_eq!(
        summary["output_pdf"].as_str().unwrap().replace('\\', "/"),
        out_pdf_json.to_string_lossy().replace('\\', "/")
    );
    assert_eq!(
        summary["bytes"].as_u64().unwrap() as usize,
        std::fs::read(&out_pdf_json).unwrap().len()
    );
    assert!(summary["pages"].as_u64().unwrap() >= 1);
    assert!(summary["cache_hit"].as_u64().unwrap() >= 1);
    assert_eq!(summary["cache_missing"], 0);
    assert!(summary["duration_ms"].is_u64());

    // Verify `--stdout` + `--json` fails cleanly with non-zero exit and error on stderr.
    let render_conflict = Command::new(binary())
        .args(["render"])
        .arg(&pdf)
        .args(["-b"])
        .arg(&bundle)
        .args(["--cache"])
        .arg(&cache_out)
        .args(["--stdout", "--json"])
        .output()
        .unwrap();
    assert!(!render_conflict.status.success());
    assert!(
        render_conflict.stdout.is_empty(),
        "expected empty stdout on --stdout --json conflict"
    );
    assert!(
        !render_conflict.stderr.is_empty(),
        "expected error message on stderr on --stdout --json conflict"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn translate_without_cache_flags_preserves_legacy_outputs() {
    let dir = temp_dir("legacy-translate-outputs");
    let pdf = dir.join("sample.pdf");
    let bundle = dir.join("bundle");
    let out_dir = dir.join("out");
    write_minimal_pdf(&pdf);
    write_minimal_bundle(&bundle);

    let output = Command::new(binary())
        .args(["translate"])
        .arg(&pdf)
        .args(["-b"])
        .arg(&bundle)
        .args(["-o"])
        .arg(&out_dir)
        .args([
            "--provider",
            "mock",
            "--from",
            "en",
            "--to",
            "zh",
            "--no-preview",
            "--events",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(out_dir.join("translated.pdf").is_file());
    assert!(out_dir.join("layout.json").is_file());
    assert!(out_dir.join("translation.json").is_file());
    let flat_cache_path = out_dir.join(".translation_cache.json");
    assert!(flat_cache_path.is_file());
    let flat_cache: Value =
        serde_json::from_slice(&std::fs::read(&flat_cache_path).unwrap()).unwrap();
    let flat_obj = flat_cache.as_object().unwrap();
    assert!(!flat_obj.is_empty());
    assert!(
        !flat_obj.contains_key("schema_version") && !flat_obj.contains_key("entries"),
        "legacy flat .translation_cache.json must not be wrapped in canonical envelope"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let events: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|ev| ev["event"].as_str().map(str::to_string))
        .collect();
    for expected in [
        "layout_done",
        "translated",
        "typeset_done",
        "composed",
        "artifacts_written",
    ] {
        assert!(
            events.iter().any(|ev| ev == expected),
            "missing expected event {expected} in {events:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

fn write_title_and_body_bundle(dir: &std::path::Path) {
    let derived = dir.join("derived");
    std::fs::create_dir_all(&derived).unwrap();
    std::fs::write(dir.join("bundle.manifest.json"), "{}").unwrap();
    let resolved = serde_json::json!({
        "doc_id": "preset_sample",
        "pages": [
            {
                "page": 1,
                "width": 595.0,
                "height": 842.0,
                "blocks": [
                    {
                        "block_id": "p1_title",
                        "page": 1,
                        "reading_order": 1,
                        "role": "paper_title",
                        "bbox": [40.0, 40.0, 550.0, 80.0],
                        "text": "Attention Is All You Need",
                        "font_size": 18.0
                    },
                    {
                        "block_id": "p1_body",
                        "page": 1,
                        "reading_order": 2,
                        "role": "body_paragraph",
                        "bbox": [40.0, 100.0, 550.0, 220.0],
                        "text": "Transformer networks rely entirely on self-attention.",
                        "font_size": 10.5
                    }
                ]
            }
        ]
    });
    std::fs::write(
        derived.join("resolved_document.json"),
        serde_json::to_string_pretty(&resolved).unwrap(),
    )
    .unwrap();
    let structured = [
        r#"{"block_id":"p1_title","page":1,"reading_order":1,"role":"paper_title","bbox":[40.0,40.0,550.0,80.0],"text":"Attention Is All You Need","font_size":18.0}"#,
        r#"{"block_id":"p1_body","page":1,"reading_order":2,"role":"body_paragraph","bbox":[40.0,100.0,550.0,220.0],"text":"Transformer networks rely entirely on self-attention.","font_size":10.5}"#,
    ]
    .join("\n");
    std::fs::write(
        derived.join("blocks.structured.jsonl"),
        format!("{structured}\n"),
    )
    .unwrap();
}

fn pdf_base_fonts(pdf_bytes: &[u8]) -> Vec<String> {
    let doc = lopdf::Document::load_mem(pdf_bytes).expect("rendered output must be a valid PDF");
    let mut names = Vec::new();
    for obj in doc.objects.values() {
        if let Ok(dict) = obj.as_dict() {
            if let Ok(base_font) = dict.get(b"BaseFont").and_then(lopdf::Object::as_name) {
                let name = String::from_utf8_lossy(base_font).into_owned();
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

#[test]
fn render_font_presets_embed_expected_fonts_and_keep_bold_headings() {
    let dir = temp_dir("font-presets-render");
    let pdf = dir.join("sample.pdf");
    let bundle = dir.join("bundle");
    let out_dir = dir.join("out");
    let cache_out = dir.join("trans-cache.zh.json");
    write_minimal_pdf(&pdf);
    write_title_and_body_bundle(&bundle);

    // Export canonical cache with mock provider (offline, deterministic).
    let export = Command::new(binary())
        .args(["translate"])
        .arg(&pdf)
        .args(["-b"])
        .arg(&bundle)
        .args(["-o"])
        .arg(&out_dir)
        .args([
            "--provider",
            "mock",
            "--from",
            "en",
            "--to",
            "zh",
            "--font-preset",
            "medium_serif",
            "--layout-only",
            "--no-preview",
            "--cache-out",
        ])
        .arg(&cache_out)
        .output()
        .unwrap();
    assert!(
        export.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&export.stderr)
    );
    let translation: Value =
        serde_json::from_slice(&std::fs::read(out_dir.join("translation.json")).unwrap()).unwrap();
    let typo_stage = translation["performance"]["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["stage"] == "typography")
        .expect("typography stage missing");
    assert_eq!(typo_stage["effect"]["font_preset"], "medium_serif");
    let has_stzhongsong = cfg!(windows) && {
        let win_dir = std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        win_dir.join("Fonts").join("STZHONGS.TTF").is_file()
    };
    if cfg!(windows) {
        if has_stzhongsong {
            assert_eq!(typo_stage["effect"]["body_cjk"], "STZHONGS.TTF");
        } else {
            let body = typo_stage["effect"]["body_cjk"].as_str().unwrap_or("");
            assert!(
                matches!(
                    body,
                    "simsun.ttc" | "simsun.ttf" | "STSONG.TTF" | "msyh.ttc" | "simhei.ttf"
                ),
                "unexpected Windows fallback body font for medium_serif: {body}"
            );
        }
        assert_eq!(typo_stage["effect"]["heading_cjk"], "msyhbd.ttc");
    }

    // Replace mock translations with Chinese text so both body and heading CJK fonts embed.
    let mut cache: Value = serde_json::from_slice(&std::fs::read(&cache_out).unwrap()).unwrap();
    for (_key, val) in cache["entries"].as_object_mut().unwrap().iter_mut() {
        let s = val.as_str().unwrap_or("");
        if s.contains("Attention") {
            *val = Value::String("注意力机制就是一切".to_string());
        } else {
            *val = Value::String("变换器网络完全依赖自注意力机制进行并行序列建模。".to_string());
        }
    }
    std::fs::write(&cache_out, serde_json::to_vec(&cache).unwrap()).unwrap();

    for preset in [
        "medium_serif",
        "editorial_serif",
        "classic_song",
        "modern_sans",
    ] {
        let render = Command::new(binary())
            .args(["render"])
            .arg(&pdf)
            .args(["-b"])
            .arg(&bundle)
            .args(["--cache"])
            .arg(&cache_out)
            .args([
                "--from",
                "en",
                "--to",
                "zh",
                "--font-preset",
                preset,
                "--stdout",
            ])
            .output()
            .unwrap();
        assert!(
            render.status.success(),
            "preset {preset} failed: {}",
            String::from_utf8_lossy(&render.stderr)
        );
        assert!(render.stdout.starts_with(b"%PDF-"));
        let fonts = pdf_base_fonts(&render.stdout);
        assert!(
            !fonts.is_empty(),
            "preset {preset}: expected embedded fonts"
        );
        if cfg!(windows) && preset == "medium_serif" {
            let joined = fonts.join(", ");
            if has_stzhongsong {
                assert!(
                    fonts
                        .iter()
                        .any(|f| f.to_ascii_lowercase().contains("stzhongsong")),
                    "expected STZhongsong in embedded fonts for medium_serif, got: {joined}"
                );
            }
            assert!(
                fonts.iter().any(|f| {
                    let lower = f.to_ascii_lowercase();
                    lower.contains("yahei") && lower.contains("bold")
                }),
                "expected bold heading font (MicrosoftYaHei-Bold) alongside medium_serif body, got: {joined}"
            );
        }
    }

    // Invalid --font-preset exits cleanly with clap error code 2.
    let invalid = Command::new(binary())
        .args(["render"])
        .arg(&pdf)
        .args(["-b"])
        .arg(&bundle)
        .args(["--cache"])
        .arg(&cache_out)
        .args(["--font-preset", "bogus_preset", "--stdout"])
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}
