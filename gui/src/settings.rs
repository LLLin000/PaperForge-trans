use crate::model::RecentProject;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[serde(alias = "ollama")]
    Openai,
    #[default]
    Mock,
}
impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Mock => "mock",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub pdf: String,
    pub output: String,
    pub ocr_provider: String,
    #[serde(skip)]
    pub ocr_token: String,
    pub source_lang: String,
    pub target_lang: String,
    pub provider: Provider,
    pub model: String,
    pub base_url: String,
    #[serde(skip)]
    pub api_key: String,
    pub font: String,
    pub glossary: String,
    pub preview_pages: String,
    pub layout_only: bool,
    pub no_preview: bool,
    pub workers: u32,
    pub theme_dark: bool,
    pub recent: Vec<RecentProject>,
    #[serde(skip)]
    pub output_auto: bool,
}
impl Default for AppSettings {
    fn default() -> Self {
        Self {
            pdf: String::new(),
            output: String::new(),
            ocr_provider: "paddleocr".into(),
            ocr_token: String::new(),
            source_lang: "en".into(),
            target_lang: "zh".into(),
            provider: Provider::Openai,
            model: "hy-mt2-translate:latest".into(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            api_key: String::new(),
            font: String::new(),
            glossary: String::new(),
            preview_pages: String::new(),
            layout_only: false,
            no_preview: false,
            workers: 4,
            theme_dark: false,
            recent: Vec::new(),
            output_auto: true,
        }
    }
}
impl AppSettings {
    pub fn config_path() -> Option<PathBuf> {
        #[cfg(target_os = "macos")]
        let base =
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"));
        #[cfg(not(target_os = "macos"))]
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
        Some(base?.join("paperforge-trans").join("gui_settings.json"))
    }
    pub fn load() -> Self {
        let mut s: Self = Self::config_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| Self::from_json(&bytes))
            .unwrap_or_default();
        s.prefill_translation_api();
        s.output_auto = s.output.trim().is_empty();
        if !matches!(
            s.ocr_provider.as_str(),
            "paddleocr" | "mineru" | "mineru-api"
        ) {
            s.ocr_provider = "paddleocr".into();
        }
        s.prefill_ocr_token();
        s
    }
    fn from_json(bytes: &[u8]) -> Option<Self> {
        let mut value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        if value.get("provider").and_then(serde_json::Value::as_str) == Some("ollama") {
            if let Some(object) = value.as_object_mut() {
                if let Some(model) = object.remove("ollama_model") {
                    object.insert("model".into(), model);
                }
                if let Some(url) = object.remove("ollama_url") {
                    let url = url.as_str().unwrap_or_default().trim_end_matches('/');
                    let url = url.strip_suffix("/v1").unwrap_or(url);
                    object.insert("base_url".into(), format!("{url}/v1").into());
                }
            }
        }
        serde_json::from_value(value).ok()
    }

    pub fn prefill_translation_api(&mut self) {
        if let Ok(value) = std::env::var("PAPERFORGE_TRANS_BASE_URL") {
            self.base_url = value;
        }
        if let Ok(value) = std::env::var("PAPERFORGE_TRANS_MODEL") {
            self.model = value;
        }
        if self.api_key.trim().is_empty() {
            self.api_key = std::env::var("PAPERFORGE_TRANS_API_KEY")
                .or_else(|_| std::env::var("OPENAI_API_KEY"))
                .unwrap_or_default();
        }
    }

