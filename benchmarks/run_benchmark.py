#!/usr/bin/env python3
"""Formal multi-paper benchmark for PaperForge-trans.

Runs the complete pipeline on real PaperForge-ocr bundles plus synthetic
adversarial cases, then computes structural, geometric, visual and timing
metrics and writes a JSON + Markdown report.

Usage:
    python benchmarks/run_benchmark.py --out .tmp_benchmark --provider mock
    python benchmarks/run_benchmark.py --out .tmp_benchmark --provider ollama \
        --model hy-mt2-translate:latest
"""

from __future__ import annotations

import argparse
import json
import math
import os
import re
import shutil
import statistics
import sys
import time
from dataclasses import dataclass, field
from itertools import combinations
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT / "src") not in sys.path:
    sys.path.insert(0, str(ROOT / "src"))

from paperforge_trans.compose import render_previews  # noqa: E402
from paperforge_trans.models import FLOAT_ROLES, Block, Rect, is_translatable  # noqa: E402
from paperforge_trans.pipeline import TransformRequest, transform  # noqa: E402
from paperforge_trans.translate import (  # noqa: E402
    MockProvider,
    OllamaProvider,
    OpenAICompatProvider,
)
from paperforge_trans.typeset import strip_rich_tags  # noqa: E402

DEFAULT_MANIFEST = Path(__file__).with_name("cases.json")
OVERLAP_AREA = 1.0
BLANK_INK_RATIO = 0.002


@dataclass
class CaseSpec:
    id: str
    title: str
    category: list[str]
    pdf: Path | None = None
    bundle: Path | None = None
    expected_pages: int | None = None
    synthetic: bool = False
    notes: list[str] = field(default_factory=list)


def _resolve(path_text: str | None) -> Path | None:
    if not path_text:
        return None
    path = Path(path_text).expanduser()
    if not path.is_absolute():
        path = (ROOT / path).resolve()
    return path


def load_manifest(path: Path) -> list[CaseSpec]:
    payload = json.loads(path.read_text(encoding="utf-8"))
    cases: list[CaseSpec] = []
    for raw in payload.get("cases", []):
        cases.append(
            CaseSpec(
                id=str(raw["id"]),
                title=str(raw.get("title") or raw["id"]),
                category=list(raw.get("category") or []),
                pdf=_resolve(raw.get("pdf")),
                bundle=_resolve(raw.get("bundle")),
                expected_pages=raw.get("expected_pages"),
            )
        )
    return cases


# ---------------------------------------------------------------------------
# Synthetic fixtures


def _span(text: str, rect: list[float], size: float = 10.0) -> dict[str, Any]:
    return {
        "text": text,
        "size": size,
        "bbox": {
            "space": "pdf_user",
            "x0": rect[0],
            "y0": rect[1],
            "x1": rect[2],
            "y1": rect[3],
        },
    }


