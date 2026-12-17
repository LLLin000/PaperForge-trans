use crate::{
    model::{LogEntry, UiEvent},
    settings::{AppSettings, Provider},
};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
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
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let stdin = child.stdin.take();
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
                    let lower = line.to_lowercase();
                    let _ = tx.send(UiEvent::Log(LogEntry {
                        text: line.clone(),
                        stderr: true,
                        error: lower.contains("error") || lower.contains("traceback"),
                    }));
                }
            });
        }
        thread::spawn(move || supervise(&mut child, stdin, cancel_rx, tx));
        Ok(Self {
            events,
            cancel: cancel_tx,
        })
    }
    pub fn cancel_handle(&self) -> Sender<()> {
        self.cancel.clone()
    }
}

pub fn build_args(s: &AppSettings) -> Vec<String> {
    let mut a = vec![
        "-m".into(),
        "paperforge_trans.cli".into(),
        "translate".into(),
        s.pdf.trim().into(),
        "--output".into(),
        s.output.trim().into(),
        "--from".into(),
        s.source_lang.trim().into(),
        "--to".into(),
        s.target_lang.trim().into(),
        "--provider".into(),
        s.provider.as_str().into(),
        "--ocr-provider".into(),
        s.ocr_provider.clone(),
        "--events".into(),
        "--cancel-stdin".into(),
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
    if !s.ocr_token.is_empty() {
        match s.ocr_provider.as_str() {
            "paddleocr" => {
                command
                    .env("PADDLEOCR_ACCESS_TOKEN", &s.ocr_token)
                    .env("PADDLEOCR_API_TOKEN", &s.ocr_token);
            }
            "mineru-api" => {
                command.env("MINERU_API_KEY", &s.ocr_token);
            }
            _ => {}
        }
    }
    match s.provider {
        Provider::Openai => {
            command
                .env("PAPERFORGE_TRANS_BASE_URL", &s.base_url)
                .env("PAPERFORGE_TRANS_MODEL", &s.model);
            if !s.api_key.is_empty() {
                command
                    .env("PAPERFORGE_TRANS_API_KEY", &s.api_key)
                    .env("OPENAI_API_KEY", &s.api_key);
            }
        }
        Provider::Mock => {}
    }
}
pub fn parse_stdout_line(line: &str) -> UiEvent {
    match serde_json::from_str::<serde_json::Value>(line) {
        Ok(value) if value.get("event").and_then(|e| e.as_str()) == Some("cancelled") => {
            UiEvent::Cancelled
        }
        Ok(value) if value.get("event").and_then(|e| e.as_str()).is_some() => {
            UiEvent::Progress(value)
        }
        _ => {
            let lower = line.to_lowercase();
            UiEvent::Log(LogEntry {
                text: line.to_owned(),
                stderr: false,
                error: lower.contains("error") || lower.contains("traceback"),
            })
        }
    }
}
fn supervise(
    child: &mut Child,
    mut stdin: Option<ChildStdin>,
    cancel: Receiver<()>,
    tx: Sender<UiEvent>,
) {
    loop {
        if cancel.recv_timeout(Duration::from_millis(80)).is_ok() {
            if let Some(input) = stdin.as_mut() {
                let _ = input.write_all(b"cancel\n").and_then(|_| input.flush());
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(6);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => {
                        let _ = tx.send(UiEvent::Cancelled);
                        return;
                    }
                    Ok(None) if std::time::Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(80));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = tx.send(UiEvent::Cancelled);
                        return;
                    }
                }
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = tx.send(UiEvent::Exited(status.code().unwrap_or(-1)));
                return;
            }
            Ok(None) => {}
            Err(e) => {
                let _ = tx.send(UiEvent::Log(LogEntry {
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
    fn translation_api_is_passed_without_requiring_a_key() {
        let mut s = AppSettings::default();
        s.provider = Provider::Openai;
        s.api_key.clear();
        let mut command = Command::new("python");
        apply_env(&mut command, &s);
        let env: std::collections::HashMap<_, _> = command.get_envs().collect();
        assert_eq!(env.get(std::ffi::OsStr::new("PAPERFORGE_TRANS_BASE_URL")).unwrap().unwrap(), "http://127.0.0.1:11434/v1");
        assert_eq!(env.get(std::ffi::OsStr::new("PAPERFORGE_TRANS_MODEL")).unwrap().unwrap(), "hy-mt2-translate:latest");
        assert!(!env.contains_key(std::ffi::OsStr::new("PAPERFORGE_TRANS_API_KEY")));
    }

    #[test]
    fn arguments_and_jsonl_are_built() {
        let mut s = AppSettings::default();
        s.pdf = "p.pdf".into();
        s.output = "out".into();
        s.preview_pages = "1,2".into();
        s.layout_only = true;
        let a = build_args(&s);
        assert!(a.windows(2).any(|x| x == ["--preview-pages", "1,2"]));
        assert!(a.contains(&"--events".into()));
        assert!(a.contains(&"--cancel-stdin".into()));
        assert!(a.windows(2).any(|x| x == ["--ocr-provider", "paddleocr"]));
        assert!(!a.contains(&"--bundle".into()));
        assert!(a.contains(&"--layout-only".into()));
        assert!(matches!(
            parse_stdout_line(r#"{"event":"translated","units":2}"#),
            UiEvent::Progress(_)
        ));
        assert!(matches!(
            parse_stdout_line(r#"{"event":"cancelled"}"#),
            UiEvent::Cancelled
        ));
        assert!(matches!(
            parse_stdout_line("ordinary output"),
            UiEvent::Log(_)
        ));
    }
    #[test]
    fn cancellation_is_written_to_child_stdin() {
        let python =
            std::env::var_os("PAPERFORGE_TRANS_PYTHON").unwrap_or_else(|| "python".into());
        let mut child = Command::new(python)
            .args([
                "-c",
                "import sys; sys.exit(0 if sys.stdin.readline().strip() == 'cancel' else 2)",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let (cancel_tx, cancel_rx) = mpsc::channel();
        let (events_tx, events_rx) = mpsc::channel();
        cancel_tx.send(()).unwrap();

        supervise(&mut child, stdin, cancel_rx, events_tx);

        assert!(matches!(events_rx.try_recv(), Ok(UiEvent::Cancelled)));
        assert!(child.try_wait().unwrap().unwrap().success());
    }

    #[test]
    fn effect_summary_is_selected_by_stage() {
        let value = serde_json::json!({"tasks":2,"provider_calls":1,"math_tokens":3,"noise":99});
        let summary = crate::model::effect_summary("translate", &value);
        assert!(summary.contains("tasks: 2"));
        assert!(!summary.contains("noise"));
    }
}
