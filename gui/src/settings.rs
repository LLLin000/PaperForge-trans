use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Openai,
    Ollama,
    Mock,
}
impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Ollama => "ollama",
            Self::Mock => "mock",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub pdf: String,
    pub bundle: String,
    pub output: String,
    pub source_lang: String,
    pub target_lang: String,
    pub provider: Provider,
    pub model: String,
    pub base_url: String,
    pub ollama_url: String,
    pub ollama_model: String,
    #[serde(skip)]
    pub api_key: String,
    pub font: String,
    pub glossary: String,
    pub preview_pages: String,
    pub layout_only: bool,
    pub no_preview: bool,
    pub workers: u32,
    pub theme_dark: bool,
    pub recent: Vec<crate::model::RecentProject>,
}
impl Default for AppSettings {
    fn default() -> Self {
        Self {
            pdf: String::new(),
            bundle: String::new(),
            output: String::new(),
            source_lang: "en".into(),
            target_lang: "zh".into(),
            provider: Provider::Openai,
            model: "gpt-4o-mini".into(),
            base_url: "https://api.openai.com/v1".into(),
            ollama_url: "http://127.0.0.1:11434".into(),
            ollama_model: "hy-mt2-translate:latest".into(),
            api_key: String::new(),
            font: String::new(),
            glossary: String::new(),
            preview_pages: String::new(),
            layout_only: false,
            no_preview: false,
            workers: 4,
            theme_dark: false,
            recent: Vec::new(),
        }
    }
}
impl AppSettings {
    pub fn config_path() -> Option<PathBuf> {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("paperforge-trans").join("gui_settings.json"))
    }
    pub fn load() -> Self {
        Self::config_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = Self::config_path() else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, bytes)
    }
    pub fn apply_args(&mut self, args: impl IntoIterator<Item = String>) {
        let mut it = args.into_iter();
        while let Some(flag) = it.next() {
            let Some(value) = it.next() else { break };
            match flag.as_str() {
                "--pdf" => self.pdf = value,
                "--bundle" => self.bundle = value,
                "--out" | "--output" => self.output = value,
                "--provider" => {
                    self.provider = match value.as_str() {
                        "ollama" => Provider::Ollama,
                        "mock" => Provider::Mock,
                        _ => Provider::Openai,
                    }
                }
                "--from" => self.source_lang = value,
                "--to" => self.target_lang = value,
                _ => {}
            }
        }
    }
    pub fn remember(&mut self) {
        let item = crate::model::RecentProject {
            pdf: Path::new(&self.pdf).to_owned(),
            bundle: Path::new(&self.bundle).to_owned(),
            output: Path::new(&self.output).to_owned(),
        };
        self.recent
            .retain(|p| p.pdf != item.pdf || p.bundle != item.bundle || p.output != item.output);
        self.recent.insert(0, item);
        self.recent.truncate(8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_roundtrip_and_secret_is_omitted() {
        let mut s = AppSettings::default();
        s.pdf = "paper.pdf".into();
        s.api_key = "secret".into();
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains("secret"));
        let restored: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.pdf, "paper.pdf");
        assert!(restored.api_key.is_empty());
    }
    #[test]
    fn parses_host_arguments() {
        let mut s = AppSettings::default();
        s.apply_args([
            "--pdf".into(),
            "x.pdf".into(),
            "--output".into(),
            "out".into(),
            "--provider".into(),
            "mock".into(),
        ]);
        assert_eq!(s.pdf, "x.pdf");
        assert_eq!(s.output, "out");
        assert_eq!(s.provider, Provider::Mock);
    }
}