def _write_bundle(
    root: Path,
    *,
    doc_id: str,
    pages: dict[int, tuple[float, float]],
    blocks: list[dict[str, Any]],
    figures: list[dict[str, Any]] | None = None,
    tables: list[dict[str, Any]] | None = None,
) -> None:
    (root / "derived").mkdir(parents=True, exist_ok=True)
    (root / "evidence").mkdir(parents=True, exist_ok=True)

    resolved_blocks = []
    rows = []
    spans_by_page: dict[int, dict[str, list[dict[str, Any]]]] = {}
    for block in blocks:
        rect = [float(v) for v in block["rect"]]
        page = int(block["page"])
        text = str(block.get("text") or "")
        role = str(block.get("role") or "body_paragraph")
        size = float(block.get("font_size") or 10.0)
        resolved_blocks.append(
            {
                "block_id": block["block_id"],
                "page": page,
                "role": role,
                "text": text,
                "bbox": {
                    "space": "pdf_user",
                    "x0": rect[0],
                    "y0": rect[1],
                    "x1": rect[2],
                    "y1": rect[3],
                },
                "reading_order": int(block.get("reading_order") or 0),
                "zone": block.get("zone") or "body",
                **(
                    {"heading_level": block["heading_level"]}
                    if block.get("heading_level") is not None
                    else {}
                ),
                **({"owner_id": block["owner_id"]} if block.get("owner_id") else {}),
            }
        )
        w, h = pages[page]
        rows.append(
            {
                "block_id": block["block_id"],
                "page": page,
                "role": role,
                "text": text,
                "bbox": rect,
                "page_width": w,
                "page_height": h,
                "reading_order": int(block.get("reading_order") or 0),
                "span_metadata": [{"size": size}],
            }
        )
        if text:
            spans_by_page.setdefault(page, {}).setdefault(block["block_id"], []).append(
                _span(text, rect, size)
            )

    resolved = {
        "doc_id": doc_id,
        "blocks": resolved_blocks,
        "figures": figures or [],
        "tables": tables or [],
    }
    (root / "derived" / "resolved_document.json").write_text(
        json.dumps(resolved, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    (root / "derived" / "blocks.structured.jsonl").write_text(
        "".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows),
        encoding="utf-8",
    )
    evidence_pages = []
    for page, (w, h) in sorted(pages.items()):
        evidence_pages.append(
            {
                "page": page,
                "page_width_pt": w,
                "page_height_pt": h,
                "spans_by_block": spans_by_page.get(page, {}),
            }
        )
    (root / "evidence" / "document_evidence.json").write_text(
        json.dumps({"pages": evidence_pages}, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )


def _draw_block(c, text: str, rect: list[float], page_h: float, size: float = 10.0) -> None:
    from reportlab.pdfbase.pdfmetrics import stringWidth

    x0, y0, x1, y1 = rect
    if not text.strip():
        return
    c.setFont("Helvetica", size)
    max_width = max(20.0, x1 - x0)
    words = text.split()
    lines: list[str] = []
    current = ""
    for word in words:
        candidate = f"{current} {word}".strip()
        if current and stringWidth(candidate, "Helvetica", size) > max_width:
            lines.append(current)
            current = word
        else:
            current = candidate
    if current:
        lines.append(current)
    y = page_h - y0 - size
    for line in lines:
        if y < page_h - y1:
            break
        c.drawString(x0, y, line)
        y -= size * 1.25


def _make_synthetic_pdf(
    path: Path,
    *,
    pages: dict[int, tuple[float, float]],
    blocks: list[dict[str, Any]],
    background: tuple[float, float, float] | None = None,
    rotate_first_page: int | None = None,
) -> None:
    from reportlab.pdfgen import canvas

    first_size = pages[min(pages)]
    c = canvas.Canvas(str(path), pagesize=first_size)
    for page_no, (w, h) in sorted(pages.items()):
        c.setPageSize((w, h))
        if background is not None:
            c.setFillColorRGB(*background)
            c.rect(0, 0, w, h, stroke=0, fill=1)
            c.setFillColorRGB(0, 0, 0)
        for block in blocks:
            if int(block["page"]) != page_no:
                continue
            role = block.get("role")
            rect = block["rect"]
            if role in ("figure_asset", "table_asset"):
                c.setStrokeColorRGB(0.3, 0.3, 0.3)
                c.setFillColorRGB(0.92, 0.92, 0.92)
                c.rect(rect[0], h - rect[3], rect[2] - rect[0], rect[3] - rect[1], stroke=1, fill=1)
                c.setFillColorRGB(0, 0, 0)
                c.setFont("Helvetica", 8)
                c.drawString(rect[0] + 4, h - rect[1] - 12, role)
            else:
                _draw_block(c, str(block.get("text") or ""), rect, h, float(block.get("font_size") or 10.0))
        c.showPage()
    c.save()
    if rotate_first_page is not None:
        from pypdf import PdfReader, PdfWriter

        reader = PdfReader(str(path))
        writer = PdfWriter(clone_from=reader)
        writer.pages[0].rotate(rotate_first_page)
        with path.open("wb") as fh:
            writer.write(fh)


def _synthetic_cases(root: Path) -> list[CaseSpec]:
    cases: list[CaseSpec] = []
    base = root / "synthetic"
    base.mkdir(parents=True, exist_ok=True)

    def create(case_id: str, title: str, category: list[str], builder) -> None:
        case_dir = base / case_id
        if case_dir.exists():
            shutil.rmtree(case_dir)
        case_dir.mkdir(parents=True)
        pdf = case_dir / "source.pdf"
        bundle = case_dir / "bundle"
        builder(pdf, bundle)
        cases.append(
            CaseSpec(
                id=case_id,
                title=title,
                category=["synthetic", *category],
                pdf=pdf,
                bundle=bundle,
                synthetic=True,
            )
        )

    def three_column(pdf: Path, bundle: Path) -> None:
        pages = {1: (900.0, 800.0)}
        blocks: list[dict[str, Any]] = [
            {
                "block_id": "p1_title",
                "page": 1,
                "role": "paper_title",
                "text": "A Three Column Synthetic Paper",
                "rect": [40.0, 20.0, 860.0, 60.0],
                "reading_order": 1,
                "zone": "frontmatter",
                "font_size": 18.0,
            }
        ]
        order = 2
        for col in range(3):
            x0 = 40.0 + col * 280.0
            x1 = x0 + 250.0
            for row in range(3):
                y0 = 100.0 + row * 210.0
                y1 = y0 + 150.0
                text = (
                    f"Column {col + 1} row {row + 1} contains a complete synthetic sentence "
                    "describing an academic result with figures and formulas."
                )
                blocks.append(
                    {
                        "block_id": f"p1_c{col}_r{row}",
                        "page": 1,
                        "role": "body_paragraph",
                        "text": text,
                        "rect": [x0, y0, x1, y1],
                        "reading_order": order,
                        "zone": "body",
                        "font_size": 10.0,
                    }
                )
                order += 1
        _write_bundle(bundle, doc_id="synthetic_three_column", pages=pages, blocks=blocks)
        _make_synthetic_pdf(pdf, pages=pages, blocks=blocks)

    def colored(pdf: Path, bundle: Path) -> None:
        pages = {1: (600.0, 800.0)}
        blocks = [
            {
                "block_id": "p1_title",
                "page": 1,
                "role": "paper_title",
                "text": "Colored Background Paper",
                "rect": [50.0, 30.0, 550.0, 70.0],
                "reading_order": 1,
                "zone": "frontmatter",
                "font_size": 18.0,
            },
            {
                "block_id": "p1_body",
                "page": 1,
                "role": "body_paragraph",
                "text": "This paragraph sits on a colored background and tests whether the translated overlay preserves the page tint.",
                "rect": [50.0, 100.0, 550.0, 180.0],
                "reading_order": 2,
                "zone": "body",
                "font_size": 10.0,
            },
        ]
        _write_bundle(bundle, doc_id="synthetic_colored", pages=pages, blocks=blocks)
        _make_synthetic_pdf(pdf, pages=pages, blocks=blocks, background=(0.82, 0.90, 1.0))

    def mixed_pages(pdf: Path, bundle: Path) -> None:
        pages = {1: (600.0, 800.0), 2: (842.0, 595.0)}
        blocks = [
            {
                "block_id": "p1_body",
                "page": 1,
                "role": "body_paragraph",
                "text": "Portrait page body text that should stay on the portrait page.",
                "rect": [40.0, 80.0, 560.0, 220.0],
                "reading_order": 1,
                "zone": "body",
                "font_size": 10.0,
            },
            {
                "block_id": "p2_body",
                "page": 2,
                "role": "body_paragraph",
                "text": "Landscape page body text that should stay on the landscape page.",
                "rect": [50.0, 60.0, 790.0, 220.0],
                "reading_order": 2,
                "zone": "body",
                "font_size": 10.0,
            },
        ]
        _write_bundle(bundle, doc_id="synthetic_mixed_pages", pages=pages, blocks=blocks)
        _make_synthetic_pdf(pdf, pages=pages, blocks=blocks)

    def long_caption(pdf: Path, bundle: Path) -> None:
        pages = {1: (600.0, 800.0), 2: (600.0, 800.0)}
        blocks = [
            {
                "block_id": "p1_body",
                "page": 1,
                "role": "body_paragraph",
                "text": "The first page body introduces the experiment before the figure.",
                "rect": [40.0, 40.0, 560.0, 100.0],
                "reading_order": 1,
                "zone": "body",
                "font_size": 10.0,
            },
            {
                "block_id": "p1_fig",
                "page": 1,
                "role": "figure_asset",
                "text": "",
                "rect": [120.0, 140.0, 480.0, 420.0],
                "reading_order": 2,
                "zone": "body",
                "font_size": 10.0,
            },
            {
                "block_id": "p1_cap",
                "page": 1,
                "role": "figure_caption",
                "text": (
                    "Figure 1 | A long caption starts on page one and describes the synthetic "
                    "experiment in enough detail that its translated lines need to continue "
                    "across the page boundary, including the model architecture, the training "
                    "objective, the evaluation protocol, and the main quantitative findings."
                ),
                "rect": [60.0, 440.0, 540.0, 500.0],
                "reading_order": 3,
                "zone": "body",
                "owner_id": "fig1",
                "font_size": 9.0,
            },
            {
                "block_id": "p2_cap",
                "page": 2,
                "role": "figure_caption",
                "text": (
                    "continues on page two with the remaining explanation, limitations, "
                    "and reproducibility notes."
                ),
                "rect": [60.0, 60.0, 540.0, 120.0],
                "reading_order": 4,
                "zone": "body",
                "owner_id": "fig1",
                "font_size": 9.0,
            },
        ]
        figures = [
            {
                "figure_id": "fig1",
                "page": 1,
                "figure_number": 1,
                "caption_text": "Figure 1 | A long caption",
                "asset_block_ids": ["p1_fig"],
                "caption_block_ids": ["p1_cap", "p2_cap"],
            }
        ]
        _write_bundle(bundle, doc_id="synthetic_long_caption", pages=pages, blocks=blocks, figures=figures)
        _make_synthetic_pdf(pdf, pages=pages, blocks=blocks)

    def table_formula(pdf: Path, bundle: Path) -> None:
        pages = {1: (600.0, 800.0)}
        blocks = [
            {
                "block_id": "p1_body",
                "page": 1,
                "role": "body_paragraph",
                "text": "The table and formula below must remain fixed while this paragraph is translated.",
                "rect": [40.0, 40.0, 560.0, 110.0],
                "reading_order": 1,
                "zone": "body",
                "font_size": 10.0,
            },
            {
                "block_id": "p1_table",
                "page": 1,
                "role": "table_asset",
                "text": "",
                "rect": [80.0, 140.0, 520.0, 300.0],
                "reading_order": 2,
                "zone": "body",
                "font_size": 10.0,
            },
            {
                "block_id": "p1_tcap",
                "page": 1,
                "role": "table_caption",
                "text": "Table 1 | Synthetic table caption.",
                "rect": [80.0, 310.0, 520.0, 345.0],
                "reading_order": 3,
                "zone": "body",
                "owner_id": "tab1",
                "font_size": 9.0,
            },
            {
                "block_id": "p1_formula",
                "page": 1,
                "role": "formula",
                "text": "y = f(x) + b",
                "rect": [140.0, 380.0, 460.0, 430.0],
                "reading_order": 4,
                "zone": "body",
                "font_size": 12.0,
            },
        ]
        tables = [
            {
                "table_id": "tab1",
                "page": 1,
                "table_number": 1,
                "caption_text": "Table 1 | Synthetic table caption.",
                "asset_block_ids": ["p1_table"],
                "caption_block_ids": ["p1_tcap"],
            }
        ]
        _write_bundle(bundle, doc_id="synthetic_table_formula", pages=pages, blocks=blocks, tables=tables)
        _make_synthetic_pdf(pdf, pages=pages, blocks=blocks)

    def rotated(pdf: Path, bundle: Path) -> None:
        pages = {1: (600.0, 800.0)}
        blocks = [
            {
                "block_id": "p1_title",
                "page": 1,
                "role": "paper_title",
                "text": "Rotated Page Paper",
                "rect": [40.0, 40.0, 560.0, 90.0],
                "reading_order": 1,
                "zone": "frontmatter",
                "font_size": 18.0,
            },
            {
                "block_id": "p1_body",
                "page": 1,
                "role": "body_paragraph",
                "text": "This page has a non-zero PDF rotation and tests coordinate handling.",
                "rect": [40.0, 120.0, 560.0, 220.0],
                "reading_order": 2,
                "zone": "body",
                "font_size": 10.0,
            },
        ]
        _write_bundle(bundle, doc_id="synthetic_rotated", pages=pages, blocks=blocks)
        _make_synthetic_pdf(pdf, pages=pages, blocks=blocks, rotate_first_page=90)

    create("synthetic_three_column", "Three-column layout", ["three-column"], three_column)
    create("synthetic_colored_background", "Colored background overlay", ["colored-background"], colored)
    create("synthetic_mixed_page_sizes", "Mixed portrait/landscape pages", ["mixed-page-size"], mixed_pages)
    create("synthetic_long_caption", "Cross-page caption continuation", ["long-caption"], long_caption)
    create("synthetic_table_formula", "Table and formula obstacles", ["table", "formula"], table_formula)
    create("synthetic_rotated", "Rotated PDF page", ["rotation"], rotated)
    return cases


# ---------------------------------------------------------------------------
# Metrics


def _normalize_text(text: str) -> str:
    text = strip_rich_tags(text or "")
    return re.sub(r"\s+", " ", text).strip()


def _rect(values: Any) -> Rect | None:
    if not isinstance(values, (list, tuple)) or len(values) != 4:
        return None
    try:
        return Rect(*(float(v) for v in values))
    except (TypeError, ValueError):
        return None


def _overlap_area(a: Rect, b: Rect) -> float:
    return max(0.0, min(a.x1, b.x1) - max(a.x0, b.x0)) * max(
        0.0, min(a.y1, b.y1) - max(a.y0, b.y0)
    )


def _contains(outer: Rect, inner: Rect, tol: float = 1.0) -> bool:
    return (
        inner.x0 >= outer.x0 - tol
        and inner.y0 >= outer.y0 - tol
        and inner.x1 <= outer.x1 + tol
        and inner.y1 <= outer.y1 + tol
    )


def _iter_lines(payload: dict[str, Any]) -> list[dict[str, Any]]:
    lines: list[dict[str, Any]] = []
    for unit in payload.get("units", []):
        if not isinstance(unit, dict):
            continue
        for line in unit.get("placed_lines", []) or []:
            if not isinstance(line, dict):
                continue
            rect = _rect(line.get("bbox"))
            if rect is None:
                continue
            lines.append(
                {
                    "unit_id": str(unit.get("unit_id")),
                    "unit_kind": str(unit.get("kind") or ""),
                    "unit_role": str(unit.get("role") or ""),
                    "page": int(line.get("page") or 1),
                    "rect": rect,
                    "text": str(line.get("text") or ""),
                    "style": str(line.get("style") or "body"),
                    "font_size": float(line.get("font_size") or 0.0),
                }
            )
    return lines


def _page_sizes(layout: dict[str, Any]) -> dict[int, tuple[float, float]]:
    sizes = layout.get("page_sizes") or {}
    out: dict[int, tuple[float, float]] = {}
    for page, size in sizes.items():
        if isinstance(size, list) and len(size) == 2:
            out[int(page)] = (float(size[0]), float(size[1]))
    return out


def _geometry_metrics(
    layout: dict[str, Any],
    payload: dict[str, Any],
    lines: list[dict[str, Any]],
) -> dict[str, Any]:
    page_sizes = _page_sizes(layout)
    frames = [
        {"page": int(f.get("page") or 1), "rect": _rect(f.get("bbox"))}
        for f in layout.get("frames", [])
        if isinstance(f, dict)
    ]
    frames_by_page: dict[int, list[Rect]] = {}
    for frame in frames:
        rect = frame["rect"]
        if rect is not None:
            frames_by_page.setdefault(int(frame["page"]), []).append(rect)
    floats = [
        {"page": int(f.get("page") or 1), "rect": _rect(f.get("bbox")), "kind": f.get("kind")}
        for f in layout.get("floats", [])
        if isinstance(f, dict)
    ]
    floats_by_page: dict[int, list[Rect]] = {}
    for flt in floats:
        rect = flt["rect"]
        if rect is not None:
            floats_by_page.setdefault(int(flt["page"]), []).append(rect)
    obstacle_rects: dict[int, list[Rect]] = {}
    for block in layout.get("blocks", []):
        if not isinstance(block, dict):
            continue
        rect = _rect(block.get("bbox"))
        if rect is None:
            continue
        role = str(block.get("role") or "")
        text = str(block.get("text") or "")
        # Non-translatable visual/text blocks must not be covered by translated lines.
        if role in FLOAT_ROLES or role in {
            "page_header",
            "page_footer",
            "watermark",
            "figure_inner_text",
            "reference_item",
        }:
            obstacle_rects.setdefault(int(block.get("page") or 1), []).append(rect)
        elif not is_translatable(
            Block("", int(block.get("page") or 1), role, text, rect, zone=str(block.get("zone") or ""))
        ) and role not in {"noise", "unknown"}:
            obstacle_rects.setdefault(int(block.get("page") or 1), []).append(rect)

    outside = 0
    overlap_pairs = 0
    float_overlaps = 0
    obstacle_overlaps = 0
    outside_frames = 0
    for line in lines:
        page = line["page"]
        rect = line["rect"]
        if page in page_sizes:
            width, height = page_sizes[page]
            if rect.x0 < -0.5 or rect.y0 < -0.5 or rect.x1 > width + 0.5 or rect.y1 > height + 0.5:
                outside += 1
        if page <= layout.get("page_count", 0):
            candidates = frames_by_page.get(page, [])
            if candidates and not any(_contains(frame, rect) for frame in candidates):
                outside_frames += 1
        for flt_rect in floats_by_page.get(page, []):
            if _overlap_area(rect, flt_rect) > OVERLAP_AREA:
                float_overlaps += 1
        for obs_rect in obstacle_rects.get(page, []):
            if _overlap_area(rect, obs_rect) > OVERLAP_AREA:
                obstacle_overlaps += 1

    by_page: dict[int, list[Rect]] = {}
    for line in lines:
        by_page.setdefault(line["page"], []).append(line["rect"])
    for page_rects in by_page.values():
        for first, second in combinations(page_rects, 2):
            if _overlap_area(first, second) > OVERLAP_AREA:
                overlap_pairs += 1

    # Anchor lines must remain in one of the POCR frames that belong to their unit.
    unit_blocks = {
        str(unit.get("unit_id")): [str(bid) for bid in unit.get("block_ids", [])]
        for unit in payload.get("units", [])
        if isinstance(unit, dict)
    }
    frames_by_block: dict[str, list[Rect]] = {}
    for frame in layout.get("frames", []):
        if not isinstance(frame, dict):
            continue
        rect = _rect(frame.get("bbox"))
        if rect is None:
            continue
        for bid in frame.get("block_ids", []) or []:
            frames_by_block.setdefault(str(bid), []).append(rect)
    anchor_outside = 0
    for line in lines:
        if line["unit_kind"] not in {"title", "caption", "footnote"} and line["unit_role"] != "abstract_body":
            continue
        rects = [
            frame_rect
            for bid in unit_blocks.get(line["unit_id"], [])
            for frame_rect in frames_by_block.get(bid, [])
        ]
        if rects and not any(_contains(frame_rect, line["rect"]) for frame_rect in rects):
            anchor_outside += 1

    return {
        "lines_outside_page": outside,
        "overlapping_line_pairs": overlap_pairs,
        "line_float_overlaps": float_overlaps,
        "line_obstacle_overlaps": obstacle_overlaps,
        "lines_outside_frames": outside_frames,
        "anchor_lines_outside_frame": anchor_outside,
    }


def _source_background_metrics(
    pdf_path: Path,
    layout: dict[str, Any],
    *,
    dpi: float = 72.0,
) -> dict[str, Any]:
    """Detect translated blocks whose source background is not white.

    The current composer paints opaque white covers; a non-white source
    background therefore leaves visible white patches. This is a visual-risk
    signal, not a failure of text placement.
    """
    try:
        from paperforge_ocr.pdf import get_pdf_backend
    except Exception:
        return {"nonwhite_source_background_blocks": 0, "background_metric_error": "unavailable"}
    blocks = []
    for block in layout.get("blocks", []):
        if not isinstance(block, dict):
            continue
        rect = _rect(block.get("bbox"))
        if rect is None:
            continue
        role = str(block.get("role") or "")
        if not is_translatable(
            Block(
                "",
                int(block.get("page") or 1),
                role,
                str(block.get("text") or ""),
                rect,
                zone=str(block.get("zone") or ""),
            )
        ):
            continue
        blocks.append((int(block.get("page") or 1), rect))
    if not blocks:
        return {"nonwhite_source_background_blocks": 0}
    scale = dpi / 72.0
    nonwhite = 0
    checked = 0
    try:
        with get_pdf_backend("pdfium").open(pdf_path) as handle:
            images: dict[int, Any] = {}
            for page, rect in blocks:
                if page not in images:
                    if page < 1 or page > handle.page_count:
                        continue
                    images[page] = handle.render_page_rgb(page - 1, dpi=dpi).convert("RGB")
                image = images[page]
                width, height = image.size
                samples: list[tuple[int, int, int]] = []
                ring = (
                    (rect.x0 - 5.0, rect.y0 - 5.0),
                    (rect.x1 + 5.0, rect.y0 - 5.0),
                    (rect.x0 - 5.0, rect.y1 + 5.0),
                    (rect.x1 + 5.0, rect.y1 + 5.0),
                    ((rect.x0 + rect.x1) / 2.0, rect.y0 - 5.0),
                    ((rect.x0 + rect.x1) / 2.0, rect.y1 + 5.0),
                    (rect.x0 - 5.0, (rect.y0 + rect.y1) / 2.0),
                    (rect.x1 + 5.0, (rect.y0 + rect.y1) / 2.0),
                )
                for px, py in ring:
                    cx = max(0, min(width - 1, int(round(px * scale))))
                    cy = max(0, min(height - 1, int(round(py * scale))))
                    for dx in (-1, 0, 1):
                        for dy in (-1, 0, 1):
                            ix = max(0, min(width - 1, cx + dx))
                            iy = max(0, min(height - 1, cy + dy))
                            samples.append(image.getpixel((ix, iy)))
                if not samples:
                    continue
                checked += 1
                median = tuple(
                    statistics.median(sample[channel] for sample in samples)
                    for channel in range(3)
                )
                if min(median) < 238.0 or (max(median) - min(median)) > 18.0:
                    nonwhite += 1
    except Exception as exc:  # pragma: no cover - diagnostic path
        return {"nonwhite_source_background_blocks": 0, "background_metric_error": str(exc)}
    return {
        "nonwhite_source_background_blocks": nonwhite,
        "source_background_blocks_checked": checked,
    }


def _pdf_text_metrics(pdf_path: Path, payload: dict[str, Any]) -> dict[str, Any]:
    try:
        from pypdf import PdfReader
    except Exception:
        return {"extractable_source_units": 0, "extractable_target_units": 0}
    try:
        reader = PdfReader(str(pdf_path))
        text = " ".join(_normalize_text(page.extract_text() or "") for page in reader.pages)
    except Exception as exc:
        return {"pdf_text_error": str(exc)}
    source_checked = 0
    source_found = 0
    target_checked = 0
    target_found = 0
    for unit in payload.get("units", []):
        if not isinstance(unit, dict):
            continue
        source = _normalize_text(str(unit.get("source_text") or ""))
        target = _normalize_text(str(unit.get("target_text") or ""))
        if len(source) >= 20:
            source_checked += 1
            probe = source[:80]
            if probe and probe in text:
                source_found += 1
        if len(target) >= 20:
            target_checked += 1
            probe = target[:80]
            if probe and probe in text:
                target_found += 1
    return {
        "extractable_source_units": source_found,
        "extractable_source_checked": source_checked,
        "extractable_source_ratio": round(source_found / max(1, source_checked), 3),
        "extractable_target_units": target_found,
        "extractable_target_checked": target_checked,
        "extractable_target_ratio": round(target_found / max(1, target_checked), 3),
    }


def _ink_metrics(preview_dir: Path) -> dict[str, Any]:
    try:
        from PIL import Image
    except Exception:
        return {"blank_pages": [], "page_ink": {}}
    pages: list[int] = []
    ink: dict[str, float] = {}
    for path in sorted(preview_dir.glob("page_*.png")):
        try:
            page_no = int(path.stem.split("_")[-1])
        except ValueError:
            continue
        image = Image.open(path).convert("L")
        if image.width == 0 or image.height == 0:
            continue
        histogram = image.histogram()
        non_white = sum(histogram[:245])
        ratio = non_white / max(1, image.width * image.height)
        ink[str(page_no)] = round(ratio, 4)
        if ratio < BLANK_INK_RATIO:
            pages.append(page_no)
    return {"blank_pages": pages, "page_ink": ink}


def _font_metrics(lines: list[dict[str, Any]], payload: dict[str, Any]) -> dict[str, Any]:
    by_style: dict[str, list[float]] = {}
    for line in lines:
        if line["font_size"] > 0:
            by_style.setdefault(line["style"], []).append(line["font_size"])
    medians = {
        style: round(statistics.median(sizes), 2)
        for style, sizes in by_style.items()
        if sizes
    }
    heading_levels: dict[str, list[float]] = {}
    unit_by_id = {
        str(unit.get("unit_id")): unit
        for unit in payload.get("units", [])
        if isinstance(unit, dict)
    }
    for line in lines:
        unit = unit_by_id.get(line["unit_id"], {})
        if line["style"] != "heading":
            continue
        level = unit.get("heading_level")
        key = str(level if isinstance(level, int) and level > 0 else "unknown")
        if line["font_size"] > 0:
            heading_levels.setdefault(key, []).append(line["font_size"])
    return {
        "font_size_medians_by_style": medians,
        "heading_font_size_medians": {
            key: round(statistics.median(values), 2)
            for key, values in sorted(heading_levels.items())
            if values
        },
        "style_line_counts": {
            style: sum(1 for line in lines if line["style"] == style)
            for style in ("title", "heading", "caption", "body")
        },
    }


def _contact_sheet(preview_dir: Path, out_path: Path) -> str | None:
    try:
        from PIL import Image
    except Exception:
        return None
    paths = sorted(preview_dir.glob("page_*.png"))
    if not paths:
        return None
    images = [Image.open(path).convert("RGB") for path in paths]
    thumb_w = 280
    thumbs = [image.resize((thumb_w, max(1, int(image.height * thumb_w / image.width)))) for image in images]
    cols = min(4, len(thumbs))
    rows = math.ceil(len(thumbs) / cols)
    cell_h = max(thumb.height for thumb in thumbs)
    sheet = Image.new("RGB", (cols * thumb_w, rows * cell_h), "white")
    for index, thumb in enumerate(thumbs):
        sheet.paste(thumb, ((index % cols) * thumb_w, (index // cols) * cell_h))
    sheet.save(out_path)
    return str(out_path)


def _page_rotations(pdf_path: Path) -> dict[str, int]:
    try:
        from pypdf import PdfReader

        reader = PdfReader(str(pdf_path))
        return {
            str(index): int(page.rotation or 0)
            for index, page in enumerate(reader.pages, start=1)
            if int(page.rotation or 0) != 0
        }
    except Exception:
        return {}


def _detect_issues(metrics: dict[str, Any]) -> list[dict[str, str]]:
    issues: list[dict[str, str]] = []
    def add(code: str, message: str, severity: str = "warning") -> None:
        issues.append({"code": code, "severity": severity, "message": message})

    if metrics.get("status") != "ok":
        add("run_failed", f"pipeline failed: {metrics.get('error')}", "error")
        return issues
    if metrics.get("overflow"):
        add("overflow", f"typesetter reported overflow for {metrics.get('overflow_units', 0)} unit(s)", "error")
    if "real" in metrics.get("category", []) and metrics.get("title_units", 0) == 0:
        add("no_title_detected", "no paper_title block was found in the OCR bundle")
    rotations = metrics.get("page_rotations", {})
    if rotations:
        add("rotated_page_geometry", f"source pages carry non-zero rotation: {rotations}")
    if metrics.get("extension_pages"):
        add("extension_pages", f"output added {metrics['extension_pages']} continuation page(s)")
    if metrics.get("layout_scale", 1.0) < 0.95:
        add("shrunk_layout", f"global layout scale {metrics['layout_scale']}")
    if metrics.get("warnings", 0):
        add("upstream_warnings", f"{metrics['warnings']} bundle/layout warning(s)")
    geometry = metrics.get("geometry", {})
    for key, label in (
        ("lines_outside_page", "lines outside page bounds"),
        ("overlapping_line_pairs", "overlapping translated line pairs"),
        ("line_float_overlaps", "translated lines overlapping float/obstacle"),
        ("line_obstacle_overlaps", "translated lines overlapping fixed blocks"),
        ("lines_outside_frames", "lines outside any frame"),
        ("anchor_lines_outside_frame", "anchor lines outside their own frame"),
    ):
        value = geometry.get(key, 0)
        if value:
            add(key, f"{value} {label}", "error" if key in {"lines_outside_page", "line_float_overlaps"} else "warning")
    visual = metrics.get("visual", {})
    if visual.get("blank_pages"):
        add("blank_pages", f"near-blank output pages: {visual['blank_pages']}")
    if visual.get("nonwhite_source_background_blocks", 0):
        add("colored_background_cover", f"{visual['nonwhite_source_background_blocks']} translated block(s) sit on non-white source background")
    text_metrics = metrics.get("text", {})
    if text_metrics.get("extractable_source_ratio", 0) > 0.5:
        add(
            "source_text_extractable",
            f"{text_metrics.get('extractable_source_units')} source unit(s) still extractable from output PDF (phase-1 overlay behavior)",
        )
    translation = metrics.get("translation", {})
    fallbacks = int(translation.get("output_fallbacks") or 0) + int(
        translation.get("batch_fallbacks") or 0
    )
    if fallbacks:
        add(
            "translation_fallbacks",
            f"translation fallbacks: output={translation.get('output_fallbacks', 0)}, "
            f"batch={translation.get('batch_fallbacks', 0)}",
        )
    fonts = metrics.get("fonts", {})
    medians = fonts.get("font_size_medians_by_style", {})
    if medians.get("title") and medians.get("body") and medians["title"] <= medians["body"] * 1.15:
        add("title_not_distinct", f"title median {medians['title']} vs body {medians['body']}")
    return issues


# ---------------------------------------------------------------------------
# Runner


def _build_provider(name: str, *, model: str | None, base_url: str | None, api_key: str | None):
    if name == "mock":
        return MockProvider()
    if name == "ollama":
        return OllamaProvider(
            base_url=base_url or "http://127.0.0.1:11434/v1",
            model=model or "hy-mt2-translate:latest",
        )
    if name == "openai":
        return OpenAICompatProvider(
            api_key=api_key or os.environ.get("PAPERFORGE_TRANS_API_KEY", os.environ.get("OPENAI_API_KEY", "")),
            base_url=base_url or os.environ.get("PAPERFORGE_TRANS_BASE_URL", "https://api.openai.com/v1"),
            model=model or os.environ.get("PAPERFORGE_TRANS_MODEL", "gpt-4o-mini"),
        )
    raise ValueError(f"unsupported provider: {name}")


def _run_case(
    spec: CaseSpec,
    out_root: Path,
    *,
    provider_name: str,
    provider,
    dpi: float,
    resume: bool,
) -> dict[str, Any]:
    started = time.perf_counter()
    case_dir = out_root / spec.id
    if not resume and case_dir.exists():
        shutil.rmtree(case_dir)
    case_dir.mkdir(parents=True, exist_ok=True)
    if spec.pdf is None or spec.bundle is None or not spec.pdf.is_file() or not spec.bundle.is_dir():
        return {
            "case": spec.id,
            "title": spec.title,
            "category": spec.category,
            "status": "skipped",
            "reason": "source PDF or OCR bundle not found",
            "pdf": str(spec.pdf) if spec.pdf else None,
            "bundle": str(spec.bundle) if spec.bundle else None,
        }

    translation_json = case_dir / "translation.json"
    try:
        if not (resume and translation_json.is_file()):
            request = TransformRequest(
                pdf_path=spec.pdf,
                bundle_dir=spec.bundle,
                output_dir=case_dir,
                provider=provider,
                preview=False,
                bundle_explicit=True,
            )
            transform(request)
        payload = json.loads(translation_json.read_text(encoding="utf-8"))
        layout = json.loads((case_dir / "layout.json").read_text(encoding="utf-8"))
    except Exception as exc:
        return {
            "case": spec.id,
            "title": spec.title,
            "category": spec.category,
            "status": "error",
            "error": f"{type(exc).__name__}: {exc}",
            "elapsed_ms": int(round((time.perf_counter() - started) * 1000)),
        }

    pdf_out = case_dir / "translated.pdf"
    preview_dir = case_dir / "previews"
    preview_ms = 0
    if pdf_out.is_file():
        try:
            from pypdf import PdfReader

            total_pages = len(PdfReader(str(pdf_out)).pages)
            preview_started = time.perf_counter()
            render_previews(
                pdf_out,
                preview_dir,
                pages=list(range(1, total_pages + 1)),
                dpi=dpi,
            )
            preview_ms = int(round((time.perf_counter() - preview_started) * 1000))
        except Exception as exc:
            payload.setdefault("warnings", []).append(f"preview failed: {exc}")

    lines = _iter_lines(payload)
    geometry = _geometry_metrics(layout, payload, lines)
    visual = _ink_metrics(preview_dir)
    visual.update(_source_background_metrics(spec.pdf, layout, dpi=dpi))
    text_metrics = _pdf_text_metrics(pdf_out, payload) if pdf_out.is_file() else {}
    fonts = _font_metrics(lines, payload)
    contact = _contact_sheet(preview_dir, case_dir / "contact_sheet.png") if preview_dir.is_dir() else None
    performance = payload.get("performance", {})
    stages = {
        str(stage.get("stage")): stage.get("duration_ms")
        for stage in performance.get("stages", [])
        if isinstance(stage, dict)
    }
    translate_effect = next(
        (
            stage.get("effect", {})
            for stage in performance.get("stages", [])
            if isinstance(stage, dict) and stage.get("stage") == "translate"
        ),
        {},
    )
    typeset_effect = next(
        (
            stage.get("effect", {})
            for stage in performance.get("stages", [])
            if isinstance(stage, dict) and stage.get("stage") == "typeset"
        ),
        {},
    )
    output_pages = None
    if pdf_out.is_file():
        try:
            from pypdf import PdfReader

            output_pages = len(PdfReader(str(pdf_out)).pages)
        except Exception:
            output_pages = None
    metrics: dict[str, Any] = {
        "case": spec.id,
        "title": spec.title,
        "category": spec.category,
        "status": "ok",
        "pdf": str(spec.pdf),
        "bundle": str(spec.bundle),
        "pages_source": layout.get("page_count"),
        "pages_output": output_pages,
        "extension_pages": len(payload.get("extension_pages", [])),
        "layout_scale": payload.get("layout_scale"),
        "overflow": bool(payload.get("overflow")),
        "overflow_units": int(typeset_effect.get("overflow_units", 0) or 0) if isinstance(typeset_effect, dict) else 0,
        "warnings": len(payload.get("warnings", [])),
        "warning_messages": payload.get("warnings", []),
        "frames": len(layout.get("frames", [])),
        "floats": len(layout.get("floats", [])),
        "units": len(payload.get("units", [])),
        "title_units": sum(
            1
            for unit in payload.get("units", [])
            if isinstance(unit, dict)
            and (unit.get("kind") == "title" or unit.get("role") == "paper_title")
        ),
        "page_rotations": _page_rotations(spec.pdf),
        "placed_lines": len(lines),
        "geometry": geometry,
        "visual": visual,
        "text": text_metrics,
        "fonts": fonts,
        "translation": {
            "provider": payload.get("provider"),
            "tasks": translate_effect.get("tasks"),
            "provider_calls": translate_effect.get("provider_calls"),
            "cache_hits": translate_effect.get("cache_hits"),
            "batch_fallbacks": translate_effect.get("batch_fallbacks"),
            "output_fallbacks": translate_effect.get("output_fallbacks", 0),
            "target_source_ratio": translate_effect.get("target_source_ratio"),
        },
        "timing": {
            "stages_ms": stages,
            "total_ms": performance.get("total_ms"),
            "preview_ms": preview_ms,
            "elapsed_ms": int(round((time.perf_counter() - started) * 1000)),
        },
        "contact_sheet": contact,
    }
    metrics["issues"] = _detect_issues(metrics)
    return metrics


def _markdown_report(results: list[dict[str, Any]], *, provider_name: str) -> str:
    lines = [
        "# PaperForge-trans benchmark report",
        "",
        f"- provider: `{provider_name}`",
        f"- generated: {time.strftime('%Y-%m-%d %H:%M:%S')}",
        "",
        "## Summary",
        "",
        "| Case | Category | Status | Pages | Ext | Scale | Units | Lines | Overflow | Overlap | Float overlap | Outside frame | Blank | Time |",
        "|---|---|---|---:|---:|---:|---:|---:|---|---:|---:|---:|---|---:|",
    ]
    for result in results:
        if result.get("status") != "ok":
            lines.append(
                f"| {result.get('case')} | {', '.join(result.get('category', []))} | {result.get('status')} | "
                f"{result.get('error') or result.get('reason') or ''} | | | | | | | | | | |"
            )
            continue
        geom = result.get("geometry", {})
        visual = result.get("visual", {})
        total_ms = result.get("timing", {}).get("total_ms")
        lines.append(
            f"| {result['case']} | {', '.join(result['category'])} | ok | "
            f"{result.get('pages_source')}->{result.get('pages_output')} | {result.get('extension_pages')} | "
            f"{result.get('layout_scale')} | {result.get('units')} | {result.get('placed_lines')} | "
            f"{result.get('overflow')} | {geom.get('overlapping_line_pairs')} | "
            f"{geom.get('line_float_overlaps')} | {geom.get('lines_outside_frames')} | "
            f"{len(visual.get('blank_pages', []))} | {total_ms} ms |"
        )
    lines.extend(["", "## Per-case issues", ""])
    for result in results:
        lines.append(f"### {result.get('case')}")
        if result.get("status") != "ok":
            lines.append(f"- {result.get('status')}: {result.get('error') or result.get('reason')}")
            lines.append("")
            continue
        issues = result.get("issues", [])
        if not issues:
            lines.append("- no detected issues")
        else:
            for issue in issues:
                lines.append(f"- [{issue['severity']}] `{issue['code']}`: {issue['message']}")
        lines.append("")
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--out", type=Path, default=Path(".tmp_benchmark"))
    parser.add_argument("--provider", choices=("mock", "ollama", "openai"), default="mock")
    parser.add_argument("--model", default=None)
    parser.add_argument("--base-url", default=None)
    parser.add_argument("--api-key", default=None)
    parser.add_argument("--cases", default=None, help="comma-separated case ids")
    parser.add_argument("--no-synthetic", action="store_true")
    parser.add_argument("--resume", action="store_true", help="reuse existing translation.json")
    parser.add_argument("--dpi", type=float, default=72.0)
    args = parser.parse_args()

    out_root = args.out
    if not out_root.is_absolute():
        out_root = (Path.cwd() / out_root).resolve()
    out_root.mkdir(parents=True, exist_ok=True)
    cases = load_manifest(args.manifest)
    if not args.no_synthetic:
        cases.extend(_synthetic_cases(out_root))
    selected = set(args.cases.split(",")) if args.cases else None
    if selected:
        cases = [case for case in cases if case.id in selected]
    provider = _build_provider(
        args.provider,
        model=args.model,
        base_url=args.base_url,
        api_key=args.api_key,
    )
    results: list[dict[str, Any]] = []
    for case in cases:
        print(f"[benchmark] {case.id} ({', '.join(case.category)})", flush=True)
        result = _run_case(
            case,
            out_root,
            provider_name=args.provider,
            provider=provider,
            dpi=args.dpi,
            resume=args.resume,
        )
        results.append(result)
        status = result.get("status")
        print(f"[benchmark] {case.id}: {status}", flush=True)
        if status == "ok":
            print(
                f"  pages {result.get('pages_source')}->{result.get('pages_output')}, "
                f"scale {result.get('layout_scale')}, issues {len(result.get('issues', []))}",
                flush=True,
            )
        elif status == "error":
            print(f"  error: {result.get('error')}", flush=True)

    report = _markdown_report(results, provider_name=args.provider)
    (out_root / "report.md").write_text(report, encoding="utf-8")
    (out_root / "results.json").write_text(
        json.dumps(results, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(f"[benchmark] wrote {out_root / 'report.md'} and {out_root / 'results.json'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
