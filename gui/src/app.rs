use crate::{
    engine::Runner,
    icons,
    model::*,
    settings::*,
    theme::{self, Ui},
};
use rune::{
    col, el, icon, row, text, Color, Cursor, Cx, El, FileDialogOptions, Image,
    ImageCache, Key, KeyEvent, ScrollSpec, TextEdit, TextStyle, Tx, Waker,
};
use rune_kit::{
    root, Button, ButtonVariant, Callout, ControlSize, Dialog, Field, IconButton,
    IconButtonVariant, Loader, Progress, SegmentedControl, TextInput,
};
use serde_json::Value;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

pub struct PreviewPage {
    pub image: Option<Image>,
}

pub struct State {
    pub settings: AppSettings,
    pub status: RunStatus,
    pub phase: Phase,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub logs: VecDeque<LogEntry>,
    pub stages: Vec<StageMetric>,
    pub total_ms: Option<u64>,
    pub summary: Option<RunSummary>,
    pub output_dir: Option<PathBuf>,
    pub previews: Vec<PreviewPage>,
    pub preview_selected: usize,
    pub zoom: f32,
    pub details_open: bool,
    pub settings_open: bool,
    pub show_advanced: bool,
    pub drop_hover: bool,
    pub started: Option<Instant>,
    pub elapsed_ms: u64,
    pub translate_started: Option<Instant>,
    pub translate_done: usize,
    pub translate_total: usize,
    pub translate_units_done: usize,
    pub translate_units_total: usize,
    pub ocr_running: bool,
    pub ocr_state: String,
    pub ocr_pages_done: Option<u64>,
    pub ocr_pages_total: Option<u64>,
    pub cancelling: bool,
    waker: Waker,
    event_tx: Sender<UiEvent>,
    event_rx: Receiver<UiEvent>,
    cancel: Option<Sender<()>>,
    cache: Option<ImageCache>,
    edit_model: TextEdit,
    edit_base_url: TextEdit,
    edit_api_key: TextEdit,
    edit_ocr_token: TextEdit,
    edit_ollama_url: TextEdit,
    edit_ollama_model: TextEdit,
    edit_font: TextEdit,
    edit_glossary: TextEdit,
    edit_preview_pages: TextEdit,
    edit_workers: TextEdit,
}

pub fn init() -> State {
    State::new(AppSettings::load())
}

impl State {
    pub fn new(mut settings: AppSettings) -> Self {
        settings.prefill_ocr_token();
        if !settings.pdf.trim().is_empty() && is_pdf(Path::new(&settings.pdf)) {
            if settings.output.trim().is_empty() || settings.output_auto {
                settings.output = auto_output(Path::new(&settings.pdf))
                    .to_string_lossy()
                    .into_owned();
                settings.output_auto = true;
            }

        }
        let (event_tx, event_rx) = mpsc::channel();
        Self {
            edit_model: TextEdit::new(settings.model.clone()),
            edit_base_url: TextEdit::new(settings.base_url.clone()),
            edit_api_key: TextEdit::new(settings.api_key.clone()),
            edit_ocr_token: TextEdit::new(settings.ocr_token.clone()),
            edit_ollama_url: TextEdit::new(settings.ollama_url.clone()),
            edit_ollama_model: TextEdit::new(settings.ollama_model.clone()),
            edit_font: TextEdit::new(settings.font.clone()),
            edit_glossary: TextEdit::new(settings.glossary.clone()),
            edit_preview_pages: TextEdit::new(settings.preview_pages.clone()),
            edit_workers: TextEdit::new(settings.workers.to_string()),
            settings,
            status: RunStatus::Idle,
            phase: Phase::Layout,
            error: None,
            notice: None,
            logs: VecDeque::new(),
            stages: Vec::new(),
            total_ms: None,
            summary: None,
            output_dir: None,
            previews: Vec::new(),
            preview_selected: 0,
            zoom: 1.0,
            details_open: false,
            settings_open: false,
            show_advanced: false,
            drop_hover: false,
            started: None,
            elapsed_ms: 0,
            translate_started: None,
            translate_done: 0,
            translate_total: 0,
            translate_units_done: 0,
            translate_units_total: 0,
            ocr_running: false,
            ocr_state: String::new(),
            ocr_pages_done: None,
            ocr_pages_total: None,
            cancelling: false,
            waker: Arc::new(|| {}),
            event_tx,
            event_rx,
            cancel: None,
            cache: None,
        }
    }

    pub fn setup_impl(&mut self, waker: Waker) {
        self.waker = waker.clone();
        self.cache = Some(ImageCache::new(waker));
        if self.status == RunStatus::Idle && !self.settings.output.trim().is_empty() {
            let dir = PathBuf::from(&self.settings.output);
            if dir.join("translated.pdf").is_file() || dir.join("previews").is_dir() {
                self.output_dir = Some(dir);
                self.load_artifacts();
            }
        }
    }

    fn log(&mut self, entry: LogEntry) {
        self.logs.push_back(entry);
        while self.logs.len() > 400 {
            self.logs.pop_front();
        }
    }

    fn log_text(&mut self, msg: impl Into<String>, error: bool) {
        self.log(LogEntry {
            text: msg.into(),
            stderr: false,
            error,
        });
    }

    pub fn valid(&self) -> bool {
        is_pdf(Path::new(&self.settings.pdf))
            && !self.settings.output.trim().is_empty()
            && !self.settings.missing_api_key()
            && ocr_ready(&self.settings)
    }

    pub fn missing_hint(&self) -> String {
        if self.settings.pdf.trim().is_empty() {
            "先选择一篇论文 PDF".into()
        } else if !is_pdf(Path::new(&self.settings.pdf)) {
            "找不到这个 PDF 文件，请重新选择".into()
        } else if self.settings.output.trim().is_empty() {
            "请选择输出位置".into()
        } else if self.settings.missing_api_key() {
            "填写云端 API Key 后即可开始".into()
        } else if !ocr_ready(&self.settings) {
            "配置 OCR API Token 后即可开始".into()
        } else {
            String::new()
        }
    }

    pub fn set_target(&mut self, index: usize) {
        if index == 0 {
            self.settings.target_lang = "zh".into();
            self.settings.source_lang = "en".into();
        } else {
            self.settings.target_lang = "en".into();
            self.settings.source_lang = "zh".into();
        }
        let _ = self.settings.save();
    }

    pub fn set_provider(&mut self, index: usize) {
        self.settings.provider = if index == 0 {
            Provider::Ollama
        } else {
            Provider::Openai
        };
        let _ = self.settings.save();
    }
    pub fn set_ocr_provider(&mut self, index: usize) {
        self.settings.ocr_token = self.edit_ocr_token.text.clone();
        self.settings.set_ocr_provider(match index {
            1 => "mineru",
            2 => "mineru-api",
            _ => "paddleocr",
        });
        self.edit_ocr_token = TextEdit::new(self.settings.ocr_token.clone());
        let _ = self.settings.save();
    }

    pub fn choose_pdf(&mut self, path: PathBuf) -> bool {
        if !select_pdf_path(&mut self.settings, path) {
            return false;
        }
        self.reset_run_view();
        self.error = None;
        self.notice = None;
        self.save_settings();
        true
    }


    pub fn choose_output(&mut self, path: PathBuf) {
        self.settings.output = path.to_string_lossy().into_owned();
        self.settings.output_auto = false;
        self.save_settings();
    }

