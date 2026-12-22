//! End-to-end transformation pipeline with the stable JSON artifact contract.

use crate::bundle::load_bundle;
use crate::compose::{compose_pdf, compose_pdf_to_bytes};
use crate::layout::build_layout;
use crate::models::{LayoutSkeleton, TranslationUnit, SCHEMA_VERSION};
use crate::ocr::{bundle_is_ready, check_cancel, ensure_bundle, source_fingerprint, CANCELLED};
use crate::preview::render_previews;
use crate::translate::{
    candidate_provider_names, load_cache_file, populate_units_from_cache,
    translate_units_with_cache, CacheEnvelopeMeta, OpenAICompatProvider, TranslationProvider,
};
use crate::typeset::{
    fit_typeset, resolve_font_preset_env, resolve_typography_with_preset, FontPreset, Typography,
};
use crate::units::build_units;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

pub const EQUIVALENT_SCHEMA_VERSION: &str = SCHEMA_VERSION;

pub type ProgressCallback<'a> = &'a mut dyn FnMut(&str, Map<String, Value>);

#[derive(Clone)]
pub struct TransformRequest {
    pub pdf_path: PathBuf,
    pub bundle_dir: PathBuf,
    pub output_dir: PathBuf,
    pub source_lang: String,
    pub target_lang: String,
    pub provider: Option<Arc<dyn TranslationProvider>>,
    pub glossary: BTreeMap<String, String>,
    pub font_path: Option<PathBuf>,
    pub font_preset: Option<FontPreset>,
    pub layout_only: bool,
    pub preview: bool,
    pub preview_pages: Option<Vec<u32>>,
    pub ocr_provider: Option<String>,
    pub ocr_provider_config: Option<Map<String, Value>>,
    pub bundle_explicit: bool,
    pub cancel: Option<Arc<AtomicBool>>,
    pub cache_in: Option<PathBuf>,
    pub cache_out: Option<PathBuf>,
    pub model_name: Option<String>,
}

