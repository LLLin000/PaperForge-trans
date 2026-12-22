//! Command-line interface for the Rust PaperForge-trans core.

use crate::config::{
    config_path, load_config, mask_secret, resolve_settings, save_config, validate_url, AppConfig,
    EffectiveSettings, ResolveOverrides,
};
use crate::models::TranslationUnit;
use crate::ocr::{ocr_provider_statuses, probe_ocr_version, CANCELLED};
use crate::pipeline::{load_glossary, render_to_bytes, transform, RenderRequest, TransformRequest};
use crate::translate::{
    safe_duration_secs, MockProvider, OllamaProvider, OpenAICompatProvider, TranslationProvider,
};
use crate::typeset::{resolve_typography, FontPreset};
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(
    name = "paperforge-trans",
    version,
    about = "Layout-preserving academic PDF translation built on PaperForge-ocr."
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Translate an academic PDF preserving layout.
    Translate(Box<TranslateArgs>),
    /// Pure in-memory PDF render from an OCR bundle and translation cache JSON (zero LLM/network calls).
    Render(RenderArgs),
    /// Build or incrementally update block-level live translation layout IR (`trans-layout.json`).
    Layout(LayoutArgs),
    /// Inspect bundle layout skeleton inference.
    Inspect(InspectArgs),
    /// Check runtime prerequisites.
    Doctor(DoctorArgs),
    /// Configure the translation provider (OCR belongs to PaperForge-ocr).
    Setup(SetupArgs),
}

#[derive(Args, Debug)]
struct TranslateArgs {
    /// Source PDF path.
    pdf: PathBuf,
    /// Existing PaperForge-ocr bundle; when omitted, OCR writes to <output>/ocr_bundle.
    #[arg(long, short = 'b')]
    bundle: Option<PathBuf>,
    /// Pass-through PaperForge-ocr provider name (default: OCR library decides).
    #[arg(long)]
    ocr_provider: Option<String>,
    /// OCR provider configuration as a JSON object (pass-through to PaperForge-ocr).
    #[arg(long)]
    ocr_config: Option<String>,
    /// Path to a JSON file containing OCR provider configuration (avoids secrets in argv).
    #[arg(long)]
    ocr_config_file: Option<PathBuf>,
    /// Config file path (default: standard user config directory).
    #[arg(long)]
    config: Option<PathBuf>,
    /// Override translation API base URL (default: config or local Ollama).
    #[arg(long)]
    base_url: Option<String>,
    /// Override translation model name.
    #[arg(long)]
    model: Option<String>,
    /// Override translation API key (prefer config/env).
    #[arg(long)]
    api_key: Option<String>,
    /// Output directory.
    #[arg(long, short = 'o')]
    output: PathBuf,
    #[arg(long = "from", default_value = "en")]
    source_lang: String,
    #[arg(long = "to", default_value = "zh")]
    target_lang: String,
    #[arg(long, value_parser = ["openai", "ollama", "mock"], default_value = "openai")]
    provider: String,
    /// Optional glossary JSON path.
    #[arg(long)]
    glossary: Option<PathBuf>,
    /// CJK-capable font file (auto-detected if omitted).
    #[arg(long)]
    font: Option<PathBuf>,
    /// Chinese typography preset: medium_serif (default), editorial_serif, classic_song, modern_sans.
    #[arg(long = "font-preset", value_parser = FontPreset::parse)]
    font_preset: Option<FontPreset>,
    /// Run layout + translation without PDF composition.
    #[arg(long)]
    layout_only: bool,
    /// Skip PNG preview rendering.
    #[arg(long)]
    no_preview: bool,
    /// Comma-separated preview page numbers (e.g. 1,2).
    #[arg(long)]
    preview_pages: Option<String>,
    /// Emit JSONL progress events on stdout.
    #[arg(long)]
    events: bool,
    /// Read cancel/stop/q from stdin.
    #[arg(long)]
    cancel_stdin: bool,
    /// Pre-load existing translation cache JSON (canonical or legacy flat) before translating.
    #[arg(long)]
    cache_in: Option<PathBuf>,
    /// Write canonical compact translation cache JSON (e.g. `trans-cache.zh.json`).
    #[arg(long)]
    cache_out: Option<PathBuf>,
}

#[derive(Args, Debug)]
struct RenderArgs {
    /// Source PDF path.
    pdf: PathBuf,
    /// Existing PaperForge-ocr bundle directory.
    #[arg(long, short = 'b')]
    bundle: PathBuf,
    /// Translation cache JSON path (canonical `trans-cache.<lang>.json` or legacy flat `.translation_cache.json`).
    #[arg(long)]
    cache: PathBuf,
    #[arg(long = "from", default_value = "en")]
    source_lang: String,
    #[arg(long = "to", default_value = "zh")]
    target_lang: String,
    /// CJK-capable font file (auto-detected if omitted).
    #[arg(long)]
    font: Option<PathBuf>,
    /// Chinese typography preset: medium_serif (default), editorial_serif, classic_song, modern_sans.
    #[arg(long = "font-preset", value_parser = FontPreset::parse)]
    font_preset: Option<FontPreset>,
    /// Optional glossary JSON path used during translation.
    #[arg(long)]
    glossary: Option<PathBuf>,
    /// Optional provider hint for resolving legacy flat cache keys (e.g. `mock`, `openai:gpt-4o-mini`).
    #[arg(long)]
    provider: Option<String>,
    /// Optional model hint for resolving legacy flat cache keys.
    #[arg(long)]
    model: Option<String>,
    /// Write raw PDF bytes directly to stdout (all logs/errors go strictly to stderr).
    #[arg(long, conflicts_with = "output")]
    stdout: bool,
    /// Output PDF path.
    #[arg(long, short = 'o', conflicts_with = "stdout")]
    output: Option<PathBuf>,
    /// Emit machine-readable JSON summary on stdout when writing with `-o <OUT_PDF>`.
    #[arg(long, conflicts_with = "stdout")]
    json: bool,
}

