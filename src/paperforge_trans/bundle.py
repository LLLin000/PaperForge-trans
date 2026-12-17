"""Read a PaperForge-ocr DocumentBundle without copying its engine.

The adapter joins:
- L4 committed blocks (``derived/resolved_document.json`` / ``blocks.structured.jsonl``)
  for roles, reading order, and figure/table ownership;
- L2 native PDF evidence (``evidence/document_evidence.json``) for accurate
  per-block text spans, glyph geometry, and font sizes.

Upstream OCR blocks can merge or drop text across columns (provider wire
boxes are not always trustworthy).  When evidence spans exist they are the
geometric and textual source of truth; provider text is only a fallback.
"""

from __future__ import annotations

import json
import re
import statistics
from collections.abc import Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from .models import (
    BODY_ROLES,
    FLOAT_ROLES,
    TRANSLATE_ROLES,
    Block,
    FloatRegion,
    Rect,
)

_CTRL_RE = re.compile(r"[\x00-\x08\x0b\x0c\x0e-\x1f]")
_LIGATURES = {
    "\ufb00": "ff",
    "\ufb01": "fi",
    "\ufb02": "fl",
    "\ufb03": "ffi",
    "\ufb04": "ffl",
    "\u00ad": "",
}


@dataclass(slots=True)
class LoadedBundle:
    doc_id: str
    bundle_dir: Path
    pdf_path: Path | None
    page_sizes: dict[int, tuple[float, float]]
    blocks: list[Block]
    floats: list[FloatRegion]
    warnings: list[str] = field(default_factory=list)


def _looks_like_author_or_affiliation(text: str) -> bool:
    """Frontmatter author lists/affiliations must stay untranslated verbatim."""
    plain = re.sub(r"</?(?:sup|sub)>", "", text, flags=re.IGNORECASE).strip()
    if not plain:
        return False
    # Case-sensitive: prose such as "segmentation foundation models" must not
    # be mistaken for an institutional affiliation.
    if re.search(
        r"\b(?:University|Universit[äé]|Institute|Institut|Department|Hospital|"
        r"Laboratory|School|College|Center|Centre|Academy|Foundation)\b",
        plain,
    ):
        return True
    if re.search(r"@|✉", plain):
        return True
    sup_count = len(re.findall(r"<sup[^>]*>", text, flags=re.IGNORECASE))
    if sup_count >= 2 and not re.search(r"[.!?。！？]\s", plain):
        names = [part.strip() for part in re.split(r",|&|\band\b", plain) if part.strip()]
        if len(names) >= 2 and all(len(name) <= 60 for name in names):
            return True
    return False


def _sanitize_text(text: str) -> str:
    for src, dst in _LIGATURES.items():
        text = text.replace(src, dst)
    text = _CTRL_RE.sub("", text)
    return text


def _weighted_median_size(items: list[tuple[float, int]]) -> float | None:
    total = sum(w for _, w in items if w > 0)
    if total <= 0:
        return None
    items = sorted((s, w) for s, w in items if w > 0)
    running = 0
    for size, weight in items:
        running += weight
        if running >= total / 2.0:
            return size
    return items[-1][0]


