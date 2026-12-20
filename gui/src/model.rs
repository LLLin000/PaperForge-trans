use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageMetric {
    pub stage: String,
    pub duration_ms: u64,
    pub summary: String,
    pub effect: Value,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunStatus {
    #[default]
    Idle,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Layout,
    Translate,
    Typeset,
    Compose,
    Preview,
    Done,
}

impl Phase {
    pub fn step(self) -> usize {
        match self {
            Phase::Layout => 0,
            Phase::Translate => 1,
            Phase::Typeset => 2,
            Phase::Compose => 3,
            Phase::Preview => 4,
            Phase::Done => 5,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Phase::Layout => "解析论文版式",
            Phase::Translate => "翻译正文与图注",
            Phase::Typeset => "重排版面",
            Phase::Compose => "生成译文 PDF",
            Phase::Preview => "渲染页面预览",
            Phase::Done => "完成",
        }
    }
    pub fn detail(self) -> &'static str {
        match self {
            Phase::Layout => "调用 PaperForge-ocr 识别区块、图表和公式",
            Phase::Translate => "按标题、正文、图注和脚注分别翻译",
            Phase::Typeset => "把译文放回原有栏宽和图文空隙",
            Phase::Compose => "保留原图表与公式，只替换文字层",
            Phase::Preview => "生成页面缩略图以便检查",
            Phase::Done => "译文 PDF 已生成",
        }
    }
}

#[derive(Clone, Debug)]
pub enum UiEvent {
    Log(LogEntry),
    Progress(Value),
    Exited(i32),
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub text: String,
    pub stderr: bool,
    pub error: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RecentProject {
    pub pdf: PathBuf,
    pub output: PathBuf,
}

impl StageMetric {
    pub fn from_event(stage: impl Into<String>, payload: &Value) -> Self {
        let stage = stage.into();
        let effect = payload
            .get("effect")
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default()));
        let duration_ms = payload
            .get("duration_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let summary = effect_summary(&stage, &effect);
        Self {
            stage,
            duration_ms,
            summary,
            effect,
        }
    }

    pub fn from_performance(value: &Value) -> (Option<u64>, Vec<Self>) {
        let total = value.get("total_ms").and_then(Value::as_u64);
        let stages = value
            .get("stages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|s| {
                Some(Self {
                    stage: s.get("stage")?.as_str()?.to_owned(),
                    duration_ms: s.get("duration_ms")?.as_u64()?,
                    effect: s.get("effect").cloned().unwrap_or(Value::Null),
                    summary: effect_summary(
                        s.get("stage")?.as_str()?,
                        s.get("effect").unwrap_or(&Value::Null),
                    ),
                })
            })
            .collect();
        (total, stages)
    }
}