#[derive(Args, Debug)]
struct LayoutArgs {
    /// PaperForge-ocr bundle directory containing `blocks.structured.jsonl`.
    #[arg(long, short = 'b')]
    bundle: PathBuf,
    /// Comma-separated 1-based page numbers to translate (e.g. 1,2,3). Defaults to all pages.
    #[arg(long)]
    pages: Option<String>,
    /// Source language code.
    #[arg(long = "from", visible_alias = "source-lang", default_value = "en")]
    source_lang: String,
    /// Target language code.
    #[arg(long = "to", visible_alias = "target-lang", default_value = "zh")]
    target_lang: String,
    /// Output path for `trans-layout.json` (defaults to `<bundle>/derived/trans-layout.json`).
    #[arg(long, short = 'o')]
    out: Option<PathBuf>,
    /// Config file path (default: standard user config directory).
    #[arg(long)]
    config: Option<PathBuf>,
    /// Override translation API base URL.
    #[arg(long)]
    base_url: Option<String>,
    /// Override translation model name.
    #[arg(long)]
    model: Option<String>,
    /// Override translation API key (prefer config/env).
    #[arg(long)]
    api_key: Option<String>,
    /// Optional glossary JSON path.
    #[arg(long)]
    glossary: Option<PathBuf>,
    /// Deterministic zero-network translation mode for tests and offline previews.
    #[arg(long)]
    dry_run: bool,
    /// Emit machine-readable JSON layout output on stdout.
    #[arg(long)]
    json: bool,
    /// Emit NDJSON block-by-block stream events on stdout.
    #[arg(long)]
    stream: bool,
}

#[derive(Args, Debug)]
struct InspectArgs {
    bundle: PathBuf,
    #[arg(long)]
    pdf: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

#[derive(Args, Debug)]
struct DoctorArgs {
    #[arg(long)]
    json: bool,
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    base_url: Option<String>,
    #[arg(long)]
    model: Option<String>,
    /// Check writability of this output directory (default: cwd).
    #[arg(long)]
    output: Option<PathBuf>,
}

#[derive(Args, Debug)]
struct SetupArgs {
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    skip_test: bool,
    #[arg(long)]
    non_interactive: bool,
    #[arg(long)]
    base_url: Option<String>,
    #[arg(long)]
    model: Option<String>,
    #[arg(long)]
    api_key: Option<String>,
    /// Emit one machine-readable JSON object.
    #[arg(long)]
    json: bool,
}

struct SetupCancelled;

pub fn run_from(args: Vec<String>) -> i32 {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return if error.use_stderr() { 2 } else { 0 };
        }
    };
    let result = match cli.command {
        Commands::Translate(args) => cmd_translate(*args),
        Commands::Render(args) => cmd_render(args),
        Commands::Layout(args) => cmd_layout(args),
        Commands::Inspect(args) => cmd_inspect(args),
        Commands::Doctor(args) => cmd_doctor(args),
        Commands::Setup(args) => cmd_setup(args),
    };
    match result {
        Ok(code) => code,
        Err(message) => {
            eprintln!("error: {message}");
            1
        }
    }
}

pub fn run() -> i32 {
    run_from(std::env::args().collect())
}

fn read_line() -> Result<String, SetupCancelled> {
    let mut value = String::new();
    let read = std::io::stdin().read_line(&mut value);
    match read {
        Ok(0) | Err(_) => Err(SetupCancelled),
        Ok(_) => Ok(value.trim().to_string()),
    }
}

fn ask_text(
    label: &str,
    default: &str,
    required: bool,
    validate: Option<fn(&str) -> Option<&'static str>>,
) -> Result<String, SetupCancelled> {
    let suffix = if default.is_empty() {
        String::new()
    } else {
        format!(" [{default}]")
    };
    loop {
        print!("{label}{suffix}: ");
        let _ = std::io::stdout().flush();
        let raw = read_line()?;
        let value = if raw.is_empty() {
            default.to_string()
        } else {
            raw
        };
        if required && value.is_empty() {
            println!("  该项不能为空，请重新输入。");
            continue;
        }
        if let Some(check) = validate {
            if let Some(error) = check(&value) {
                println!("  {error}");
                continue;
            }
        }
        return Ok(value);
    }
}

