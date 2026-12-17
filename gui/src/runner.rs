use crate::{
    model::UiEvent,
    settings::{AppSettings, Provider},
};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};

pub struct Runner {
    pub events: Receiver<UiEvent>,
    cancel: Sender<()>,
}
impl Runner {
    pub fn start(settings: &AppSettings) -> std::io::Result<Self> {
        let python = std::env::var_os("PAPERFORGE_TRANS_PYTHON").unwrap_or_else(|| "python".into());
        let mut command = Command::new(python);
        command.args(build_args(settings));
        apply_env(&mut command, settings);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (tx, events) = mpsc::channel();
        let (cancel_tx, cancel_rx) = mpsc::channel();
        if let Some(out) = stdout {
            let tx = tx.clone();
            thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    let event = parse_stdout_line(&line);
                    let _ = tx.send(event);
                }
            });
        }
        if let Some(err) = stderr {
            let tx = tx.clone();
            thread::spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    let _ = tx.send(UiEvent::Log(crate::model::LogEntry {
                        text: line.clone(),
                        stderr: true,
                        error: line.to_lowercase().contains("error")
                            || line.to_lowercase().contains("traceback"),
                    }));
                }
            });
        }
        thread::spawn(move || supervise(&mut child, cancel_rx, tx));
        Ok(Self {
            events,
            cancel: cancel_tx,
        })
    }
    pub fn cancel(&self) {
        let _ = self.cancel.send(());
    }
}

pub fn build_args(s: &AppSettings) -> Vec<String> {
    let mut a = vec![
        "-m".into(),
        "paperforge_trans.cli".into(),
        "translate".into(),
        s.pdf.trim().into(),
        "--bundle".into(),
        s.bundle.trim().into(),
        "--output".into(),
        s.output.trim().into(),
        "--from".into(),
        s.source_lang.trim().into(),
        "--to".into(),
        s.target_lang.trim().into(),
        "--provider".into(),
        s.provider.as_str().into(),
        "--events".into(),
    ];
    for (flag, value) in [
        ("--font", &s.font),
        ("--glossary", &s.glossary),
        ("--preview-pages", &s.preview_pages),
    ] {
        if !value.trim().is_empty() {
            a.extend([flag.into(), value.trim().into()]);
        }
    }
    if s.layout_only {
        a.push("--layout-only".into());
    }
    if s.no_preview {
        a.push("--no-preview".into());
    }
    a
}
fn apply_env(command: &mut Command, s: &AppSettings) {
    command.env("PAPERFORGE_TRANS_WORKERS", s.workers.max(1).to_string());
    match s.provider {
        Provider::Openai => {
            if !s.api_key.is_empty() {
                command
                    .env("PAPERFORGE_TRANS_API_KEY", &s.api_key)
                    .env("OPENAI_API_KEY", &s.api_key);
            }
            if !s.base_url.is_empty() {
                command.env("PAPERFORGE_TRANS_BASE_URL", &s.base_url);
            }
            if !s.model.is_empty() {
                command.env("PAPERFORGE_TRANS_MODEL", &s.model);
            }
        }
        Provider::Ollama => {
            if !s.ollama_url.is_empty() {
                command.env("PAPERFORGE_TRANS_OLLAMA_URL", &s.ollama_url);
            }
            if !s.ollama_model.is_empty() {
                command.env("PAPERFORGE_TRANS_OLLAMA_MODEL", &s.ollama_model);
            }
        }
        Provider::Mock => {}
    }
}
pub fn parse_stdout_line(line: &str) -> UiEvent {
    match serde_json::from_str::<serde_json::Value>(line) {
        Ok(value) if value.get("event").and_then(|e| e.as_str()).is_some() => {
            UiEvent::Progress(value)
        }
        _ => UiEvent::Log(crate::model::LogEntry {
            text: line.to_owned(),
            stderr: false,
            error: line.to_lowercase().contains("error")
                || line.to_lowercase().contains("traceback"),
        }),
    }
}
fn supervise(child: &mut Child, cancel: Receiver<()>, tx: Sender<UiEvent>) {
    loop {
        if cancel.recv_timeout(Duration::from_millis(80)).is_ok() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = tx.send(UiEvent::Cancelled);
            return;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = tx.send(UiEvent::Exited(status.code().unwrap_or(-1)));
                return;
            }
            Ok(None) => {}
            Err(e) => {
                let _ = tx.send(UiEvent::Log(crate::model::LogEntry {
                    text: format!("无法读取引擎状态：{e}"),
                    stderr: true,
                    error: true,
                }));
                let _ = child.kill();
                let _ = child.wait();
                let _ = tx.send(UiEvent::Exited(-1));
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arguments_and_jsonl_are_built() {
        let mut s = AppSettings::default();
        s.pdf = "p.pdf".into();
        s.bundle = "bundle".into();
        s.output = "out".into();
        s.preview_pages = "1,2".into();
        s.layout_only = true;
        let a = build_args(&s);
        assert!(a.windows(2).any(|x| x == ["--preview-pages", "1,2"]));
        assert!(a.contains(&"--events".into()));
        assert!(a.contains(&"--layout-only".into()));
        assert!(matches!(
            parse_stdout_line(r#"{"event":"translated","units":2}"#),
            UiEvent::Progress(_)
        ));
        assert!(matches!(
            parse_stdout_line("ordinary output"),
            UiEvent::Log(_)
        ));
    }
    #[test]
    fn effect_summary_is_selected_by_stage() {
        let value = serde_json::json!({"tasks":2,"provider_calls":1,"math_tokens":3,"noise":99});
        let summary = crate::model::effect_summary("translate", &value);
        assert!(summary.contains("tasks: 2"));
        assert!(!summary.contains("noise"));
    }
}