def _join_spans(
    spans: list[dict[str, Any]],
    *,
    page_size: tuple[float, float] | None = None,
) -> tuple[str, Rect | None, float | None]:
    """Join per-block PDF spans into reading-order text + union rect + font size.

    PDF span order is by y0, which misorders superscripts and splits ligature
    runs.  We cluster spans into visual lines by vertical center, sort each
    line by x, and join without a space across glyph gaps (ligatures, super-
    scripts); soft-hyphen control markers join lines without a space.
    """
    if not spans:
        return "", None, None

    prepared: list[dict[str, Any]] = []
    for span in spans:
        raw_text = str(span.get("text", ""))
        soft_break = raw_text.endswith("\x02")
        text = _sanitize_text(raw_text)
        if not text.strip():
            continue
        bbox = span.get("bbox") or {}
        space = bbox.get("space", "pdf_user")
        try:
            x0 = float(bbox["x0"])
            y0 = float(bbox["y0"])
            x1 = float(bbox["x1"])
            y1 = float(bbox["y1"])
        except (KeyError, TypeError, ValueError):
            continue
        if space == "page_normalized" and page_size is not None:
            w, h = page_size
            x0, x1, y0, y1 = x0 * w, x1 * w, y0 * h, y1 * h
        size = float(span.get("size") or 0.0)
        prepared.append(
            {
                "x0": x0,
                "x1": x1,
                "y0": y0,
                "y1": y1,
                "cy": (y0 + y1) / 2.0,
                "size": size or (y1 - y0),
                "text": text,
                "soft": soft_break,
            }
        )

    if not prepared:
        return "", None, None

    prepared.sort(key=lambda e: e["cy"])
    line_groups: list[dict[str, Any]] = []
    for entry in prepared:
        placed = False
        for group in reversed(line_groups[-3:]):
            tol = max(1.5, 0.55 * max(entry["size"], group["size"]))
            if abs(entry["cy"] - group["anchor"]) <= tol:
                group["items"].append(entry)
                group["size"] = max(float(group["size"]), float(entry["size"]))
                if entry["size"] >= 0.7 * group["size"]:
                    group["main"].append(entry["cy"])
                    group["anchor"] = sum(group["main"]) / len(group["main"])
                placed = True
                break
        if not placed:
            line_groups.append(
                {
                    "anchor": entry["cy"],
                    "size": entry["size"],
                    "main": [entry["cy"]] if entry["size"] > 0 else [],
                    "items": [entry],
                }
            )

    lines: list[str] = []
    soft_flags: list[bool] = []
    for group in line_groups:
        items = sorted(group["items"], key=lambda e: e["x0"])
        parts = ""
        prev_x1: float | None = None
        em = max(1.0, float(group["size"]))
        main_cys = [e["cy"] for e in items if e["size"] >= 0.75 * em]
        main_cy = sum(main_cys) / len(main_cys) if main_cys else float(group["anchor"])
        pending_kind: str | None = None
        pending_text = ""

        def flush_pending() -> None:
            nonlocal pending_kind, pending_text
            if pending_kind and pending_text.strip():
                parts_local = pending_text.strip()
                nonlocal_parts(pending_kind, parts_local)
            pending_kind = None
            pending_text = ""

        def nonlocal_parts(kind: str, content: str) -> None:
            nonlocal parts
            parts += f"<{kind}>{content}</{kind}>"

        for entry in items:
            text = entry["text"]
            small_kind: str | None = None
            if em >= 4.0 and entry["size"] <= 0.8 * em:
                if entry["cy"] <= main_cy - 0.08 * em:
                    small_kind = "sup"
                elif entry["cy"] >= main_cy + 0.10 * em:
                    small_kind = "sub"
            if small_kind is not None:
                if pending_kind is not None and pending_kind != small_kind:
                    flush_pending()
                if (
                    pending_kind is not None
                    and prev_x1 is not None
                    and entry["x0"] - prev_x1 > max(0.35 * em, 1.5)
                ):
                    flush_pending()
                if pending_kind is None:
                    pending_kind = small_kind
                pending_text += text.strip()
                prev_x1 = max(prev_x1 or entry["x1"], entry["x1"])
                continue
            flush_pending()
            if prev_x1 is not None:
                gap = entry["x0"] - prev_x1
                if (
                    gap > max(0.12 * em, 0.35)
                    and not parts.endswith(" ")
                    and not text.startswith(" ")
                ):
                    parts += " "
            parts += text
            prev_x1 = max(prev_x1 or entry["x1"], entry["x1"])
        flush_pending()
        cleaned = re.sub(r"[ \t]+", " ", parts).strip()
        if cleaned:
            lines.append(cleaned)
            soft_flags.append(any(bool(item.get("soft")) for item in items))

    joined = ""
    prev_soft = False
    for idx, line in enumerate(lines):
        if not joined:
            joined = line
        elif prev_soft:
            joined = joined + line
        elif joined.endswith("-") and (line[:1].islower() or line[:1].isdigit()):
            joined = joined[:-1] + line
        else:
            joined = joined + " " + line
        prev_soft = soft_flags[idx]

    rects = [Rect(e["x0"], e["y0"], e["x1"], e["y1"]) for e in prepared]
    weight_items = [
        (float(e["size"]), max(1, len(str(e["text"]).strip()))) for e in prepared if e["size"] > 0
    ]
    median_size = _weighted_median_size(weight_items)
    return joined, Rect.from_union(rects), median_size

_MATH_SYMBOLS = set("=+-−×÷±≤≥≠≈∑∏∫√∞∂∇^_{}[]()<>|/\\")