    pub fn handle_drop(&mut self, files: &[PathBuf]) {
        if self.status == RunStatus::Running {
            return;
        }
        let mut pdf: Option<PathBuf> = None;
        for path in files {
            if is_pdf(path) {
                pdf = Some(path.clone());
            } else if path.is_dir() {
                if let Ok(entries) = std::fs::read_dir(path) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if is_pdf(&p) && pdf.is_none() {
                            pdf = Some(p);
                        }
                    }
                }
            }
        }
        if let Some(pdf) = pdf {
            if !self.choose_pdf(pdf) {
                self.error = Some("请拖入 PDF 文件。".into());
            }
        }
    }

    fn reset_run_view(&mut self) {
        self.status = RunStatus::Idle;
        self.phase = Phase::Layout;
        self.stages.clear();
        self.total_ms = None;
        self.summary = None;
        self.previews.clear();
        self.preview_selected = 0;
        self.zoom = 1.0;
        self.output_dir = None;
        self.started = None;
        self.elapsed_ms = 0;
        self.translate_started = None;
        self.translate_done = 0;
        self.translate_total = 0;
        self.translate_units_done = 0;
        self.translate_units_total = 0;
        self.ocr_running = false;
        self.ocr_state.clear();
        self.ocr_pages_done = None;
        self.ocr_pages_total = None;
        self.cancelling = false;
        self.cancel = None;
    }

    pub fn begin_new(&mut self) {
        self.settings.pdf.clear();
        self.settings.output.clear();
        self.settings.output_auto = true;
        self.reset_run_view();
        self.error = None;
        self.notice = None;
        self.logs.clear();
        self.save_settings();
    }

    pub fn back_to_setup(&mut self) {
        self.status = RunStatus::Idle;
        self.phase = Phase::Layout;
        self.error = None;
        self.notice = None;
        self.cancelling = false;
        self.cancel = None;
        self.save_settings();
    }

    pub fn open_recent(&mut self, index: usize) {
        let Some(item) = self.settings.recent.get(index).cloned() else {
            return;
        };
        self.settings.pdf = item.pdf.to_string_lossy().into_owned();
        self.settings.output = item.output.to_string_lossy().into_owned();
        self.settings.output_auto = false;
        self.reset_run_view();
        self.error = None;
        self.notice = None;
        self.output_dir = Some(item.output.clone());
        self.load_artifacts();
        if self.status != RunStatus::Succeeded
            && !item.output.join("translated.pdf").is_file()
            && self.previews.is_empty()
        {
            self.output_dir = None;
            self.notice = Some("这次运行的结果已不在原位置，请重新翻译。".into());
        }
        self.save_settings();
    }

    pub fn close_settings(&mut self) {
        self.sync_edits();
        let _ = self.settings.save();
        self.settings_open = false;
    }

    fn sync_edits(&mut self) {
        self.settings.model = non_empty(
            self.edit_model.text.trim().to_owned(),
            "gpt-4o-mini",
        );
        self.settings.base_url = non_empty(
            self.edit_base_url.text.trim().to_owned(),
            "https://api.openai.com/v1",
        );
        self.settings.api_key = self.edit_api_key.text.clone();
        self.settings.ocr_token = self.edit_ocr_token.text.clone();
        self.settings.ollama_url = non_empty(
            self.edit_ollama_url.text.trim().to_owned(),
            "http://127.0.0.1:11434",
        );
        self.settings.ollama_model = non_empty(
            self.edit_ollama_model.text.trim().to_owned(),
            "hy-mt2-translate:latest",
        );
        self.settings.font = self.edit_font.text.trim().to_owned();
        self.settings.glossary = self.edit_glossary.text.trim().to_owned();
        self.settings.preview_pages = self.edit_preview_pages.text.trim().to_owned();
        if let Ok(w) = self.edit_workers.text.trim().parse::<u32>() {
            self.settings.workers = w.clamp(1, 64);
        }
    }

    fn save_settings(&mut self) {
        self.sync_edits();
        let _ = self.settings.save();
    }

    pub fn start(&mut self) {
        self.sync_edits();
        if !self.valid() {
            self.error = Some(self.missing_hint());
            return;
        }
        self.error = None;
        self.notice = None;
        self.reset_run_view();
        self.logs.clear();
        self.status = RunStatus::Running;
        self.phase = Phase::Layout;
        self.output_dir = Some(PathBuf::from(&self.settings.output));
        self.started = Some(Instant::now());
        self.settings.remember();
        let _ = self.settings.save();
        match Runner::start(&self.settings) {
            Ok(runner) => {
                self.cancel = Some(runner.cancel_handle());
                let (tx, rx) = mpsc::channel();
                self.event_tx = tx.clone();
                self.event_rx = rx;
                let waker = self.waker.clone();
                thread::spawn(move || loop {
                    match runner.events.recv_timeout(Duration::from_millis(200)) {
                        Ok(event) => {
                            let stop = matches!(event, UiEvent::Exited(_) | UiEvent::Cancelled);
                            let _ = tx.send(event);
                            waker();
                            if stop {
                                break;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => waker(),
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            waker();
                            break;
                        }
                    }
                });
                self.log_text("已开始翻译。", false);
            }
            Err(e) => {
                self.status = RunStatus::Failed;
                self.error = Some(format!("无法启动翻译引擎：{e}"));
                self.log_text(format!("无法启动翻译引擎：{e}"), true);
            }
        }
    }

    pub fn cancel_run(&mut self) {
        if let Some(cancel) = &self.cancel {
            let _ = cancel.send(());
            self.cancelling = true;
            self.log_text("正在停止翻译…", false);
        }
    }

    fn load_artifacts(&mut self) {
        let Some(dir) = self.output_dir.clone() else {
            return;
        };
        let mapping = dir.join("translation.json");
        if let Ok(bytes) = std::fs::read(&mapping) {
            if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                if let Some(perf) = value.get("performance") {
                    let (total, stages) = StageMetric::from_performance(perf);
                    self.total_ms = total;
                    self.stages = stages;
                    self.summary = Some(RunSummary::from_stages(&self.stages, total));
                }
            }
        }
        if self.cache.is_none() {
            self.cache = Some(ImageCache::new(self.waker.clone()));
        }
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir.join("previews"))
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")))
            .collect();
        paths.sort();
        let wait = std::env::args().any(|a| a == "--snap" || a == "--tree" || a == "--script");
        let mut pages = Vec::with_capacity(paths.len());
        for path in paths {
            let image = std::fs::read(&path).ok().map(|bytes| {
                let cache = self.cache.as_ref().expect("image cache initialized");
                let image = cache.load_scaled(bytes, 760.0, 1.0);
                if wait {
                    let _ = image.wait();
                }
                image
            });
            pages.push(PreviewPage { image });
        }
        self.previews = pages;
        self.preview_selected = self
            .preview_selected
            .min(self.previews.len().saturating_sub(1));
        if self.total_ms.is_none() && self.status == RunStatus::Succeeded {
            self.total_ms = Some(self.elapsed_ms);
        }
        if self.summary.is_none() && (self.total_ms.is_some() || !self.stages.is_empty()) {
            self.summary = Some(RunSummary::from_stages(&self.stages, self.total_ms));
        }
        if self.status == RunStatus::Succeeded || dir.join("translated.pdf").is_file() {
            self.status = RunStatus::Succeeded;
            self.phase = Phase::Done;
        }
    }

    fn is_running(&self) -> bool {
        self.status == RunStatus::Running
    }

    pub fn prev_page(&mut self) {
        if self.preview_selected > 0 {
            self.preview_selected -= 1;
        }
    }
    pub fn next_page(&mut self) {
        if self.preview_selected + 1 < self.previews.len() {
            self.preview_selected += 1;
        }
    }
    pub fn zoom_by(&mut self, factor: f32) {
        self.zoom = (self.zoom * factor).clamp(0.6, 2.2);
    }

    pub fn progress_fraction(&self) -> Option<f32> {
        match self.phase {
            Phase::Layout => None,
            Phase::Translate => Some(
                0.06
                    + 0.76
                        * if self.translate_total > 0 {
                            (self.translate_done as f32 / self.translate_total as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        },
            ),
            Phase::Typeset => Some(0.85),
            Phase::Compose => Some(0.93),
            Phase::Preview => Some(0.98),
            Phase::Done => Some(1.0),
        }
    }

    pub fn translate_detail(&self) -> String {
        if self.translate_total == 0 {
            return "正在准备翻译任务…".into();
        }
        let mut out = format!(
            "已处理 {} / {} 批内容",
            self.translate_done, self.translate_total
        );
        if self.translate_done > 0 && !self.cancelling {
            if let Some(started) = self.translate_started {
                let elapsed = started.elapsed().as_secs_f64();
                let remaining = self.translate_total.saturating_sub(self.translate_done) as f64;
                if remaining > 0.0 {
                    let eta_ms = (elapsed / self.translate_done as f64 * remaining * 1000.0) as u64;
                    out.push_str(&format!(" · 约剩 {}", format_duration(eta_ms.max(1000))));
                }
            }
        }
        out
    }

    fn handle_progress(&mut self, value: &Value) {
        let event = value
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        match event.as_str() {
            "ocr_start" => {
                self.phase = Phase::Layout;
                self.ocr_running = true;
                self.ocr_state = "submitted".into();
                self.ocr_pages_done = None;
                self.ocr_pages_total = None;
            }
            "ocr_progress" => {
                self.phase = Phase::Layout;
                self.ocr_running = true;
                self.ocr_state = value.get("state").and_then(Value::as_str).unwrap_or("processing").into();
                self.ocr_pages_done = value.get("extracted_pages").and_then(Value::as_u64);
                self.ocr_pages_total = value.get("total_pages").and_then(Value::as_u64);
            }
            "ocr_done" => {
                self.replace_stage(StageMetric::from_event("ocr", value));
                self.ocr_running = false;
            }
            "layout_done" => {
                let metric = StageMetric::from_event("layout", value);
                self.replace_stage(metric);
                self.phase = Phase::Translate;
                self.ocr_running = false;
            }
            "translate_start" => {
                self.phase = Phase::Translate;
                self.translate_total = value.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
                self.translate_done = 0;
                self.translate_units_total = self.translate_total;
                self.translate_units_done = 0;
                self.translate_started = Some(Instant::now());
            }
            "translate_progress" => {
                self.phase = Phase::Translate;
                self.translate_done = value.get("done").and_then(Value::as_u64).unwrap_or(0) as usize;
                let total = value.get("tasks").and_then(Value::as_u64).unwrap_or(0);
                if total > 0 {
                    self.translate_total = total as usize;
                }
                if let Some(u) = value.get("units_done").and_then(Value::as_u64) {
                    self.translate_units_done = u as usize;
                }
                if let Some(u) = value.get("units_total").and_then(Value::as_u64) {
                    self.translate_units_total = u as usize;
                }
                if self.translate_started.is_none() {
                    self.translate_started = Some(Instant::now());
                }
            }
            "translated" => {
                let metric = StageMetric::from_event("translate", value);
                self.replace_stage(metric);
                self.phase = Phase::Typeset;
                if self.translate_total > 0 {
                    self.translate_done = self.translate_total;
                }
            }
            "typeset_done" => {
                let metric = StageMetric::from_event("typeset", value);
                self.replace_stage(metric);
                self.phase = Phase::Compose;
            }
            "composed" => {
                let metric = StageMetric::from_event("compose", value);
                self.replace_stage(metric);
                self.phase = Phase::Preview;
            }
            "previews_done" => {
                let metric = StageMetric::from_event("preview", value);
                self.replace_stage(metric);
                self.phase = Phase::Done;
            }
            "artifacts_written" => {
                if let Some(perf) = value.get("performance") {
                    let (total, stages) = StageMetric::from_performance(perf);
                    self.total_ms = total;
                    self.stages = stages;
                    self.summary = Some(RunSummary::from_stages(&self.stages, total));
                }
                if let Some(dir) = value.get("output_dir").and_then(Value::as_str) {
                    self.output_dir = Some(PathBuf::from(dir));
                }
            }
            _ => {}
        }
    }

    fn replace_stage(&mut self, metric: StageMetric) {
        self.stages.retain(|m| m.stage != metric.stage);
        self.stages.push(metric);
    }

    fn handle_event(&mut self, event: UiEvent) {
        match event {
            UiEvent::Log(entry) => self.log(entry),
            UiEvent::Progress(value) => {
                self.handle_progress(&value);
                self.log_text(value.to_string(), false);
            }
            UiEvent::Exited(code) => {
                if let Some(started) = self.started {
                    self.elapsed_ms = started.elapsed().as_millis() as u64;
                }
                self.cancel = None;
                self.cancelling = false;
                if code == 0 {
                    self.status = RunStatus::Succeeded;
                    self.phase = Phase::Done;
                    self.load_artifacts();
                } else {
                    self.status = RunStatus::Failed;
                    self.error = Some(self.friendly_error(code));
                }
            }
            UiEvent::Cancelled => {
                if let Some(started) = self.started {
                    self.elapsed_ms = started.elapsed().as_millis() as u64;
                }
                self.cancel = None;
                self.cancelling = false;
                self.status = RunStatus::Cancelled;
                self.notice = Some("已停止翻译，可以重新开始。".into());
                self.log_text("任务已取消。", false);
            }
        }
    }

    fn friendly_error(&self, code: i32) -> String {
        let last = self
            .logs
            .iter()
            .rev()
            .find(|l| l.error || l.stderr)
            .map(|l| l.text.clone())
            .unwrap_or_default();
        let lower = last.to_lowercase();
        if lower.contains("connection refused")
            || lower.contains("failed to connect")
            || lower.contains("11434")
            || lower.contains("ollama")
        {
            "无法连接本地 Ollama 服务。请确认 Ollama 正在运行，或在设置中检查服务地址。".into()
        } else if lower.contains("api token")
            || lower.contains("paddleocr")
            || lower.contains("mineru_api_key")
            || lower.contains("mineru api key")
        {
            match self.settings.ocr_provider.as_str() {
                "mineru-api" => "MinerU 云端 OCR 未能启动。请在设置中填写 MINERU_API_KEY。".into(),
                _ => "PaddleOCR 未能启动。请在设置中填写 Token，或设置 PADDLEOCR_API_TOKEN / PADDLEOCR_ACCESS_TOKEN。".into(),
            }
        } else if lower.contains("no cjk") || lower.contains("font") {
            "找不到可用的中文字体。请确认系统已安装中文字体，或在高级选项中指定字体文件。".into()
        } else if last.trim().is_empty() {
            format!("翻译没有完成（退出码 {code}）。可以重试，或查看运行日志了解详情。")
        } else {
            let msg: String = last.chars().take(180).collect();
            format!("翻译没有完成：{msg}")
        }
    }
}

