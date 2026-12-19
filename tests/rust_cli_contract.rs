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
            "--ocr-provider",
            "mineru",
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
    assert_eq!(payload["ocr_provider"], "mineru");
    assert_eq!(payload["ocr_token_set"], false);
    assert_eq!(payload["tested"], false);
    assert_eq!(
        payload["config_path"].as_str().unwrap().replace('\\', "/"),
        config.to_string_lossy().replace('\\', "/")
    );
    assert!(config.is_file());
    let saved = std::fs::read_to_string(&config).unwrap();
    assert!(saved.contains("should-not-leak"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn setup_missing_paddle_token_is_usage_error() {
    let dir = temp_dir("missing-token");
    let config = dir.join("config.toml");
    let output = Command::new(binary())
        .args(["setup", "--non-interactive", "--skip-test", "--config"])
        .arg(&config)
        .env_remove("PADDLEOCR_ACCESS_TOKEN")
        .env_remove("PADDLEOCR_API_TOKEN")
        .env_remove("PAPERFORGE_TRANS_CONFIG")
        .env_remove("PAPERFORGE_TRANS_OCR_PROVIDER")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("https://aistudio.baidu.com/account/accessToken"));
    assert!(!config.exists());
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