    pub fn prefill_ocr_token(&mut self) {
        if self.ocr_token.is_empty() {
            self.ocr_token = match self.ocr_provider.as_str() {
                "mineru-api" => std::env::var("MINERU_API_KEY").unwrap_or_default(),
                _ => std::env::var("PADDLEOCR_ACCESS_TOKEN")
                    .or_else(|_| std::env::var("PADDLEOCR_API_TOKEN"))
                    .unwrap_or_default(),
            };
        }
    }
    pub fn set_ocr_provider(&mut self, provider: &str) {
        if matches!(provider, "paddleocr" | "mineru" | "mineru-api")
            && self.ocr_provider != provider
        {
            self.ocr_token.clear();
            self.ocr_provider = provider.into();
            self.prefill_ocr_token();
        }
    }
    pub fn save(&self) -> std::io::Result<()> {
        if std::env::args().any(|a| {
            matches!(
                a.as_str(),
                "--snap" | "--tree" | "--script" | "--scene" | "--frames" | "--strip"
            )
        }) {
            return Ok(());
        }
        let Some(path) = Self::config_path() else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let temp = path.with_extension("json.tmp");
        std::fs::write(&temp, bytes)?;
        std::fs::rename(temp, path)
    }
    pub fn apply_host_args(&mut self, args: &mut Vec<String>) {
        let mut kept = Vec::new();
        let mut it: std::collections::VecDeque<_> = std::mem::take(args).into();
        while let Some(flag) = it.pop_front() {
            let known = matches!(
                flag.as_str(),
                "--pdf"
                    | "--out"
                    | "--output"
                    | "--provider"
                    | "--base-url"
                    | "--model"
                    | "--ollama-url"
                    | "--ollama-model"
                    | "--ocr-provider"
                    | "--from"
                    | "--to"
                    | "--font"
                    | "--glossary"
                    | "--workers"
                    | "--theme-dark"
            );
            if !known {
                kept.push(flag);
                if it.front().is_some_and(|next| !next.starts_with('-')) {
                    kept.push(it.pop_front().unwrap());
                }
                continue;
            }
            if flag == "--theme-dark" {
                self.theme_dark = true;
                continue;
            }
            let Some(value) = it.pop_front() else { break };
            match flag.as_str() {
                "--pdf" => {
                    self.pdf = value;
                    self.output_auto = true;
                }
                "--ocr-provider" => self.set_ocr_provider(&value),
                "--out" | "--output" => {
                    self.output = value;
                    self.output_auto = false;
                }
                "--provider" => {
                    self.provider = match value.as_str() {
                        "ollama" => {
                            self.base_url = "http://127.0.0.1:11434/v1".into();
                            self.model = "hy-mt2-translate:latest".into();
                            Provider::Openai
                        }
                        "mock" => Provider::Mock,
                        _ => Provider::Openai,
                    }
                }
                "--base-url" => self.base_url = value,
                "--model" => self.model = value,
                "--ollama-url" => self.base_url = format!("{}/v1", value.trim_end_matches('/')),
                "--ollama-model" => self.model = value,
                "--from" => self.source_lang = value,
                "--to" => self.target_lang = value,
                "--font" => self.font = value,
                "--glossary" => self.glossary = value,
                "--workers" => {
                    if let Ok(v) = value.parse::<u32>() {
                        self.workers = v.clamp(1, 64);
                    }
                }
                _ => {}
            }
        }
        *args = kept;
        if self.pdf.trim().is_empty() {
            return;
        }
        if self.output.trim().is_empty() || self.output_auto {
            self.output = auto_output(Path::new(&self.pdf))
                .to_string_lossy()
                .into_owned();
            self.output_auto = true;
        }
    }
    pub fn remember(&mut self) {
        let item = RecentProject {
            pdf: Path::new(&self.pdf).to_owned(),
            output: Path::new(&self.output).to_owned(),
        };
        self.recent
            .retain(|p| p.pdf != item.pdf || p.output != item.output);
        self.recent.insert(0, item);
        self.recent.truncate(6);
    }
}

fn writable_dir(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".pft-write-{}", std::process::id()));
    let writable = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok();
    if writable {
        let _ = std::fs::remove_file(probe);
    }
    writable
}

pub fn is_pdf(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

pub fn auto_output(pdf: &Path) -> PathBuf {
    let stem = pdf
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "paper".into());
    let stem = stem
        .trim_end_matches("_full")
        .trim_end_matches("_sub")
        .trim_end_matches("-full")
        .trim_end_matches("-sub");
    let source_dir = pdf.parent().unwrap_or_else(|| Path::new("."));
    let output_dir = if !source_dir.exists() || writable_dir(source_dir) {
        source_dir.to_owned()
    } else {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("PaperForge-trans")
    };
    output_dir.join(format!("{stem}_translated"))
}

pub fn ocr_bundle_path(settings: &AppSettings) -> PathBuf {
    Path::new(&settings.output).join("ocr_bundle")
}

pub fn ocr_bundle_ready(settings: &AppSettings) -> bool {
    ocr_bundle_path(settings)
        .join("derived")
        .join("resolved_document.json")
        .is_file()
}

pub fn ocr_provider_label(provider: &str) -> &'static str {
    match provider {
        "mineru" => "MinerU 本机",
        "mineru-api" => "MinerU 云端 API",
        _ => "PaddleOCR API",
    }
}

pub fn ocr_ready(settings: &AppSettings) -> bool {
    ocr_bundle_ready(settings)
        || settings.ocr_provider == "mineru"
        || !settings.ocr_token.trim().is_empty()
}

