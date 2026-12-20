use crate::{
    model::{LogEntry, UiEvent},
    settings::{AppSettings, Provider},
};
use paperforge_sdk::{
    ClientConfig, Event, PaperForgeClient, RunOptions, ToolCommand, ToolRequest,
    EVENT_STATE_CANCELLED, EVENT_STATE_DONE, EVENT_STATE_FAILED, EVENT_STATE_PROGRESS,
    EVENT_STATE_STARTED, STATUS_CANCELLED, STATUS_SUCCEEDED,
};
use serde_json::{Map, Value};
use std::{
    cell::Cell,
    ffi::OsStr,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
};

pub struct Runner {
    pub events: Receiver<UiEvent>,
    cancel: Sender<()>,
}

impl Runner {
    pub fn start(settings: &AppSettings) -> std::io::Result<Self> {
        let executable = std::env::current_exe()?;
        let command = locate_cli_command(
            &executable,
            std::env::var_os("PAPERFORGE_TRANS_BIN").as_deref(),
            std::env::var_os("PAPERFORGE_TRANS_CLI").as_deref(),
            std::env::var_os("PAPERFORGE_TRANS_PYTHON").as_deref(),
        );
        let request = build_request(settings);
        let run_envs = build_run_envs(settings);
        let (tx, events) = mpsc::channel();
        let (cancel_tx, cancel_rx) = mpsc::channel();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_watch = Arc::clone(&cancel_flag);
        thread::spawn(move || {
            if cancel_rx.recv().is_ok() {
                cancel_watch.store(true, Ordering::Relaxed);
            }
        });

        thread::spawn(move || {
            let client =
                PaperForgeClient::with_config(ClientConfig::new().with_trans_command(command));
            let cancelled_emitted = Cell::new(false);
            let tx_events = tx.clone();
            let mut on_event = |event: &Event| {
                if let Some(ui_event) = map_sdk_event(event) {
                    if matches!(ui_event, UiEvent::Cancelled) {
                        cancelled_emitted.set(true);
                    }
                    let _ = tx_events.send(ui_event);
                }
            };
            let result = client.run(
                &request,
                RunOptions::new()
                    .on_event(&mut on_event)
                    .envs(run_envs)
                    .cancel(cancel_flag),
            );
            let _ = on_event;
            for warning in &result.warnings {
                let _ = tx.send(UiEvent::Log(LogEntry {
                    text: warning.clone(),
                    stderr: true,
                    error: false,
                }));
            }
            if let Some(error) = &result.error {
                let _ = tx.send(UiEvent::Log(LogEntry {
                    text: error.message.clone(),
                    stderr: true,
                    error: true,
                }));
            }
            let code = terminal_exit_code(&result.status);
            if result.status == STATUS_CANCELLED && !cancelled_emitted.get() {
                let _ = tx.send(UiEvent::Cancelled);
            }
            let _ = tx.send(UiEvent::Exited(code));
        });

        Ok(Self {
            events,
            cancel: cancel_tx,
        })
    }

    pub fn cancel_handle(&self) -> Sender<()> {
        self.cancel.clone()
    }
}

fn locate_cli_command(
    current_exe: &Path,
    bin_override: Option<&OsStr>,
    cli_override: Option<&OsStr>,
    python_override: Option<&OsStr>,
) -> ToolCommand {
    for override_val in [bin_override, cli_override] {
        if let Some(value) = override_val.filter(|value| !value.is_empty()) {
            return ToolCommand::new(value);
        }
    }
    let parent = current_exe.parent().unwrap_or_else(|| Path::new("."));
    let trans_name = if cfg!(windows) {
        "paperforge-trans.exe"
    } else {
        "paperforge-trans"
    };
    let legacy_name = if cfg!(windows) {
        "paperforge-trans-cli.exe"
    } else {
        "paperforge-trans-cli"
    };
    for candidate in [
        parent.join(trans_name),
        parent.join(legacy_name),
        parent.join("paperforge-trans-cli").join(legacy_name),
    ] {
        if candidate.is_file() {
            return ToolCommand::new(candidate);
        }
    }
    let python = python_override
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| OsStr::new("python"));
    ToolCommand::new(python).with_args(["-m", "paperforge_trans.cli"])
}

