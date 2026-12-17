use crate::{
    model::{LogEntry, UiEvent},
    settings::{AppSettings, Provider},
};
use std::{
    ffi::{OsStr, OsString},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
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
        let executable = std::env::current_exe()?;
        let (program, args) = cli_invocation(
            &executable,
            settings,
            std::env::var_os("PAPERFORGE_TRANS_CLI").as_deref(),
            std::env::var_os("PAPERFORGE_TRANS_PYTHON").as_deref(),
        );
        let mut command = Command::new(program);
        command.args(args).env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUNBUFFERED", "1");
        set_font_dir(&mut command, &executable);
        apply_env(&mut command, settings);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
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

fn cli_invocation(
    current_exe: &Path,
    settings: &AppSettings,
    cli_override: Option<&OsStr>,
    python_override: Option<&OsStr>,
) -> (OsString, Vec<String>) {
    let mut args = build_args(settings);
    args.drain(..2);
    if let Some(cli) = cli_override.filter(|value| !value.is_empty()) {
        return (cli.to_owned(), args);
    }
    let name = if cfg!(windows) {
        "paperforge-trans-cli.exe"
    } else {
        "paperforge-trans-cli"
    };
    let parent = current_exe.parent().unwrap_or_else(|| Path::new("."));
    for candidate in [parent.join(name), parent.join("paperforge-trans-cli").join(name)] {
        if candidate.is_file() {
            return (candidate.into_os_string(), args);
        }
    }
    let python = python_override.unwrap_or_else(|| OsStr::new("python"));
    args.splice(0..0, ["-m".to_owned(), "paperforge_trans.cli".to_owned()]);
    (python.to_owned(), args)
}

fn set_font_dir(command: &mut Command, current_exe: &Path) {
    if std::env::var_os("PAPERFORGE_TRANS_FONT_DIR").is_some() {
        return;
    }
    let parent = current_exe.parent().unwrap_or_else(|| Path::new("."));
    let adjacent = parent.join("fonts");
    let app_resources = parent.parent().unwrap_or(parent).join("Resources").join("fonts");
    let cli_name = if cfg!(windows) {
        "paperforge-trans-cli.exe"
    } else {
        "paperforge-trans-cli"
    };
    let bundled_cli_fonts = parent.join(cli_name).join("fonts");
    let path = [adjacent, app_resources, bundled_cli_fonts]
        .into_iter()
        .find(|path| path.is_dir());
    if let Some(path) = path {
        command.env("PAPERFORGE_TRANS_FONT_DIR", path);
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
    fn cli_override_is_used_directly_and_bundle_is_found() {
        let dir = std::env::temp_dir().join(format!("pft-cli-{}", std::process::id()));
        let bundle = dir.join("paperforge-trans-cli");
        std::fs::create_dir_all(&bundle).unwrap();
        let bundled_cli = bundle.join(if cfg!(windows) { "paperforge-trans-cli.exe" } else { "paperforge-trans-cli" });
        std::fs::write(&bundled_cli, []).unwrap();
        let executable = dir.join("paperforge-trans");
        let mut settings = AppSettings::default();
        settings.pdf = "paper.pdf".into();
        let (program, args) = cli_invocation(&executable, &settings, None, None);
        assert_eq!(PathBuf::from(program), bundled_cli);
        assert!(args.contains(&"paper.pdf".to_owned()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn explicit_cli_override_wins() {
        let (program, args) = cli_invocation(
            Path::new("unused"),
            &AppSettings::default(),
            Some(OsStr::new("custom-cli")),
            None,
        );
        assert_eq!(program, OsStr::new("custom-cli"));
        assert!(!args.starts_with(&["-m".into(), "paperforge_trans.cli".into()]));
    }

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
