use crate::ui::{metrics, preview::PreviewGallery, theme};
use crate::{
    model::{LogEntry, RunStatus, StageMetric, UiEvent},
    runner::Runner,
    settings::{AppSettings, Provider},
};
use eframe::egui;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub struct TransApp {
    pub settings: AppSettings,
    runner: Option<Runner>,
    pub status: RunStatus,
    pub logs: VecDeque<LogEntry>,
    pub stages: Vec<StageMetric>,
    pub total_ms: Option<u64>,
    pub output_dir: Option<PathBuf>,
    pub gallery: PreviewGallery,
    error: Option<String>,
    last_event: String,
}
impl TransApp {
    pub fn new(settings: AppSettings) -> Self {
        let mut app = Self {
            settings,
            runner: None,
            status: RunStatus::Idle,
            logs: VecDeque::new(),
            stages: Vec::new(),
            total_ms: None,
            output_dir: None,
            gallery: PreviewGallery::new(),
            error: None,
            last_event: String::new(),
        };
        let out = app.settings.output.trim();
        if !out.is_empty() && Path::new(out).is_dir() {
            app.output_dir = Some(PathBuf::from(out));
            app.load_artifacts();
        }
        app
    }
    fn log(&mut self, text: impl Into<String>, stderr: bool, error: bool) {
        self.logs.push_back(LogEntry {
            text: text.into(),
            stderr,
            error,
        });
        while self.logs.len() > 300 {
            self.logs.pop_front();
        }
    }
    fn valid(&self) -> bool {
        !self.settings.pdf.trim().is_empty()
            && !self.settings.bundle.trim().is_empty()
            && !self.settings.output.trim().is_empty()
            && Path::new(&self.settings.pdf).is_file()
            && Path::new(&self.settings.bundle).is_dir()
    }
    fn start(&mut self) {
        if !self.valid() {
            self.error = Some("请选择存在的 PDF 文件、OCR bundle 目录和输出目录。".into());
            return;
        }
        self.error = None;
        self.stages.clear();
        self.total_ms = None;
        self.gallery.clear();
        self.output_dir = Some(PathBuf::from(&self.settings.output));
        self.settings.remember();
        let _ = self.settings.save();
        match Runner::start(&self.settings) {
            Ok(r) => {
                self.runner = Some(r);
                self.status = RunStatus::Running;
                self.log("正在启动翻译引擎…", false, false);
            }
            Err(e) => {
                self.status = RunStatus::Failed;
                self.error = Some(format!("无法启动 Python 引擎：{e}"));
                self.log(self.error.clone().unwrap_or_default(), true, true);
            }
        }
    }
    fn poll(&mut self) {
        let mut finished = false;
        let Some(runner) = self.runner.take() else {
            return;
        };
        loop {
            match runner.events.try_recv() {
                Ok(UiEvent::Log(entry)) => self.log(entry.text, entry.stderr, entry.error),
                Ok(UiEvent::Progress(value)) => {
                    let event = value
                        .get("event")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_owned();
                    self.last_event = event.clone();
                    if let Some(stage) = event_stage(&event) {
                        let metric = StageMetric::from_event(stage, &value);
                        self.stages.retain(|m| m.stage != metric.stage);
                        self.stages.push(metric);
                    }
                    if event == "artifacts_written" {
                        if let Some(dir) = value.get("output_dir").and_then(|v| v.as_str()) {
                            self.output_dir = Some(PathBuf::from(dir));
                        }
                        if let Some(perf) = value.get("performance") {
                            let (total, stages) = StageMetric::from_performance(perf);
                            self.total_ms = total;
                            self.stages = stages;
                        }
                    }
                    self.log(value.to_string(), false, false);
                }
                Ok(UiEvent::Exited(code)) => {
                    self.status = if code == 0 {
                        RunStatus::Succeeded
                    } else {
                        RunStatus::Failed
                    };
                    if code != 0 {
                        self.error = Some(format!("翻译失败（退出码 {code}），请查看运行日志。"));
                    }
                    finished = true;
                }
                Ok(UiEvent::Cancelled) => {
                    self.status = RunStatus::Cancelled;
                    self.log("任务已取消。", false, false);
                    finished = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if self.status == RunStatus::Running {
                        self.status = RunStatus::Failed;
                        self.error = Some("引擎连接意外中断。".into());
                    }
                    finished = true;
                    break;
                }
            }
        }
        if finished {
            self.load_artifacts();
        } else {
            self.runner = Some(runner);
        }
    }
    fn load_artifacts(&mut self) {
        let Some(dir) = self.output_dir.clone() else {
            return;
        };
        let mapping = dir.join("translation.json");
        if let Ok(bytes) = std::fs::read(mapping) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(perf) = value.get("performance") {
                    let (total, stages) = StageMetric::from_performance(perf);
                    self.total_ms = total;
                    self.stages = stages;
                }
            }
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
        self.gallery.set_paths(paths);
    }
    fn path_field(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(label);
            changed = ui
                .add(
                    egui::TextEdit::singleline(value)
                        .desired_width(f32::INFINITY)
                        .hint_text(hint),
                )
                .changed();
        });
        changed
    }
    fn set_drop_paths(&mut self, ctx: &egui::Context) {
        let files = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect::<Vec<_>>()
        });
        for path in files {
            if path.is_file()
                && path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("pdf"))
            {
                self.settings.pdf = path.to_string_lossy().into_owned();
            } else if path.is_dir() {
                self.settings.bundle = path.to_string_lossy().into_owned();
            }
        }
    }
    fn open_path(path: &Path) {
        #[cfg(target_os = "windows")]
        let (program, arg) = ("explorer", path.as_os_str());
        #[cfg(target_os = "macos")]
        let (program, arg) = ("open", path.as_os_str());
        #[cfg(all(unix, not(target_os = "macos")))]
        let (program, arg) = ("xdg-open", path.as_os_str());
        let _ = Command::new(program).arg(arg).spawn();
    }
    fn status_text(&self) -> &'static str {
        match self.status {
            RunStatus::Idle => "待命",
            RunStatus::Running => "正在运行",
            RunStatus::Succeeded => "已完成",
            RunStatus::Failed => "失败",
            RunStatus::Cancelled => "已取消",
        }
    }
    fn persist_if(changed: bool, s: &AppSettings) {
        if changed {
            let _ = s.save();
        }
    }
}
impl eframe::App for TransApp {
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        self.poll();
        self.set_drop_paths(&ctx);
        theme::apply(&ctx, self.settings.theme_dark);
        let colors = theme::palette(self.settings.theme_dark);
        if self.status == RunStatus::Running {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        egui::Panel::top("brand")
            .frame(
                egui::Frame::default()
                    .fill(colors.panel)
                    .inner_margin(egui::Margin::symmetric(18, 12)),
            )
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(
                        egui::RichText::new("PaperForge-trans")
                            .color(colors.text)
                            .strong(),
                    );
                    ui.label(egui::RichText::new("学术 PDF 版式保持翻译").color(colors.muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button(if self.settings.theme_dark {
                                "浅色主题"
                            } else {
                                "深色主题"
                            })
                            .clicked()
                        {
                            self.settings.theme_dark = !self.settings.theme_dark;
                            let _ = self.settings.save();
                        }
                        ui.label(
                            egui::RichText::new(format!("● {}", self.status_text())).color(
                                if self.status == RunStatus::Failed {
                                    colors.danger
                                } else if self.status == RunStatus::Succeeded {
                                    colors.success
                                } else {
                                    colors.accent
                                },
                            ),
                        );
                    });
                });
            });
        egui::Panel::left("setup")
            .resizable(true)
            .default_size(320.0)
            .min_size(270.0)
            .max_size(420.0)
            .show(root, |ui| {
                ui.heading("任务设置");
                ui.add_space(8.0);
                let mut changed = Self::path_field(ui, "PDF", &mut self.settings.pdf, "paper.pdf");
                changed |= Self::path_field(
                    ui,
                    "OCR bundle",
                    &mut self.settings.bundle,
                    "DocumentBundle 目录",
                );
                changed |= Self::path_field(ui, "输出目录", &mut self.settings.output, "输出路径");
                ui.horizontal(|ui| {
                    ui.label("源语言");
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.settings.source_lang)
                                .desired_width(55.),
                        )
                        .changed();
                    ui.label("目标");
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.settings.target_lang)
                                .desired_width(55.),
                        )
                        .changed();
                });
                ui.horizontal(|ui| {
                    ui.label("翻译服务");
                    egui::ComboBox::from_id_salt("provider")
                        .selected_text(provider_label(self.settings.provider))
                        .show_ui(ui, |ui| {
                            for p in [Provider::Openai, Provider::Ollama, Provider::Mock] {
                                if ui
                                    .selectable_value(
                                        &mut self.settings.provider,
                                        p,
                                        provider_label(p),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                            }
                        });
                });
                match self.settings.provider {
                    Provider::Openai => {
                        changed |=
                            Self::path_field(ui, "模型", &mut self.settings.model, "gpt-4o-mini");
                        changed |= Self::path_field(
                            ui,
                            "服务地址",
                            &mut self.settings.base_url,
                            "https://api.openai.com/v1",
                        );
                        ui.horizontal(|ui| {
                            ui.label("API Key");
                            changed |= ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.settings.api_key)
                                        .password(true)
                                        .desired_width(f32::INFINITY)
                                        .hint_text("仅本次运行使用，不保存"),
                                )
                                .changed();
                        });
                    }
                    Provider::Ollama => {
                        changed |= Self::path_field(
                            ui,
                            "服务地址",
                            &mut self.settings.ollama_url,
                            "http://127.0.0.1:11434",
                        );
                        changed |= Self::path_field(
                            ui,
                            "模型",
                            &mut self.settings.ollama_model,
                            "hy-mt2-translate:latest",
                        );
                    }
                    Provider::Mock => {}
                }
                ui.collapsing("高级选项", |ui| {
                    changed |= Self::path_field(
                        ui,
                        "字体文件",
                        &mut self.settings.font,
                        "自动检测 CJK 字体",
                    );
                    changed |= Self::path_field(
                        ui,
                        "术语表",
                        &mut self.settings.glossary,
                        "glossary.json",
                    );
                    changed |= Self::path_field(
                        ui,
                        "预览页",
                        &mut self.settings.preview_pages,
                        "例如 1,2",
                    );
                    ui.horizontal(|ui| {
                        ui.label("并发数");
                        changed |= ui
                            .add(egui::DragValue::new(&mut self.settings.workers).range(1..=64))
                            .changed();
                    });
                    changed |= ui
                        .checkbox(&mut self.settings.layout_only, "仅分析版式，不合成 PDF")
                        .changed();
                    changed |= ui
                        .checkbox(&mut self.settings.no_preview, "不生成页面预览")
                        .changed();
                });
                Self::persist_if(changed, &self.settings);
                ui.add_space(8.);
                if self.status == RunStatus::Running {
                    if ui
                        .add_sized(
                            [ui.available_width(), 38.],
                            egui::Button::new("取消翻译").fill(colors.danger),
                        )
                        .clicked()
                    {
                        if let Some(r) = &self.runner {
                            r.cancel();
                        }
                    }
                } else if ui
                    .add_enabled(
                        self.valid(),
                        egui::Button::new("开始翻译")
                            .fill(colors.accent)
                            .min_size(egui::vec2(ui.available_width(), 38.)),
                    )
                    .clicked()
                {
                    self.start();
                }
                if !self.valid() && self.status != RunStatus::Running {
                    ui.label(
                        egui::RichText::new(
                            "请提供有效的 PDF 与 OCR bundle 路径。可拖放文件/目录。 ",
                        )
                        .color(colors.warning),
                    );
                }
                if let Some(e) = &self.error {
                    ui.label(egui::RichText::new(e).color(colors.danger));
                }
                ui.separator();
                ui.collapsing("最近运行", |ui| {
                    for p in self.settings.recent.clone() {
                        if ui.small_button(p.pdf.display().to_string()).clicked() {
                            self.settings.pdf = p.pdf.to_string_lossy().into();
                            self.settings.bundle = p.bundle.to_string_lossy().into();
                            self.settings.output = p.output.to_string_lossy().into();
                            let _ = self.settings.save();
                        }
                    }
                });
            });
        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(330.)
            .min_size(270.)
            .max_size(450.)
            .show(root, |ui| {
                ui.heading("运行状态");
                ui.label(self.status_text());
                if self.status == RunStatus::Running {
                    ui.add(
                        egui::ProgressBar::new(if self.last_event == "layout_done" {
                            0.18
                        } else if self.last_event.starts_with("translat") {
                            0.48
                        } else if self.last_event.starts_with("typeset") {
                            0.72
                        } else if self.last_event == "composed" {
                            0.88
                        } else {
                            0.08
                        })
                        .animate(true)
                        .text(self.last_event.clone()),
                    );
                }
                ui.separator();
                metrics::show_metrics(ui, self.total_ms, &self.stages, self.settings.theme_dark);
                ui.separator();
                ui.heading("事件与日志");
                egui::ScrollArea::vertical()
                    .max_height(350.)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for l in &self.logs {
                            let color = if l.error {
                                colors.danger
                            } else if l.stderr {
                                colors.warning
                            } else {
                                colors.muted
                            };
                            ui.label(
                                egui::RichText::new(&l.text)
                                    .color(color)
                                    .monospace()
                                    .size(11.),
                            );
                        }
                    });
            });
        egui::Frame::central_panel(&egui::Style::default()).fill(colors.bg).inner_margin(egui::Margin::same(16)).show(root,|ui|{ui.horizontal(|ui|{ui.heading("页面预览");ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui|{if ui.button("打开输出目录").clicked(){if let Some(p)=&self.output_dir{Self::open_path(p);}}if ui.button("打开译文 PDF").clicked(){if let Some(p)=&self.output_dir{Self::open_path(&p.join("translated.pdf"));}}});});ui.add_space(8.);if self.gallery.paths.is_empty(){let rect=ui.available_rect_before_wrap();let response=ui.allocate_rect(rect,egui::Sense::hover());ui.painter().rect_filled(response.rect,12.,colors.surface);ui.painter().rect_stroke(response.rect,12.,egui::Stroke::new(1.,colors.border),egui::StrokeKind::Inside);ui.scope_builder(egui::UiBuilder::new().max_rect(response.rect.shrink(24.)),|ui|{ui.vertical_centered(|ui|{ui.add_space((ui.available_height()*0.30).max(20.));ui.heading(egui::RichText::new("等待页面预览").color(colors.text));ui.label(egui::RichText::new("选择 PDF 与 OCR bundle，然后开始翻译；也可将 PDF 和 bundle 拖到此处。").color(colors.muted));});});}else{self.gallery.ui(ui);}});
    }
}
fn provider_label(provider: Provider) -> &'static str {
    match provider {
        Provider::Openai => "OpenAI 兼容",
        Provider::Ollama => "Ollama 本地",
        Provider::Mock => "Mock 测试",
    }
}
fn event_stage(event: &str) -> Option<&str> {
    match event {
        "layout_done" => Some("layout"),
        "translate_start" => Some("translate"),
        "translated" => Some("translate"),
        "typeset_done" => Some("typeset"),
        "composed" => Some("compose"),
        "previews_done" => Some("preview"),
        _ => None,
    }
}
