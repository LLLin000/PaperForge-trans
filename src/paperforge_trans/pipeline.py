"""End-to-end transformation pipeline with a stable JSON artifact contract."""

from __future__ import annotations

import json
import threading
import time
from collections import Counter, defaultdict
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from pathlib import Path

from .bundle import load_bundle
from .compose import compose_pdf, render_previews
from .layout import build_layout
from .models import LayoutSkeleton, TranslationUnit
from .ocr import bundle_is_ready, ensure_bundle, ocr_effect
from .translate import (
    OpenAICompatProvider,
    TranslationCache,
    TranslationProvider,
    WorkflowCancelled,
    translate_units,
)
from .typeset import (
    ApproxMeasurer,
    Measurer,
    ReportLabMeasurer,
    TypesetResult,
    Typography,
    fit_typeset,
    resolve_typography,
)
from .units import build_units

SCHEMA_VERSION = "0.1.0"

ProgressCallback = Callable[[str, dict[str, object]], None]


@dataclass(slots=True)
class TransformRequest:
    pdf_path: Path
    bundle_dir: Path
    output_dir: Path
    source_lang: str = "en"
    target_lang: str = "zh"
    provider: TranslationProvider | None = None
    glossary: dict[str, str] = field(default_factory=dict)
    font_path: Path | None = None
    measurer: Measurer | None = None
    layout_only: bool = False
    preview: bool = True
    preview_pages: Sequence[int] | None = None
    ocr_provider: str | None = None
    ocr_provider_config: dict[str, object] | None = None
    bundle_explicit: bool = False
    cancel_event: threading.Event | None = None


@dataclass(slots=True)
class TransformResult:
    doc_id: str
    output_dir: Path
    translated_pdf: Path | None
    layout_json: Path
    translation_json: Path
    preview_paths: list[Path]
    scale: float
    extension_pages: list[int]
    warnings: list[str]
    unit_count: int
    frame_count: int
    float_count: int
    performance: dict[str, object] = field(default_factory=dict)


def _write_json(path: Path, payload: object) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        json.dumps(payload, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )


def _build_translation_payload(
    *,
    request: TransformRequest,
    layout: LayoutSkeleton,
    units: Sequence[TranslationUnit],
    typeset: TypesetResult,
    provider_name: str,
    bundle_dir: Path | None = None,
    performance: dict[str, object] | None = None,
) -> dict[str, object]:
    lines_by_unit: dict[str, list[dict[str, object]]] = defaultdict(list)
    for line in typeset.lines:
        payload_line: dict[str, object] = {
            "page": line.page,
            "bbox": line.rect.to_list(),
            "text": line.text,
            "font_size": line.font_size,
            "style": line.style,
        }
        if line.justify:
            payload_line["justify"] = True
            payload_line["char_spacing"] = line.char_spacing
        lines_by_unit[line.unit_id].append(payload_line)

    item_payloads: list[dict[str, object]] = []
    for unit in units:
        item = unit.to_dict()
        item["placed_lines"] = lines_by_unit.get(unit.unit_id, [])
        item_payloads.append(item)

    warnings = list(layout.warnings)
    for stage in (performance or {}).get("stages", []):
        if isinstance(stage, dict) and stage.get("stage") == "translate":
            effect = stage.get("effect")
            if isinstance(effect, dict) and effect.get("output_fallbacks"):
                warnings.append(
                    f"{effect['output_fallbacks']} translation unit(s) fell back to source "
                    "after invalid provider output"
                )
    return {
        "schema_version": SCHEMA_VERSION,
        "doc_id": layout.doc_id,
        "source_pdf": str(request.pdf_path),
        "bundle_dir": str(bundle_dir if bundle_dir is not None else request.bundle_dir),
        "source_lang": request.source_lang,
        "target_lang": request.target_lang,
        "provider": provider_name,
        "layout_scale": typeset.scale,
        "extension_pages": list(typeset.extension_pages),
        "overflow": typeset.overflow,
        "frames": [f.to_dict() for f in layout.frames],
        "effective_frames": [f.to_dict() for f in typeset.frames],
        "floats": [f.to_dict() for f in layout.floats],
        "units": item_payloads,
        "warnings": warnings,
        "performance": performance or {},
    }


