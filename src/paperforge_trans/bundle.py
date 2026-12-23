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
        if sup_count >= 3:
            sup_parts = [
                part.strip()
                for part in re.split(r"<sup[^>]*>.*?</sup>", text, flags=re.IGNORECASE | re.DOTALL)
                if part.strip()
            ]
            if len(sup_parts) >= 3 and all(len(part) <= 45 for part in sup_parts):
                return True
    if not re.search(r"[.!?。！？]\s", plain):
        md_hits = len(
            re.findall(r"\b(?:MD|PhD|M\.D\.|Ph\.D\.|MPH|MS|MSc|DO|MBBS|DDS|PharmD)\b", plain)
        )
        if md_hits >= 2 and ("•" in plain or "·" in plain or sup_count >= 2):
            return True
    return False


def _norm_alnum_lower(text: str) -> str:
    plain = re.sub(r"</?(?:sup|sub)>", "", text, flags=re.IGNORECASE)
    return "".join(ch.lower() for ch in plain if ch.isalnum())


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
        line_weights = [
            (float(e["size"]), max(1, len(str(e["text"]).strip())))
            for e in items
            if float(e["size"]) > 0
        ]
        em = max(1.0, float(_weighted_median_size(line_weights) or group["size"]))
        main_cys = [
            e["cy"] for e in items if 0.75 * em <= e["size"] <= 1.35 * em
        ]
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
            if em >= 4.0 and entry["size"] <= 0.8 * em and len(text.strip()) <= 24:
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


def _parse_qualified_block_id(value: Any) -> tuple[int | None, str]:
    text = str(value or "").strip()
    if not text:
        return None, ""
    if ":" in text:
        prefix, rest = text.rsplit(":", 1)
        if prefix.startswith(("p", "P")) and prefix[1:].isdigit():
            return int(prefix[1:]), rest
        return None, rest
    return None, text


def _qualify_block_id(page: int, bare_id: str, force_qualify: bool) -> str:
    if force_qualify and page > 0:
        return f"p{page}:{bare_id}"
    return bare_id


def _lookup_page_map(mapping: dict[tuple[int, str], Any], page: int, bare_id: str) -> Any:
    val = mapping.get((page, bare_id))
    if val is not None:
        return val
    return mapping.get((0, bare_id))


def _contains_page_set(items: set[tuple[int, str]], page: int, bare_id: str) -> bool:
    return (page, bare_id) in items or (0, bare_id) in items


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
) -> tuple[
    dict[tuple[int, str], tuple[str, int, str]],
    dict[tuple[int, str], str],
    set[tuple[int, str]],
    dict[tuple[int, str], str],
]:
    """Collect figure/table ownership metadata from resolved doc + inventories."""
    float_assets: dict[tuple[int, str], tuple[str, int, str]] = {}
    caption_owners: dict[tuple[int, str], str] = {}
    inner_ids: set[tuple[int, str]] = set()
    caption_labels: dict[tuple[int, str], str] = {}

    def key_for(bid: Any, item_page: int) -> tuple[int, str]:
        parsed_pg, bare = _parse_qualified_block_id(bid)
        return (parsed_pg if parsed_pg is not None else item_page), bare

    def add_item(kind: str, item: Any) -> None:
        if not isinstance(item, dict):
            return
        ident = str(item.get("figure_id") or item.get("table_id") or item.get("id") or "")
        page = int(item.get("page") or 0)
        legend_page = int(item.get("legend_page") or page)
        label = str(item.get("caption_text") or item.get("caption") or "")[:80]
        caption_label = _caption_label(kind, item)
        assets = list(item.get("asset_block_ids") or [])
        captions = list(item.get("caption_block_ids") or [])
        legend = item.get("legend_block_id")
        if legend and legend not in captions:
            captions.append(legend)
        for bid in assets:
            float_assets.setdefault(key_for(bid, page), (kind, page, label))
        for bid in captions:
            k = key_for(bid, legend_page)
            if ident:
                caption_owners.setdefault(k, ident)
            if caption_label:
                caption_labels.setdefault(k, caption_label)
        for bid in item.get("inner_text_block_ids") or []:
            inner_ids.add(key_for(bid, page))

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