fn non_empty(value: String, fallback: &str) -> String {
    if value.is_empty() {
        fallback.into()
    } else {
        value
    }
}

pub fn setup(s: &mut State, waker: Waker) {
    s.setup_impl(waker);
}

pub fn poll(s: &mut State, _t: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    while let Ok(event) = s.event_rx.try_recv() {
        s.handle_event(event);
        changed = true;
    }
    if s.is_running() {
        if let Some(started) = s.started {
            let elapsed = started.elapsed().as_millis() as u64;
            if elapsed != s.elapsed_ms {
                s.elapsed_ms = elapsed;
                changed = true;
            }
        }
        tx.wake_after(Duration::from_millis(250));
    }
    changed
}

pub fn on_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if s.details_open || s.settings_open || s.status != RunStatus::Succeeded {
        return false;
    }
    match &ev.key {
        Key::Left => {
            s.prev_page();
            true
        }
        Key::Right => {
            s.next_page();
            true
        }
        Key::Text(t) if t == "+" || t == "=" => {
            s.zoom_by(1.12);
            true
        }
        Key::Text(t) if t == "-" => {
            s.zoom_by(1.0 / 1.12);
            true
        }
        Key::Text(t) if t == "0" => {
            s.zoom = 1.0;
            true
        }
        _ => false,
    }
}

// ---------- dialog helpers ----------

fn open_pdf_dialog(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "选择论文 PDF".into(),
        ..Default::default()
    }
    .filter("PDF 文档", &["pdf"]);
    tx.open_file(options, |s: &mut State, result, _| match result {
        Ok(Some(path)) => {
            if !s.choose_pdf(path) {
                s.error = Some("请选择 PDF 文件。".into());
            }
        }
        Ok(None) => {}
        Err(e) => s.error = Some(format!("无法打开文件选择器：{e}")),
    });
}

fn open_output_dialog(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "选择输出文件夹".into(),
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut State, result, _| {
        if let Ok(Some(path)) = result {
            s.choose_output(path);
        }
    });
}

// ---------- shared visual pieces ----------

fn shadowed(mut e: El, ui: &Ui) -> El {
    for s in ui.card_shadow() {
        e = e.box_shadow(s);
    }
    e
}

fn divider(ui: &Ui) -> El {
    el().w_full().h(1.0).fill(ui.border)
}

fn lang_label(code: &str) -> &'static str {
    let lower = code.to_ascii_lowercase();
    if lower.starts_with("zh") {
        "中文"
    } else if lower.starts_with("en") {
        "英文"
    } else if lower.starts_with("ja") {
        "日文"
    } else if lower.starts_with("ko") {
        "韩文"
    } else {
        "原文"
    }
}

fn primary_action(
    ui: &Ui,
    key: &'static str,
    label: &str,
    glyph: Option<&'static rune::Icon>,
    enabled: bool,
) -> El {
    let fill = if enabled {
        ui.accent
    } else {
        ui.accent.alpha(0.38)
    };
    let ink = if enabled {
        ui.accent_ink
    } else {
        ui.accent_ink.alpha(0.7)
    };
    let mut e = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(enabled)
        .cursor(if enabled {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .w_full()
        .h(46.0)
        .center()
        .gap(8.0)
        .radius(11.0)
        .fill(fill)
        .hover(if enabled {
            ui.accent.mix(Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }, 0.12)
        } else {
            fill
        })
        .press(ui.accent.mix(Color::BLACK, 0.12))
        .child(text(label).font(TextStyle::new(14.5, 600.0)).color(ink));
    if let Some(g) = glyph {
        e = e.child(icon(g, 17.0).color(ink));
    }
    e
}

fn secondary_action(
    ui: &Ui,
    key: &'static str,
    label: &str,
    glyph: &'static rune::Icon,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .h(40.0)
        .center()
        .gap(8.0)
        .radius(10.0)
        .fill(ui.surface)
        .border(1.0, ui.border_strong)
        .hover(ui.surface_2)
        .press(ui.accent_soft)
        .child(icon(glyph, 16.0).color(ui.muted))
        .child(text(label).font(ui.body_medium()).color(ui.text))
}

fn icon_btn(_ui: &Ui, glyph: &'static rune::Icon, label: &str) -> IconButton {
    IconButton::new(glyph)
        .label(label.to_owned())
        .variant(IconButtonVariant::Ghost)
}

fn top_bar(s: &State, ui: &Ui) -> El {
    let mark = row()
        .size(30.0, 30.0)
        .center()
        .radius(9.0)
        .fill(ui.accent)
        .child(icon(&icons::DOCUMENT, 18.0).color(ui.accent_ink));
    let theme_icon = if s.settings.theme_dark {
        &icons::SUN
    } else {
        &icons::MOON
    };
    let theme_label = if s.settings.theme_dark {
        "切换到浅色主题"
    } else {
        "切换到深色主题"
    };
    row()
        .key("topbar")
        .w_full()
        .h(58.0)
        .px(24.0)
        .items_center()
        .gap(8.0)
        .fill(ui.page)
        .border_sides([0.0, 0.0, 1.0, 0.0], ui.border)
        .child(
            row()
                .items_center()
                .gap(10.0)
                .child(mark)
                .child(
                    text("PaperForge-trans")
                        .font(TextStyle::new(15.5, 600.0))
                        .color(ui.text),
                ),
        )
        .child(el().grow(1.0))
        .child(
            Button::new("设置")
                .variant(ButtonVariant::Ghost)
                .icon(&icons::SETTINGS)
                .on_press(|s: &mut State| s.settings_open = true)
                .build(&ui.k),
        )
        .child(
            icon_btn(ui, theme_icon, theme_label)
                .on_press(|s: &mut State| {
                    s.settings.theme_dark = !s.settings.theme_dark;
                    let _ = s.settings.save();
                })
                .build(&ui.k),
        )
}

fn recent_row(ui: &Ui, index: usize, item: &RecentProject) -> El {
    row()
        .key(format!("recent-{index}"))
        .role("button")
        .label(format!("打开最近翻译：{}", file_stem_display(&item.pdf.to_string_lossy())))
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .items_center()
        .gap(10.0)
        .px(12.0)
        .py(10.0)
        .radius(10.0)
        .hover(ui.surface)
        .press(ui.surface_2)
        .child(icon(&icons::DOCUMENT, 16.0).color(ui.muted))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(file_stem_display(&item.pdf.to_string_lossy()))
                        .font(ui.small_medium())
                        .color(ui.text)
                        .truncate(),
                )
                .child(
                    text(format!(
                        "输出到 {}",
                        folder_name_display(&item.output.to_string_lossy())
                    ))
                    .font(ui.tiny())
                    .color(ui.muted)
                    .truncate(),
                ),
        )
        .child(icon(&icons::CHEVRON_RIGHT, 14.0).color(ui.faint))
        .on_press(move |s: &mut State| s.open_recent(index))
}