def transform(
    request: TransformRequest,
    *,
    progress: ProgressCallback | None = None,
) -> TransformResult:
    """Run layout -> translation -> typesetting -> PDF composition."""

    def emit(event: str, payload: dict[str, object]) -> None:
        if progress:
            progress(event, payload)

    def check_cancel() -> None:
        if request.cancel_event is not None and request.cancel_event.is_set():
            raise WorkflowCancelled("translation cancelled")

    check_cancel()
    pdf_path = Path(request.pdf_path).expanduser()
    bundle_dir = Path(request.bundle_dir).expanduser()
    output_dir = Path(request.output_dir).expanduser()
    if not pdf_path.is_file():
        raise FileNotFoundError(f"PDF file not found: {pdf_path}")
    with pdf_path.open("rb") as source:
        if not source.read(5).startswith(b"%PDF-"):
            raise ValueError(f"Input is not a readable PDF: {pdf_path}")
    try:
        from pypdf import PdfReader

        probe_reader = PdfReader(str(pdf_path))
        if probe_reader.is_encrypted:
            try:
                decrypted = probe_reader.decrypt("")
            except Exception:
                decrypted = 0
            if not decrypted:
                raise ValueError(
                    f"PDF is password-protected and cannot be read: {pdf_path}"
                )
        len(probe_reader.pages)
    except ValueError:
        raise
    except Exception as exc:
        raise ValueError(f"Invalid or unreadable PDF {pdf_path}: {exc}") from exc
    output_dir.mkdir(parents=True, exist_ok=True)
    probe = output_dir / ".paperforge-trans-write-test"
    try:
        probe.touch(exist_ok=True)
        probe.unlink()
    except OSError as exc:
        raise OSError(f"Output directory is not writable: {output_dir}") from exc

    stages: list[dict[str, object]] = []
    total_start = time.perf_counter()

    def finish_stage(stage: str, started: float, effect: dict[str, object]) -> int:
        duration_ms = int(round((time.perf_counter() - started) * 1000))
        stages.append({"stage": stage, "duration_ms": duration_ms, "effect": effect})
        return duration_ms

    def emit_stage(event: str, duration_ms: int, effect: dict[str, object], **extra: object) -> None:
        emit(event, {**extra, "duration_ms": duration_ms, "effect": effect})

    if bundle_is_ready(bundle_dir, pdf_path) is False and bundle_is_ready(bundle_dir):
        if request.bundle_explicit:
            raise ValueError(f"OCR bundle {bundle_dir} belongs to a different PDF or has invalid metadata")
        from .ocr import source_fingerprint

        bundle_dir = bundle_dir.with_name(
            f"{bundle_dir.name}_{source_fingerprint(pdf_path)['sha256'][:8]}"
        )
    if not bundle_is_ready(bundle_dir):
        if request.ocr_provider is not None:
            provider_name = request.ocr_provider
        else:
            from paperforge_ocr.providers import default_provider_for

            provider_name = default_provider_for(pdf_path)
        check_cancel()
        emit("ocr_start", {"provider": provider_name, "bundle_dir": str(bundle_dir)})
        started = time.perf_counter()

        def ocr_progress(event: str, payload: dict[str, object]) -> None:
            if event == "ocr_progress":
                emit(event, payload)

        result = ensure_bundle(
            pdf_path,
            bundle_dir,
            provider=provider_name,
            provider_config=request.ocr_provider_config,
            progress=ocr_progress,
            cancel_event=request.cancel_event,
        )
        effect = ocr_effect(result, provider=provider_name, bundle_dir=bundle_dir)
        duration = finish_stage("ocr", started, effect)
        emit_stage(
            "ocr_done",
            duration,
            effect,
            provider=provider_name,
            pages=effect["pages"],
            blocks=effect["blocks"],
        )

    check_cancel()
    started = time.perf_counter()
    bundle = load_bundle(bundle_dir, pdf_path=pdf_path)
    if not bundle.blocks:
        raise ValueError(
            f"OCR bundle {bundle_dir} contains no text blocks; "
            "the PDF may be scanned, encrypted, or damaged"
        )
    finish_stage(
        "load_bundle",
        started,
        {
            "pages": len(bundle.page_sizes),
            "blocks": len(bundle.blocks),
            "floats": len(bundle.floats),
            "warnings": len(bundle.warnings),
        },
    )

    check_cancel()
    started = time.perf_counter()
    layout = build_layout(bundle)
    duration = finish_stage(
        "layout",
        started,
        {
            "doc_id": layout.doc_id,
            "pages": layout.page_count,
            "columns_per_page": layout.column_counts,
            "frames": len(layout.frames),
            "floats": len(layout.floats),
            "floats_by_kind": dict(Counter(f.kind for f in layout.floats)),
            "warnings": len(layout.warnings),
        },
    )
    emit_stage(
        "layout_done",
        duration,
        stages[-1]["effect"],  # type: ignore[arg-type]
        doc_id=layout.doc_id,
        pages=layout.page_count,
        frames=len(layout.frames),
        floats=len(layout.floats),
        warnings=len(layout.warnings),
    )

    check_cancel()
    started = time.perf_counter()
    units = build_units(layout)
    finish_stage(
        "build_units",
        started,
        {
            "units": len(units),
            "by_role": dict(Counter(u.role for u in units)),
            "by_kind": dict(Counter(u.kind for u in units)),
            "source_chars": sum(len(u.text) for u in units),
        },
    )

    check_cancel()
    started = time.perf_counter()
    provider = request.provider or OpenAICompatProvider.from_env()
    cache = TranslationCache(output_dir / ".translation_cache.json")
    translate_stats: dict[str, object] = {}
    translate_units(
        units,
        provider,
        source_lang=request.source_lang,
        target_lang=request.target_lang,
        glossary=request.glossary,
        cache=cache,
        progress=progress,
        stats=translate_stats,
        cancel_event=request.cancel_event,
    )
    source_chars = sum(len(u.text) for u in units)
    target_chars = sum(len(u.target_text) for u in units)
    translate_effect = {
        "provider": provider.name,
        "units": len(units),
        "tasks": translate_stats.get("tasks", 0),
        "cache_hits": translate_stats.get("cache_hits", 0),
        "provider_calls": translate_stats.get("provider_calls", 0),
        "batch_fallbacks": translate_stats.get("batch_fallbacks", 0),
        "source_chars": source_chars,
        "target_chars": target_chars,
        "target_source_ratio": round(target_chars / max(1, source_chars), 3),
        **{
            k: v
            for k, v in translate_stats.items()
            if k not in {"tasks", "cache_hits", "provider_calls", "batch_fallbacks"}
        },
    }
    duration = finish_stage("translate", started, translate_effect)
    emit_stage("translated", duration, translate_effect, units=len(units), provider=provider.name)

    check_cancel()
    started = time.perf_counter()
    typography: Typography | None = None
    measurer: Measurer = request.measurer or ApproxMeasurer()
    if request.measurer is None:
        typography = resolve_typography(request.target_lang, request.font_path)
        if typography is None and request.target_lang.lower().split("-")[0] not in {"zh", "ja", "ko"}:
            from .typeset import Typography, _latin_candidates

            regular, bold = _latin_candidates()
            if regular:
                typography = Typography(regular, bold or regular, regular, bold or regular, None)
        if typography is not None:
            measurer = ReportLabMeasurer(typography.body_cjk, typography=typography)
        elif not request.layout_only:
            raise RuntimeError(
                "No suitable font found. Install a CJK font for Chinese/Japanese/Korean output, "
                "or pass --font <path>."
            )
    elif request.font_path is not None:
        typography = resolve_typography(request.target_lang, request.font_path)
    finish_stage(
        "typography",
        started,
        {
            "measurer": type(measurer).__name__,
            "body_cjk": typography.body_cjk.name if typography else None,
            "heading_cjk": typography.heading_cjk.name if typography else None,
            "body_latin": typography.body_latin.name if typography and typography.body_latin else None,
            "heading_latin": (
                typography.heading_latin.name if typography and typography.heading_latin else None
            ),
        },
    )

    check_cancel()
    started = time.perf_counter()
    cjk_target = request.target_lang.lower().split("-")[0] in ("zh", "ja", "ko")
    typeset = fit_typeset(units, layout, measurer, cjk=cjk_target)
    unit_source_fs = {u.unit_id: float(u.font_size or 10.0) for u in units}
    ratios = [
        line.font_size / max(4.0, unit_source_fs.get(line.unit_id, 10.0))
        for line in typeset.lines
    ]
    shrunken_units = 0
    for unit in units:
        placed = [line.font_size for line in typeset.lines if line.unit_id == unit.unit_id]
        if placed and max(placed) < max(4.0, float(unit.font_size or 10.0)) * 0.95:
            shrunken_units += 1
    typeset_effect = {
        "scale": typeset.scale,
        "lines": len(typeset.lines),
        "lines_by_style": dict(Counter(line.style for line in typeset.lines)),
        "extension_pages": len(typeset.extension_pages),
        "overflow": bool(typeset.overflow),
        "overflow_units": len(typeset.overflow_units),
        "min_font_ratio": round(min(ratios), 3) if ratios else None,
        "shrunken_units": shrunken_units,
    }
    duration = finish_stage("typeset", started, typeset_effect)
    emit_stage(
        "typeset_done",
        duration,
        typeset_effect,
        scale=typeset.scale,
        lines=len(typeset.lines),
        extension_pages=len(typeset.extension_pages),
        overflow=typeset.overflow,
    )

    output_dir.mkdir(parents=True, exist_ok=True)
    layout_json = output_dir / "layout.json"
    translation_json = output_dir / "translation.json"
    _write_json(layout_json, layout.to_dict())

    translated_pdf: Path | None = None
    preview_paths: list[Path] = []
    if not request.layout_only:
        check_cancel()
        if typography is None:
            typography = resolve_typography(request.target_lang, request.font_path)
        if typography is None:
            raise RuntimeError("Font path required for PDF composition")
        started = time.perf_counter()
        translated_pdf = compose_pdf(
            pdf_path,
            output_dir / "translated.pdf",
            layout,
            typeset,
            typography=typography,
        )
        compose_effect = {
            "pdf": translated_pdf.name,
            "pages": layout.page_count + len(typeset.extension_pages),
            "lines_drawn": len(typeset.lines),
            "bytes": translated_pdf.stat().st_size if translated_pdf.is_file() else 0,
        }
        duration = finish_stage("compose", started, compose_effect)
        emit_stage("composed", duration, compose_effect, pdf=str(translated_pdf))
        if request.preview:
            check_cancel()
            started = time.perf_counter()
            preview_dir = output_dir / "previews"
            pages = request.preview_pages
            if pages is None:
                total_pages = layout.page_count + len(typeset.extension_pages)
                pages = list(range(1, min(total_pages, 2) + 1))
            preview_paths = render_previews(translated_pdf, preview_dir, pages=pages)
            preview_effect = {
                "previews": len(preview_paths),
                "pages": list(pages),
                "bytes": sum(p.stat().st_size for p in preview_paths if p.is_file()),
            }
            duration = finish_stage("preview", started, preview_effect)
            emit_stage("previews_done", duration, preview_effect)

    check_cancel()
    total_ms = int(round((time.perf_counter() - total_start) * 1000))
    performance: dict[str, object] = {"total_ms": total_ms, "stages": stages}
    payload = _build_translation_payload(
        request=request,
        layout=layout,
        units=units,
        typeset=typeset,
        provider_name=provider.name,
        bundle_dir=bundle_dir,
        performance=performance,
    )
    _write_json(translation_json, payload)
    emit("artifacts_written", {"output_dir": str(output_dir), "performance": performance})

    return TransformResult(
        doc_id=layout.doc_id,
        output_dir=output_dir,
        translated_pdf=translated_pdf,
        layout_json=layout_json,
        translation_json=translation_json,
        preview_paths=preview_paths,
        scale=typeset.scale,
        extension_pages=list(typeset.extension_pages),
        warnings=list(layout.warnings),
        unit_count=len(units),
        frame_count=len(layout.frames),
        float_count=len(layout.floats),
        performance=performance,
    )


def load_glossary(path: Path | str | None) -> dict[str, str]:
    if not path:
        return {}
    data = json.loads(Path(path).expanduser().read_text(encoding="utf-8-sig"))
    if not isinstance(data, dict):
        raise ValueError("Glossary JSON must be an object mapping source -> target")
    return {str(k): str(v) for k, v in data.items()}