pub fn effect_summary(stage: &str, effect: &Value) -> String {
    let keys: &[&str] = match stage {
        "ocr" | "ocr_done" => &["provider", "pages", "blocks", "figures", "tables", "cached"],
        "translate" | "translated" => &[
            "tasks",
            "provider_calls",
            "retranslated",
            "math_tokens",
            "missing_math",
        ],
        "typeset" | "typeset_done" => &["scale", "lines", "overflow", "extension_pages"],
        "compose" | "composed" => &["pages", "bytes"],
        "preview" | "previews_done" => &["previews", "bytes"],
        "layout" | "layout_done" => &["frames", "floats"],
        "build_units" => &["units", "by_role"],
        _ => &["units", "pages", "frames", "floats"],
    };
    keys.iter()
        .filter_map(|key| {
            effect
                .get(*key)
                .filter(|v| !v.is_null())
                .map(|v| format!("{key}: {}", v))
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

pub fn format_duration(ms: u64) -> String {
    if ms == 0 {
        "不到 1 毫秒".into()
    } else if ms >= 60_000 {
        let total = ms as f64 / 1000.0;
        format!(
            "{} 分 {:.0} 秒",
            (total / 60.0).floor() as u64,
            total % 60.0
        )
    } else if ms >= 10_000 {
        format!("{:.1} 秒", ms as f64 / 1000.0)
    } else if ms >= 1_000 {
        format!("{:.2} 秒", ms as f64 / 1000.0)
    } else {
        format!("{ms} 毫秒")
    }
}

pub fn stage_label(stage: &str) -> &str {
    match stage {
        "load_bundle" | "load_document" => "读取文档",
        "ocr" => "解析论文版式 / OCR 解析",
        "layout" => "分析版式",
        "build_units" => "划分翻译单元",
        "translate" => "翻译内容",
        "typography" => "准备字体",
        "typeset" => "重排版面",
        "compose" => "合成 PDF",
        "preview" => "生成预览",
        other => other,
    }
}

fn number(effect: &Value, key: &str) -> Option<u64> {
    effect.get(key).and_then(Value::as_u64)
}

pub fn metric_detail(stage: &StageMetric) -> String {
    let e = &stage.effect;
    let parts: Vec<Option<String>> = match stage.stage.as_str() {
        "ocr" => vec![
            e.get("provider")
                .and_then(Value::as_str)
                .map(|v| v.to_owned()),
            number(e, "pages").map(|v| format!("{v} 页")),
            number(e, "blocks").map(|v| format!("{v} 个区块")),
            number(e, "figures").map(|v| format!("{v} 个图")),
            number(e, "tables").map(|v| format!("{v} 个表")),
            e.get("cached").and_then(Value::as_bool).map(|v| {
                if v {
                    "复用缓存".into()
                } else {
                    "新解析".into()
                }
            }),
        ],
        "load_bundle" => vec![
            number(e, "pages").map(|v| format!("{v} 页")),
            number(e, "blocks").map(|v| format!("{v} 个区块")),
            number(e, "floats").map(|v| format!("{v} 个图表/公式")),
        ],
        "layout" => vec![
            number(e, "frames").map(|v| format!("{v} 个版面区域")),
            number(e, "floats").map(|v| format!("{v} 个固定对象")),
        ],
        "build_units" => vec![number(e, "units").map(|v| format!("{v} 个翻译单元"))],
        "translate" => vec![
            number(e, "units").map(|v| format!("{v} 个单元")),
            number(e, "tasks").map(|v| format!("{v} 批任务")),
            number(e, "provider_calls").map(|v| format!("{v} 次模型调用")),
            number(e, "retranslated")
                .filter(|v| *v > 0)
                .map(|v| format!("{v} 次补译")),
            number(e, "missing_math")
                .filter(|v| *v > 0)
                .map(|v| format!("{v} 处公式缺失")),
        ],
        "typography" => vec![
            e.get("body_cjk")
                .and_then(Value::as_str)
                .map(|v| format!("正文 {v}")),
            e.get("heading_cjk")
                .and_then(Value::as_str)
                .map(|v| format!("标题 {v}")),
        ],
        "typeset" => vec![
            number(e, "lines").map(|v| format!("{v} 行")),
            e.get("scale")
                .and_then(Value::as_f64)
                .map(|v| format!("缩放 {:.0}%", v * 100.0)),
            number(e, "extension_pages")
                .filter(|v| *v > 0)
                .map(|v| format!("新增 {v} 页")),
            e.get("overflow").and_then(Value::as_bool).map(|v| {
                if v {
                    "有溢出".into()
                } else {
                    "无溢出".into()
                }
            }),
        ],
        "compose" => vec![
            number(e, "pages").map(|v| format!("{v} 页")),
            number(e, "lines_drawn").map(|v| format!("{v} 行文字")),
        ],
        "preview" => vec![number(e, "previews").map(|v| format!("{v} 张预览"))],
        _ => vec![],
    };
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

pub fn metric_warning(stage: &StageMetric) -> bool {
    stage.effect.get("overflow").and_then(|v| v.as_bool()) == Some(true)
        || stage
            .effect
            .get("missing_math")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            > 0
}

#[derive(Clone, Debug, Default)]
pub struct RunSummary {
    pub pages: Option<u64>,
    pub lines: Option<u64>,
    pub overflow: bool,
    pub extension_pages: u64,
    pub shrunken_units: u64,
    pub units: Option<u64>,
    pub total_ms: Option<u64>,
}

impl RunSummary {
    pub fn from_stages(stages: &[StageMetric], total_ms: Option<u64>) -> Self {
        let mut out = Self {
            total_ms,
            ..Self::default()
        };
        for stage in stages {
            match stage.stage.as_str() {
                "compose" => {
                    out.pages = stage.effect.get("pages").and_then(Value::as_u64);
                    out.lines = stage.effect.get("lines_drawn").and_then(Value::as_u64);
                }
                "typeset" => {
                    out.overflow = stage
                        .effect
                        .get("overflow")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    out.extension_pages = stage
                        .effect
                        .get("extension_pages")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    out.shrunken_units = stage
                        .effect
                        .get("shrunken_units")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                }
                "translate" => {
                    out.units = stage.effect.get("units").and_then(Value::as_u64);
                }
                _ => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_event_and_performance_effects() {
        let event = serde_json::json!({"duration_ms":12,"effect":{"tasks":2,"provider_calls":1,"missing_math":0}});
        let metric = StageMetric::from_event("translate", &event);
        assert_eq!(metric.duration_ms, 12);
        assert!(metric.summary.contains("provider_calls: 1"));
        let (total, stages) = StageMetric::from_performance(
            &serde_json::json!({"total_ms":20,"stages":[{"stage":"compose","duration_ms":8,"effect":{"pages":2,"bytes":80}}]}),
        );
        assert_eq!(total, Some(20));
        assert!(stages[0].summary.contains("bytes: 80"));
    }

    #[test]
    fn formats_durations_for_people() {
        assert_eq!(format_duration(850), "850 毫秒");
        assert_eq!(format_duration(1_250), "1.25 秒");
        assert_eq!(format_duration(41_900), "41.9 秒");
        assert_eq!(format_duration(125_000), "2 分 5 秒");
    }
}