impl TransformRequest {
    pub fn new(
        pdf_path: impl Into<PathBuf>,
        bundle_dir: impl Into<PathBuf>,
        output_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            pdf_path: pdf_path.into(),
            bundle_dir: bundle_dir.into(),
            output_dir: output_dir.into(),
            source_lang: "en".to_string(),
            target_lang: "zh".to_string(),
            provider: None,
            glossary: BTreeMap::new(),
            font_path: None,
            font_preset: None,
            layout_only: false,
            preview: true,
            preview_pages: None,
            ocr_provider: None,
            ocr_provider_config: None,
            bundle_explicit: false,
            cancel: None,
            cache_in: None,
            cache_out: None,
            model_name: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RenderRequest {
    pub pdf_path: PathBuf,
    pub bundle_dir: PathBuf,
    pub cache_path: PathBuf,
    pub source_lang: String,
    pub target_lang: String,
    pub glossary: BTreeMap<String, String>,
    pub font_path: Option<PathBuf>,
    pub font_preset: Option<FontPreset>,
    pub provider_hint: Option<String>,
    pub model_hint: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RenderResult {
    pub doc_id: String,
    pub pdf_bytes: Vec<u8>,
    pub page_count: u32,
    pub unit_count: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub missing_units: usize,
    pub lines_drawn: usize,
    pub duration_ms: u64,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct TransformResult {
    pub doc_id: String,
    pub output_dir: PathBuf,
    pub translated_pdf: Option<PathBuf>,
    pub layout_json: PathBuf,
    pub translation_json: PathBuf,
    pub preview_paths: Vec<PathBuf>,
    pub scale: f64,
    pub extension_pages: Vec<u32>,
    pub warnings: Vec<String>,
    pub unit_count: usize,
    pub frame_count: usize,
    pub float_count: usize,
    pub performance: Value,
}

struct StageRecorder {
    stages: Vec<Value>,
}

impl StageRecorder {
    fn new() -> Self {
        Self { stages: Vec::new() }
    }

    fn finish(
        &mut self,
        stage: &str,
        started: Instant,
        effect: Map<String, Value>,
    ) -> (u64, Map<String, Value>) {
        let duration_ms = started.elapsed().as_millis() as u64;
        self.stages.push(json!({
            "stage": stage,
            "duration_ms": duration_ms,
            "effect": Value::Object(effect.clone()),
        }));
        (duration_ms, effect)
    }
}

fn emit_stage(
    progress: &mut dyn FnMut(&str, Map<String, Value>),
    event: &str,
    duration_ms: u64,
    effect: &Map<String, Value>,
    extra: Map<String, Value>,
) {
    let mut payload = extra;
    payload.insert("duration_ms".into(), json!(duration_ms));
    payload.insert("effect".into(), Value::Object(effect.clone()));
    progress(event, payload);
}

fn write_json(path: &Path, payload: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("failed to create {}: {error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(payload)
        .map_err(|error| format!("failed to serialize {}: {error}", path.display()))?;
    fs::write(path, format!("{text}\n"))
        .map_err(|error| format!("failed to write {}: {error}", path.display()))
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn target_is_cjk(target_lang: &str) -> bool {
    let base = target_lang
        .to_ascii_lowercase()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_string();
    matches!(base.as_str(), "zh" | "ja" | "ko")
}

fn count_by(values: impl Iterator<Item = String>) -> Map<String, Value> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for value in values {
        *counts.entry(value).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(key, value)| (key, json!(value)))
        .collect()
}

fn build_translation_payload(
    request: &TransformRequest,
    bundle_dir: &Path,
    layout: &LayoutSkeleton,
    units: &[TranslationUnit],
    typeset: &crate::typeset::TypesetResult,
    provider_name: &str,
    performance: &Value,
) -> Value {
    let mut lines_by_unit: HashMap<String, Vec<Value>> = HashMap::new();
    for line in &typeset.lines {
        let mut payload_line = Map::new();
        payload_line.insert("page".into(), json!(line.page));
        payload_line.insert("bbox".into(), json!(line.rect.to_list()));
        payload_line.insert("text".into(), json!(line.text));
        payload_line.insert("font_size".into(), json!(line.font_size));
        payload_line.insert("style".into(), json!(line.style));
        if line.justify {
            payload_line.insert("justify".into(), json!(true));
            payload_line.insert("char_spacing".into(), json!(line.char_spacing));
        }
        lines_by_unit
            .entry(line.unit_id.clone())
            .or_default()
            .push(Value::Object(payload_line));
    }
    let mut item_payloads = Vec::with_capacity(units.len());
    for unit in units {
        let mut item = unit.to_json();
        if let Some(object) = item.as_object_mut() {
            object.insert(
                "placed_lines".into(),
                Value::Array(lines_by_unit.remove(&unit.unit_id).unwrap_or_default()),
            );
        }
        item_payloads.push(item);
    }
    let mut warnings: Vec<String> = layout.warnings.clone();
    if let Some(stages) = performance.get("stages").and_then(Value::as_array) {
        for stage in stages {
            if stage.get("stage").and_then(Value::as_str) == Some("translate") {
                if let Some(fallbacks) = stage
                    .get("effect")
                    .and_then(|effect| effect.get("output_fallbacks"))
                    .and_then(Value::as_u64)
                {
                    if fallbacks > 0 {
                        warnings.push(format!(
                            "{fallbacks} translation unit(s) fell back to source after invalid provider output"
                        ));
                    }
                }
            }
        }
    }
    json!({
        "schema_version": EQUIVALENT_SCHEMA_VERSION,
        "doc_id": layout.doc_id,
        "source_pdf": request.pdf_path.to_string_lossy(),
        "bundle_dir": bundle_dir.to_string_lossy(),
        "source_lang": request.source_lang,
        "target_lang": request.target_lang,
        "provider": provider_name,
        "layout_scale": typeset.scale,
        "extension_pages": typeset.extension_pages,
        "overflow": typeset.overflow,
        "frames": layout.frames.iter().map(|frame| frame.to_json()).collect::<Vec<_>>(),
        "effective_frames": typeset.frames.iter().map(|frame| frame.to_json()).collect::<Vec<_>>(),
        "floats": layout.floats.iter().map(|float| float.to_json()).collect::<Vec<_>>(),
        "units": item_payloads,
        "warnings": warnings,
        "performance": performance,
    })
}

pub fn transform(
    request: &TransformRequest,
    progress: &mut dyn FnMut(&str, Map<String, Value>),
) -> Result<TransformResult, String> {
    let cancel = request.cancel.as_deref();
    check_cancel(cancel)?;
    let pdf_path = request.pdf_path.clone();
    let mut bundle_dir = request.bundle_dir.clone();
    let output_dir = request.output_dir.clone();
    if !pdf_path.is_file() {
        return Err(format!("PDF file not found: {}", pdf_path.display()));
    }
    crate::ocr::preflight_pdf(&pdf_path)?;
    fs::create_dir_all(&output_dir).map_err(|error| {
        format!(
            "failed to create output directory {}: {error}",
            output_dir.display()
        )
    })?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let probe = output_dir.join(format!(
        ".paperforge-trans-write-test-{}-{nanos}",
        std::process::id()
    ));
    fs::write(&probe, b"ok").map_err(|error| {
        format!(
            "Output directory is not writable: {} ({error})",
            output_dir.display()
        )
    })?;
    let _ = fs::remove_file(&probe);

    let mut recorder = StageRecorder::new();
    let total_start = Instant::now();

    if !bundle_is_ready(&bundle_dir, Some(&pdf_path)) && bundle_is_ready(&bundle_dir, None) {
        if request.bundle_explicit {
            return Err(format!(
                "OCR bundle {} belongs to a different PDF or has invalid metadata",
                bundle_dir.display()
            ));
        }
        let fingerprint = source_fingerprint(&pdf_path)?;
        let sha = fingerprint
            .get("sha256")
            .and_then(Value::as_str)
            .unwrap_or("");
        let prefix: String = sha.chars().take(8).collect();
        let name = bundle_dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("ocr_bundle");
        let renamed = format!("{name}_{prefix}");
        bundle_dir = bundle_dir.with_file_name(renamed);
    }

    if !bundle_is_ready(&bundle_dir, None) {
        check_cancel(cancel)?;
        let requested_provider = request.ocr_provider.clone();
        let mut start_payload = Map::new();
        start_payload.insert(
            "provider".into(),
            json!(requested_provider
                .clone()
                .unwrap_or_else(|| "auto".to_string())),
        );
        start_payload.insert("bundle_dir".into(), json!(bundle_dir.to_string_lossy()));
        progress("ocr_start", start_payload);
        let started = Instant::now();
        let ocr_effect = ensure_bundle(
            &pdf_path,
            &bundle_dir,
            requested_provider.as_deref(),
            request.ocr_provider_config.as_ref(),
            &mut |event, payload| {
                if event == "ocr_progress" {
                    progress(event, payload);
                }
            },
            cancel,
        )
        .map_err(|error| {
            if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst)) {
                CANCELLED.to_string()
            } else {
                error
            }
        })?;
        let resolved_provider = ocr_effect.provider.clone();
        let effect = ocr_effect.to_json();
        let (duration_ms, effect) = recorder.finish("ocr", started, effect);
        let mut extra = Map::new();
        extra.insert("provider".into(), json!(resolved_provider));
        extra.insert(
            "pages".into(),
            effect.get("pages").cloned().unwrap_or(json!(0)),
        );
        extra.insert(
            "blocks".into(),
            effect.get("blocks").cloned().unwrap_or(json!(0)),
        );
        emit_stage(progress, "ocr_done", duration_ms, &effect, extra);
    }

    check_cancel(cancel)?;
    let started = Instant::now();
    let bundle = load_bundle(&bundle_dir, Some(&pdf_path))?;
    if bundle.blocks.is_empty() {
        return Err(format!(
            "OCR bundle {} contains no text blocks; the PDF may be scanned, encrypted, or damaged",
            bundle_dir.display()
        ));
    }
    let mut load_effect = Map::new();
    load_effect.insert("pages".into(), json!(bundle.page_sizes.len()));
    load_effect.insert("blocks".into(), json!(bundle.blocks.len()));
    load_effect.insert("floats".into(), json!(bundle.floats.len()));
    load_effect.insert("warnings".into(), json!(bundle.warnings.len()));
    recorder.finish("load_bundle", started, load_effect);

    check_cancel(cancel)?;
    let started = Instant::now();
    let layout = build_layout(&bundle);
    let mut layout_effect = Map::new();
    layout_effect.insert("doc_id".into(), json!(layout.doc_id));
    layout_effect.insert("pages".into(), json!(layout.page_count()));
    layout_effect.insert("columns_per_page".into(), json!(layout.column_counts));
    layout_effect.insert("frames".into(), json!(layout.frames.len()));
    layout_effect.insert("floats".into(), json!(layout.floats.len()));
    layout_effect.insert(
        "floats_by_kind".into(),
        Value::Object(count_by(
            layout.floats.iter().map(|float| float.kind.clone()),
        )),
    );
    layout_effect.insert("warnings".into(), json!(layout.warnings.len()));
    let (duration_ms, layout_effect) = recorder.finish("layout", started, layout_effect);
    let mut extra = Map::new();
    extra.insert("doc_id".into(), json!(layout.doc_id));
    extra.insert("pages".into(), json!(layout.page_count()));
    extra.insert("frames".into(), json!(layout.frames.len()));
    extra.insert("floats".into(), json!(layout.floats.len()));
    extra.insert("warnings".into(), json!(layout.warnings.len()));
    emit_stage(progress, "layout_done", duration_ms, &layout_effect, extra);

    check_cancel(cancel)?;
    let started = Instant::now();
    let mut units = build_units(&layout);
    let mut unit_effect = Map::new();
    unit_effect.insert("units".into(), json!(units.len()));
    unit_effect.insert(
        "by_role".into(),
        Value::Object(count_by(units.iter().map(|unit| unit.role.clone()))),
    );
    unit_effect.insert(
        "by_kind".into(),
        Value::Object(count_by(units.iter().map(|unit| unit.kind.clone()))),
    );
    unit_effect.insert(
        "source_chars".into(),
        json!(units
            .iter()
            .map(|unit| unit.text.chars().count())
            .sum::<usize>()),
    );
    recorder.finish("build_units", started, unit_effect);

    check_cancel(cancel)?;
    let started = Instant::now();
    let provider: Arc<dyn TranslationProvider> = match request.provider.clone() {
        Some(provider) => provider,
        None => Arc::new(OpenAICompatProvider::from_env()),
    };
    let provider_name = provider.name();
    let default_cache = output_dir.join(".translation_cache.json");
    let mut cache_read_paths: Vec<PathBuf> = Vec::new();
    if let Some(ref cache_in) = request.cache_in {
        cache_read_paths.push(cache_in.clone());
    }
    let (cache_write_path, cache_meta) = if let Some(ref cache_out) = request.cache_out {
        cache_read_paths.push(cache_out.clone());
        let source_pdf_sha256 = source_fingerprint(&pdf_path)?
            .get("sha256")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let model = request
            .model_name
            .clone()
            .unwrap_or_else(|| provider_name.clone());
        (
            cache_out.clone(),
            Some(CacheEnvelopeMeta {
                source_lang: request.source_lang.clone(),
                target_lang: request.target_lang.clone(),
                model,
                provider: provider_name.clone(),
                source_pdf_sha256,
            }),
        )
    } else {
        cache_read_paths.push(default_cache.clone());
        (default_cache, None)
    };
    let cache_read_refs: Vec<&Path> = cache_read_paths.iter().map(PathBuf::as_path).collect();
    let stats = translate_units_with_cache(
        &mut units,
        provider.as_ref(),
        &request.source_lang,
        &request.target_lang,
        &request.glossary,
        &cache_read_refs,
        Some(&cache_write_path),
        cache_meta,
        progress,
        cancel,
    )
    .map_err(|error| {
        if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst)) {
            CANCELLED.to_string()
        } else {
            error
        }
    })?;
    let source_chars: usize = units.iter().map(|unit| unit.text.chars().count()).sum();
    let target_chars: usize = units
        .iter()
        .map(|unit| unit.target_text.chars().count())
        .sum();
    let mut translate_effect = stats.effect_json();
    translate_effect.insert("provider".into(), json!(provider_name));
    translate_effect.insert("units".into(), json!(units.len()));
    translate_effect.insert("source_chars".into(), json!(source_chars));
    translate_effect.insert("target_chars".into(), json!(target_chars));
    translate_effect.insert(
        "target_source_ratio".into(),
        json!(round3(target_chars as f64 / source_chars.max(1) as f64)),
    );
    let (duration_ms, translate_effect) = recorder.finish("translate", started, translate_effect);
    let mut extra = Map::new();
    extra.insert("units".into(), json!(units.len()));
    extra.insert("provider".into(), json!(provider_name));
    emit_stage(
        progress,
        "translated",
        duration_ms,
        &translate_effect,
        extra,
    );

    check_cancel(cancel)?;
    let started = Instant::now();
    let effective_preset = match request.font_preset {
        Some(p) => p,
        None => resolve_font_preset_env()?.unwrap_or_default(),
    };
    let typography: Typography = resolve_typography_with_preset(
        &request.target_lang,
        request.font_path.as_deref(),
        Some(effective_preset),
    )?;
    let mut typography_effect = Map::new();
    typography_effect.insert("measurer".into(), json!("RustFontMetrics"));
    typography_effect.insert("font_preset".into(), json!(effective_preset.as_str()));
    typography_effect.insert(
        "body_cjk".into(),
        json!(typography
            .body_cjk
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())),
    );
    typography_effect.insert(
        "heading_cjk".into(),
        json!(typography
            .heading_cjk
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())),
    );
    typography_effect.insert(
        "body_latin".into(),
        json!(typography
            .body_latin
            .as_ref()
            .and_then(|spec| spec.path.file_name())
            .map(|name| name.to_string_lossy().to_string())),
    );
    typography_effect.insert(
        "heading_latin".into(),
        json!(typography
            .heading_latin
            .as_ref()
            .and_then(|spec| spec.path.file_name())
            .map(|name| name.to_string_lossy().to_string())),
    );
    recorder.finish("typography", started, typography_effect);

    check_cancel(cancel)?;
    let started = Instant::now();
    let cjk_target = target_is_cjk(&request.target_lang);
    let typeset = fit_typeset(&units, &layout, &typography, cjk_target)?;
    let unit_source_fs: HashMap<String, f64> = units
        .iter()
        .map(|unit| {
            (
                unit.unit_id.clone(),
                if unit.font_size > 0.0 {
                    unit.font_size
                } else {
                    10.0
                },
            )
        })
        .collect();
    let ratios: Vec<f64> = typeset
        .lines
        .iter()
        .map(|line| {
            line.font_size
                / unit_source_fs
                    .get(&line.unit_id)
                    .copied()
                    .unwrap_or(10.0)
                    .max(4.0)
        })
        .collect();
    let mut shrunken_units = 0usize;
    for unit in &units {
        let source_size = if unit.font_size > 0.0 {
            unit.font_size
        } else {
            10.0
        };
        let placed_max = typeset
            .lines
            .iter()
            .filter(|line| line.unit_id == unit.unit_id)
            .map(|line| line.font_size)
            .fold(f64::NEG_INFINITY, f64::max);
        if placed_max.is_finite() && placed_max < source_size.max(4.0) * 0.95 {
            shrunken_units += 1;
        }
    }
    let mut typeset_effect = Map::new();
    typeset_effect.insert("scale".into(), json!(typeset.scale));
    typeset_effect.insert("lines".into(), json!(typeset.lines.len()));
    typeset_effect.insert(
        "lines_by_style".into(),
        Value::Object(count_by(
            typeset.lines.iter().map(|line| line.style.clone()),
        )),
    );
    typeset_effect.insert(
        "extension_pages".into(),
        json!(typeset.extension_pages.len()),
    );
    typeset_effect.insert("overflow".into(), json!(typeset.overflow));
    typeset_effect.insert("overflow_units".into(), json!(typeset.overflow_units));
    typeset_effect.insert(
        "min_font_ratio".into(),
        match ratios.iter().copied().reduce(f64::min) {
            Some(value) => json!(round3(value)),
            None => Value::Null,
        },
    );
    typeset_effect.insert("shrunken_units".into(), json!(shrunken_units));
    let (duration_ms, typeset_effect) = recorder.finish("typeset", started, typeset_effect);
    let mut extra = Map::new();
    extra.insert("scale".into(), json!(typeset.scale));
    extra.insert("lines".into(), json!(typeset.lines.len()));
    extra.insert(
        "extension_pages".into(),
        json!(typeset.extension_pages.len()),
    );
    extra.insert("overflow".into(), json!(typeset.overflow));
    emit_stage(
        progress,
        "typeset_done",
        duration_ms,
        &typeset_effect,
        extra,
    );

    fs::create_dir_all(&output_dir).map_err(|error| {
        format!(
            "failed to create output directory {}: {error}",
            output_dir.display()
        )
    })?;
    let layout_json = output_dir.join("layout.json");
    let translation_json = output_dir.join("translation.json");
    write_json(&layout_json, &layout.to_json())?;

    let mut translated_pdf: Option<PathBuf> = None;
    let mut preview_paths: Vec<PathBuf> = Vec::new();
    if !request.layout_only {
        check_cancel(cancel)?;
        let started = Instant::now();
        let pdf = compose_pdf(
            &pdf_path,
            &output_dir.join("translated.pdf"),
            &layout,
            &typeset,
            &typography,
        )?;
        let mut compose_effect = Map::new();
        compose_effect.insert(
            "pdf".into(),
            json!(pdf
                .file_name()
                .map(|name| name.to_string_lossy().to_string())),
        );
        compose_effect.insert(
            "pages".into(),
            json!(layout.page_count() + typeset.extension_pages.len() as u32),
        );
        compose_effect.insert("lines_drawn".into(), json!(typeset.lines.len()));
        compose_effect.insert(
            "bytes".into(),
            json!(fs::metadata(&pdf).map(|meta| meta.len()).unwrap_or(0)),
        );
        let (duration_ms, compose_effect) = recorder.finish("compose", started, compose_effect);
        let mut extra = Map::new();
        extra.insert("pdf".into(), json!(pdf.to_string_lossy()));
        emit_stage(progress, "composed", duration_ms, &compose_effect, extra);
        translated_pdf = Some(pdf.clone());

        if request.preview {
            check_cancel(cancel)?;
            let started = Instant::now();
            let preview_dir = output_dir.join("previews");
            let total_pages = layout.page_count() + typeset.extension_pages.len() as u32;
            let pages: Vec<u32> = request
                .preview_pages
                .clone()
                .unwrap_or_else(|| (1..=total_pages.min(2)).collect());
            preview_paths = render_previews(&pdf, &preview_dir, Some(&pages), 110.0)?;
            let bytes: u64 = preview_paths
                .iter()
                .filter_map(|path| fs::metadata(path).ok())
                .map(|meta| meta.len())
                .sum();
            let mut preview_effect = Map::new();
            preview_effect.insert("previews".into(), json!(preview_paths.len()));
            preview_effect.insert("pages".into(), json!(pages));
            preview_effect.insert("bytes".into(), json!(bytes));
            let (duration_ms, preview_effect) = recorder.finish("preview", started, preview_effect);
            emit_stage(
                progress,
                "previews_done",
                duration_ms,
                &preview_effect,
                Map::new(),
            );
        }
    }

    check_cancel(cancel)?;
    let total_ms = total_start.elapsed().as_millis() as u64;
    let performance = json!({
        "total_ms": total_ms,
        "stages": recorder.stages,
    });
    let payload = build_translation_payload(
        request,
        &bundle_dir,
        &layout,
        &units,
        &typeset,
        &provider_name,
        &performance,
    );
    write_json(&translation_json, &payload)?;
    let mut final_payload = Map::new();
    final_payload.insert("output_dir".into(), json!(output_dir.to_string_lossy()));
    final_payload.insert("performance".into(), performance.clone());
    progress("artifacts_written", final_payload);

    Ok(TransformResult {
        doc_id: layout.doc_id.clone(),
        output_dir,
        translated_pdf,
        layout_json,
        translation_json,
        preview_paths,
        scale: typeset.scale,
        extension_pages: typeset.extension_pages.clone(),
        warnings: layout.warnings.clone(),
        unit_count: units.len(),
        frame_count: layout.frames.len(),
        float_count: layout.floats.len(),
        performance,
    })
}