fn read_secret_line() -> Result<String, SetupCancelled> {
    if !std::io::stdin().is_terminal() {
        return read_line();
    }
    #[cfg(unix)]
    {
        struct EchoGuard;
        impl Drop for EchoGuard {
            fn drop(&mut self) {
                let _ = std::process::Command::new("stty")
                    .arg("echo")
                    .stdin(std::process::Stdio::inherit())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
        let disabled = std::process::Command::new("stty")
            .arg("-echo")
            .stdin(std::process::Stdio::inherit())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        let _guard = disabled.then_some(EchoGuard);
        let result = read_line();
        if disabled {
            println!();
        }
        result
    }
    #[cfg(windows)]
    {
        let script = "$s = Read-Host -AsSecureString; $b = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($s); try { [Runtime.InteropServices.Marshal]::PtrToStringAuto($b) } finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($b) }";
        match std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(std::process::Stdio::inherit())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .output()
        {
            Ok(output) if output.status.success() => {
                let text = String::from_utf8_lossy(&output.stdout);
                Ok(text.trim_end_matches(['\r', '\n']).to_string())
            }
            Ok(_) => Err(SetupCancelled),
            Err(_) => read_line(),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        read_line()
    }
}

fn ask_secret(
    label: &str,
    existing: &str,
    required: bool,
    env_hint: &str,
) -> Result<String, SetupCancelled> {
    let mut hint = String::new();
    if !existing.is_empty() {
        hint.push_str("（已保存；回车保留，输入 - 清除）");
    }
    if !env_hint.is_empty() {
        hint.push_str(&format!("（环境变量 {env_hint} 优先）"));
    }
    loop {
        print!("{label}{hint}: ");
        let _ = std::io::stdout().flush();
        let raw = read_secret_line()?;
        let value = if raw.is_empty() {
            existing.to_string()
        } else if raw == "-" {
            String::new()
        } else {
            raw
        };
        let has_env = env_hint
            .split(" / ")
            .filter(|part| !part.is_empty())
            .any(|name| std::env::var(name).is_ok_and(|value| !value.is_empty()));
        if required && value.is_empty() && !has_env {
            println!("  需要填写 Token/Key，或先设置对应环境变量。");
            continue;
        }
        return Ok(value);
    }
}

fn ask_choose(
    label: &str,
    options: &[&str],
    default_index: usize,
) -> Result<usize, SetupCancelled> {
    println!("\n{label}");
    for (index, option) in options.iter().enumerate() {
        let marker = if index == default_index { "●" } else { "○" };
        println!("  {marker} {}. {option}", index + 1);
    }
    loop {
        print!("选择 [1-{}] (默认 {}): ", options.len(), default_index + 1);
        let _ = std::io::stdout().flush();
        let raw = read_line()?;
        if raw.is_empty() {
            return Ok(default_index);
        }
        if let Ok(number) = raw.parse::<usize>() {
            if number >= 1 && number <= options.len() {
                return Ok(number - 1);
            }
        }
        println!("  请输入 1-{} 的数字。", options.len());
    }
}

fn validate_url_text(value: &str) -> Option<&'static str> {
    if validate_url(value) {
        None
    } else {
        Some("API 地址必须是有效的 http:// 或 https:// URL")
    }
}

fn test_translation(settings: &EffectiveSettings) -> (bool, String) {
    let unit = TranslationUnit {
        unit_id: "setup-check".to_string(),
        kind: "paragraph".to_string(),
        role: "body_paragraph".to_string(),
        text: "Hello.".to_string(),
        block_ids: vec!["setup-check".to_string()],
        font_size: 10.0,
        ..Default::default()
    };
    let raw_timeout = std::env::var("PAPERFORGE_TRANS_TIMEOUT")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(15.0);
    let timeout = safe_duration_secs(raw_timeout, 15.0, 15.0).max(Duration::from_secs(1));
    let provider = OpenAICompatProvider::new(
        settings.api_key.clone(),
        settings.base_url.clone(),
        settings.model.clone(),
        Some(timeout),
    );
    match provider.translate(&[unit], "en", "zh", &BTreeMap::new()) {
        Ok(result) => {
            let text = result.first().cloned().unwrap_or_default();
            let preview: String = text.chars().take(48).collect();
            (true, format!("连接成功，示例译文：{preview}"))
        }
        Err(error) => (false, error),
    }
}

fn should_auto_setup(config_file: Option<&Path>) -> bool {
    let target = config_file.map(PathBuf::from).unwrap_or_else(config_path);
    if target.exists() {
        return false;
    }
    if std::env::var("PAPERFORGE_TRANS_NO_PROMPT").is_ok_and(|value| !value.is_empty()) {
        return false;
    }
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

fn setup_wizard(config_file: Option<&Path>, skip_test: bool) -> i32 {
    let target = config_file.map(PathBuf::from).unwrap_or_else(config_path);
    let existing = match load_config(Some(&target)) {
        Ok(config) => config,
        Err(error) => {
            println!("现有配置无法读取，将重新配置：{error}");
            AppConfig::default()
        }
    };
    println!("┌ PaperForge-trans 首次配置");
    println!("└────────────────────────");
    println!("配置文件：{}", target.display());
    #[cfg(unix)]
    println!("配置会写入本机；API Key 仅保存在本机配置文件（权限 0600）。");
    #[cfg(not(unix))]
    println!("配置会写入本机；API Key 仅保存在本机配置文件（受当前用户目录权限保护）。");
    println!("OCR 提供商与凭证由 PaperForge-ocr 管理，不在此处重复配置。");
    println!("命令行参数和环境变量优先于配置文件。\n");

    let mut base_url = existing.base_url.clone();
    let mut model = existing.model.clone();
    let mut api_key = existing.api_key.clone();
    loop {
        println!("[1/2] 翻译 API（OpenAI 兼容接口）");
        println!(
            "  本地 Ollama（无需 API Key）: Ollama 下载: https://ollama.com/download | Ollama 模型库: https://ollama.com/search"
        );
        base_url = match ask_text("API 地址", &base_url, true, Some(validate_url_text)) {
            Ok(value) => value,
            Err(SetupCancelled) => return 130,
        };
        model = match ask_text("模型名称", &model, true, None) {
            Ok(value) => value,
            Err(SetupCancelled) => return 130,
        };
        api_key = match ask_secret(
            "API Key（本地 Ollama 可留空）",
            &api_key,
            false,
            "PAPERFORGE_TRANS_API_KEY / OPENAI_API_KEY",
        ) {
            Ok(value) => value,
            Err(SetupCancelled) => return 130,
        };
        if skip_test {
            break;
        }
        let candidate = EffectiveSettings {
            base_url: base_url.clone(),
            model: model.clone(),
            api_key: api_key.clone(),
            config_path: target.clone(),
            config_exists: target.exists(),
            sources: BTreeMap::new(),
        };
        println!("正在测试翻译连接（最多约 15 秒）...");
        let (ok, message) = test_translation(&candidate);
        if ok {
            println!("[OK] {message}");
            break;
        }
        println!("[FAIL] 测试失败：{message}");
        let choice = match ask_choose(
            "测试失败后的处理",
            &["重新填写 API 地址/模型/Key", "仍然保存（稍后修复）"],
            0,
        ) {
            Ok(choice) => choice,
            Err(SetupCancelled) => return 130,
        };
        if choice == 1 {
            break;
        }
    }

    println!("\n[2/2] 确认配置");
    println!("  翻译 API : {base_url}");
    println!("  模型     : {model}");
    println!("  API Key  : {}", mask_secret(&api_key));
    println!("  OCR      : 由 PaperForge-ocr 管理（--ocr-provider / --ocr-config 透传）");
    let confirm = match ask_text("保存配置？(Y/n)", "y", false, None) {
        Ok(value) => value.to_lowercase(),
        Err(SetupCancelled) => return 130,
    };
    if !matches!(confirm.as_str(), "y" | "yes" | "是") {
        println!("已取消，未写入配置。");
        return 1;
    }
    let config = AppConfig {
        base_url,
        model,
        api_key,
    };
    match save_config(&config, Some(&target)) {
        Ok(saved) => {
            println!("\n[OK] 配置已保存：{}", saved.display());
            println!("下一步：");
            println!("  paperforge-ocr doctor          # 或 ocr/paperforge-ocr doctor，检查 OCR 运行时与提供方状态");
            println!("  paperforge-trans doctor");
            println!("  paperforge-trans translate paper.pdf --output out");
            0
        }
        Err(error) => {
            println!("保存配置失败：{error}");
            1
        }
    }
}

fn setup_non_interactive(args: &SetupArgs) -> i32 {
    let target = args.config.clone().unwrap_or_else(config_path);
    let outcome: Result<(AppConfig, EffectiveSettings, bool), (i32, String)> = (|| {
        let settings = resolve_settings(
            &ResolveOverrides {
                base_url: args.base_url.clone(),
                model: args.model.clone(),
                api_key: args.api_key.clone(),
            },
            Some(&target),
        )
        .map_err(|error| (1, error))?;
        if !validate_url(&settings.base_url) {
            return Err((
                1,
                "API 地址必须是有效的 http:// 或 https:// URL".to_string(),
            ));
        }
        let mut tested = false;
        if !args.skip_test {
            let (ok, message) = test_translation(&settings);
            if !ok {
                return Err((1, format!("Translation API test failed: {message}")));
            }
            tested = true;
        }
        let config = AppConfig {
            base_url: settings.base_url.clone(),
            model: settings.model.clone(),
            api_key: settings.api_key.clone(),
        };
        save_config(&config, Some(&target)).map_err(|error| (1, error))?;
        Ok((config, settings, tested))
    })();

    match outcome {
        Ok((config, settings, tested)) => {
            if args.json {
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "config_path": target,
                        "base_url": config.base_url,
                        "model": config.model,
                        "api_key_set": !config.api_key.is_empty(),
                        "tested": tested,
                    })
                );
            } else {
                println!("Configuration saved: {}", target.display());
                println!(
                    "Translation: {} ({}); API key: {}",
                    config.base_url,
                    config.model,
                    if config.api_key.is_empty() {
                        "not set"
                    } else {
                        "set"
                    }
                );
                println!(
                    "Translation test: {}",
                    if tested { "passed" } else { "skipped" }
                );
                println!("OCR: managed by PaperForge-ocr (pass --ocr-provider/--ocr-config-file; check `paperforge-ocr doctor` or `ocr/paperforge-ocr doctor`)");
                println!("Next: paperforge-trans doctor --json");
                println!("      paperforge-trans translate paper.pdf --output out --events");
            }
            let _ = settings;
            0
        }
        Err((code, message)) => {
            if args.json {
                println!("{}", json!({"ok": false, "error": message}));
            } else {
                eprintln!("Setup failed: {message}");
            }
            code
        }
    }
}

