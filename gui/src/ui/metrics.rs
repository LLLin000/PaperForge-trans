use crate::model::StageMetric;
use egui::RichText;

fn stage_label(stage: &str) -> &str {
    match stage {
        "load_bundle" | "load_document" => "加载文档",
        "layout" => "版面骨架",
        "build_units" => "构建翻译单元",
        "translate" => "翻译",
        "typography" => "字体排版",
        "typeset" => "重排",
        "compose" => "合成 PDF",
        "preview" => "预览",
        other => other,
    }
}

fn format_duration(ms: u64) -> String {
    if ms >= 10_000 {
        format!("{:.1} 秒", ms as f64 / 1000.0)
    } else if ms >= 1_000 {
        format!("{:.2} 秒", ms as f64 / 1000.0)
    } else {
        format!("{ms} 毫秒")
    }
}

fn format_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Bool(b) => if *b { "是" } else { "否" }.into(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n
            .as_f64()
            .filter(|v| (*v - v.round()).abs() > 0.0001)
            .map(|v| format!("{v:.2}"))
            .unwrap_or_else(|| n.to_string()),
        other => other.to_string(),
    }
}

fn effect_summary(stage: &StageMetric) -> String {
    let effect = &stage.effect;
    let fields: &[(&str, &str)] = match stage.stage.as_str() {
        "load_bundle" => &[("pages", "页"), ("blocks", "区块"), ("floats", "固定对象")],
        "layout" => &[("pages", "页"), ("frames", "版面区域"), ("floats", "图表")],
        "build_units" => &[("units", "翻译单元")],
        "translate" => &[
            ("units", "单元"),
            ("tasks", "任务"),
            ("provider_calls", "调用"),
            ("cache_hits", "缓存命中"),
            ("retranslated", "重译"),
            ("missing_math", "缺失公式"),
        ],
        "typography" => &[("body_cjk", "正文字体"), ("heading_cjk", "标题字体")],
        "typeset" => &[
            ("scale", "缩放"),
            ("lines", "行"),
            ("extension_pages", "续页"),
            ("overflow", "溢出"),
        ],
        "compose" => &[("pages", "页"), ("lines_drawn", "绘制行")],
        "preview" => &[("previews", "页预览")],
        _ => &[],
    };
    let result = fields
        .iter()
        .filter_map(|(key, label)| {
            effect
                .get(*key)
                .filter(|v| !v.is_null())
                .map(|v| format!("{label} {}", format_value(v)))
        })
        .collect::<Vec<_>>()
        .join(" · ");
    if result.is_empty() {
        stage.summary.clone()
    } else {
        result
    }
}

fn stage_warning(stage: &StageMetric) -> bool {
    let summary = stage.summary.to_lowercase();
    summary.contains("warning")
        || summary.contains("警告")
        || summary.contains("overflow")
        || summary.contains("溢出")
        || stage.effect.get("overflow").and_then(|v| v.as_bool()) == Some(true)
        || stage
            .effect
            .get("missing_math")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            > 0
}

pub fn show_metrics(ui: &mut egui::Ui, total_ms: Option<u64>, stages: &[StageMetric], dark: bool) {
    let p = crate::ui::theme::palette(dark);
    if total_ms.is_none() && stages.is_empty() {
        crate::ui::theme::card_frame(dark).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("运行指标将在翻译后显示")
                        .strong()
                        .color(p.text),
                );
                ui.label(RichText::new("点击“开始翻译”查看各阶段耗时与版面效果。").color(p.muted));
            });
        });
        return;
    }
    crate::ui::theme::card_frame(dark).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("总耗时").small().color(p.muted));
                ui.label(
                    RichText::new(total_ms.map(format_duration).unwrap_or_else(|| "—".into()))
                        .size(25.0)
                        .strong()
                        .color(p.accent),
                );
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.label(RichText::new("处理阶段").small().color(p.muted));
                ui.label(
                    RichText::new(format!("{} 个", stages.len()))
                        .size(18.0)
                        .strong()
                        .color(p.text),
                );
            });
        });
    });
    let max_ms = stages
        .iter()
        .map(|stage| stage.duration_ms)
        .max()
        .unwrap_or(1)
        .max(1) as f32;
    for (index, stage) in stages.iter().enumerate() {
        let warning = stage_warning(stage);
        let color = if warning { p.warning } else { p.accent };
        crate::ui::theme::card_frame(dark).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{:02}", index + 1))
                        .small()
                        .color(p.muted),
                );
                ui.label(
                    RichText::new(stage_label(&stage.stage))
                        .strong()
                        .color(p.text),
                );
                if warning {
                    ui.label(RichText::new("注意").small().color(p.warning));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format_duration(stage.duration_ms))
                            .monospace()
                            .color(color),
                    );
                });
            });
            let mut bar = egui::ProgressBar::new(stage.duration_ms as f32 / max_ms)
                .fill(color)
                .desired_height(4.0);
            bar = bar.text("");
            ui.add(bar);
            let summary = effect_summary(stage);
            if !summary.is_empty() {
                ui.label(RichText::new(summary).small().color(if warning {
                    p.warning
                } else {
                    p.muted
                }));
            }
            egui::CollapsingHeader::new("查看原始指标")
                .id_salt(("metric_effect", index))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(stage.effect.to_string())
                            .monospace()
                            .small()
                            .color(p.muted),
                    );
                });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duration_formats_ms_and_seconds() {
        assert_eq!(format_duration(850), "850 毫秒");
        assert_eq!(format_duration(1_250), "1.25 秒");
    }
    #[test]
    fn stage_names_are_localized() {
        assert_eq!(stage_label("compose"), "合成 PDF");
    }
}