// ---------- welcome ----------

fn welcome_view(s: &State, ui: &Ui) -> El {
    let mut content = col().w(720.0).max_w_full().gap(22.0).pt(16.0).pb(28.0).child(
        col()
            .gap(10.0)
            .child(
                text("翻译论文，版式保持原样")
                    .font(ui.headline())
                    .color(ui.text),
            )
            .child(
                text("保留图表、公式和双栏排版，只把文字换成你熟悉的语言。")
                    .font(TextStyle::new(15.5, 400.0).lh(24.0))
                    .color(ui.muted)
                    .wrap(),
            ),
    );

    if s.settings.pdf.trim().is_empty() {
        let border = if s.drop_hover {
            ui.accent
        } else {
            ui.border_strong
        };
        let zone = shadowed(
            col()
                .key("drop-zone")
                .role("button")
                .label("选择论文 PDF")
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w_full()
                .h(190.0)
                .center()
                .gap(10.0)
                .radius(18.0)
                .fill(if s.drop_hover {
                    ui.accent_soft
                } else {
                    ui.surface
                })
                .border(if s.drop_hover { 1.5 } else { 1.0 }, border),
            ui,
        )
        .child(
            row()
                .size(56.0, 56.0)
                .center()
                .radius(16.0)
                .fill(ui.accent_soft)
                .child(icon(&icons::UPLOAD, 26.0).color(ui.accent)),
        )
        .child(
            text("把论文 PDF 拖到这里")
                .font(TextStyle::new(16.0, 600.0))
                .color(ui.text),
        )
        .child(
            text("或点击选择文件")
                .font(ui.small())
                .color(ui.muted),
        )
        .on_press(|_: &mut State, tx: &mut Tx| open_pdf_dialog(tx));
        content = content.child(zone);
    } else {
        let mut card = shadowed(
            col()
                .key("selected-paper")
                .w_full()
                .gap(14.0)
                .padding(18.0)
                .radius(16.0)
                .fill(ui.surface)
                .border(1.0, ui.border),
            ui,
        );
        let file_row = row()
            .w_full()
            .items_center()
            .gap(14.0)
            .child(
                row()
                    .size(44.0, 44.0)
                    .center()
                    .radius(12.0)
                    .fill(ui.accent_soft)
                    .child(icon(&icons::DOCUMENT, 22.0).color(ui.accent)),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(file_stem_display(&s.settings.pdf))
                            .font(TextStyle::new(15.0, 600.0))
                            .color(ui.text)
                            .truncate(),
                    )
                    .child(
                        text(parent_folder_display(&s.settings.pdf))
                            .font(ui.tiny())
                            .color(ui.muted)
                            .truncate(),
                    ),
            )
            .child(
                Button::new("更换")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|_: &mut State, tx: &mut Tx| open_pdf_dialog(tx))
                    .build(&ui.k),
            );
        card = card.child(file_row);
        if ocr_bundle_ready(&s.settings) {
            card = card.child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(icon(&icons::CHECK, 15.0).color(ui.success))
                    .child(text("已有版式解析缓存，将直接复用").font(ui.small_medium()).color(ui.success)),
            );
        } else {
            card = card.child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(text(format!("将自动调用 {} 解析版式", ocr_provider_label(&s.settings.ocr_provider)))
                        .font(ui.small()).color(ui.muted))
                    .child(el().grow(1.0))
                    .child(Button::new("配置")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.settings_open = true)
                        .build(&ui.k)),
            );
        }
        content = content.child(card);

        if let Some(err) = &s.error {
            content = content.child(
                Callout::danger()
                    .title("没能继续")
                    .description(err.clone())
                    .build(&ui.k),
            );
        } else if let Some(notice) = &s.notice {
            content = content.child(
                Callout::info()
                    .title("提示")
                    .description(notice.clone())
                    .build(&ui.k),
            );
        }

        let target_idx = if s.settings.target_lang.to_ascii_lowercase().starts_with("zh") {
            0
        } else {
            1
        };
        let provider_idx = match s.settings.provider {
            Provider::Ollama => Some(0),
            Provider::Openai => Some(1),
            Provider::Mock => None,
        };
        let target_labels = ["中文", "English"];
        let provider_labels = ["本地模型", "云端 API"];
        let options = row()
            .w_full()
            .gap(24.0)
            .items_start()
            .child(
                col()
                    .grow(1.0)
                    .gap(8.0)
                    .child(
                        text("翻译为")
                            .font(ui.small_medium())
                            .color(ui.muted),
                    )
                    .child(
                        SegmentedControl::new(&target_labels, Some(target_idx))
                            .fit()
                            .on_pick(|s: &mut State, i, _| s.set_target(i))
                            .build(&ui.k),
                    ),
            )
            .child(
                col()
                    .grow(1.0)
                    .gap(8.0)
                    .child(
                        text("翻译引擎")
                            .font(ui.small_medium())
                            .color(ui.muted),
                    )
                    .child(
                        SegmentedControl::new(&provider_labels, provider_idx)
                            .fit()
                            .on_pick(|s: &mut State, i, _| s.set_provider(i))
                            .build(&ui.k),
                    )
                    .child(
                        text(provider_detail(&s.settings))
                            .font(ui.tiny())
                            .color(ui.muted)
                            .truncate(),
                    ),
            );
        content = content.child(options);

        if !ocr_ready(&s.settings) {
            let description = if s.settings.ocr_provider == "mineru-api" {
                "填写 MinerU 云端 API Token，或设置环境变量 MINERU_API_KEY。"
            } else {
                "填写 PaddleOCR Token，或设置环境变量 PADDLEOCR_API_TOKEN / PADDLEOCR_ACCESS_TOKEN。"
            };
            content = content.child(
                Callout::warning()
                    .title("需要配置 OCR API")
                    .description(description)
                    .action(Button::new("配置 OCR")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut State| s.settings_open = true)
                        .build(&ui.k))
                    .build(&ui.k),
            );
        }
        if s.settings.missing_api_key() {
            content = content.child(
                Callout::warning()
                    .title("云端 API 需要 API Key")
                    .description("填写密钥后才能开始翻译；密钥只在本次运行中使用，不会写入磁盘。")
                    .action(
                        Button::new("填写密钥")
                            .variant(ButtonVariant::Outline)
                            .on_press(|s: &mut State| s.settings_open = true)
                            .build(&ui.k),
                    )
                    .build(&ui.k),
            );
        }

        let valid = s.valid();
        let missing = s.missing_hint();
        let mut action = primary_action(
            ui,
            "start-translate",
            "开始翻译",
            Some(&icons::ARROW_RIGHT),
            valid,
        );
        if valid {
            action = action.on_press(|s: &mut State| s.start());
        }
        content = content.child(
            col()
                .w_full()
                .gap(8.0)
                .child(action)
                .child(
                    text(if valid {
                        format!(
                            "译文将保存到 {}",
                            folder_name_display(&s.settings.output)
                        )
                    } else {
                        missing
                    })
                    .font(ui.small())
                    .color(if valid { ui.muted } else { ui.warning })
                    .truncate(),
                ),
        );
    }

    let recents: Vec<(usize, RecentProject)> = s
        .settings
        .recent
        .iter()
        .cloned()
        .enumerate()
        .filter(|(_, r)| is_pdf(&r.pdf))
        .take(4)
        .collect();
    if !recents.is_empty() {
        let rows = recents
            .iter()
            .map(|(i, item)| recent_row(ui, *i, item))
            .collect::<Vec<_>>();
        content = content.child(
            col()
                .w_full()
                .gap(8.0)
                .pt(4.0)
                .child(divider(ui))
                .child(
                    text("最近翻译")
                        .font(ui.small_medium())
                        .color(ui.muted),
                )
                .children(rows),
        );
    }

    col()
        .key("welcome")
        .w_full()
        .h_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .items_center()
        .padding(28.0)
        .fill(ui.page)
        .child(content)
}

// ---------- running ----------

