use egui::{Color32, TextureHandle, TextureOptions};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

pub struct PreviewGallery {
    pub paths: Vec<PathBuf>,
    pub selected: usize,
    pub zoom: f32,
    textures: HashMap<PathBuf, TextureHandle>,
    errors: HashMap<PathBuf, String>,
    pending: HashSet<PathBuf>,
    decoded: Receiver<(PathBuf, Result<(usize, usize, Vec<u8>), String>)>,
    decode_tx: std::sync::mpsc::Sender<(PathBuf, Result<(usize, usize, Vec<u8>), String>)>,
}

impl PreviewGallery {
    pub fn new() -> Self {
        let (decode_tx, decoded) = mpsc::channel();
        Self {
            paths: Vec::new(),
            selected: 0,
            zoom: 1.0,
            textures: HashMap::new(),
            errors: HashMap::new(),
            pending: HashSet::new(),
            decoded,
            decode_tx,
        }
    }

    pub fn set_paths(&mut self, paths: Vec<PathBuf>) {
        self.paths = paths;
        self.selected = self.selected.min(self.paths.len().saturating_sub(1));
        self.zoom = 1.0;
        self.textures.retain(|path, _| self.paths.contains(path));
        self.errors.retain(|path, _| self.paths.contains(path));
        self.pending.retain(|path| self.paths.contains(path));
    }

    pub fn clear(&mut self) {
        self.paths.clear();
        self.selected = 0;
        self.zoom = 1.0;
        self.textures.clear();
        self.errors.clear();
        self.pending.clear();
    }

    fn texture(&mut self, ctx: &egui::Context, path: &PathBuf) -> Option<TextureHandle> {
        while let Ok((path, result)) = self.decoded.try_recv() {
            self.pending.remove(&path);
            match result {
                Ok((width, height, pixels)) => {
                    let color = egui::ColorImage::from_rgba_unmultiplied([width, height], &pixels);
                    let texture =
                        ctx.load_texture(path.to_string_lossy(), color, TextureOptions::LINEAR);
                    self.textures.insert(path, texture);
                }
                Err(error) => {
                    self.errors.insert(path, error);
                }
            }
        }
        if let Some(texture) = self.textures.get(path) {
            return Some(texture.clone());
        }
        if !self.errors.contains_key(path) && self.pending.insert(path.clone()) {
            let path = path.clone();
            let sender = self.decode_tx.clone();
            let repaint = ctx.clone();
            std::thread::spawn(move || {
                let decoded = image::open(&path)
                    .map(|image| {
                        let width = image.width() as usize;
                        let height = image.height() as usize;
                        (width, height, image.to_rgba8().into_raw())
                    })
                    .map_err(|error| error.to_string());
                let _ = sender.send((path, decoded));
                repaint.request_repaint();
            });
        }
        None
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        if self.paths.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(54.0);
                ui.label(
                    egui::RichText::new("▧")
                        .size(42.0)
                        .color(crate::ui::theme::palette(ui.visuals().dark_mode).muted),
                );
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("译文预览将在翻译完成后显示")
                        .size(17.0)
                        .strong(),
                );
                ui.label(
                    egui::RichText::new("选择 PDF 与 OCR 版面包，然后点击“开始翻译”。")
                        .color(crate::ui::theme::palette(ui.visuals().dark_mode).muted),
                );
            });
            return;
        }
        ui.horizontal(|ui| {
            if ui.button("‹ 上一页").clicked() {
                self.selected = self.selected.saturating_sub(1);
            }
            ui.label(format!(
                "第 {} / {} 页",
                self.selected + 1,
                self.paths.len()
            ));
            if ui.button("下一页 ›").clicked() {
                self.selected = (self.selected + 1).min(self.paths.len() - 1);
            }
            ui.separator();
            if ui.button("−").clicked() {
                self.zoom = (self.zoom * 0.85).clamp(0.25, 4.0);
            }
            ui.label(format!("{:.0}%", self.zoom * 100.0));
            if ui.button("+").clicked() {
                self.zoom = (self.zoom * 1.18).clamp(0.25, 4.0);
            }
            if ui.button("适合窗口").clicked() {
                self.zoom = 1.0;
            }
        });
        let path = self.paths[self.selected].clone();
        let available = ui.available_size();
        let view_height = (available.y - 86.0).max(160.0);
        egui::ScrollArea::both()
            .id_salt("preview_page")
            .max_height(view_height)
            .show(ui, |ui| {
                if let Some(texture) = self.texture(ui.ctx(), &path) {
                    let natural = texture.resolution_vec2();
                    let scale = self
                        .zoom
                        .min(
                            (available.x / natural.x)
                                .min(view_height / natural.y)
                                .max(0.05),
                        )
                        .max(0.05);
                    let size = if self.zoom > 1.0 {
                        natural * self.zoom
                    } else {
                        natural * scale
                    };
                    ui.centered_and_justified(|ui| {
                        ui.add(egui::Image::new((texture.id(), size)).maintain_aspect_ratio(true));
                    });
                } else {
                    ui.vertical_centered(|ui| {
                        ui.add_space(30.0);
                        ui.label(
                            egui::RichText::new("无法读取预览图")
                                .color(crate::ui::theme::palette(ui.visuals().dark_mode).danger)
                                .strong(),
                        );
                        ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                        if let Some(error) = self.errors.get(&path) {
                            ui.label(error);
                        }
                    });
                }
            });
        ui.horizontal(|ui| {
            egui::ScrollArea::horizontal()
                .id_salt("preview_thumbnails")
                .max_height(76.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (index, path) in self.paths.clone().into_iter().enumerate() {
                            let thumbnail = self.texture(ui.ctx(), &path);
                            let label = format!("{}", index + 1);
                            let selected = index == self.selected;
                            let fill = if selected {
                                crate::ui::theme::palette(ui.visuals().dark_mode).accent_soft
                            } else {
                                Color32::TRANSPARENT
                            };
                            let response = egui::Frame::new()
                                .fill(fill)
                                .stroke(if selected {
                                    egui::Stroke::new(
                                        1.5,
                                        crate::ui::theme::palette(ui.visuals().dark_mode).accent,
                                    )
                                } else {
                                    egui::Stroke::NONE
                                })
                                .corner_radius(egui::CornerRadius::same(6))
                                .inner_margin(egui::Margin::same(4))
                                .show(ui, |ui| {
                                    if let Some(texture) = thumbnail {
                                        ui.add(
                                            egui::Image::new((
                                                texture.id(),
                                                egui::vec2(42.0, 52.0),
                                            ))
                                            .maintain_aspect_ratio(true),
                                        );
                                    } else {
                                        ui.allocate_ui(egui::vec2(42.0, 52.0), |ui| {
                                            ui.centered_and_justified(|ui| {
                                                ui.label(&label);
                                            });
                                        });
                                    }
                                })
                                .response;
                            if response.interact(egui::Sense::click()).clicked() {
                                self.selected = index;
                            }
                        }
                    });
                });
        });
    }
}

impl Default for PreviewGallery {
    fn default() -> Self {
        Self::new()
    }
}