def _looks_like_formula(text: str) -> bool:
    """Conservative detector for standalone math/formula blocks."""
    stripped = (text or "").strip()
    if not stripped or len(stripped) > 240:
        return False
    letters = sum(1 for ch in stripped if ch.isalpha() and ord(ch) < 0x4E00)
    math_count = sum(1 for ch in stripped if ch in _MATH_SYMBOLS or ch.isdigit())
    return (
        math_count >= 3
        and letters <= max(8, int(len(stripped) * 0.35))
        and any(op in stripped for op in ("=", "^", "_", "∫", "√", "∑"))
    )


def _provider_page_dims(
    structured_rows: list[dict[str, Any]],
) -> dict[int, tuple[float, float]]:
    dims: dict[int, tuple[float, float]] = {}
    for row in structured_rows:
        try:
            page = int(row["page"])
            w = float(row["page_width"])
            h = float(row["page_height"])
        except (KeyError, TypeError, ValueError):
            continue
        if w > 0 and h > 0:
            dims.setdefault(page, (w, h))
    return dims


def _pdf_page_sizes(pdf_path: Path | None) -> dict[int, tuple[float, float]]:
    if pdf_path is None or not pdf_path.is_file():
        return {}
    try:
        from paperforge_ocr.pdf import get_pdf_backend
    except Exception:
        return {}
    sizes: dict[int, tuple[float, float]] = {}
    try:
        with get_pdf_backend("pdfium").open(pdf_path) as handle:
            for i in range(handle.page_count):
                w, h = handle.page_size(i)
                sizes[i + 1] = (float(w), float(h))
    except Exception:
        return sizes
    return sizes


def _bbox_to_rect(
    bbox: dict[str, Any],
    *,
    page_pt: tuple[float, float],
    provider_dims: tuple[float, float] | None,
) -> Rect:
    x0, y0, x1, y1 = (float(bbox[k]) for k in ("x0", "y0", "x1", "y1"))
    space = bbox.get("space", "provider")
    if space == "page_normalized":
        w, h = page_pt
        return Rect(x0 * w, y0 * h, x1 * w, y1 * h)
    if space == "pdf_user":
        return Rect(x0, y0, x1, y1)
    # provider-space coordinates: scale to PDF points using page dimensions
    w_pt, h_pt = page_pt
    if provider_dims and provider_dims[0] > 0 and provider_dims[1] > 0:
        pw, ph = provider_dims
        sx, sy = w_pt / pw, h_pt / ph
    else:
        sx = sy = 1.0
    return Rect(x0 * sx, y0 * sy, x1 * sx, y1 * sy)


def _median_span_size(row: dict[str, Any] | None) -> float | None:
    if not row:
        return None
    spans = row.get("span_metadata") or []
    sizes = [float(s.get("size", 0.0)) for s in spans if float(s.get("size", 0.0)) > 0]
    if not sizes:
        return None
    return float(statistics.median(sizes))


def _read_json_file(path: Path) -> dict[str, Any]:
    if not path.is_file():
        return {}
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return {}
    return data if isinstance(data, dict) else {}


def _normalize_block_id(value: Any) -> str:
    text = str(value or "")
    return text.rsplit(":", 1)[-1] if ":" in text else text


def _caption_label(kind: str, item: dict[str, Any]) -> str:
    number = item.get("figure_number") if kind == "figure" else item.get("table_number")
    if number is None:
        number = item.get("number")
    if number is not None and str(number).strip():
        return f"{'Figure' if kind == 'figure' else 'Table'} {number}"
    caption = str(item.get("caption_text") or item.get("caption") or "")
    match = re.match(r"^\s*((?:fig(?:ure)?\.?|table)\s*[A-Za-z0-9一二三四五六七八九十]+)", caption, re.IGNORECASE)
    return match.group(1) if match else ""