fn step_row(ui: &Ui, label: &str, detail: &str, state: StepState, duration: Option<u64>) -> El {
    let label_color = match state {
        StepState::Done => ui.muted,
        StepState::Current => ui.text,
        StepState::Upcoming => ui.faint,
    };
    let slot: El = match state {
        StepState::Done => row()
            .size(20.0, 20.0)
            .center()
            .child(icon(&icons::CHECK, 15.0).color(ui.success)),
        StepState::Current => row()
            .size(20.0, 20.0)
            .center()
            .child(
                Loader::new()
                    .size(16.0)
                    .color(ui.accent)
                    .essential(true)
                    .build(&ui.k),
            ),
        StepState::Upcoming => row()
            .size(20.0, 20.0)
            .center()
            .child(el().size(7.0, 7.0).radius(3.5).fill(ui.border_strong)),
    };
    let mut right = col().items_end().gap(1.0);
    if let Some(ms) = duration {
        right = right.child(
            text(format_duration(ms))
                .font(ui.tiny())
                .color(ui.faint),
        );
    } else if state == StepState::Current {
        right = right.child(text("进行中").font(ui.tiny()).color(ui.accent));
    }
    row()
        .w_full()
        .items_center()
        .gap(10.0)
        .py(7.0)
        .child(slot)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text(label).font(ui.body_medium()).color(label_color))
                .child(text(detail).font(ui.tiny()).color(ui.faint).truncate()),
        )
        .child(right)
}

#[derive(Clone, Copy, PartialEq)]
enum StepState {
    Done,
    Current,
    Upcoming,
}

fn stage_duration(stages: &[StageMetric], stage: &str) -> Option<u64> {
    stages
        .iter()
        .find(|s| s.stage == stage)
        .filter(|s| s.duration_ms > 0)
        .map(|s| s.duration_ms)
}

fn running_view(s: &State, ui: &Ui) -> El {
    let mut card = shadowed(
        col()
            .key("running-card")
            .w(660.0)
            .max_w_full()
            .gap(22.0)
            .padding(30.0)
            .radius(20.0)
            .fill(ui.surface)
            .border(1.0, ui.border),
        ui,
    );
    let title_row = row()
        .w_full()
        .items_start()
        .gap(16.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(file_stem_display(&s.settings.pdf))
                        .font(ui.title())
                        .color(ui.text)
                        .truncate(),
                )
                .child(
                    text(format!(
                        "{} → {} · {}",
                        lang_label(&s.settings.source_lang),
                        lang_label(&s.settings.target_lang),
                        provider_detail(&s.settings)
                    ))
                    .font(ui.small())
                    .color(ui.muted)
                    .truncate(),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(icon(&icons::CLOCK, 14.0).color(ui.faint))
                .child(
                    text(format!("已用时 {}", format_duration(s.elapsed_ms)))
                        .font(ui.small())
                        .color(ui.muted),
                ),
        );

    let fraction = s.progress_fraction();
    let percent = fraction
        .map(|f| format!("{:.0}%", (f * 100.0).round()))
        .unwrap_or_else(|| "准备中".into());
    let progress_head = row()
        .w_full()
        .justify_between()
        .items_center()
        .child(
            text(s.phase.label())
                .font(TextStyle::new(16.0, 600.0))
                .color(ui.text),
        )
        .child(text(percent).font(ui.small_medium()).color(ui.muted));
    let bar = Progress::new(fraction)
        .height(8.0)
        .color(ui.accent)
        .track_color(ui.page)
        .build(&ui.k);
    let detail = if s.cancelling {
        "正在停止翻译…".into()
    } else if s.ocr_running {
        let state = match s.ocr_state.as_str() {
            "queued" | "submitted" => "排队中",
            "processing" | "running" => "解析中",
            other => other,
        };
        match (s.ocr_pages_done, s.ocr_pages_total) {
            (Some(done), Some(total)) => {
                let mut detail = format!(
                    "正在解析版式 · {} · 已完成 {done} / {total} 页",
                    ocr_provider_label(&s.settings.ocr_provider)
                );
                if done > 0 && total > done {
                    let eta_ms = s.elapsed_ms.saturating_mul(total - done) / done;
                    detail.push_str(&format!(" · 约剩 {}", format_duration(eta_ms.max(1000))));
                }
                detail
            }
            _ => format!(
                "正在解析版式 · {} · {state}",
                ocr_provider_label(&s.settings.ocr_provider)
            ),
        }
    } else if s.phase == Phase::Translate {
        s.translate_detail()
    } else {
        s.phase.detail().into()
    };

    let steps = [
        ("解析论文版式", "调用 PaperForge-ocr 识别区块、图表和公式", "ocr"),
        ("翻译正文与图注", "按结构分块翻译并保留术语和公式", "translate"),
        ("重排版面", "按原有栏宽与图文空隙重新断行", "typeset"),
        ("生成译文 PDF", "保留原图表与公式，只替换文字层", "compose"),
        ("渲染页面预览", "生成缩略图供快速检查", "preview"),
    ];
    let current = s.phase.step();
    let step_rows: Vec<El> = steps
        .iter()
        .enumerate()
        .map(|(i, (label, desc, stage))| {
            let st = if current > i {
                StepState::Done
            } else if current == i {
                StepState::Current
            } else {
                StepState::Upcoming
            };
            let duration = if st == StepState::Done {
                if *stage == "ocr" {
                    let parts: Vec<u64> = ["ocr", "layout", "load_bundle"]
                        .iter()
                        .filter_map(|name| stage_duration(&s.stages, name))
                        .collect();
                    (!parts.is_empty()).then(|| parts.into_iter().sum())
                } else {
                    stage_duration(&s.stages, stage)
                }
            } else {
                None
            };
            step_row(ui, label, desc, st, duration)
        })
        .collect();

    let cancel = Button::new(if s.cancelling {
        "正在停止…"
    } else {
        "停止翻译"
    })
    .variant(ButtonVariant::Ghost)
    .icon(&icons::STOP)
    .disabled(s.cancelling)
    .on_press(|s: &mut State| s.cancel_run())
    .build(&ui.k);

    card = card
        .child(title_row)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(progress_head)
                .child(bar)
                .child(text(detail).font(ui.small()).color(ui.muted)),
        )
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(divider(ui))
                .children(step_rows)
                .child(divider(ui)),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    text("翻译在本机进行，完成后可直接预览和打开 PDF。")
                        .font(ui.tiny())
                        .color(ui.faint),
                )
                .child(cancel),
        );

    col()
        .key("running")
        .w_full()
        .h_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .items_center()
        .padding(28.0)
        .fill(ui.page)
        .child(col().w_full().items_center().pt(20.0).child(card))
}

// ---------- failure ----------

fn failure_view(s: &State, ui: &Ui) -> El {
    let mut card = shadowed(
        col()
            .key("failure-card")
            .w(560.0)
            .max_w_full()
            .gap(18.0)
            .padding(30.0)
            .radius(20.0)
            .fill(ui.surface)
            .border(1.0, ui.border),
        ui,
    );
    let retry = primary_action(ui, "retry", "重试", Some(&icons::RETRY), true)
        .on_press(|s: &mut State| s.start());
    let back = secondary_action(ui, "back", "返回修改", &icons::CHEVRON_LEFT)
        .on_press(|s: &mut State| s.back_to_setup());
    let mut logs_btn = Button::new("查看日志")
        .variant(ButtonVariant::Ghost)
        .icon(&icons::INFO)
        .on_press(|s: &mut State| s.details_open = true)
        .build(&ui.k);
    logs_btn = logs_btn.key("failure-logs");
    card = card
        .child(
            row()
                .size(54.0, 54.0)
                .center()
                .radius(15.0)
                .fill(ui.danger.alpha(0.12))
                .child(icon(&icons::ERROR, 28.0).color(ui.danger)),
        )
        .child(
            text("翻译没有完成")
                .font(ui.title())
                .color(ui.text),
        )
        .child(
            text(s.error.as_deref().unwrap_or("请重试，或查看运行日志。"))
                .font(ui.body())
                .color(ui.muted)
                .wrap(),
        )
        .child(
            col()
                .w_full()
                .gap(10.0)
                .pt(4.0)
                .child(retry)
                .child(back)
                .child(row().w_full().justify_center().child(logs_btn)),
        );
    col()
        .key("failure")
        .w_full()
        .h_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .items_center()
        .padding(28.0)
        .fill(ui.page)
        .child(col().w_full().items_center().pt(28.0).child(card))
}

// ---------- result ----------

fn summary_value(ui: &Ui, summary: &RunSummary) -> (String, Color) {
    if summary.overflow {
        ("有文字溢出".into(), ui.warning)
    } else if summary.extension_pages > 0 {
        (format!("新增 {} 页承载溢出", summary.extension_pages), ui.warning)
    } else if summary.shrunken_units > 0 {
        (
            format!("{} 处自动缩字适配", summary.shrunken_units),
            ui.text,
        )
    } else {
        ("无溢出、无缩放".into(), ui.success)
    }
}

fn summary_row(ui: &Ui, label: &str, value: &str, color: Color) -> El {
    row()
        .w_full()
        .justify_between()
        .items_center()
        .gap(12.0)
        .child(text(label).font(ui.small()).color(ui.muted))
        .child(text(value).font(ui.small_medium()).color(color))
}