pub fn build_request(s: &AppSettings) -> ToolRequest {
    let mut request = ToolRequest::trans_translate(s.pdf.trim(), s.output.trim())
        .option("provider", s.provider.as_str())
        .option("layout_only", s.layout_only)
        .option("preview", !s.no_preview);
    if !s.source_lang.trim().is_empty() {
        request = request.option("source_lang", s.source_lang.trim());
    }
    if !s.target_lang.trim().is_empty() {
        request = request.option("target_lang", s.target_lang.trim());
    }
    if !s.ocr_provider.trim().is_empty() {
        request = request.option("ocr_provider", s.ocr_provider.trim());
    }
    if s.ocr_provider != "mineru" && !s.ocr_token.trim().is_empty() {
        let mut cfg = Map::new();
        cfg.insert(
            "token".to_owned(),
            Value::String(s.ocr_token.trim().to_owned()),
        );
        request = request.option("ocr_provider_config", Value::Object(cfg));
    }
    if s.provider == Provider::Openai {
        if !s.base_url.trim().is_empty() {
            request = request.option("base_url", s.base_url.trim());
        }
        if !s.model.trim().is_empty() {
            request = request.option("model", s.model.trim());
        }
        if !s.api_key.is_empty() {
            request = request.option("api_key", s.api_key.as_str());
        }
    }
    for (key, value) in [
        ("font_path", s.font.trim()),
        ("glossary", s.glossary.trim()),
        ("preview_pages", s.preview_pages.trim()),
    ] {
        if !value.is_empty() {
            request = request.option(key, value);
        }
    }
    request
}

pub fn build_run_envs(s: &AppSettings) -> Vec<(String, String)> {
    vec![(
        "PAPERFORGE_TRANS_WORKERS".to_owned(),
        s.workers.clamp(1, 64).to_string(),
    )]
}

fn legacy_event_name(stage: &str, state: &str) -> Option<&'static str> {
    match (stage, state) {
        ("ocr", EVENT_STATE_STARTED) => Some("ocr_start"),
        ("ocr", EVENT_STATE_PROGRESS) => Some("ocr_progress"),
        ("ocr", EVENT_STATE_DONE) => Some("ocr_done"),
        ("layout", EVENT_STATE_DONE) => Some("layout_done"),
        ("translate", EVENT_STATE_STARTED) => Some("translate_start"),
        ("translate", EVENT_STATE_PROGRESS) => Some("translate_progress"),
        ("translate", EVENT_STATE_DONE) => Some("translated"),
        ("typeset", EVENT_STATE_DONE) => Some("typeset_done"),
        ("compose", EVENT_STATE_DONE) => Some("composed"),
        ("preview", EVENT_STATE_DONE) => Some("previews_done"),
        ("artifacts", EVENT_STATE_DONE) => Some("artifacts_written"),
        _ => None,
    }
}