pub fn select_pdf_path(settings: &mut AppSettings, path: PathBuf) -> bool {
    if !is_pdf(&path) {
        return false;
    }
    let old_auto = auto_output(Path::new(&settings.pdf));
    let old_is_auto = settings.output_auto
        || settings.output.trim().is_empty()
        || Path::new(&settings.output) == old_auto;
    settings.pdf = path.to_string_lossy().into_owned();
    if old_is_auto {
        settings.output = auto_output(Path::new(&settings.pdf))
            .to_string_lossy()
            .into_owned();
        settings.output_auto = true;
    }
    true
}

pub fn file_stem_display(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "未命名论文".into())
}

pub fn folder_name_display(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_owned())
}

pub fn parent_folder_display(path: &str) -> String {
    Path::new(path)
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "本地文件".into())
}

pub fn provider_detail(settings: &AppSettings) -> String {
    match settings.provider {
        Provider::Openai => format!("{} · {}", settings.model.trim(), settings.base_url.trim()),
        Provider::Mock => "不调用模型，用于检查版式".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_ocr_provider_drops_previous_provider_token() {
        let mut settings = AppSettings::default();
        settings.ocr_token = "paddle-secret".into();
        settings.set_ocr_provider("mineru-api");
        assert_ne!(settings.ocr_token, "paddle-secret");
    }

    #[test]
    fn unknown_boolean_flag_does_not_consume_next_host_flag() {
        let mut settings = AppSettings::default();
        let mut args = vec!["--settle".into(), "--pdf".into(), "paper.pdf".into()];
        settings.apply_host_args(&mut args);
        assert_eq!(settings.pdf, "paper.pdf");
        assert_eq!(args, vec!["--settle"]);
    }

    #[test]
    fn settings_roundtrip_and_secrets_are_omitted() {
        let mut s = AppSettings::default();
        s.pdf = "paper.pdf".into();
        s.api_key = "secret".into();
        s.ocr_token = "ocr-secret".into();
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains("secret"));
        assert!(!json.contains("ocr-secret"));
        let restored: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.pdf, "paper.pdf");
        assert!(restored.api_key.is_empty());
        assert!(restored.ocr_token.is_empty());
    }

    #[test]
    fn parses_host_arguments_and_keeps_rune_flags() {
        let mut s = AppSettings::default();
        let mut args = vec![
            "--pdf".to_string(),
            "x.pdf".to_string(),
            "--out".to_string(),
            "out".to_string(),
            "--provider".to_string(),
            "mock".to_string(),
            "--ocr-provider".to_string(),
            "mineru-api".to_string(),
            "--bundle".to_string(),
            "ignored".to_string(),
            "--snap".to_string(),
            "a.png".to_string(),
        ];
        s.apply_host_args(&mut args);
        assert_eq!(s.pdf, "x.pdf");
        assert_eq!(s.output, "out");
        assert_eq!(s.provider, Provider::Mock);
        assert_eq!(s.ocr_provider, "mineru-api");
        assert_eq!(
            args,
            vec![
                "--bundle".to_string(),
                "ignored".to_string(),
                "--snap".to_string(),
                "a.png".to_string()
            ]
        );
        assert_eq!(s.output, "out");
    }

    #[test]
    fn legacy_ollama_cli_provider_uses_unified_api_settings() {
        let mut settings = AppSettings::default();
        let mut args = vec![
            "--provider".to_string(),
            "ollama".to_string(),
            "--ollama-url".to_string(),
            "http://localhost:11434".to_string(),
            "--ollama-model".to_string(),
            "local-model".to_string(),
        ];
        settings.apply_host_args(&mut args);
        assert_eq!(settings.provider, Provider::Openai);
        assert_eq!(settings.base_url, "http://localhost:11434/v1");
        assert_eq!(settings.model, "local-model");
    }

    #[test]
    fn legacy_ollama_settings_migrate_to_openai_compatible_api() {
        let settings = AppSettings::from_json(
            br#"{"provider":"ollama","model":"gpt-4o-mini","base_url":"https://api.openai.com/v1","ollama_url":"http://localhost:11434","ollama_model":"local-model"}"#,
        )
        .unwrap();
        assert_eq!(settings.provider, Provider::Openai);
        assert_eq!(settings.base_url, "http://localhost:11434/v1");
        assert_eq!(settings.model, "local-model");
    }

    #[test]
    fn auto_output_strips_demo_suffix() {
        assert_eq!(
            auto_output(Path::new("/papers/attn_full.pdf")),
            PathBuf::from("/papers/attn_translated")
        );
    }
}