def _float_metadata(
    root: Path, resolved: dict[str, Any]
) -> tuple[dict[str, tuple[str, int, str]], dict[str, str], set[str], dict[str, str]]:
    """Collect figure/table ownership metadata from resolved doc + inventories."""
    float_assets: dict[str, tuple[str, int, str]] = {}
    caption_owners: dict[str, str] = {}
    inner_ids: set[str] = set()
    caption_labels: dict[str, str] = {}

    def add_item(kind: str, item: Any) -> None:
        if not isinstance(item, dict):
            return
        ident = str(item.get("figure_id") or item.get("table_id") or item.get("id") or "")
        page = int(item.get("page") or 0)
        label = str(item.get("caption_text") or item.get("caption") or "")[:80]
        caption_label = _caption_label(kind, item)
        assets = list(item.get("asset_block_ids") or [])
        captions = list(item.get("caption_block_ids") or [])
        legend = item.get("legend_block_id")
        if legend and legend not in captions:
            captions.append(legend)
        for bid in assets:
            float_assets.setdefault(str(bid), (kind, page, label))
        for bid in captions:
            if ident:
                caption_owners.setdefault(str(bid), ident)
            if caption_label:
                caption_labels.setdefault(str(bid), caption_label)
        for bid in item.get("inner_text_block_ids") or []:
            inner_ids.add(str(bid))

    for item in resolved.get("figures") or []:
        add_item("figure", item)
    for item in resolved.get("tables") or []:
        add_item("table", item)

    fig_inv = _read_json_file(root / "derived" / "figure_inventory.json")
    for item in fig_inv.get("matched_figures") or []:
        add_item("figure", item)
    tbl_inv = _read_json_file(root / "derived" / "table_inventory.json")
    for item in tbl_inv.get("tables") or []:
        add_item("table", item)
    return float_assets, caption_owners, inner_ids, caption_labels


def _structure_metadata(root: Path) -> tuple[dict[str, int], dict[str, str]]:
    data = _read_json_file(root / "exports" / "structure-tree.json")
    levels: dict[str, int] = {}
    contexts: dict[str, str] = {}

    def walk(nodes: Any, parent_path: list[str]) -> None:
        if not isinstance(nodes, list):
            return
        for node in nodes:
            if not isinstance(node, dict):
                continue
            title = str(node.get("title") or "").strip()
            heading_bid = _normalize_block_id(node.get("block_id"))
            level = node.get("level")
            current_path = parent_path + ([title] if title else [])
            if heading_bid:
                if isinstance(level, int) and level > 0:
                    levels.setdefault(heading_bid, level)
                contexts.setdefault(heading_bid, " > ".join(parent_path))
            children = node.get("children") or []
            child_ids: set[str] = set()
            for child in children:
                if isinstance(child, dict):
                    for bid in child.get("subtree_block_ids") or []:
                        child_ids.add(_normalize_block_id(bid))
            for bid in node.get("subtree_block_ids") or []:
                norm = _normalize_block_id(bid)
                if not norm or norm == heading_bid or norm in child_ids:
                    continue
                if current_path:
                    contexts.setdefault(norm, " > ".join(current_path))
            for bid in node.get("own_block_ids") or []:
                norm = _normalize_block_id(bid)
                if norm and norm != heading_bid and current_path:
                    contexts.setdefault(norm, " > ".join(current_path))
            walk(children, current_path)

    walk(data.get("nodes"), [])
    return levels, contexts


def _span_emphasis(spans: Sequence[dict[str, Any]]) -> tuple[bool, bool]:
    total = 0
    bold = 0
    italic = 0
    for span in spans:
        if not isinstance(span, dict):
            continue
        weight = len(str(span.get("text") or "").strip())
        if weight <= 0:
            weight = 1
        total += weight
        if span.get("is_bold"):
            bold += weight
        if span.get("is_italic"):
            italic += weight
    if total <= 0:
        return False, False
    return bold >= 0.6 * total, italic >= 0.6 * total


def _quality_warnings(root: Path) -> list[str]:
    readiness = _read_json_file(root / "quality" / "readiness.json")
    warnings: list[str] = []
    user = readiness.get("user_readiness")
    if isinstance(user, dict):
        status = str(user.get("status") or "")
        if status and status.lower() not in ("green", "ok"):
            score = user.get("score")
            warnings.append(f"OCR readiness status is {status}" + (f" (score {score})" if score is not None else ""))
    recommended = readiness.get("recommended_use")
    if isinstance(recommended, dict):
        for use, gate in recommended.items():
            if isinstance(gate, dict) and str(gate.get("status") or "ok").lower() not in ("ok", "green"):
                reasons = ", ".join(str(r) for r in (gate.get("reasons") or []))
                warnings.append(f"OCR readiness gate '{use}' is {gate.get('status')}" + (f": {reasons}" if reasons else ""))
    return warnings