fn cmd_setup(args: SetupArgs) -> Result<i32, String> {
    if args.non_interactive {
        return Ok(setup_non_interactive(&args));
    }
    let target = args.config.clone();
    Ok(setup_wizard(target.as_deref(), args.skip_test))
}

fn parse_json_object(value: &str, flag: &str) -> Result<Map<String, Value>, String> {
    let parsed: Value = serde_json::from_str(value.trim_start_matches('\u{feff}'))
        .map_err(|error| format!("{flag} must be a JSON object: {error}"))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(format!("{flag} must be a JSON object")),
    }
}

fn parse_pages_arg(value: &str, flag: &str) -> Result<Vec<u32>, String> {
    let mut pages = Vec::new();
    for part in value.split(',') {
        let page: u32 = part
            .trim()
            .parse()
            .map_err(|_| format!("{flag} must be comma-separated positive page numbers"))?;
        if page == 0 {
            return Err(format!(
                "{flag} must be comma-separated positive page numbers"
            ));
        }
        pages.push(page);
    }
    if pages.is_empty() {
        return Err(format!(
            "{flag} must be comma-separated positive page numbers"
        ));
    }
    Ok(pages)
}

fn parse_preview_pages(value: &str) -> Result<Vec<u32>, String> {
    parse_pages_arg(value, "--preview-pages")
}