def _structure_metadata(root: Path) -> tuple[dict[tuple[int, str], int], dict[tuple[int, str], str]]:
    data = _read_json_file(root / "exports" / "structure-tree.json")
    levels: dict[tuple[int, str], int] = {}
    contexts: dict[tuple[int, str], str] = {}

    def key_for(bid: Any, fallback_page: int) -> tuple[int, str] | None:
        parsed_pg, bare = _parse_qualified_block_id(bid)
        if not bare:
            return None
        return (parsed_pg if parsed_pg is not None else fallback_page), bare

    def walk(nodes: Any, parent_path: list[str]) -> None:
        if not isinstance(nodes, list):
            return
        for node in nodes:
            if not isinstance(node, dict):
                continue
            title = str(node.get("title") or "").strip()
            node_page = int(node.get("page") or 0)
            heading_key = key_for(node.get("block_id"), node_page)
            level = node.get("level")
            current_path = parent_path + ([title] if title else [])
            if heading_key is not None:
                if isinstance(level, int) and level > 0:
                    levels.setdefault(heading_key, level)
                contexts.setdefault(heading_key, " > ".join(parent_path))
            children = node.get("children") or []
            child_keys: set[tuple[int, str]] = set()
            for child in children:
                if isinstance(child, dict):
                    child_page = int(child.get("page") or 0)
                    for bid in child.get("subtree_block_ids") or []:
                        ck = key_for(bid, child_page)
                        if ck is not None:
                            child_keys.add(ck)
            for bid in node.get("subtree_block_ids") or []:
                k = key_for(bid, node_page)
                if k is None or k == heading_key or k in child_keys:
                    continue
                if current_path:
                    contexts.setdefault(k, " > ".join(current_path))
            for bid in node.get("own_block_ids") or []:
                k = key_for(bid, node_page)
                if k is not None and k != heading_key and current_path:
                    contexts.setdefault(k, " > ".join(current_path))
            walk(children, current_path)

    walk(data.get("nodes"), [])
    return levels, contexts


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
    structured_by_page_id: dict[tuple[int, str], dict[str, Any]] = {}
    structured_by_id: dict[str, dict[str, Any]] = {}
    for row in structured_rows:
        bid = row.get("block_id")
        if not bid:
            continue
        parsed_pg, bare = _parse_qualified_block_id(bid)
        pg = parsed_pg if parsed_pg is not None else int(row.get("page") or 0)
        structured_by_page_id[(pg, bare)] = row
        structured_by_id.setdefault(bare, row)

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

    # Ensure page sizes for every referenced page.
    max_page = max(
        [int(b.get("page") or 0) for b in raw_blocks]
        + [int(f.get("page") or 0) for f in resolved.get("figures") or []]
        + list(page_sizes)
        + [0]
    )
    for page_no in range(1, max_page + 1):
        page_sizes.setdefault(page_no, (595.276, 790.866))

    seen_pages_by_bare: dict[str, int] = {}
    has_page_local_id_collisions = False
    for raw in raw_blocks:
        raw_bid = str(raw.get("block_id") or "")
        if not raw_bid:
            continue
        parsed_pg, bare = _parse_qualified_block_id(raw_bid)
        if parsed_pg is not None:
            continue
        pg = int(raw.get("page") or 0)
        if bare in seen_pages_by_bare and seen_pages_by_bare[bare] != pg:
            has_page_local_id_collisions = True
            break
        seen_pages_by_bare.setdefault(bare, pg)

    blocks: list[Block] = []
    block_evidence_texts: dict[str, str] = {}
    block_provider_texts: dict[str, str] = {}
    for raw in raw_blocks:
        raw_block_id = str(raw.get("block_id") or "")
        if not raw_block_id:
            continue
        parsed_pg, bare_id = _parse_qualified_block_id(raw_block_id)
        raw_page = parsed_pg if parsed_pg is not None else (
            int(raw["page"]) if raw.get("page") else None
        )
        row = (
            structured_by_page_id.get((raw_page, bare_id))
            if raw_page is not None
            else None
        )
        if row is None and not has_page_local_id_collisions:
            row = structured_by_id.get(bare_id)
        try:
            page = parsed_pg if parsed_pg is not None else int(raw.get("page") or (row or {}).get("page") or 1)
        except (TypeError, ValueError):
            continue
        block_id = _qualify_block_id(page, bare_id, has_page_local_id_collisions)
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
        spans_map = ev_page.get("spans_by_block") or {}
        spans = (
            spans_map.get(raw_block_id)
            or spans_map.get(bare_id)
            or spans_map.get(block_id)
            or []
        )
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
        heading_level = raw.get("heading_level")
        if heading_level is None and row:
            heading_level = row.get("heading_level")
        if heading_level is None:
            heading_level = _lookup_page_map(structure_levels, page, bare_id)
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
            and not (
                page == 1
                and any(
                    other.role == "frontmatter_noise"
                    and abs(other.font_size - font_size) <= 0.5
                    and abs(other.rect.y0 - rect.y0) <= 18.0
                    for other in blocks
                )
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

        if _contains_page_set(inner_text_ids, page, bare_id) and role not in FLOAT_ROLES and role not in ("figure_caption", "table_caption"):
            role = "figure_inner_text"
            warnings.append(f"block {block_id}: protected as figure_inner_text by OCR metadata")
        owner_id = str(
            raw.get("owner_id")
            or (row or {}).get("owner_id")
            or _lookup_page_map(caption_owners, page, bare_id)
            or ""
        )
        block_evidence_texts[block_id] = evidence_text
        block_provider_texts[block_id] = provider_text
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
                caption_label=_lookup_page_map(caption_labels, page, bare_id) or "",
                section_context=_lookup_page_map(section_contexts, page, bare_id) or "",
            )
        )

    if len(blocks) >= 2:
        order_idx = sorted(
            range(len(blocks)),
            key=lambda i: (blocks[i].reading_order, blocks[i].page, blocks[i].rect.y0, blocks[i].rect.x0),
        )
        for prev_idx, next_idx in zip(order_idx, order_idx[1:], strict=False):
            prev = blocks[prev_idx]
            nxt = blocks[next_idx]
            if not (
                prev.page == nxt.page
                and prev.role == "body_paragraph"
                and prev.has_evidence_spans
                and not block_provider_texts.get(nxt.block_id)
                and nxt.has_evidence_spans
                and nxt.role in ("unknown", "body_paragraph")
            ):
                continue
            prev_prov = block_provider_texts.get(prev.block_id, "")
            prev_ev = block_evidence_texts.get(prev.block_id, "")
            next_ev = block_evidence_texts.get(nxt.block_id, "")
            if not prev_prov or not prev_ev or not next_ev:
                continue
            prev_prov_norm = _norm_alnum_lower(prev_prov)
            prev_ev_norm = _norm_alnum_lower(prev_ev)
            next_ev_norm = _norm_alnum_lower(next_ev)
            if len(next_ev_norm) < 8 or len(prev_prov_norm) <= len(prev_ev_norm):
                continue
            tail_probe = next_ev_norm[-32:]
            head_probe = next_ev_norm[:24]
            if prev_prov_norm.endswith(tail_probe) or (
                len(head_probe) >= 12
                and head_probe in prev_prov_norm
                and head_probe not in prev_ev_norm
            ):
                prev.text = prev_ev
                was_unknown = nxt.role == "unknown"
                if was_unknown:
                    nxt.role = "body_paragraph"
                warnings.append(
                    f"block {prev.block_id}: split OCR-merged continuation into {nxt.block_id} from L2 evidence"
                )

    body_sizes = [b.font_size for b in blocks if b.role in BODY_ROLES and b.font_size > 0]
    body_median = statistics.median(body_sizes) if body_sizes else 10.0
    for block in blocks:
        trimmed = block.text.strip()
        if (
            block.page <= 2
            and block.role == "frontmatter_noise"
            and 5 <= len(trimmed) <= 300
            and len(trimmed.splitlines()) <= 4
            and "@" not in block.text
            and "http" not in block.text.lower()
            and block.font_size >= max(12.0, 1.35 * body_median)
            and (block.page == 1 or len(trimmed) >= 20)
        ):
            if "\n" in trimmed:
                block.text = " ".join(
                    line.strip() for line in trimmed.splitlines() if line.strip()
                )
            block.role = "paper_title"
            warnings.append(
                f"block {block.block_id}: promoted frontmatter_noise to paper_title "
                f"(font {block.font_size:.1f}pt vs body {body_median:.1f}pt)"
            )
        if (
            block.page == 1
            and block.role == "body_paragraph"
            and block.zone.upper() == "FRONTMATTER"
            and _looks_like_author_or_affiliation(block.text)
        ):
            block.role = "frontmatter_noise"
            warnings.append(
                f"block {block.block_id}: demoted frontmatter author line to frontmatter_noise"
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

    by_id = {b.block_id: b for b in blocks}
    by_page_bare = {
        (b.page, _parse_qualified_block_id(b.block_id)[1]): b for b in blocks
    }

    def resolve_block(pg: int, bid: str) -> Block | None:
        if bid in by_id:
            return by_id[bid]
        parsed_pg, bare = _parse_qualified_block_id(bid)
        lookup_pg = parsed_pg if parsed_pg is not None else pg
        return by_page_bare.get((lookup_pg, bare))

    floats: list[FloatRegion] = []
    for raw in resolved.get("blocks") or []:
        raw_bid = str(raw.get("block_id") or "")
        raw_pg = int(raw.get("page") or 0)
        match = resolve_block(raw_pg, raw_bid)
        if match is None or match.role not in FLOAT_ROLES:
            continue
        kind = match.role.replace("_asset", "")
        floats.append(
            FloatRegion(
                float_id=match.block_id,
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
        fig_pg = int(page)
        # Record figure ownership for mapping output even when asset blocks exist.
        for bid in fig.get("asset_block_ids") or []:
            match = resolve_block(fig_pg, str(bid))
            if match is not None and not any(
                f.page == match.page and f.kind == "figure" and f.rect.intersection(match.rect)
                for f in floats
            ):
                floats.append(
                    FloatRegion(
                        float_id=str(fig.get("figure_id") or match.block_id),
                        kind="figure",
                        page=match.page,
                        rect=match.rect,
                        label=str(fig.get("caption_text") or "")[:80],
                    )
                )

    existing_float_ids = {f.float_id for f in floats}
    for (asset_pg, bare_bid), (kind, page, label) in float_assets.items():
        lookup_pg = asset_pg if asset_pg > 0 else page
        match = resolve_block(lookup_pg, bare_bid)
        if match is None or match.block_id in existing_float_ids:
            continue
        if any(
            f.page == match.page and f.kind == kind and f.rect.intersection(match.rect)
            for f in floats
        ):
            continue
        floats.append(
            FloatRegion(
                float_id=match.block_id,
                kind=kind,
                page=page or match.page,
                rect=match.rect,
                label=label,
            )
        )
        existing_float_ids.add(match.block_id)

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