/// Pure in-memory PDF render from an OCR bundle and translation cache JSON.
/// Performs ZERO network calls, ZERO LLM calls, and writes ZERO files to disk.
pub fn render_to_bytes(request: &RenderRequest) -> Result<RenderResult, String> {
    let started = Instant::now();
    if !request.pdf_path.is_file() {
        return Err(format!(
            "PDF file not found: {}",
            request.pdf_path.display()
        ));
    }
    crate::ocr::preflight_pdf(&request.pdf_path)?;
    let cache = load_cache_file(&request.cache_path)?;
    let mut warnings: Vec<String> = Vec::new();
    if !cache.source_pdf_sha256.is_empty() {
        let actual_sha = source_fingerprint(&request.pdf_path)?
            .get("sha256")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !actual_sha.is_empty() && actual_sha != cache.source_pdf_sha256 {
            warnings.push(format!(
                "translation cache source_pdf_sha256 ({}) does not match PDF ({})",
                cache.source_pdf_sha256, actual_sha
            ));
        }
    }

    let bundle = load_bundle(&request.bundle_dir, Some(&request.pdf_path))?;
    if bundle.blocks.is_empty() {
        return Err(format!(
            "OCR bundle {} contains no text blocks; the PDF may be scanned, encrypted, or damaged",
            request.bundle_dir.display()
        ));
    }
    let layout = build_layout(&bundle);
    warnings.extend(layout.warnings.clone());
    let mut units = build_units(&layout);
    let providers = candidate_provider_names(
        request.provider_hint.as_deref(),
        request.model_hint.as_deref(),
        &cache,
    );
    let cache_stats = populate_units_from_cache(
        &mut units,
        &cache,
        &request.source_lang,
        &request.target_lang,
        &request.glossary,
        &providers,
    );
    let typography: Typography = resolve_typography_with_preset(
        &request.target_lang,
        request.font_path.as_deref(),
        request.font_preset,
    )?;
    let cjk_target = target_is_cjk(&request.target_lang);
    let typeset = fit_typeset(&units, &layout, &typography, cjk_target)?;
    let pdf_bytes = compose_pdf_to_bytes(&request.pdf_path, &layout, &typeset, &typography)?;
    let page_count = layout.page_count() + typeset.extension_pages.len() as u32;
    Ok(RenderResult {
        doc_id: layout.doc_id,
        pdf_bytes,
        page_count,
        unit_count: units.len(),
        cache_hits: cache_stats.cache_hits,
        cache_misses: cache_stats.cache_misses,
        missing_units: cache_stats.missing_units,
        lines_drawn: typeset.lines.len(),
        duration_ms: started.elapsed().as_millis() as u64,
        warnings,
    })
}

pub fn load_glossary(path: Option<&Path>) -> Result<BTreeMap<String, String>, String> {
    let Some(path) = path else {
        return Ok(BTreeMap::new());
    };
    let text = fs::read_to_string(path)
        .map_err(|error| format!("failed to read glossary {}: {error}", path.display()))?;
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|error| format!("invalid glossary JSON {}: {error}", path.display()))?;
    let Some(object) = value.as_object() else {
        return Err("Glossary JSON must be an object mapping source -> target".to_string());
    };
    Ok(object
        .iter()
        .map(|(key, value)| {
            (
                key.clone(),
                value
                    .as_str()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| value.to_string()),
            )
        })
        .collect())
}