fn result_view(s: &State, ui: &Ui) -> El {
    let file_name = file_stem_display(&s.settings.pdf);
    let translated = s
        .output_dir
        .as_ref()
        .map(|d| d.join("translated.pdf"))
        .filter(|p| p.is_file());
    let out_dir = s.output_dir.clone().filter(|d| d.is_dir());
    let duration = s
        .summary
        .as_ref()
        .and_then(|x| x.total_ms)
        .or(s.total_ms)
        .unwrap_or(0);

    let mut rail_scroll = col().w_full().grow(1.0).min_h(0.0).gap(16.0).scroll(ScrollSpec {
        stick_bottom: false,
    });
    rail_scroll = rail_scroll.child(
        col()
            .w_full()
            .gap(8.0)
            .child(
                row()
                    .items_center()
                    .gap(6.0)
                    .child(icon(&icons::CHECK, 14.0).color(ui.success))
                    .child(
                        text("译文已完成")
                            .font(ui.small_medium())
                            .color(ui.success),
                    ),
            )
            .child(
                text(file_name)
                    .font(TextStyle::new(18.0, 600.0).lh(26.0))
                    .color(ui.text)
                    .wrap(),
            )
            .child(
                text(format!(
                    "{} → {} · {}",
                    lang_label(&s.settings.source_lang),
                    lang_label(&s.settings.target_lang),
                    format_duration(duration)
                ))
                .font(ui.small())
                .color(ui.muted)
                .wrap(),
            ),
    );

    let mut actions = col().w_full().gap(10.0);
    let mut open_btn = primary_action(
        ui,
        "open-pdf",
        "打开译文 PDF",
        Some(&icons::EXTERNAL),
        translated.is_some(),
    );
    if let Some(path) = translated.clone() {
        open_btn = open_btn.on_press(move |_: &mut State, tx: &mut Tx| {
            let _ = tx.open_path(&path);
        });
    }
    actions = actions.child(open_btn);
    if let Some(dir) = out_dir.clone() {
        actions = actions.child(
            secondary_action(ui, "open-folder", "打开输出文件夹", &icons::FOLDER)
                .on_press(move |_: &mut State, tx: &mut Tx| {
                    let _ = tx.open_path(&dir);
                }),
        );
    }
    rail_scroll = rail_scroll.child(actions).child(divider(ui));

    let mut overview = col().w_full().gap(8.0).child(
        text("结果概览")
            .font(ui.small_medium())
            .color(ui.muted),
    );
    if let Some(summary) = &s.summary {
        if let Some(pages) = summary.pages {
            overview = overview.child(summary_row(ui, "页数", &format!("{pages} 页"), ui.text));
        }
        if let Some(units) = summary.units {
            overview = overview.child(summary_row(
                ui,
                "翻译内容",
                &format!("{units} 个单元"),
                ui.text,
            ));
        }
        let (layout_value, layout_color) = summary_value(ui, summary);
        overview = overview.child(summary_row(ui, "版面", &layout_value, layout_color));
    } else {
        overview = overview.child(summary_row(ui, "页数", "—", ui.muted));
    }
    rail_scroll = rail_scroll.child(overview);
    rail_scroll = rail_scroll.child(
        row().w_full().child(
            Button::new("运行详情")
                .variant(ButtonVariant::GhostMuted)
                .icon(&icons::INFO)
                .on_press(|s: &mut State| s.details_open = true)
                .build(&ui.k),
        ),
    );

    let rail = col()
        .key("result-rail")
        .w(292.0)
        .h_full()
        .gap(12.0)
        .px(22.0)
        .py(22.0)
        .fill(ui.surface)
        .border_sides([0.0, 1.0, 0.0, 0.0], ui.border)
        .child(rail_scroll)
        .child(divider(ui))
        .child(
            secondary_action(ui, "begin-new", "开始新翻译", &icons::PLUS)
                .on_press(|s: &mut State| s.begin_new()),
        );

    let total_pages = s.previews.len();
    let selected = s
        .preview_selected
        .min(total_pages.saturating_sub(1));
    let has_prev = selected > 0;
    let has_next = selected + 1 < total_pages;
    let page_text = if total_pages == 0 {
        "无预览".into()
    } else {
        format!("第 {} / {} 页", selected + 1, total_pages)
    };

    let mut toolbar = row()
        .key("preview-toolbar")
        .w_full()
        .h(54.0)
        .px(20.0)
        .items_center()
        .gap(8.0)
        .fill(ui.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], ui.border)
        .child(
            text("译文预览")
                .font(ui.section())
                .color(ui.text),
        )
        .child(el().w(14.0))
        .child(
            icon_btn(ui, &icons::CHEVRON_LEFT, "上一页")
                .disabled(!has_prev)
                .on_press(|s: &mut State| s.prev_page())
                .build(&ui.k),
        )
        .child(
            row()
                .min_w(92.0)
                .center()
                .child(text(page_text).font(ui.small_medium()).color(ui.muted)),
        )
        .child(
            icon_btn(ui, &icons::CHEVRON_RIGHT, "下一页")
                .disabled(!has_next)
                .on_press(|s: &mut State| s.next_page())
                .build(&ui.k),
        )
        .child(el().grow(1.0))
        .child(
            icon_btn(ui, &icons::MINUS, "缩小")
                .on_press(|s: &mut State| s.zoom_by(1.0 / 1.12))
                .build(&ui.k),
        )
        .child(
            row()
                .w(48.0)
                .center()
                .child(
                    text(format!("{:.0}%", (s.zoom * 100.0).round()))
                        .font(ui.small())
                        .color(ui.muted),
                ),
        )
        .child(
            icon_btn(ui, &icons::PLUS, "放大")
                .on_press(|s: &mut State| s.zoom_by(1.12))
                .build(&ui.k),
        )
        .child(
            icon_btn(ui, &icons::FIT, "适合窗口")
                .on_press(|s: &mut State| s.zoom = 1.0)
                .build(&ui.k),
        );
    toolbar = toolbar.key("preview-toolbar");

    let mut canvas = col()
        .key("preview-canvas")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_center()
        .padding(28.0)
        .fill(ui.canvas)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if let Some(page) = s.previews.get(selected) {
        if let Some(image) = &page.image {
            let width = 500.0 * s.zoom.clamp(0.6, 2.2);
            let mut page_el = el()
                .key("preview-page")
                .w(width)
                .radius(3.0)
                .clip_rounded(3.0)
                .border(1.0, if ui.dark { ui.border_strong } else { ui.border })
                .pixels(image.pixels());
            for shadow in ui.page_shadow_layers() {
                page_el = page_el.box_shadow(shadow);
            }
            canvas = canvas.child(page_el);
        } else {
            canvas = canvas.child(
                col()
                    .gap(10.0)
                    .items_center()
                    .child(
                        Loader::new()
                            .size(22.0)
                            .color(ui.accent)
                            .essential(true)
                            .build(&ui.k),
                    )
                    .child(
                        text("正在加载页面预览…")
                            .font(ui.small())
                            .color(ui.muted),
                    ),
            );
        }
    } else {
        canvas = canvas.child(
            col()
                .gap(8.0)
                .items_center()
                .child(
                    text("这次没有生成页面预览")
                        .font(TextStyle::new(15.0, 600.0))
                        .color(ui.text),
                )
                .child(
                    text("可以直接打开译文 PDF 查看效果。")
                        .font(ui.small())
                        .color(ui.muted),
                ),
        );
    }

    let thumbs: Vec<El> = s
        .previews
        .iter()
        .enumerate()
        .map(|(i, page)| {
            let is_selected = i == selected;
            let mut thumb = col()
                .key(format!("thumb-{i}"))
                .role("button")
                .label(format!("第 {} 页", i + 1))
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w(56.0)
                .gap(4.0)
                .items_center()
                .px(5.0)
                .py(6.0)
                .radius(9.0)
                .fill(if is_selected {
                    ui.accent_soft
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    if is_selected { 1.5 } else { 1.0 },
                    if is_selected {
                        ui.accent
                    } else {
                        Color::TRANSPARENT
                    },
                );
            let preview_el = el()
                .size(42.0, 54.0)
                .radius(2.0)
                .clip_rounded(2.0)
                .fill(Color::WHITE)
                .border(1.0, ui.border);
            let preview_el = if let Some(image) = &page.image {
                preview_el.pixels(image.pixels())
            } else {
                preview_el
            };
            thumb = thumb
                .child(preview_el)
                .child(
                    text(format!("{}", i + 1))
                        .font(ui.tiny())
                        .color(if is_selected { ui.accent } else { ui.faint }),
                )
                .on_press(move |s: &mut State| {
                    s.preview_selected = i;
                });
            thumb
        })
        .collect();

    let strip = row()
        .key("preview-thumbnails")
        .w_full()
        .h(94.0)
        .fill(ui.surface)
        .border_sides([1.0, 0.0, 0.0, 0.0], ui.border)
        .scroll_x()
        .scroll_x_wheel(true)
        .child(
            row()
                .px(16.0)
                .gap(8.0)
                .items_center()
                .children(thumbs),
        );

    let preview = col()
        .key("preview-pane")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(ui.canvas)
        .child(toolbar)
        .child(canvas)
        .child(strip);

    row()
        .key("result")
        .w_full()
        .h_full()
        .grow(1.0)
        .min_h(0.0)
        .child(rail)
        .child(preview)
}

// ---------- dialogs ----------

