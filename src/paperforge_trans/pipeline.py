"""End-to-end transformation pipeline with a stable JSON artifact contract."""

from __future__ import annotations

import json
from collections import defaultdict
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from pathlib import Path

from .bundle import load_bundle
from .compose import compose_pdf, render_previews
from .layout import build_layout
from .models import LayoutSkeleton, TranslationUnit
from .translate import (
    OpenAICompatProvider,
    TranslationCache,
    TranslationProvider,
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
) -> dict[str, object]:
    lines_by_unit: dict[str, list[dict[str, object]]] = defaultdict(list)
    for line in typeset.lines:
        lines_by_unit[line.unit_id].append(
            {
                "page": line.page,
                "bbox": line.rect.to_list(),
                "text": line.text,
                "font_size": line.font_size,
                "style": line.style,
            }
        )

    item_payloads: list[dict[str, object]] = []
    for unit in units:
        item = unit.to_dict()
        item["placed_lines"] = lines_by_unit.get(unit.unit_id, [])
        item_payloads.append(item)

    return {
        "schema_version": SCHEMA_VERSION,
        "doc_id": layout.doc_id,
        "source_pdf": str(request.pdf_path),
        "source_lang": request.source_lang,
        "target_lang": request.target_lang,
        "provider": provider_name,
        "layout_scale": typeset.scale,
        "extension_pages": list(typeset.extension_pages),
        "overflow": typeset.overflow,
        "frames": [f.to_dict() for f in layout.frames],
        "floats": [f.to_dict() for f in layout.floats],
        "units": item_payloads,
        "warnings": list(layout.warnings),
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

    pdf_path = Path(request.pdf_path)
    bundle_dir = Path(request.bundle_dir)
    output_dir = Path(request.output_dir)

    bundle = load_bundle(bundle_dir, pdf_path=pdf_path)
    layout = build_layout(bundle)
    emit(
        "layout_done",
        {
            "doc_id": layout.doc_id,
            "pages": layout.page_count,
            "frames": len(layout.frames),
            "floats": len(layout.floats),
            "warnings": len(layout.warnings),
        },
    )

    units = build_units(layout)
    provider = request.provider or OpenAICompatProvider.from_env()
    cache = TranslationCache(output_dir / ".translation_cache.json")
    translate_units(
        units,
        provider,
        source_lang=request.source_lang,
        target_lang=request.target_lang,
        glossary=request.glossary,
        cache=cache,
        progress=progress,
    )
    emit("translated", {"units": len(units), "provider": provider.name})

    typography: Typography | None = None
    measurer: Measurer = request.measurer or ApproxMeasurer()
    if request.measurer is None:
        typography = resolve_typography(request.target_lang, request.font_path)
        if typography is not None:
            measurer = ReportLabMeasurer(typography.body_cjk, typography=typography)
        elif not request.layout_only:
            raise RuntimeError(
                "No CJK-capable font found. Pass --font <path> or set PAPERFORGE_TRANS_FONT."
            )
    elif request.font_path is not None:
        typography = resolve_typography(request.target_lang, request.font_path)

    cjk_target = request.target_lang.lower().split("-")[0] in ("zh", "ja", "ko")
    typeset = fit_typeset(units, layout, measurer, cjk=cjk_target)
    emit(
        "typeset_done",
        {
            "scale": typeset.scale,
            "lines": len(typeset.lines),
            "extension_pages": len(typeset.extension_pages),
            "overflow": typeset.overflow,
        },
    )

    output_dir.mkdir(parents=True, exist_ok=True)
    layout_json = output_dir / "layout.json"
    translation_json = output_dir / "translation.json"
    _write_json(layout_json, layout.to_dict())

    translated_pdf: Path | None = None
    preview_paths: list[Path] = []
    if not request.layout_only:
        if typography is None:
            typography = resolve_typography(request.target_lang, request.font_path)
        if typography is None:
            raise RuntimeError("Font path required for PDF composition")
        translated_pdf = compose_pdf(
            pdf_path,
            output_dir / "translated.pdf",
            layout,
            typeset,
            typography=typography,
        )
        emit("composed", {"pdf": str(translated_pdf)})
        if request.preview:
            preview_dir = output_dir / "previews"
            pages = request.preview_pages
            if pages is None:
                total_pages = layout.page_count + len(typeset.extension_pages)
                pages = list(range(1, min(total_pages, 2) + 1))
            preview_paths = render_previews(translated_pdf, preview_dir, pages=pages)

    payload = _build_translation_payload(
        request=request,
        layout=layout,
        units=units,
        typeset=typeset,
        provider_name=provider.name,
    )
    _write_json(translation_json, payload)
    emit("artifacts_written", {"output_dir": str(output_dir)})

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
    )


def load_glossary(path: Path | str | None) -> dict[str, str]:
    if not path:
        return {}
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValueError("Glossary JSON must be an object mapping source -> target")
    return {str(k): str(v) for k, v in data.items()}