fn cmd_layout(args: LayoutArgs) -> Result<i32, String> {
    let pages = match args.pages.as_deref() {
        Some(raw) => Some(parse_pages_arg(raw, "--pages")?),
        None => None,
    };
    let out_path = args
        .out
        .unwrap_or_else(|| crate::live_layout::default_out_path(&args.bundle));
    let glossary = load_glossary(args.glossary.as_deref())?;
    let (model, provider): (String, Arc<dyn TranslationProvider>) = if args.dry_run {
        (
            crate::live_layout::DRY_RUN_MODEL.to_string(),
            Arc::new(MockProvider),
        )
    } else {
        let settings = resolve_settings(
            &ResolveOverrides {
                base_url: args.base_url.clone(),
                model: args.model.clone(),
                api_key: args.api_key.clone(),
            },
            args.config.as_deref(),
        )?;
        (
            settings.model.clone(),
            Arc::new(OpenAICompatProvider::new(
                settings.api_key,
                settings.base_url,
                settings.model,
                None,
            )),
        )
    };
    let request = crate::live_layout::LiveLayoutRequest {
        bundle_dir: args.bundle,
        pages,
        source_lang: args.source_lang,
        target_lang: args.target_lang,
        model,
        dry_run: args.dry_run,
        out_path: out_path.clone(),
        glossary,
    };
    let stream_enabled = args.stream;
    let (layout, stats) =
        crate::live_layout::build_live_layout(&request, provider.as_ref(), |block| {
            if stream_enabled {
                println!("{}", json!({"event": "block", "block": block}));
                let _ = std::io::stdout().flush();
            }
        })?;
    if stream_enabled {
        println!(
            "{}",
            json!({
                "event": "done",
                "schema_version": layout.schema_version,
                "doc_id": layout.doc_id,
                "target_lang": layout.target_lang,
                "model": layout.model,
                "page_count": layout.page_count,
                "translated_pages": layout.translated_pages,
                "output": out_path,
                "stats": stats,
            })
        );
        let _ = std::io::stdout().flush();
    } else if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&layout).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "doc={} pages={} translated_pages={:?} translated={} cached={} preserved={} skipped={} pending={} calls={} out={}",
            layout.doc_id,
            layout.page_count,
            layout.translated_pages,
            stats.translated,
            stats.cached,
            stats.preserved,
            stats.skipped,
            stats.pending,
            stats.provider_calls,
            out_path.display()
        );
    }
    Ok(0)
}