pub fn map_sdk_event(event: &Event) -> Option<UiEvent> {
    match event.state.as_str() {
        EVENT_STATE_CANCELLED => Some(UiEvent::Cancelled),
        EVENT_STATE_FAILED => {
            if event.stage == "run" {
                return None;
            }
            let message = event
                .payload
                .get("error")
                .and_then(|err| err.get("message"))
                .and_then(Value::as_str)
                .or_else(|| event.payload.get("message").and_then(Value::as_str))
                .unwrap_or("运行失败");
            Some(UiEvent::Log(LogEntry {
                text: message.to_owned(),
                stderr: true,
                error: true,
            }))
        }
        EVENT_STATE_STARTED | EVENT_STATE_PROGRESS | EVENT_STATE_DONE => {
            if event.stage == "run" {
                return None;
            }
            let mut map: Map<String, Value> = event.payload.clone();
            if map.get("event").and_then(Value::as_str).is_none() {
                if let Some(legacy) = map
                    .get("legacy_event")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                {
                    map.insert("event".to_owned(), Value::String(legacy));
                } else if !map.contains_key("operation") {
                    if let Some(name) = legacy_event_name(&event.stage, &event.state) {
                        map.insert("event".to_owned(), Value::String(name.to_owned()));
                    }
                }
            }
            if map.get("event").and_then(Value::as_str).is_some() {
                Some(UiEvent::Progress(Value::Object(map)))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn terminal_exit_code(status: &str) -> i32 {
    if status == STATUS_SUCCEEDED {
        0
    } else if status == STATUS_CANCELLED {
        130
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paperforge_sdk::PROTOCOL_VERSION;

    fn sample_event(stage: &str, state: &str, payload: Value) -> Event {
        Event {
            protocol_version: PROTOCOL_VERSION.to_owned(),
            tool: "trans".to_owned(),
            job_id: "job-1".to_owned(),
            seq: 1,
            timestamp: "2026-12-20T00:00:00Z".to_owned(),
            stage: stage.to_owned(),
            state: state.to_owned(),
            payload: payload.as_object().cloned().unwrap_or_default(),
        }
    }

    #[test]
    fn cli_override_precedence_and_bundle_discovery() {
        let dir = std::env::temp_dir().join(format!("pft-cli-{}", std::process::id()));
        let bundle = dir.join("paperforge-trans-cli");
        std::fs::create_dir_all(&bundle).unwrap();
        let legacy_name = if cfg!(windows) {
            "paperforge-trans-cli.exe"
        } else {
            "paperforge-trans-cli"
        };
        let bundled_cli = bundle.join(legacy_name);
        std::fs::write(&bundled_cli, []).unwrap();

        let executable = dir.join("paperforge-trans-gui");
        let found = locate_cli_command(&executable, None, None, None);
        assert_eq!(found.program, bundled_cli);
        assert!(found.args.is_empty());

        let sibling = dir.join(if cfg!(windows) {
            "paperforge-trans.exe"
        } else {
            "paperforge-trans"
        });
        std::fs::write(&sibling, []).unwrap();
        let found_sibling = locate_cli_command(&executable, None, None, None);
        assert_eq!(found_sibling.program, sibling);

        let override_bin = locate_cli_command(
            &executable,
            Some(OsStr::new("bin-cli")),
            Some(OsStr::new("legacy-cli")),
            None,
        );
        assert_eq!(override_bin.program, Path::new("bin-cli"));

        let override_cli =
            locate_cli_command(&executable, None, Some(OsStr::new("legacy-cli")), None);
        assert_eq!(override_cli.program, Path::new("legacy-cli"));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn python_fallback_is_used_when_no_binary_exists() {
        let dir = std::env::temp_dir().join(format!("pft-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cmd = locate_cli_command(
            &dir.join("paperforge-trans-gui"),
            None,
            None,
            Some(OsStr::new("python3")),
        );
        assert_eq!(cmd.program, Path::new("python3"));
        assert_eq!(cmd.args, vec!["-m", "paperforge_trans.cli"]);
    }

    #[test]
    fn build_request_maps_options_without_ocr_token() {
        let mut s = AppSettings::default();
        s.pdf = " p.pdf ".into();
        s.output = " out ".into();
        s.provider = Provider::Openai;
        s.api_key = "sk-test".into();
        s.ocr_token = "should-not-leak".into();
        s.ocr_provider = "paddleocr".into();
        s.font = "custom.ttf".into();
        s.glossary = "glossary.json".into();
        s.preview_pages = "1,2".into();
        s.layout_only = true;
        s.no_preview = true;

        let req = build_request(&s);
        assert_eq!(req.operation, "trans.translate");
        assert_eq!(req.input.get("path").and_then(Value::as_str), Some("p.pdf"));
        assert_eq!(req.output_dir.as_deref(), Some(Path::new("out")));
        assert_eq!(
            req.options.get("provider").and_then(Value::as_str),
            Some("openai")
        );
        assert_eq!(
            req.options.get("base_url").and_then(Value::as_str),
            Some("http://127.0.0.1:11434/v1")
        );
        assert_eq!(
            req.options.get("model").and_then(Value::as_str),
            Some("hy-mt2-translate:latest")
        );
        assert_eq!(
            req.options.get("api_key").and_then(Value::as_str),
            Some("sk-test")
        );
        assert_eq!(
            req.options.get("ocr_provider").and_then(Value::as_str),
            Some("paddleocr")
        );
        assert_eq!(
            req.options.get("font_path").and_then(Value::as_str),
            Some("custom.ttf")
        );
        assert_eq!(
            req.options.get("glossary").and_then(Value::as_str),
            Some("glossary.json")
        );
        assert_eq!(
            req.options.get("preview_pages").and_then(Value::as_str),
            Some("1,2")
        );
        assert_eq!(
            req.options.get("layout_only").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            req.options.get("preview").and_then(Value::as_bool),
            Some(false)
        );
        assert!(!req.options.contains_key("ocr_token"));
        assert_eq!(
            req.options
                .get("ocr_provider_config")
                .and_then(|v| v.get("token"))
                .and_then(Value::as_str),
            Some("should-not-leak")
        );
        let envs = build_run_envs(&s);
        assert_eq!(
            envs,
            vec![("PAPERFORGE_TRANS_WORKERS".to_owned(), "4".to_owned())]
        );

        let mut mineru = AppSettings::default();
        mineru.ocr_provider = "mineru".into();
        mineru.ocr_token = "ignored-for-local".into();
        mineru.workers = 12;
        let mineru_req = build_request(&mineru);
        assert!(!mineru_req.options.contains_key("ocr_provider_config"));
        assert_eq!(
            build_run_envs(&mineru),
            vec![("PAPERFORGE_TRANS_WORKERS".to_owned(), "12".to_owned())]
        );
    }

    #[test]
    fn sdk_events_map_to_ui_events_and_terminal_codes() {
        let progress = sample_event(
            "translate",
            EVENT_STATE_DONE,
            serde_json::json!({"event":"translated","units":2}),
        );
        assert!(matches!(
            map_sdk_event(&progress),
            Some(UiEvent::Progress(v)) if v.get("event").and_then(Value::as_str) == Some("translated")
        ));

        let legacy = sample_event(
            "typeset",
            EVENT_STATE_DONE,
            serde_json::json!({"legacy_event":"typeset_done","lines":10}),
        );
        assert!(matches!(
            map_sdk_event(&legacy),
            Some(UiEvent::Progress(v)) if v.get("event").and_then(Value::as_str) == Some("typeset_done")
        ));

        let inferred = sample_event("compose", EVENT_STATE_DONE, serde_json::json!({"pages":4}));
        assert!(matches!(
            map_sdk_event(&inferred),
            Some(UiEvent::Progress(v)) if v.get("event").and_then(Value::as_str) == Some("composed")
        ));

        let cancelled = sample_event("run", EVENT_STATE_CANCELLED, serde_json::json!({}));
        assert!(matches!(
            map_sdk_event(&cancelled),
            Some(UiEvent::Cancelled)
        ));

        let run_done = sample_event("run", EVENT_STATE_DONE, serde_json::json!({}));
        assert!(map_sdk_event(&run_done).is_none());

        assert_eq!(terminal_exit_code(STATUS_SUCCEEDED), 0);
        assert_eq!(terminal_exit_code(STATUS_CANCELLED), 130);
        assert_eq!(terminal_exit_code("failed"), 1);
    }

    #[test]
    fn effect_summary_is_selected_by_stage() {
        let value = serde_json::json!({"tasks":2,"provider_calls":1,"math_tokens":3,"noise":99});
        let summary = crate::model::effect_summary("translate", &value);
        assert!(summary.contains("tasks: 2"));
        assert!(!summary.contains("noise"));
    }
}