def load_bundle(bundle_dir: Path | str, *, pdf_path: Path | str | None = None) -> LoadedBundle:
    """Load a PaperForge-ocr DocumentBundle into typed blocks + float regions."""
    root = Path(bundle_dir)
    if not root.is_dir():
        raise FileNotFoundError(f"Bundle directory not found: {root}")

    warnings: list[str] = []
    pdf = Path(pdf_path) if pdf_path else None

    resolved_path = root / "derived" / "resolved_document.json"
    structured_path = root / "derived" / "blocks.structured.jsonl"
    evidence_path = root / "evidence" / "document_evidence.json"

    resolved: dict[str, Any] = {}
    if resolved_path.is_file():
        resolved = json.loads(resolved_path.read_text(encoding="utf-8"))
    else:
        warnings.append(f"missing {resolved_path}; falling back to blocks.structured.jsonl")

    structured_rows: list[dict[str, Any]] = []
    if structured_path.is_file():
        with structured_path.open("r", encoding="utf-8") as fh:
            for line in fh:
                line = line.strip()
                if line:
                    structured_rows.append(json.loads(line))
    structured_by_id = {row.get("block_id"): row for row in structured_rows}

    evidence: dict[str, Any] = {}
    if evidence_path.is_file():
        evidence = json.loads(evidence_path.read_text(encoding="utf-8"))
    evidence_pages: dict[int, dict[str, Any]] = {}
    for ev_page in evidence.get("pages", []):
        try:
            page_no = int(ev_page.get("page", 0))
        except (TypeError, ValueError):
            continue
        if page_no > 0:
            evidence_pages[page_no] = ev_page

    page_sizes: dict[int, tuple[float, float]] = {}
    for page_no, ev_page in evidence_pages.items():
        w = float(ev_page.get("page_width_pt") or 0.0)
        h = float(ev_page.get("page_height_pt") or 0.0)
        if w > 0 and h > 0:
            page_sizes[page_no] = (w, h)
    for page_no, size in _pdf_page_sizes(pdf).items():
        page_sizes.setdefault(page_no, size)

    provider_dims = _provider_page_dims(structured_rows)

    raw_blocks: list[dict[str, Any]] = list(resolved.get("blocks") or [])
    if not raw_blocks:
        raw_blocks = [
            {
                "block_id": row.get("block_id"),
                "page": row.get("page"),
                "role": row.get("role", "unknown"),
                "text": row.get("text", ""),
                "bbox": row.get("bbox"),
                "reading_order": row.get("reading_order", row.get("raw_order", 0)),
            }
            for row in structured_rows
            if row.get("block_id")
        ]

    doc_id = str(resolved.get("doc_id") or _manifest_doc_id(root) or root.name)
    float_assets, caption_owners, inner_text_ids, caption_labels = _float_metadata(root, resolved)
    structure_levels, section_contexts = _structure_metadata(root)
    warnings.extend(_quality_warnings(root))

    # Ensure page sizes for every referenced page.
    max_page = max(
        [int(b.get("page") or 0) for b in raw_blocks]
        + [int(f.get("page") or 0) for f in resolved.get("figures") or []]
        + list(page_sizes)
        + [0]
    )
    for page_no in range(1, max_page + 1):
        page_sizes.setdefault(page_no, (595.276, 790.866))

    blocks: list[Block] = []
    for raw in raw_blocks:
        block_id = str(raw.get("block_id") or "")
        if not block_id:
            continue
        row = structured_by_id.get(block_id)
        try:
            page = int(raw.get("page") or (row or {}).get("page") or 1)
        except (TypeError, ValueError):
            continue
        page_pt = page_sizes.get(page, (595.276, 790.866))
        bbox = raw.get("bbox")
        if not isinstance(bbox, dict):
            if row and isinstance(row.get("bbox"), dict):
                # structured jsonl bboxes are plain lists in provider space
                x0, y0, x1, y1 = row["bbox"]
                bbox = {"space": "provider", "x0": x0, "y0": y0, "x1": x1, "y1": y1}
            else:
                continue
        try:
            rect = _bbox_to_rect(
                bbox,
                page_pt=page_pt,
                provider_dims=provider_dims.get(page),
            )
        except (KeyError, TypeError, ValueError):
            continue

        role = str(raw.get("role") or (row or {}).get("role") or "unknown")
        provider_text = _sanitize_text(str(raw.get("text") or (row or {}).get("text") or "")).strip()

        ev_page = evidence_pages.get(page) or {}
        spans = (ev_page.get("spans_by_block") or {}).get(block_id) or []
        evidence_text, evidence_rect, evidence_size = _join_spans(spans, page_size=page_pt)

        text = provider_text
        has_evidence = False
        if evidence_text:
            has_evidence = True
            if evidence_rect is not None and evidence_rect.width > 0 and evidence_rect.height > 0:
                rect = evidence_rect
            if not provider_text:
                text = evidence_text
            else:
                ev_plain = re.sub(r"</?(?:sup|sub)>", "", evidence_text, flags=re.IGNORECASE)
                ratio = len(ev_plain) / max(1, len(provider_text))
                # Evidence span joining reconstructs superscripts/stacked fractions
                # from glyph geometry and can flatten \\frac into stray sub/sup tags;
                # provider OCR keeps LaTeX math, so prefer it when it has math markup.
                provider_has_latex = "$" in provider_text or "\\" in provider_text
                min_ratio = 0.45 if provider_has_latex else 0.75
                if min_ratio <= ratio <= 1.35 and (
                    provider_has_latex
                    or not (
                        "<sup>" in evidence_text.lower()
                        or "<sub>" in evidence_text.lower()
                    )
                ):
                    # Provider OCR text is cleaner prose; evidence supplies geometry.
                    text = provider_text
                else:
                    text = evidence_text
                    if not (0.75 <= ratio <= 1.35):
                        warnings.append(
                            f"block {block_id}: text reconciled from L2 evidence spans "
                            f"(provider={len(provider_text)} chars, "
                            f"evidence={len(ev_plain)} chars)"
                        )
        elif role in TRANSLATE_ROLES and not text:
            warnings.append(f"block {block_id}: translated role has no text")

        font_size = evidence_size or _median_span_size(row) or 10.0
        emphasis_spans = spans or (row or {}).get("span_metadata") or []
        bold, italic = _span_emphasis(emphasis_spans)
        heading_level = raw.get("heading_level")
        if heading_level is None and row:
            heading_level = row.get("heading_level")
        if heading_level is None and block_id in structure_levels:
            heading_level = structure_levels[block_id]
        zone = str(raw.get("zone") or (row or {}).get("zone") or "")
        reading_order = raw.get("reading_order")
        if reading_order is None and row:
            reading_order = row.get("reading_order", row.get("raw_order", 0))
        try:
            reading_order_int = int(reading_order or 0)
        except (TypeError, ValueError):
            reading_order_int = 0

        # Recovery: PDF evidence proves this unknown-role block is a multi-line
        # prose block (not a URL, author affiliation list, or header/footer).
        span_lines = sum(1 for s in spans if str(s.get("text") or "").strip())
        if (
            role == "unknown"
            and len(text.strip()) <= 1200
            and re.match(
                r"^\s*(?:\$\s*\^\s*(?:\{[^}]*\}|[*∗†‡\d])\s*\$|[†‡*∗]|\\dagger|\\ddagger)",
                text,
            )
        ):
            role = "footnote"
            warnings.append(
                f"block {block_id}: promoted unknown role to footnote from marker/size"
            )
        elif (
            role in FLOAT_ROLES
            and role in ("formula", "equation", "display_equation")
            and re.search(r"\\bullet\b|^\s*[•·]", text)
            and re.search(r"[A-Za-z]{3,}", text)
        ):
            role = "body_paragraph"
            warnings.append(
                f"block {block_id}: promoted bullet-list formula to body_paragraph"
            )
        elif role == "unknown" and _looks_like_formula(text):
            role = "formula"
            warnings.append(
                f"block {block_id}: promoted unknown role to formula from L2 evidence"
            )
        elif (
            role == "unknown"
            and len(text.strip()) >= 120
            and span_lines >= 2
            and "doi.org" not in text.lower()
            and "http://" not in text.lower()
            and "https://" not in text.lower()
            and not _looks_like_author_or_affiliation(text)
        ):
            height_ratio = rect.center_y / max(1.0, page_pt[1])
            if 0.04 <= height_ratio <= 0.94:
                role = "body_paragraph"
                warnings.append(
                    f"block {block_id}: promoted unknown role to body_paragraph "
                    f"from L2 evidence ({len(text)} chars, {span_lines} spans)"
                )

        if block_id in inner_text_ids and role not in FLOAT_ROLES and role not in ("figure_caption", "table_caption"):
            role = "figure_inner_text"
            warnings.append(f"block {block_id}: protected as figure_inner_text by OCR metadata")
        owner_id = str(
            raw.get("owner_id")
            or (row or {}).get("owner_id")
            or caption_owners.get(block_id)
            or ""
        )
        blocks.append(
            Block(
                owner_id=owner_id,
                block_id=block_id,
                page=page,
                role=role,
                text=text,
                rect=rect,
                reading_order=reading_order_int,
                heading_level=int(heading_level) if heading_level is not None else None,
                font_size=float(font_size),
                zone=zone,
                has_evidence_spans=has_evidence,
                bold=bold,
                italic=italic,
                caption_label=caption_labels.get(block_id, ""),
                section_context=section_contexts.get(block_id, ""),
            )
        )

    body_sizes = [b.font_size for b in blocks if b.role in BODY_ROLES and b.font_size > 0]
    body_median = statistics.median(body_sizes) if body_sizes else 10.0
    for block in blocks:
        if (
            block.page == 1
            and block.role == "frontmatter_noise"
            and 5 <= len(block.text.strip()) <= 300
            and "\n" not in block.text.strip()
            and "@" not in block.text
            and "http" not in block.text.lower()
            and block.font_size >= max(14.0, 1.45 * body_median)
        ):
            block.role = "paper_title"
            warnings.append(
                f"block {block.block_id}: promoted frontmatter_noise to paper_title "
                f"(font {block.font_size:.1f}pt vs body {body_median:.1f}pt)"
            )

    # On a page with a recognized title, long body-like blocks above the title
    # are metadata/legal notices (e.g. attribution disclaimers), not paper prose.
    title_by_page = {
        block.page: block for block in blocks if block.role == "paper_title"
    }
    for block in blocks:
        title_block = title_by_page.get(block.page)
        if (
            title_block is not None
            and block is not title_block
            and block.zone.upper() == "FRONTMATTER"
            and block.role == "body_paragraph"
            and block.rect.y0 < title_block.rect.y0
        ):
            block.role = "frontmatter_noise"
            warnings.append(
                f"block {block.block_id}: demoted frontmatter body above paper title"
            )

    blocks.sort(key=lambda b: (b.reading_order, b.page, b.rect.y0, b.rect.x0))

    floats: list[FloatRegion] = []
    for raw in resolved.get("blocks") or []:
        block_id = str(raw.get("block_id") or "")
        match = next((b for b in blocks if b.block_id == block_id), None)
        if match is None or match.role not in FLOAT_ROLES:
            continue
        kind = match.role.replace("_asset", "")
        floats.append(
            FloatRegion(
                float_id=block_id,
                kind=kind,
                page=match.page,
                rect=match.rect,
                label=match.text[:80],
            )
        )
    for fig in resolved.get("figures") or []:
        page = fig.get("page")
        if page is None:
            continue
        # Record figure ownership for mapping output even when asset blocks exist.
        for bid in fig.get("asset_block_ids") or []:
            match = next((b for b in blocks if b.block_id == bid), None)
            if match is not None and not any(
                f.kind == "figure" and f.rect.intersection(match.rect) for f in floats
            ):
                floats.append(
                    FloatRegion(
                        float_id=str(fig.get("figure_id") or bid),
                        kind="figure",
                        page=match.page,
                        rect=match.rect,
                        label=str(fig.get("caption_text") or "")[:80],
                    )
                )

    existing_float_ids = {f.float_id for f in floats}
    by_id = {b.block_id: b for b in blocks}
    for bid, (kind, page, label) in float_assets.items():
        if bid in existing_float_ids:
            continue
        match = by_id.get(bid)
        if match is None:
            continue
        if any(f.kind == kind and f.rect.intersection(match.rect) for f in floats):
            continue
        floats.append(
            FloatRegion(
                float_id=bid,
                kind=kind,
                page=page or match.page,
                rect=match.rect,
                label=label,
            )
        )
        existing_float_ids.add(bid)

    return LoadedBundle(
        doc_id=doc_id,
        bundle_dir=root,
        pdf_path=pdf,
        page_sizes=page_sizes,
        blocks=blocks,
        floats=floats,
        warnings=warnings,
    )


def _manifest_doc_id(root: Path) -> str | None:
    manifest = root / "bundle.manifest.json"
    if not manifest.is_file():
        return None
    try:
        data = json.loads(manifest.read_text(encoding="utf-8"))
    except Exception:
        return None
    value = data.get("doc_id")
    return str(value) if value else None