fn details_dialog(s: &State, ui: &Ui, layer: &mut Vec<El>) {
    let mut content = col().w_full().gap(16.0);
    if let Some(summary) = &s.summary {
        let mut bits = Vec::new();
        if let Some(ms) = summary.total_ms {
            bits.push(format_duration(ms));
        }
        if let Some(pages) = summary.pages {
            bits.push(format!("{pages} 页"));
        }
        if let Some(units) = summary.units {
            bits.push(format!("{units} 个单元"));
        }
        if !bits.is_empty() {
            content = content.child(
                text(bits.join(" · "))
                    .font(ui.small_medium())
                    .color(ui.muted),
            );
        }
    }
    if !s.stages.is_empty() {
        let rows = s
            .stages
            .iter()
            .map(|stage| {
                let warn = metric_warning(stage);
                let detail = metric_detail(stage);
                let color = if warn { ui.warning } else { ui.muted };
                row()
                    .w_full()
                    .gap(12.0)
                    .items_start()
                    .py(6.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(stage_label(&stage.stage))
                                    .font(ui.small_medium())
                                    .color(ui.text),
                            )
                            .child(
                                text(if detail.is_empty() {
                                    stage.summary.clone()
                                } else {
                                    detail
                                })
                                .font(ui.tiny())
                                .color(color)
                                .wrap(),
                            ),
                    )
                    .child(
                        text(format_duration(stage.duration_ms))
                            .font(ui.mono())
                            .color(if warn { ui.warning } else { ui.muted }),
                    )
            })
            .collect::<Vec<_>>();
        content = content.child(
            col()
                .w_full()
                .gap(2.0)
                .child(
                    text("各阶段耗时")
                        .font(ui.small_medium())
                        .color(ui.muted),
                )
                .children(rows),
        );
    } else if s.status == RunStatus::Running {
        content = content.child(
            text("运行结束后会在这里显示各阶段耗时与版式处理结果。")
                .font(ui.small())
                .color(ui.muted),
        );
    }
    if !s.logs.is_empty() {
        let log_rows: Vec<El> = s
            .logs
            .iter()
            .map(|entry| {
                text(entry.text.as_str())
                    .font(ui.mono())
                    .color(if entry.error {
                        ui.danger
                    } else if entry.stderr {
                        ui.warning
                    } else {
                        ui.muted
                    })
                    .wrap_anywhere()
            })
            .collect();
        content = content.child(
            col()
                .w_full()
                .gap(8.0)
                .child(
                    text("运行日志")
                        .font(ui.small_medium())
                        .color(ui.muted),
                )
                .child(
                    col()
                        .w_full()
                        .max_h(210.0)
                        .gap(4.0)
                        .padding(10.0)
                        .radius(10.0)
                        .fill(ui.page)
                        .border(1.0, ui.border)
                        .scroll(ScrollSpec::stick_bottom())
                        .children(log_rows),
                ),
        );
    }
    let footer = row().w_full().justify_end().child(
        Button::new("关闭")
            .variant(ButtonVariant::Contrast)
            .on_press(|s: &mut State| s.details_open = false)
            .build(&ui.k),
    );
    Dialog::new("details", "运行详情")
        .width(580.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .open(s.details_open)
        .on_close(|s: &mut State| s.details_open = false)
        .footer(footer)
        .child(content)
        .build(&ui.k, layer);
}

fn field_wrap(ui: &Ui, label: &str, control: El, hint: &str) -> El {
    let mut field = Field::new().label(label).control(control);
    if !hint.is_empty() {
        field = field.suffix(hint);
    }
    field.build(&ui.k)
}

fn settings_dialog(s: &State, ui: &Ui, layer: &mut Vec<El>) {
    let mut content = col().w_full().gap(16.0);
    let provider_idx = match s.settings.provider {
        Provider::Ollama => 0,
        Provider::Openai => 1,
        Provider::Mock => 2,
    };
    let provider_labels = ["本地模型", "云端 API", "离线测试"];
    content = content.child(
        col()
            .w_full()
            .gap(6.0)
            .child(
                text("翻译服务")
                    .font(ui.small_medium())
                    .color(ui.muted),
            )
            .child(
                SegmentedControl::new(&provider_labels, Some(provider_idx))
                    .fit()
                    .on_pick(|s: &mut State, i, _| {
                        s.settings.provider = match i {
                            0 => Provider::Ollama,
                            1 => Provider::Openai,
                            _ => Provider::Mock,
                        };
                        let _ = s.settings.save();
                    })
                    .build(&ui.k),
            ),
    );
    match s.settings.provider {
        Provider::Ollama => {
            content = content.child(field_wrap(
                ui,
                "本地模型",
                TextInput::new(&s.edit_ollama_model)
                    .placeholder("hy-mt2-translate:latest")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.edit_ollama_model)
                    .build(&ui.k),
                "由 Ollama 在本机运行",
            ));
            content = content.child(field_wrap(
                ui,
                "Ollama 服务地址",
                TextInput::new(&s.edit_ollama_url)
                    .placeholder("http://127.0.0.1:11434")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.edit_ollama_url)
                    .build(&ui.k),
                "默认本机地址，一般无需修改",
            ));
        }
        Provider::Openai => {
            content = content.child(field_wrap(
                ui,
                "模型",
                TextInput::new(&s.edit_model)
                    .placeholder("gpt-4o-mini")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.edit_model)
                    .build(&ui.k),
                "",
            ));
            content = content.child(field_wrap(
                ui,
                "服务地址",
                TextInput::new(&s.edit_base_url)
                    .placeholder("https://api.openai.com/v1")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.edit_base_url)
                    .build(&ui.k),
                "",
            ));
            content = content.child(field_wrap(
                ui,
                "API Key",
                TextInput::new(&s.edit_api_key)
                    .secure()
                    .placeholder("sk-…")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.edit_api_key)
                    .build(&ui.k),
                "只用于本次运行，不会保存到磁盘",
            ));
        }
        Provider::Mock => {
            content = content.child(
                Callout::info()
                    .description("不调用模型，仅检查版式与翻译流程。适合验证 PDF 与版式数据是否可以正常使用。")
                    .build(&ui.k),
            );
        }
    }
    content = content.child(divider(ui));

    let ocr_idx = match s.settings.ocr_provider.as_str() {
        "mineru" => 1,
        "mineru-api" => 2,
        _ => 0,
    };
    let ocr_labels = ["PaddleOCR API", "MinerU 本机", "MinerU 云端 API"];
    content = content.child(divider(ui)).child(
        col()
            .w_full()
            .gap(8.0)
            .child(text("版式解析（OCR）").font(ui.small_medium()).color(ui.muted))
            .child(SegmentedControl::new(&ocr_labels, Some(ocr_idx))
                .fit()
                .on_pick(|s: &mut State, i, _| s.set_ocr_provider(i))
                .build(&ui.k)),
    );
    if s.settings.ocr_provider == "mineru" {
        content = content.child(Callout::info()
            .description("使用本机 MinerU CLI / Python SDK，无需云端 Token。")
            .build(&ui.k));
    } else {
        let env_hint = if s.settings.ocr_provider == "mineru-api" {
            "仅保存在本次会话；也可设置环境变量 MINERU_API_KEY"
        } else {
            "仅保存在本次会话；也可设置 PADDLEOCR_ACCESS_TOKEN 或 PADDLEOCR_API_TOKEN"
        };
        content = content.child(field_wrap(
            ui,
            "OCR API Token",
            TextInput::new(&s.edit_ocr_token)
                .secure()
                .placeholder("输入 Token")
                .width(None)
                .on_edit(|s: &mut State| &mut s.edit_ocr_token)
                .build(&ui.k),
            env_hint,
        ));
    }


    content = content.child(
        col()
            .w_full()
            .gap(6.0)
            .child(
                text("输出位置")
                    .font(ui.small_medium())
                    .color(ui.muted),
            )
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(10.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(if s.settings.output.trim().is_empty() {
                                    "未选择".into()
                                } else {
                                    folder_name_display(&s.settings.output)
                                })
                                .font(ui.small_medium())
                                .color(ui.text)
                                .truncate(),
                            )
                            .child(
                                text(s.settings.output.as_str())
                                    .font(ui.tiny())
                                    .color(ui.muted)
                                    .truncate(),
                            ),
                    )
                    .child(
                        Button::new("更改…")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(|_: &mut State, tx: &mut Tx| open_output_dialog(tx))
                            .build(&ui.k),
                    ),
            ),
    );

    let theme_idx = if s.settings.theme_dark { 1 } else { 0 };
    let theme_labels = ["浅色", "深色"];
    content = content.child(
        col()
            .w_full()
            .gap(6.0)
            .child(
                text("外观")
                    .font(ui.small_medium())
                    .color(ui.muted),
            )
            .child(
                SegmentedControl::new(&theme_labels, Some(theme_idx))
                    .fit()
                    .on_pick(|s: &mut State, i, _| {
                        s.settings.theme_dark = i == 1;
                        let _ = s.settings.save();
                    })
                    .build(&ui.k),
            ),
    );

    content = content.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                Button::new(if s.show_advanced {
                    "收起高级选项"
                } else {
                    "高级选项"
                })
                .variant(ButtonVariant::GhostMuted)
                .on_press(|s: &mut State| s.show_advanced = !s.show_advanced)
                .build(&ui.k),
            )
            .child(
                text("字体、术语表、预览页与并发数")
                    .font(ui.tiny())
                    .color(ui.faint),
            ),
    );

    if s.show_advanced {
        content = content
            .child(divider(ui))
            .child(field_wrap(
                ui,
                "字体文件",
                TextInput::new(&s.edit_font)
                    .placeholder("留空自动检测中文字体")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.edit_font)
                    .build(&ui.k),
                "可选：指定 .ttf/.ttc/.otf 文件",
            ))
            .child(field_wrap(
                ui,
                "术语表",
                TextInput::new(&s.edit_glossary)
                    .placeholder("glossary.json（可选）")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.edit_glossary)
                    .build(&ui.k),
                "可选：JSON 术语对照表",
            ))
            .child(field_wrap(
                ui,
                "预览页",
                TextInput::new(&s.edit_preview_pages)
                    .placeholder("留空自动生成前 5 页，例如 1,2,3")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.edit_preview_pages)
                    .build(&ui.k),
                "指定需要渲染预览的页码",
            ))
            .child(field_wrap(
                ui,
                "并发任务数",
                TextInput::new(&s.edit_workers)
                    .placeholder("4")
                    .width(Some(120.0))
                    .on_edit(|s: &mut State| &mut s.edit_workers)
                    .build(&ui.k),
                "同时发送给翻译模型的请求数，默认 4",
            ));
    }

    let footer = row()
        .w_full()
        .justify_between()
        .items_center()
        .child(
            text("设置会自动保存")
                .font(ui.tiny())
                .color(ui.faint),
        )
        .child(
            Button::new("完成")
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut State| s.close_settings())
                .build(&ui.k),
        );

    Dialog::new("settings", "设置")
        .width(560.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .open(s.settings_open)
        .on_close(|s: &mut State| s.close_settings())
        .footer(footer)
        .child(content)
        .build(&ui.k, layer);
}

