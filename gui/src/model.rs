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
    pub bundle: PathBuf,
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
            effect.get(*key).filter(|v| !v.is_null()).map(|v| {
                format!(
                    "{key}: {}",
                    if v.is_object() {
                        v.to_string()
                    } else {
                        v.to_string()
                    }
                )
            })
        })
        .collect::<Vec<_>>()
        .join(" · ")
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
}
