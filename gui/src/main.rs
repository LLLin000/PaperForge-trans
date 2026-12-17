use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::Duration;

use eframe::egui;

struct TransApp {
    pdf: String,
    bundle: String,
    output: String,
    source_lang: String,
    target_lang: String,
    provider: String,
    font: String,
    glossary: String,
    log: VecDeque<String>,
    running: bool,
    rx: Option<Receiver<String>>,
    out_dir: Option<String>,
}

impl Default for TransApp {
    fn default() -> Self {
        let mut app = Self {
            pdf: String::new(),
            bundle: String::new(),
            output: String::new(),
            source_lang: "en".into(),
            target_lang: "zh".into(),
            provider: "openai".into(),
            font: String::new(),
            glossary: String::new(),
            log: VecDeque::new(),
            running: false,
            rx: None,
            out_dir: None,
        };
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut i = 0;
        while i + 1 < args.len() {
            match args[i].as_str() {
                "--pdf" => app.pdf = args[i + 1].clone(),
                "--bundle" => app.bundle = args[i + 1].clone(),
                "--out" | "--output" => app.output = args[i + 1].clone(),
                "--to" => app.target_lang = args[i + 1].clone(),
                "--from" => app.source_lang = args[i + 1].clone(),
                "--provider" => app.provider = args[i + 1].clone(),
                _ => {}
            }
            i += 2;
        }
        app
    }
}

impl TransApp {
    fn push_log(&mut self, line: String) {
        self.log.push_back(line);
        while self.log.len() > 2000 {
            self.log.pop_front();
        }
    }

    fn start(&mut self) {
        if self.running {
            return;
        }
        let pdf = self.pdf.trim().to_string();
        let bundle = self.bundle.trim().to_string();
        let output = self.output.trim().to_string();
        if pdf.is_empty() || bundle.is_empty() || output.is_empty() {
            self.push_log("error: PDF, bundle directory and output directory are required".into());
            return;
        }

        let python = std::env::var("PAPERFORGE_TRANS_PYTHON").unwrap_or_else(|_| "python".into());
        let mut cmd = Command::new(python);
        cmd.arg("-m")
            .arg("paperforge_trans.cli")
            .arg("translate")
            .arg(&pdf)
            .arg("--bundle")
            .arg(&bundle)
            .arg("--output")
            .arg(&output)
            .arg("--from")
            .arg(self.source_lang.trim())
            .arg("--to")
            .arg(self.target_lang.trim())
            .arg("--provider")
            .arg(self.provider.trim())
            .arg("--events");
        if !self.font.trim().is_empty() {
            cmd.arg("--font").arg(self.font.trim());
        }
        if !self.glossary.trim().is_empty() {
            cmd.arg("--glossary").arg(self.glossary.trim());
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

        match cmd.spawn() {
            Ok(mut child) => {
                let stdout = child.stdout.take();
                let stderr = child.stderr.take();
                let (tx, rx) = channel();
                let tx_out = tx.clone();
                let tx_err = tx.clone();
                std::thread::spawn(move || {
                    if let Some(out) = stdout {
                        for line in BufReader::new(out).lines().map_while(Result::ok) {
                            let _ = tx_out.send(line);
                        }
                    }
                });
                std::thread::spawn(move || {
                    if let Some(err) = stderr {
                        for line in BufReader::new(err).lines().map_while(Result::ok) {
                            let _ = tx_err.send(format!("[stderr] {line}"));
                        }
                    }
                });
                std::thread::spawn(move || {
                    let status = child.wait();
                    let _ = match status {
                        Ok(s) => tx.send(format!("[exit] {s}")),
                        Err(e) => tx.send(format!("[exit-error] {e}")),
                    };
                });
                self.rx = Some(rx);
                self.running = true;
                self.out_dir = Some(output);
                self.push_log(format!("running: {} -> {}", pdf, self.output.trim()));
            }
            Err(err) => {
                self.push_log(format!("error: failed to start python engine: {err}"));
            }
        }
    }
}

impl eframe::App for TransApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if let Some(rx) = self.rx.take() {
            let mut keep = Some(rx);
            if let Some(receiver) = keep.as_ref() {
                loop {
                    match receiver.try_recv() {
                        Ok(line) => self.log.push_back(line),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            self.running = false;
                            keep = None;
                            break;
                        }
                    }
                }
            }
            while self.log.len() > 2000 {
                self.log.pop_front();
            }
            self.rx = keep;
            if self.running {
                ui.ctx().request_repaint_after(Duration::from_millis(80));
            }
        }

        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("PaperForge-trans");
            ui.label("Layout-preserving academic PDF translation on PaperForge-ocr");
            ui.add_space(6.0);

            egui::Grid::new("form")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label("PDF");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.pdf)
                            .desired_width(560.0)
                            .hint_text("path/to/paper.pdf"),
                    );
                    ui.end_row();

                    ui.label("OCR bundle");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.bundle)
                            .desired_width(560.0)
                            .hint_text("path/to/DocumentBundle"),
                    );
                    ui.end_row();

                    ui.label("Output dir");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.output)
                            .desired_width(560.0)
                            .hint_text("path/to/out"),
                    );
                    ui.end_row();

                    ui.label("Language");
                    ui.horizontal(|ui| {
                        ui.label("from");
                        ui.add(egui::TextEdit::singleline(&mut self.source_lang).desired_width(50.0));
                        ui.label("to");
                        ui.add(egui::TextEdit::singleline(&mut self.target_lang).desired_width(50.0));
                    });
                    ui.end_row();

                    ui.label("Provider");
                    egui::ComboBox::from_id_salt("provider")
                        .selected_text(self.provider.clone())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.provider, "openai".into(), "openai");
                            ui.selectable_value(&mut self.provider, "ollama".into(), "ollama");
                            ui.selectable_value(&mut self.provider, "mock".into(), "mock");
                        });
                    ui.end_row();

                    ui.label("Font (optional)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.font)
                            .desired_width(560.0)
                            .hint_text("auto-detect system CJK font"),
                    );
                    ui.end_row();

                    ui.label("Glossary JSON (optional)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.glossary)
                            .desired_width(560.0)
                            .hint_text("terms.json"),
                    );
                    ui.end_row();
                });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!self.running, egui::Button::new("Translate"))
                    .clicked()
                {
                    self.start();
                }
                if let Some(dir) = self.out_dir.clone() {
                    if ui.button("Open output folder").clicked() {
                        open_folder(&dir);
                    }
                }
                if self.running {
                    ui.spinner();
                    ui.label("running...");
                }
            });

            ui.separator();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &self.log {
                        ui.monospace(line);
                    }
                });
        });
    }
}

fn open_folder(dir: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("explorer").arg(dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(dir).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(dir).spawn();
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 720.0])
            .with_title("PaperForge-trans"),
        ..Default::default()
    };
    eframe::run_native(
        "PaperForge-trans",
        options,
        Box::new(|_cc| Ok(Box::new(TransApp::default()))),
    )
}