// ---------- view ----------

pub fn view(s: &State, _cx: &mut Cx<State>) -> El {
    let ui = theme::ui(s.settings.theme_dark);
    let main = match s.status {
        RunStatus::Running => running_view(s, &ui),
        RunStatus::Succeeded => result_view(s, &ui),
        RunStatus::Failed => failure_view(s, &ui),
        RunStatus::Idle | RunStatus::Cancelled => welcome_view(s, &ui),
    };
    let body = col()
        .key("app")
        .w_full()
        .h_full()
        .fill(ui.page)
        .child(top_bar(s, &ui))
        .child(main)
        .on_drop_files(|s: &mut State, files, _| s.handle_drop(files))
        .on_drop_hover(|s: &mut State, over, _| s.drop_hover = over);
    let mut layer = Vec::new();
    if s.details_open {
        details_dialog(s, &ui, &mut layer);
    }
    if s.settings_open {
        settings_dialog(s, &ui, &mut layer);
    }
    root(body, layer)
}

// ---------- scenes for headless visual checks ----------

fn demo_dir(name: &str) -> String {
    PathBuf::from(format!("../{name}"))
        .to_string_lossy()
        .into_owned()
}

fn scene_welcome(s: &mut State) {
    s.settings = AppSettings::default();
    s.edit_model = TextEdit::new(s.settings.model.clone());
    s.edit_base_url = TextEdit::new(s.settings.base_url.clone());
    s.edit_api_key = TextEdit::new("");
    s.settings.ocr_provider = "paddleocr".into();
    s.settings.ocr_token = "demo-token".into();
    s.edit_ocr_token = TextEdit::new("demo-token");
    s.edit_ollama_model = TextEdit::new(s.settings.ollama_model.clone());
    s.reset_run_view();
    s.error = None;
    s.notice = None;
    s.logs.clear();
}

fn scene_ready(s: &mut State) {
    scene_welcome(s);
    s.settings.pdf = "../../PaperForge-ocr/build/promo_cache/attn_full.pdf".into();
    s.settings.output = demo_dir(".tmp_scene_ready_out");
    s.settings.output_auto = false;
}

fn scene_running(s: &mut State) {
    scene_ready(s);
    s.status = RunStatus::Running;
    s.phase = Phase::Translate;
    let now = Instant::now();
    s.started = Some(now - Duration::from_millis(13_800));
    s.elapsed_ms = 13_800;
    s.translate_done = 12;
    s.translate_total = 30;
    s.translate_units_done = 18;
    s.translate_units_total = 46;
    s.translate_started = Some(now - Duration::from_millis(8_400));
    s.stages.push(StageMetric {
        stage: "layout".into(),
        duration_ms: 0,
        summary: String::new(),
        effect: serde_json::json!({"frames": 16, "floats": 6}),
    });
}

fn scene_ocr_running(s: &mut State) {
    scene_ready(s);
    s.status = RunStatus::Running;
    s.phase = Phase::Layout;
    s.ocr_running = true;
    s.ocr_state = "processing".into();
    s.ocr_pages_done = Some(3);
    s.ocr_pages_total = Some(12);
    s.started = Some(Instant::now() - Duration::from_secs(8));
    s.elapsed_ms = 8_000;
}

fn scene_result(s: &mut State) {
    scene_ready(s);
    s.settings.output = demo_dir(".tmp_final_attn");
    s.status = RunStatus::Succeeded;
    s.phase = Phase::Done;
    s.output_dir = Some(PathBuf::from(&s.settings.output));
    s.load_artifacts();
}

fn scene_settings(s: &mut State) {
    scene_ready(s);
    s.settings_open = true;
}

fn scene_details(s: &mut State) {
    scene_result(s);
    s.details_open = true;
}

fn scene_failure(s: &mut State) {
    scene_ready(s);
    s.status = RunStatus::Failed;
    s.error = Some(
        "无法连接本地 Ollama 服务。请确认 Ollama 正在运行，或在设置中检查服务地址。".into(),
    );
}

fn scene_dark(s: &mut State) {
    scene_result(s);
    s.settings.theme_dark = true;
}

fn scene_result4(s: &mut State) {
    scene_result(s);
    s.preview_selected = 3;
}

fn scene_mock_ready(s: &mut State) {
    scene_ready(s);
    s.settings.provider = Provider::Mock;
    s.settings.output = demo_dir(".tmp_gui_mock_out");
    s.settings.ocr_token = "demo-token".into();
    s.edit_ocr_token = TextEdit::new("demo-token");
    s.settings.preview_pages = "1".into();
    s.settings.workers = 4;
}

pub fn scenes() -> &'static [(&'static str, fn(&mut State))] {
    &[
        ("welcome", scene_welcome),
        ("ready", scene_ready),
        ("running", scene_running),
        ("ocr_running", scene_ocr_running),
        ("result", scene_result),
        ("settings", scene_settings),
        ("details", scene_details),
        ("failure", scene_failure),
        ("dark", scene_dark),
        ("result4", scene_result4),
        ("mock", scene_mock_ready),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenes_build_without_panicking() {
        let mut s = State::new(AppSettings::default());
        scene_welcome(&mut s);
        assert_eq!(s.status, RunStatus::Idle);
        scene_ready(&mut s);
        assert!(s.valid());
        scene_running(&mut s);
        assert_eq!(s.status, RunStatus::Running);
        scene_result(&mut s);
        assert!(s.status == RunStatus::Succeeded);
    }

    #[test]
    fn progress_events_drive_translation_steps() {
        let mut s = State::new(AppSettings::default());
        s.handle_progress(&serde_json::json!({"event":"ocr_start","provider":"paddleocr"}));
        assert!(s.ocr_running);
        assert_eq!(s.phase, Phase::Layout);
        s.handle_progress(&serde_json::json!({"event":"ocr_progress","state":"processing","extracted_pages":3,"total_pages":12}));
        assert_eq!(s.ocr_pages_done, Some(3));
        s.handle_progress(&serde_json::json!({"event":"ocr_done","duration_ms":20,"effect":{"provider":"paddleocr","pages":12,"blocks":40,"figures":2,"tables":1,"cached":false}}));
        assert!(!s.ocr_running);
        assert_eq!(s.stages[0].stage, "ocr");
        s.handle_progress(&serde_json::json!({
            "event": "translate_start",
            "count": 4,
            "tasks": 4
        }));
        assert_eq!(s.phase, Phase::Translate);
        assert_eq!(s.translate_total, 4);
        s.handle_progress(&serde_json::json!({
            "event": "translate_progress",
            "done": 2,
            "tasks": 4,
            "units_done": 3,
            "units_total": 6
        }));
        assert_eq!(s.translate_done, 2);
        assert_eq!(s.translate_units_done, 3);
        let fraction = s.progress_fraction().unwrap();
        assert!(fraction > 0.06 && fraction < 0.82);
        s.handle_progress(&serde_json::json!({
            "event": "translated",
            "duration_ms": 1200,
            "effect": {"units": 6, "tasks": 4, "provider_calls": 4}
        }));
        assert_eq!(s.phase, Phase::Typeset);
        assert_eq!(s.stages.len(), 2);
    }

    #[test]
    fn cached_ocr_bundle_is_detected_from_output_dir() {
        let dir = std::env::temp_dir().join(format!("pft-ocr-cache-{}", std::process::id()));
        let settings = AppSettings {
            output: dir.to_string_lossy().into_owned(),
            ..AppSettings::default()
        };
        let bundle = ocr_bundle_path(&settings);
        std::fs::create_dir_all(bundle.join("derived")).unwrap();
        std::fs::write(bundle.join("derived").join("resolved_document.json"), b"{}").unwrap();
        assert!(ocr_bundle_ready(&settings));
        assert_eq!(ocr_bundle_path(&settings), bundle);
        let _ = std::fs::remove_dir_all(&dir);
        let pdf = Path::new("/papers/attn_full.pdf");
        let out = auto_output(pdf);
        assert_eq!(out.file_name().unwrap().to_string_lossy(), "attn_translated");
    }
}