fn cmd_translate(args: TranslateArgs) -> Result<i32, String> {
    let events_enabled = args.events;
    let cancel_flag = Arc::new(AtomicBool::new(false));
    if args.cancel_stdin {
        let flag = cancel_flag.clone();
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            let mut line = String::new();
            loop {
                line.clear();
                if stdin.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let lower = line.trim().to_lowercase();
                if matches!(lower.as_str(), "cancel" | "stop" | "q") {
                    flag.store(true, Ordering::SeqCst);
                    break;
                }
            }
        });
    }
    let config_file = args.config.clone();
    if args.provider != "mock" && !events_enabled && should_auto_setup(config_file.as_deref()) {
        println!("首次使用：先完成配置向导（之后可用 `paperforge-trans setup` 修改）。");
        let status = setup_wizard(config_file.as_deref(), false);
        if status != 0 {
            return Ok(status);
        }
    }
    let settings = resolve_settings(
        &ResolveOverrides {
            base_url: args.base_url.clone(),
            model: args.model.clone(),
            api_key: args.api_key.clone(),
        },
        config_file.as_deref(),
    )?;
    let provider: Arc<dyn TranslationProvider> = match args.provider.as_str() {
        "mock" => Arc::new(MockProvider),
        "ollama" => Arc::new(OllamaProvider::new(
            settings.api_key.clone(),
            settings.base_url.clone(),
            settings.model.clone(),
            None,
        )),
        _ => Arc::new(OpenAICompatProvider::new(
            settings.api_key.clone(),
            settings.base_url.clone(),
            settings.model.clone(),
            None,
        )),
    };
    let ocr_config = match (args.ocr_config.as_deref(), args.ocr_config_file.as_deref()) {
        (Some(_), Some(_)) => {
            return Err("cannot specify both --ocr-config and --ocr-config-file".to_string());
        }
        (Some(raw), None) => parse_json_object(raw, "--ocr-config")?,
        (None, Some(path)) => {
            let text = std::fs::read_to_string(path).map_err(|error| {
                format!(
                    "failed to read --ocr-config-file {}: {error}",
                    path.display()
                )
            })?;
            parse_json_object(&text, "--ocr-config-file")?
        }
        (None, None) => Map::new(),
    };
    let preview_pages = match args.preview_pages.as_deref() {
        Some(raw) => Some(parse_preview_pages(raw)?),
        None => None,
    };
    let glossary = load_glossary(args.glossary.as_deref())?;
    let model_name = if args.provider == "mock" {
        "mock".to_string()
    } else {
        settings.model.clone()
    };
    let output_dir = args.output.clone();
    let bundle_dir = args
        .bundle
        .clone()
        .unwrap_or_else(|| output_dir.join("ocr_bundle"));
    let request = TransformRequest {
        pdf_path: args.pdf.clone(),
        bundle_dir,
        output_dir,
        source_lang: args.source_lang.clone(),
        target_lang: args.target_lang.clone(),
        provider: Some(provider),
        glossary,
        font_path: args.font.clone(),
        font_preset: args.font_preset,
        layout_only: args.layout_only,
        preview: !args.no_preview,
        preview_pages,
        ocr_provider: args.ocr_provider.clone(),
        ocr_provider_config: if ocr_config.is_empty() {
            None
        } else {
            Some(ocr_config)
        },
        bundle_explicit: args.bundle.is_some(),
        cancel: Some(cancel_flag),
        cache_in: args.cache_in.clone(),
        cache_out: args.cache_out.clone(),
        model_name: Some(model_name),
    };
    let mut progress = |event: &str, payload: Map<String, Value>| {
        if !events_enabled {
            return;
        }
        let mut out = Map::new();
        out.insert("event".into(), json!(event));
        for (key, value) in payload {
            out.insert(key, value);
        }
        println!("{}", Value::Object(out));
        let _ = std::io::stdout().flush();
    };
    let result = match transform(&request, &mut progress) {
        Ok(result) => result,
        Err(error) => {
            if error == CANCELLED {
                if events_enabled {
                    println!("{}", json!({"event": "cancelled"}));
                } else {
                    eprintln!("cancelled");
                }
                return Ok(130);
            }
            return Err(error);
        }
    };
    if !events_enabled {
        let pdf_info = result
            .translated_pdf
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "(layout-only)".to_string());
        println!(
            "doc={} units={} frames={} floats={} scale={} ext_pages={}",
            result.doc_id,
            result.unit_count,
            result.frame_count,
            result.float_count,
            result.scale,
            result.extension_pages.len()
        );
        println!("pdf={pdf_info}");
        println!("layout={}", result.layout_json.display());
        println!("translation={}", result.translation_json.display());
        if let Some(stages) = result.performance.get("stages").and_then(Value::as_array) {
            let summary = stages
                .iter()
                .filter_map(|stage| {
                    let name = stage.get("stage")?.as_str()?;
                    let duration = stage.get("duration_ms")?.as_u64()?;
                    Some(format!("{name}={duration}ms"))
                })
                .collect::<Vec<_>>()
                .join(" ");
            let total = result
                .performance
                .get("total_ms")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            println!("perf: total={total}ms {summary}");
        }
        for warning in &result.warnings {
            eprintln!("warning: {warning}");
        }
    }
    Ok(0)
}

fn cmd_render(args: RenderArgs) -> Result<i32, String> {
    if args.stdout && args.json {
        return Err("--json cannot be used with --stdout".to_string());
    }
    if !args.stdout && args.output.is_none() {
        return Err("specify either --stdout or -o <OUT_PDF>".to_string());
    }
    let glossary = load_glossary(args.glossary.as_deref())?;
    let request = RenderRequest {
        pdf_path: args.pdf,
        bundle_dir: args.bundle,
        cache_path: args.cache,
        source_lang: args.source_lang,
        target_lang: args.target_lang,
        glossary,
        font_path: args.font,
        font_preset: args.font_preset,
        provider_hint: args.provider,
        model_hint: args.model,
    };
    let result = render_to_bytes(&request)?;
    for warning in &result.warnings {
        eprintln!("warning: {warning}");
    }
    if result.missing_units > 0 {
        eprintln!(
            "warning: render cache missed {} unit(s) ({}/{} tasks hit); fell back to source text",
            result.missing_units,
            result.cache_hits,
            result.cache_hits + result.cache_misses
        );
    }
    if args.stdout {
        let mut stdout = std::io::stdout().lock();
        stdout
            .write_all(&result.pdf_bytes)
            .map_err(|error| format!("failed to write PDF bytes to stdout: {error}"))?;
        stdout
            .flush()
            .map_err(|error| format!("failed to flush stdout: {error}"))?;
    } else if let Some(ref output_path) = args.output {
        if let Some(parent) = output_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    format!("failed to create {}: {error}", parent.display())
                })?;
            }
        }
        std::fs::write(output_path, &result.pdf_bytes).map_err(|error| {
            format!("failed to write {}: {error}", output_path.display())
        })?;
        if args.json {
            let payload = json!({
                "ok": true,
                "doc_id": result.doc_id,
                "output_pdf": output_path.to_string_lossy(),
                "bytes": result.pdf_bytes.len(),
                "pages": result.page_count,
                "units": result.unit_count,
                "cache_hit": result.cache_hits,
                "cache_missing": result.missing_units,
                "cache_misses": result.cache_misses,
                "lines": result.lines_drawn,
                "duration_ms": result.duration_ms,
                "warnings": result.warnings,
            });
            println!(
                "{}",
                serde_json::to_string(&payload).map_err(|error| error.to_string())?
            );
        } else {
            println!(
                "doc={} pages={} units={} cache_hits={} cache_misses={} lines={} bytes={} duration_ms={} out={}",
                result.doc_id,
                result.page_count,
                result.unit_count,
                result.cache_hits,
                result.cache_misses,
                result.lines_drawn,
                result.pdf_bytes.len(),
                result.duration_ms,
                output_path.display()
            );
        }
    }
    Ok(0)
}

fn cmd_inspect(args: InspectArgs) -> Result<i32, String> {
    let bundle = crate::bundle::load_bundle(&args.bundle, args.pdf.as_deref())?;
    let layout = crate::layout::build_layout(&bundle);
    if args.json {
        let payload = json!({
            "doc_id": layout.doc_id,
            "pages": layout.page_count(),
            "column_counts": layout.column_counts,
            "column_bands": layout.column_bands,
            "template": {
                "columns": layout.template_columns,
                "top": layout.template_top,
                "bottom": layout.template_bottom,
            },
            "frames": layout.frames.iter().map(|frame| frame.to_json()).collect::<Vec<_>>(),
            "floats": layout.floats.iter().map(|float| float.to_json()).collect::<Vec<_>>(),
            "warnings": layout.warnings,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|error| error.to_string())?
        );
    } else {
        println!("doc={} pages={}", layout.doc_id, layout.page_count());
        for page in 1..=layout.page_count() {
            println!(
                "page {page}: columns={} bands={:?}",
                layout.column_counts.get(&page).copied().unwrap_or(0),
                layout.column_bands.get(&page).cloned().unwrap_or_default()
            );
        }
        for frame in &layout.frames {
            println!(
                "{} order={} col={} rect={:?} blocks={:?}",
                frame.frame_id,
                frame.order,
                frame.column,
                frame
                    .rect
                    .to_list()
                    .map(|value| (value * 10.0).round() / 10.0),
                frame.block_ids
            );
        }
        for float in &layout.floats {
            println!(
                "float {} kind={} page={} rect={:?}",
                float.float_id,
                float.kind,
                float.page,
                float
                    .rect
                    .to_list()
                    .map(|value| (value * 10.0).round() / 10.0)
            );
        }
        for warning in &layout.warnings {
            println!("warning: {warning}");
        }
    }
    Ok(0)
}

fn cmd_doctor(args: DoctorArgs) -> Result<i32, String> {
    let settings = resolve_settings(
        &ResolveOverrides {
            base_url: args.base_url,
            model: args.model,
            api_key: None,
        },
        args.config.as_deref(),
    )?;
    let mut checks = Map::new();
    let ocr_probe = probe_ocr_version();
    let preview_engine = crate::preview::preview_engine_available();
    checks.insert("paperforge_ocr".into(), json!(ocr_probe));
    checks.insert("rust_core".into(), json!(env!("CARGO_PKG_VERSION")));
    checks.insert("preview_engine".into(), json!(preview_engine));
    let env_font = std::env::var("PAPERFORGE_TRANS_FONT")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from);
    let (font, font_source) = if let Some(path) = env_font {
        if path.is_file() {
            (Some(path), "env")
        } else {
            (None, "env")
        }
    } else {
        match resolve_typography("zh", None) {
            Ok(typography) => (Some(typography.body_cjk.path), "auto"),
            Err(_) => (None, "none"),
        }
    };
    checks.insert(
        "font_zh".into(),
        font.as_ref()
            .map(|path| json!(path.to_string_lossy()))
            .unwrap_or(Value::Null),
    );
    checks.insert(
        "font_dir".into(),
        font.as_ref()
            .and_then(|path| path.parent())
            .map(|path| json!(path.to_string_lossy()))
            .unwrap_or(Value::Null),
    );
    checks.insert("font_source".into(), json!(font_source));
    checks.insert(
        "config_path".into(),
        json!(settings.config_path.to_string_lossy()),
    );
    checks.insert("config_exists".into(), json!(settings.config_exists));
    let mut provider_status_failed = false;
    let mut provider_status_error: Option<String> = None;
    let ocr_status = if ocr_probe.is_some() {
        match ocr_provider_statuses() {
            Ok(Value::Array(items)) => Value::Array(items),
            Ok(_) => {
                let message =
                    "OCR provider status returned unexpected JSON (expected array)".to_string();
                checks.insert("ocr_provider_status_error".into(), json!(message));
                provider_status_error = Some(message);
                provider_status_failed = true;
                Value::Null
            }
            Err(error) => {
                checks.insert("ocr_provider_status_error".into(), json!(error));
                provider_status_error = Some(error);
                provider_status_failed = true;
                Value::Null
            }
        }
    } else {
        Value::Null
    };
    checks.insert("ocr_provider_status".into(), ocr_status.clone());
    let base_url = settings.base_url.clone();
    let local_endpoint = base_url.contains("127.0.0.1")
        || base_url.contains("localhost")
        || base_url.contains("[::1]");
    checks.insert("translation_endpoint".into(), json!(base_url));
    checks.insert("translation_model".into(), json!(settings.model));
    checks.insert(
        "translation_key_ready".into(),
        json!(local_endpoint || !settings.api_key.is_empty()),
    );
    let output_target = args
        .output
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let mut probe = output_target.clone();
    while !probe.exists() {
        match probe.parent() {
            Some(parent) if parent != probe => probe = parent.to_path_buf(),
            _ => break,
        }
    }
    let output_writable = probe.exists() && fs_metadata_writable(&probe).unwrap_or(false);
    checks.insert("output_path".into(), json!(output_target.to_string_lossy()));
    checks.insert("output_writable".into(), json!(output_writable));

    let mut warnings: Vec<String> = Vec::new();
    if !settings.config_exists {
        warnings.push("No config file yet; run: paperforge-trans setup".to_string());
    }
    if ocr_probe.is_none() {
        warnings.push(
            "PaperForge-ocr runtime not found; use a complete release archive or install paperforge-ocr (bundled copy lives under `ocr/paperforge-ocr`)."
                .to_string(),
        );
    } else if let Some(error) = provider_status_error.as_deref() {
        warnings.push(format!(
            "PaperForge-ocr provider status check failed ({error}); inspect `ocr/paperforge-ocr doctor` or `paperforge-ocr doctor`."
        ));
    } else if let Some(items) = ocr_status.as_array() {
        let any_ready = items
            .iter()
            .any(|item| item.get("ready").and_then(Value::as_bool) == Some(true));
        if !any_ready {
            warnings.push(
                "No OCR provider reports ready=true; configure OCR provider credentials and verify via `ocr/paperforge-ocr doctor` or `paperforge-ocr doctor`."
                    .to_string(),
            );
        }
    }
    if font.is_none() {
        warnings.push(
            "No CJK-capable font found; install CJK fonts, bundle fonts under `fonts/`, or set PAPERFORGE_TRANS_FONT."
                .to_string(),
        );
    }
    if !preview_engine {
        warnings.push(
            "PDF preview engine (Pdfium) not found; install pypdfium2/pdfium, place the library beside the executable, set PAPERFORGE_TRANS_PDFIUM, or pass --no-preview."
                .to_string(),
        );
    }
    if !local_endpoint && settings.api_key.is_empty() {
        warnings.push(
            "Translation API key is missing for a remote endpoint; run: paperforge-trans setup or set PAPERFORGE_TRANS_API_KEY."
                .to_string(),
        );
    }
    if !output_writable {
        warnings.push(format!(
            "Output path is not writable: {}",
            output_target.display()
        ));
    }
    let ok = ocr_probe.is_some() && !provider_status_failed && font.is_some() && preview_engine;
    let ready = ok && (local_endpoint || !settings.api_key.is_empty()) && output_writable;
    let payload = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "ok": ok,
        "ready_to_translate": ready,
        "warnings": warnings,
        "checks": checks,
    });
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|error| error.to_string())?
        );
    } else {
        if let Some(map) = payload.get("checks").and_then(Value::as_object) {
            for (key, value) in map {
                println!("{key}: {value}");
            }
        }
        println!("ready_to_translate: {ready}");
        for warning in &warnings {
            println!("warning: {warning}");
        }
        println!("ok: {ok}");
    }
    Ok(if ok { 0 } else { 1 })
}

fn fs_metadata_writable(path: &Path) -> std::io::Result<bool> {
    if !path.is_dir() {
        let metadata = std::fs::metadata(path)?;
        return Ok(!metadata.permissions().readonly());
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let probe = path.join(format!(
        ".paperforge-write-probe-{}-{nanos}",
        std::process::id()
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            Ok(true)
        }
        Err(_) => Ok(false),
    }
}
