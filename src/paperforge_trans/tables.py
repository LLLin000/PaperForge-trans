"""Robust table structure recovery for layout-preserving translation.

PaddleOCR returns table HTML (with rowspan/colspan) but no per-cell geometry.
PaperForge-trans needs cell rectangles in PDF display coordinates to erase and
re-typeset individual cells without touching table rules or other floats.

This module combines three independent signals:

1. PaddleOCR table HTML: cell text and logical grid.
2. PaperForge-ocr PDF word evidence: word boxes, reading lines, row bands.
3. PaperForge-ocr vector layout: real table rules when present.

The recovered grid is used only when it is geometrically coherent; callers can
fall back to the original table on low-confidence results.
"""

from __future__ import annotations

import json
import math
import re
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from difflib import SequenceMatcher
from html.parser import HTMLParser
from pathlib import Path
from typing import Any

from .mathrich import protect_math, restore_math
from .models import Rect

# Keep matching tokens deliberately simple: letters and decimal numbers.
# Joining "1.Molecular", "P.aeruginosa" or "GEN+MEL" into one token makes the
# HTML text disagree with PDF word segmentation; splitting both sides is what
# makes cross-journal alignment stable.
_TOKEN_RE = re.compile(r"[a-z]+|\d+(?:\.\d+)?|[\u3400-\u9fff]+")
_DASHES_RE = re.compile(r"[–—−‐‑‒]")
_TAG_RE = re.compile(r"</?(?:sup|sub)>", re.IGNORECASE)
_CTRL_RE = re.compile(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]")


# ---------------------------------------------------------------------------
# HTML table parsing
# ---------------------------------------------------------------------------


@dataclass(slots=True)
class TableCell:
    row: int
    col: int
    rowspan: int = 1
    colspan: int = 1
    text: str = ""
    header: bool = False

    @property
    def key(self) -> tuple[int, int]:
        return (self.row, self.col)

    @property
    def row_end(self) -> int:
        return self.row + self.rowspan

    @property
    def col_end(self) -> int:
        return self.col + self.colspan

    def to_dict(self) -> dict[str, Any]:
        return {
            "row": self.row,
            "col": self.col,
            "rowspan": self.rowspan,
            "colspan": self.colspan,
            "text": self.text,
            "header": self.header,
        }


@dataclass(slots=True)
class TableGrid:
    rows: int
    cols: int
    cells: list[TableCell]
    html: str = ""
    parse_warnings: list[str] = field(default_factory=list)
    _by_key: dict[tuple[int, int], TableCell] = field(default_factory=dict, init=False)
    _occupancy: dict[tuple[int, int], TableCell] = field(default_factory=dict, init=False)

    def __post_init__(self) -> None:
        self._by_key = {}
        self._occupancy = {}
        for cell in self.cells:
            self._by_key[cell.key] = cell
            for r in range(cell.row, min(self.rows, cell.row_end)):
                for c in range(cell.col, min(self.cols, cell.col_end)):
                    self._occupancy.setdefault((r, c), cell)

    def cell_at(self, row: int, col: int) -> TableCell | None:
        return self._occupancy.get((row, col))

    def anchored_cells(self) -> list[TableCell]:
        return list(self.cells)

    def row_cells(self, row: int) -> list[TableCell]:
        cells = [c for c in self.cells if c.row == row and c.rowspan == 1]
        # rowspan cells anchored above still occupy this row; don't add them to
        # row-level token style matching, but keep order stable.
        return sorted(cells, key=lambda c: c.col)

    def iter_occupied(self) -> list[tuple[int, int, TableCell | None]]:
        out: list[tuple[int, int, TableCell | None]] = []
        for r in range(self.rows):
            for c in range(self.cols):
                out.append((r, c, self._occupancy.get((r, c))))
        return out


class _TableParser(HTMLParser):
    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.rows: list[list[dict[str, Any]]] = []
        self._current_row: list[dict[str, Any]] | None = None
        self._current_cell: dict[str, Any] | None = None
        self._table_depth = 0
        self.errors: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        t = tag.lower()
        attr = {k.lower(): v for k, v in attrs}
        if t == "table":
            self._table_depth += 1
            if self._table_depth > 1:
                self.errors.append("nested table flattened")
            return
        if self._table_depth != 1:
            return
        if t == "tr":
            self._finish_row()
            self._current_row = []
            return
        if t in ("td", "th"):
            self._finish_cell()
            if self._current_row is None:
                self._current_row = []
            self._current_cell = {
                "text": "",
                "rowspan": _span(attr.get("rowspan")),
                "colspan": _span(attr.get("colspan")),
                "header": t == "th" or "header" in attr,
            }
            return
        if t == "br" and self._current_cell is not None:
            self._current_cell["text"] += " "
            return
        if t in ("sup", "sub") and self._current_cell is not None:
            self._current_cell["text"] += f"<{t}>"
            return

    def handle_startendtag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        self.handle_starttag(tag, attrs)
        if tag.lower() in ("sup", "sub"):
            self.handle_endtag(tag)

    def handle_endtag(self, tag: str) -> None:
        t = tag.lower()
        if t == "table":
            self._finish_cell()
            self._finish_row()
            self._table_depth = max(0, self._table_depth - 1)
            return
        if self._table_depth != 1:
            return
        if t in ("td", "th"):
            self._finish_cell()
            return
        if t == "tr":
            self._finish_cell()
            self._finish_row()
            return
        if t in ("sup", "sub") and self._current_cell is not None:
            self._current_cell["text"] += f"</{t}>"

    def handle_data(self, data: str) -> None:
        if self._table_depth == 1 and self._current_cell is not None:
            self._current_cell["text"] += data

    def _finish_cell(self) -> None:
        if self._current_cell is None:
            return
        if self._current_row is None:
            self._current_row = []
        self._current_row.append(self._current_cell)
        self._current_cell = None

    def _finish_row(self) -> None:
        self._finish_cell()
        if self._current_row is not None:
            self.rows.append(self._current_row)
            self._current_row = None


def _span(value: str | None) -> int:
    try:
        n = int(str(value or "1").strip())
    except (TypeError, ValueError):
        return 1
    return max(1, min(n, 100))


def clean_cell_text(text: str) -> str:
    text = _CTRL_RE.sub("", str(text or ""))
    # Preserve inline math and sup/sub tags, collapse layout whitespace.
    text = re.sub(r"[ \t\f\v]+", " ", text)
    text = re.sub(r"\s*\n\s*", " ", text)
    return text.strip()


@dataclass(slots=True)
class TableAsset:
    """One table discovered inside a PaperForge-ocr bundle."""

    table_id: str
    page: int
    bbox: Rect
    html: str
    caption: str = ""
    source: str = "resolved"

    def to_dict(self) -> dict[str, Any]:
        return {
            "table_id": self.table_id,
            "page": self.page,
            "bbox": self.bbox.to_list(),
            "caption": self.caption,
            "source": self.source,
            "html_chars": len(self.html),
        }


def _read_json(path: Path) -> dict[str, Any]:
    if not path.is_file():
        return {}
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return {}
    return data if isinstance(data, dict) else {}


def load_table_assets(
    bundle_dir: Path | str,
    pdf_path: Path | str | None = None,
) -> list[TableAsset]:
    """Collect table assets from resolved blocks + table inventory.

    Resolved table blocks are authoritative because they retain the OCR HTML
    even when L2 evidence overwrites block text later in trans. Inventory rows
    fill gaps (e.g. tables whose block text was lost) without inventing tables
    from empty candidates.
    """
    root = Path(bundle_dir)
    resolved = _read_json(root / "derived" / "resolved_document.json")
    inventory = _read_json(root / "derived" / "table_inventory.json")
    structured_path = root / "derived" / "blocks.structured.jsonl"
    provider_dims: dict[int, tuple[float, float]] = {}
    if structured_path.is_file():
        for line in structured_path.read_text(encoding="utf-8").splitlines():
            try:
                row = json.loads(line)
            except Exception:
                continue
            page = row.get("page")
            pw = row.get("page_width")
            ph = row.get("page_height")
            if page and pw and ph:
                provider_dims[int(page)] = (float(pw), float(ph))
    raw_doc = _read_json(root / "raw" / "raw_document.json")
    for rp in raw_doc.get("pages") or []:
        if rp.get("width") and rp.get("height"):
            provider_dims.setdefault(
                int(rp.get("page") or 0), (float(rp["width"]), float(rp["height"]))
            )
    evidence = _read_json(root / "evidence" / "document_evidence.json")
    page_sizes: dict[int, tuple[float, float]] = {}
    for ep in evidence.get("pages") or []:
        w = float(ep.get("page_width_pt") or 0)
        h = float(ep.get("page_height_pt") or 0)
        if w > 0 and h > 0:
            page_sizes[int(ep.get("page") or 0)] = (w, h)
    if pdf_path and Path(pdf_path).is_file():
        try:
            from paperforge_ocr.pdf import get_pdf_backend

            with get_pdf_backend("pdfium").open(Path(pdf_path)) as handle:
                for i in range(handle.page_count):
                    w, h = handle.page_size(i)
                    page_sizes.setdefault(i + 1, (float(w), float(h)))
        except Exception:
            pass

    def to_pdf_rect(raw_bbox: Any, page: int) -> Rect | None:
        if not isinstance(raw_bbox, dict):
            return None
        try:
            x0 = float(raw_bbox["x0"])
            y0 = float(raw_bbox["y0"])
            x1 = float(raw_bbox["x1"])
            y1 = float(raw_bbox["y1"])
        except (KeyError, TypeError, ValueError):
            return None
        space = str(raw_bbox.get("space") or "provider")
        pw, ph = page_sizes.get(page, (595.276, 790.866))
        if space == "page_normalized":
            return Rect(x0 * pw, y0 * ph, x1 * pw, y1 * ph)
        if space == "pdf_user":
            return Rect(x0, y0, x1, y1)
        pdims = provider_dims.get(page)
        if pdims:
            sx, sy = pw / max(1.0, pdims[0]), ph / max(1.0, pdims[1])
            return Rect(x0 * sx, y0 * sy, x1 * sx, y1 * sy)
        return Rect(x0, y0, x1, y1)

    # Index inventory tables by page for HTML fallback.
    inv_by_page: dict[int, list[dict[str, Any]]] = defaultdict(list)
    for item in inventory.get("tables") or []:
        if isinstance(item, dict):
            inv_by_page[int(item.get("asset_page") or item.get("page") or 0)].append(item)

    resolved_tables_by_block: dict[tuple[int, str], dict[str, Any]] = {}
    for item in resolved.get("tables") or []:
        if not isinstance(item, dict):
            continue
        page = int(item.get("page") or 0)
        for bid in item.get("asset_block_ids") or []:
            resolved_tables_by_block[(page, str(bid))] = item

    assets: list[TableAsset] = []
    seen: set[tuple[int, int, int, int]] = set()

    def add(asset: TableAsset) -> None:
        key = (
            asset.page,
            int(round(asset.bbox.x0 / 3)),
            int(round(asset.bbox.y0 / 3)),
            int(round(asset.bbox.x1 / 3)),
        )
        if key in seen:
            return
        seen.add(key)
        assets.append(asset)

    for block in resolved.get("blocks") or []:
        if not isinstance(block, dict):
            continue
        role = str(block.get("role") or "")
        if role not in ("table_asset", "table_html"):
            continue
        page = int(block.get("page") or 0)
        if page <= 0:
            continue
        rect = to_pdf_rect(block.get("bbox"), page)
        if rect is None:
            continue
        bid = str(block.get("block_id") or f"p{page}_table")
        html = str(block.get("text") or "")
        if "<table" not in html.lower():
            meta = resolved_tables_by_block.get((page, bid), {})
            html = str(meta.get("html_content") or "")
        if "<table" not in html.lower():
            for inv in inv_by_page.get(page, []):
                if bid in {str(x) for x in (inv.get("asset_block_ids") or [])}:
                    html = str(inv.get("html_content") or inv.get("assistive_text") or "")
                    break
        meta = resolved_tables_by_block.get((page, bid), {})
        caption = str(meta.get("caption_text") or "")
        add(
            TableAsset(
                table_id=bid,
                page=page,
                bbox=rect,
                html=html,
                caption=caption,
                source="resolved_block",
            )
        )

    # Inventory-only tables with real HTML that resolved blocks did not expose.
    for item in inventory.get("tables") or []:
        if not isinstance(item, dict):
            continue
        html = str(item.get("html_content") or item.get("assistive_text") or "")
        if "<table" not in html.lower():
            continue
        page = int(item.get("asset_page") or item.get("page") or 0)
        bbox = item.get("asset_bbox")
        if not page or not bbox or len(bbox) != 4:
            continue
        rect = to_pdf_rect(
            {"space": "provider", "x0": bbox[0], "y0": bbox[1], "x1": bbox[2], "y1": bbox[3]},
            page,
        )
        if rect is None:
            continue
        add(
            TableAsset(
                table_id=str(item.get("table_id") or item.get("asset_block_id") or f"p{page}_inv"),
                page=page,
                bbox=rect,
                html=html,
                caption=str(item.get("caption_text") or ""),
                source="inventory",
            )
        )
    return assets


def _merge_duplicate_header_cells(
    raw_rows: list[list[dict[str, Any]]],
) -> list[list[dict[str, Any]]]:
    """Collapse adjacent repeated labels in header rows into colspan cells.

    PaddleOCR sometimes repeats a merged header label into every covered cell
    (e.g. two adjacent "Arthroscopic" cells where the journal printed one
    spanning header). Merging only *adjacent identical* cells in the first two
    rows fixes the geometry without touching genuinely repeated data values.
    """
    out: list[list[dict[str, Any]]] = []
    for r, row in enumerate(raw_rows):
        if r >= 2 or len(row) < 2:
            out.append(row)
            continue
        merged: list[dict[str, Any]] = []
        for raw in row:
            if merged:
                prev = merged[-1]
                prev_text = clean_cell_text(prev.get("text") or "").lower()
                cur_text = clean_cell_text(raw.get("text") or "").lower()
                if (
                    prev_text
                    and prev_text == cur_text
                    and int(prev.get("colspan") or 1) == 1
                    and int(raw.get("colspan") or 1) == 1
                    and int(prev.get("rowspan") or 1) == int(raw.get("rowspan") or 1)
                ):
                    prev = dict(prev)
                    prev["colspan"] = 2
                    merged[-1] = prev
                    continue
            merged.append(raw)
        out.append(merged)
    return out


def parse_table_html(html: str) -> TableGrid:
    """Parse PaddleOCR table HTML into a logical grid with span resolution."""
    parser = _TableParser()
    try:
        parser.feed(str(html or ""))
        parser.close()
        parser._finish_cell()
        parser._finish_row()
    except Exception as exc:  # pragma: no cover - defensive around exotic HTML
        parser.errors.append(f"html parse failed: {exc}")

    raw_rows = _merge_duplicate_header_cells(parser.rows)
    occupied: dict[tuple[int, int], bool] = {}
    cells: list[TableCell] = []
    max_col = 0
    for r, row in enumerate(raw_rows):
        col = 0
        for raw in row:
            while occupied.get((r, col)):
                col += 1
            rs = int(raw.get("rowspan") or 1)
            cs = int(raw.get("colspan") or 1)
            text = clean_cell_text(raw.get("text") or "")
            cell = TableCell(
                row=r,
                col=col,
                rowspan=rs,
                colspan=cs,
                text=text,
                header=bool(raw.get("header")),
            )
            cells.append(cell)
            for rr in range(r, r + rs):
                for cc in range(col, col + cs):
                    occupied[(rr, cc)] = True
            col += cs
            max_col = max(max_col, col)

    n_rows = max([len(raw_rows)] + [c.row_end for c in cells] + [0])
    n_cols = max([max_col] + [c.col_end for c in cells] + [0])
    # PaddleOCR occasionally appends a phantom trailing column of empty cells.
    # Drop it only when no non-empty cell occupies that column.
    while n_cols > 1:
        last = n_cols - 1
        occupied_nonempty = any(
            c.col <= last < c.col_end and c.text.strip() for c in cells
        )
        if occupied_nonempty:
            break
        n_cols -= 1
    rows_with_cells = len([row for row in raw_rows if row])
    warnings = list(parser.errors)
    if n_rows == 0 or n_cols == 0:
        warnings.append("empty table grid")
    if rows_with_cells and n_rows != len(raw_rows):
        warnings.append("rowspan extends grid beyond HTML rows")
    return TableGrid(
        rows=n_rows,
        cols=n_cols,
        cells=cells,
        html=str(html or ""),
        parse_warnings=warnings,
    )


# ---------------------------------------------------------------------------
# Text normalization / matching
# ---------------------------------------------------------------------------


def rich_cell_text(text: str) -> str:
    """Convert inline LaTeX math to rich Unicode while preserving text."""
    if not text:
        return ""
    protected, tokens = protect_math(text)
    if not tokens:
        return protected
    return restore_math(protected, tokens)


def match_tokens(text: str) -> list[str]:
    """Normalize cell text to lowercase tokens used for geometry matching."""
    rich = rich_cell_text(text)
    plain = _TAG_RE.sub("", rich)
    plain = _DASHES_RE.sub("-", plain)
    plain = plain.lower().replace("×", "x").replace("−", "-")
    return _TOKEN_RE.findall(plain)


def _tokenize_plain(text: str) -> list[str]:
    plain = _DASHES_RE.sub("-", str(text or ""))
    plain = plain.lower().replace("×", "x").replace("−", "-")
    return _TOKEN_RE.findall(plain)


# ---------------------------------------------------------------------------
# PDF evidence
# ---------------------------------------------------------------------------


@dataclass(slots=True)
class PdfWord:
    rect: Rect
    text: str


@dataclass(slots=True)
class PdfSpan:
    rect: Rect
    text: str
    direction: tuple[float, float] = (1.0, 0.0)


@dataclass(slots=True)
class PdfToken:
    text: str
    rect: Rect
    word_indices: tuple[int, ...] = ()


@dataclass(slots=True)
class PdfLine:
    rect: Rect
    words: list[PdfWord]
    tokens: list[PdfToken]
    row: int = -1


@dataclass(slots=True)
class PageEvidence:
    page: int
    page_size: tuple[float, float]
    rotation: int
    words: list[PdfWord]
    lines: list[PdfLine]
    h_rules: list[tuple[float, float, float, float]] = field(default_factory=list)
    v_rules: list[tuple[float, float, float, float]] = field(default_factory=list)
    spans: list[PdfSpan] = field(default_factory=list)


def _bbox_rect(bbox: Any) -> Rect:
    return Rect(float(bbox.x0), float(bbox.y0), float(bbox.x1), float(bbox.y1))


def extract_page_evidence(
    pdf_path: Path | str,
    page_no: int,
    *,
    clip: Rect | None = None,
) -> PageEvidence:
    """Read POCR PDF words, visual lines and vector rules for one page."""
    from paperforge_ocr.ir.geometry import BBox, CoordinateSpace
    from paperforge_ocr.pdf import get_pdf_backend

    pdf = Path(pdf_path)
    with get_pdf_backend("pdfium").open(pdf) as handle:
        page_index = max(0, int(page_no) - 1)
        page_w, page_h = (float(v) for v in handle.page_size(page_index))
        rotation = int(handle.page_rotation(page_index) or 0)
        clip_box = None
        if clip is not None:
            clip_box = BBox(clip.x0, clip.y0, clip.x1, clip.y1, CoordinateSpace.PDF_USER)
        words_raw = handle.extract_page_words(page_index, clip=clip_box)
        vectors = handle.extract_page_vectors(page_index)
        spans_raw = handle.extract_page_spans(page_index)
        h_rules: list[tuple[float, float, float, float]] = []
        v_rules: list[tuple[float, float, float, float]] = []
        for rule in vectors.h_rules:
            b = rule.bbox
            h_rules.append((b.x0 * page_w, b.y0 * page_h, b.x1 * page_w, b.y1 * page_h))
        for rule in vectors.v_rules:
            b = rule.bbox
            v_rules.append((b.x0 * page_w, b.y0 * page_h, b.x1 * page_w, b.y1 * page_h))

    words = [PdfWord(_bbox_rect(b), str(t)) for b, t in words_raw if str(t).strip()]
    lines = _build_lines(words)
    spans: list[PdfSpan] = []
    for span in spans_raw:
        if span.bbox is None or not str(span.text or "").strip():
            continue
        direction = span.direction or (1.0, 0.0)
        spans.append(
            PdfSpan(
                rect=_bbox_rect(span.bbox),
                text=str(span.text),
                direction=(float(direction[0]), float(direction[1])),
            )
        )
    return PageEvidence(
        page=int(page_no),
        page_size=(page_w, page_h),
        rotation=rotation,
        words=words,
        lines=lines,
        h_rules=h_rules,
        v_rules=v_rules,
        spans=spans,
    )


def _join_line_words(words: list[PdfWord]) -> tuple[str, list[tuple[int, int, int]]]:
    """Join words into a line string and map char ranges back to word indices."""
    text = ""
    spans: list[tuple[int, int, int]] = []
    prev = ""
    for idx, word in enumerate(words):
        piece = word.text.strip()
        if not piece:
            continue
        need_space = bool(text) and not (
            piece in {".", ",", ";", ":", ")", "]", "}"}
            or prev in {"(", "[", "{", "/", "-", "–", "—", ".", ","}
            or (piece == "%" and prev and prev[-1].isdigit())
        )
        if need_space:
            text += " "
        start = len(text)
        text += piece
        end = len(text)
        spans.append((start, end, idx))
        prev = piece
    return text, spans


def _tokens_for_line(words: list[PdfWord]) -> list[PdfToken]:
    text, spans = _join_line_words(words)
    if not text:
        return []
    normalized = _DASHES_RE.sub("-", text).lower().replace("×", "x").replace("−", "-")
    out: list[PdfToken] = []
    for match in _TOKEN_RE.finditer(normalized):
        lo, hi = match.span()
        token = match.group(0)
        hit = [
            (idx, words[idx].rect)
            for start, end, idx in spans
            if end > lo and start < hi
        ]
        if not hit:
            continue
        rect = Rect.from_union([r for _, r in hit])
        out.append(PdfToken(token, rect, tuple(idx for idx, _ in hit)))
    return out


def _build_lines(words: list[PdfWord]) -> list[PdfLine]:
    if not words:
        return []
    # Dots, commas and other punctuation glyphs have tiny boxes that sit on the
    # baseline; using them in the median collapses the line tolerance and turns
    # every decimal point into its own "line". Ignore micro-glyphs here.
    ordered = sorted(words, key=lambda w: (w.rect.center_y, w.rect.x0))
    groups: list[list[PdfWord]] = []
    anchors: list[float] = []
    sizes: list[float] = []
    for word in ordered:
        cy = word.rect.center_y
        matched = False
        # Check the last few visual lines: punctuation can sort slightly before
        # or after the main run.
        for gi in range(len(groups) - 1, max(-1, len(groups) - 4), -1):
            group_size = max(sizes[gi], word.rect.height, 1.0)
            group_tol = max(1.5, group_size * 0.55)
            if abs(cy - anchors[gi]) <= group_tol:
                groups[gi].append(word)
                if word.rect.height >= max(2.5, 0.7 * sizes[gi]):
                    anchors[gi] = (anchors[gi] + cy) / 2.0
                    sizes[gi] = max(sizes[gi], word.rect.height)
                matched = True
                break
        if not matched:
            groups.append([word])
            anchors.append(cy)
            sizes.append(word.rect.height)
    lines: list[PdfLine] = []
    for group in groups:
        group.sort(key=lambda w: w.rect.x0)
        rect = Rect.from_union([w.rect for w in group])
        lines.append(PdfLine(rect=rect, words=group, tokens=_tokens_for_line(group)))
    lines.sort(key=lambda ln: (ln.rect.y0, ln.rect.x0))
    return lines


# ---------------------------------------------------------------------------
# Grid fitting
# ---------------------------------------------------------------------------


@dataclass(slots=True)
class TableFit:
    grid: TableGrid
    page: int
    bbox: Rect
    row_bounds: list[float]
    col_bounds: list[float]
    cell_rects: dict[tuple[int, int], Rect]
    cell_words: dict[tuple[int, int], list[PdfWord]]
    cell_scores: dict[tuple[int, int], float]
    matched_tokens: int
    total_cell_tokens: int
    covered_word_ratio: float
    method: str
    warnings: list[str] = field(default_factory=list)

    def cell_rect(self, cell: TableCell) -> Rect | None:
        return self.cell_rects.get(cell.key)

    def to_dict(self) -> dict[str, Any]:
        return {
            "page": self.page,
            "bbox": self.bbox.to_list(),
            "rows": self.grid.rows,
            "cols": self.grid.cols,
            "row_bounds": self.row_bounds,
            "col_bounds": self.col_bounds,
            "method": self.method,
            "matched_tokens": self.matched_tokens,
            "total_cell_tokens": self.total_cell_tokens,
            "covered_word_ratio": round(self.covered_word_ratio, 4),
            "warnings": list(self.warnings),
            "cells": [
                {
                    **cell.to_dict(),
                    "rect": _rect_list(self.cell_rects.get(cell.key)),
                    "score": round(self.cell_scores.get(cell.key, 0.0), 4),
                }
                for cell in self.grid.cells
            ],
        }


def _rect_list(rect: Rect | None) -> list[float] | None:
    return rect.to_list() if rect is not None else None


def _cluster_values(values: list[float], tol: float) -> list[float]:
    if not values:
        return []
    vals = sorted(values)
    groups: list[list[float]] = [[vals[0]]]
    for v in vals[1:]:
        if abs(v - groups[-1][-1]) <= tol:
            groups[-1].append(v)
        else:
            groups.append([v])
    return [sum(g) / len(g) for g in groups]


def _rule_rows(
    bbox: Rect,
    h_rules: list[tuple[float, float, float, float]],
) -> list[float]:
    ys: list[float] = []
    for x0, y0, x1, y1 in h_rules:
        cy = (y0 + y1) / 2.0
        if cy < bbox.y0 - 3 or cy > bbox.y1 + 3:
            continue
        if min(x1, bbox.x1) - max(x0, bbox.x0) < 0.3 * bbox.width:
            continue
        ys.append(cy)
    ys = _cluster_values(ys, 2.0)
    return [y for y in ys if bbox.y0 - 3 <= y <= bbox.y1 + 3]


def _rule_cols(
    bbox: Rect,
    v_rules: list[tuple[float, float, float, float]],
) -> list[float]:
    xs: list[float] = []
    for x0, y0, x1, y1 in v_rules:
        cx = (x0 + x1) / 2.0
        if cx < bbox.x0 - 3 or cx > bbox.x1 + 3:
            continue
        if min(y1, bbox.y1) - max(y0, bbox.y0) < 0.3 * bbox.height:
            continue
        xs.append(cx)
    return _cluster_values(xs, 2.0)


def _row_token_lists(grid: TableGrid) -> list[list[str]]:
    out: list[list[str]] = []
    for r in range(grid.rows):
        toks: list[str] = []
        for cell in grid.cells:
            if cell.row != r:
                continue
            toks.extend(match_tokens(cell.text))
        out.append(toks)
    return out


def _assign_lines_to_rows(
    grid: TableGrid,
    lines: list[PdfLine],
    bbox: Rect,
    h_rules: list[float],
) -> tuple[dict[int, list[PdfLine]], list[str]]:
    warnings: list[str] = []
    if not lines:
        return {}, ["no PDF words in table bbox"]
    exact = _exact_rule_bands(bbox, h_rules, grid.rows)
    if exact is not None:
        assigned: dict[int, list[PdfLine]] = defaultdict(list)
        for line in lines:
            row = min(grid.rows - 1, max(0, _bisect_band(exact, line.rect.center_y)))
            assigned[row].append(line)
            line.row = row
        return dict(assigned), warnings

    row_tokens = _row_token_lists(grid)
    # IDF-ish weights: tokens shared by many rows (numbers, "the") matter less.
    df: Counter[str] = Counter()
    for toks in row_tokens:
        for tok in set(toks):
            df[tok] += 1
    n_rows = max(1, grid.rows)
    weight = {tok: math.log(1.0 + n_rows / (1.0 + max(1, count - 1))) for tok, count in df.items()}

    def tok_w(tok: str) -> float:
        return max(0.35, weight.get(tok, 1.0))

    row_w = [sum(tok_w(t) for t in toks) for toks in row_tokens]
    row_counter = [Counter(toks) for toks in row_tokens]
    line_counters = [Counter(t.text for t in line.tokens) for line in lines]

    def group_score(row: int, start: int, end: int) -> float:
        if end <= start:
            return -0.35
        rc = row_counter[row]
        matched = 0.0
        unmatched = 0.0
        line_total = 0.0
        for idx in range(start, end):
            lc = line_counters[idx]
            for tok, cnt in lc.items():
                w = tok_w(tok)
                use = min(cnt, rc.get(tok, 0))
                # Avoid double-counting repeated tokens across lines.
                matched += use * w
                line_total += cnt * w
                if use == 0:
                    unmatched += cnt * w
        denom = max(1.0, row_w[row])
        recall = min(1.0, matched / denom)
        precision = matched / max(1.0, line_total) if line_total else 0.0
        # Reward precision/recall balance; strongly penalize dumping
        # unrelated lines into a row.
        score = 1.4 * recall + 0.5 * precision - 0.30 * (unmatched / max(1.0, line_total))
        if row_w[row] == 0:
            score = -0.1 * (end - start)
        return score

    n_lines = len(lines)
    max_lines = max(6, min(30, (n_lines // max(1, n_rows)) + 8))
    neg_inf = -1e18
    dp = [[neg_inf] * (n_lines + 1) for _ in range(n_rows + 1)]
    back = [[0] * (n_lines + 1) for _ in range(n_rows + 1)]
    dp[0][0] = 0.0
    for r in range(1, n_rows + 1):
        for j in range(0, n_lines + 1):
            best = neg_inf
            best_i = j
            lo = max(0, j - max_lines)
            for i in range(lo, j + 1):
                if dp[r - 1][i] <= neg_inf / 2:
                    continue
                val = dp[r - 1][i] + group_score(r - 1, i, j)
                if val > best:
                    best = val
                    best_i = i
            dp[r][j] = best
            back[r][j] = best_i

    assigned: dict[int, list[PdfLine]] = defaultdict(list)
    if dp[n_rows][n_lines] <= neg_inf / 2:
        warnings.append("row partition failed; distributing lines evenly")
        for idx, line in enumerate(lines):
            row = min(n_rows - 1, int(idx * n_rows / max(1, n_lines)))
            assigned[row].append(line)
            line.row = row
    else:
        j = n_lines
        for r in range(n_rows, 0, -1):
            i = back[r][j]
            for idx in range(i, j):
                assigned[r - 1].append(lines[idx])
                lines[idx].row = r - 1
            j = i
    for r in assigned:
        assigned[r].sort(key=lambda ln: (ln.rect.y0, ln.rect.x0))
    return dict(assigned), warnings


def _bisect_band(bounds: list[float], y: float) -> int:
    for idx in range(len(bounds) - 1):
        if y < bounds[idx + 1]:
            return idx
    return len(bounds) - 2


def _exact_rule_bands(bbox: Rect, rule_ys: list[float], n_rows: int) -> list[float] | None:
    if len(rule_ys) < 2 or n_rows <= 0:
        return None
    inner = sorted(y for y in rule_ys if bbox.y0 - 3 <= y <= bbox.y1 + 3)
    if len(inner) < 2:
        return None
    bounds: list[float] = []
    # Table bboxes are provider boxes padded a few points beyond the top/bottom
    # rules. Use the rules as exact edges when they are present; otherwise keep
    # the bbox edge.
    if inner[0] - bbox.y0 > 6.0:
        bounds.append(bbox.y0)
    bounds.extend(inner)
    if bbox.y1 - inner[-1] > 6.0:
        bounds.append(bbox.y1)
    clean = [bounds[0]]
    for y in bounds[1:]:
        if y - clean[-1] > 2.0:
            clean.append(y)
        else:
            clean[-1] = (clean[-1] + y) / 2.0
    if len(clean) - 1 == n_rows and all(clean[i] < clean[i + 1] for i in range(len(clean) - 1)):
        # Reject degenerate bands (double rules produce a near-zero-height band
        # while real rows remain merged).
        widths = [clean[i + 1] - clean[i] for i in range(len(clean) - 1)]
        if min(widths) >= 3.0:
            return clean
    return None


def _row_bounds_from_lines(
    grid: TableGrid,
    assigned: dict[int, list[PdfLine]],
    bbox: Rect,
    rule_ys: list[float],
) -> list[float]:
    exact = _exact_rule_bands(bbox, rule_ys, grid.rows)
    if exact is not None:
        return exact
    n = grid.rows
    y0 = [float("nan")] * n
    y1 = [float("nan")] * n
    for r, lines in assigned.items():
        if r >= n or not lines:
            continue
        y0[r] = min(line.rect.y0 for line in lines)
        y1[r] = max(line.rect.y1 for line in lines)

    # Fill missing rows by interpolating between nearest measured rows.
    for r in range(n):
        if not math.isnan(y0[r]):
            continue
        prev = next((k for k in range(r - 1, -1, -1) if not math.isnan(y1[k])), None)
        nxt = next((k for k in range(r + 1, n) if not math.isnan(y0[k])), None)
        if prev is not None and nxt is not None:
            gap = max(1.0, (y0[nxt] - y1[prev]) / (nxt - prev))
            y0[r] = y1[prev] + gap * (r - prev - 1) + 0.15 * gap
            y1[r] = y0[r] + 0.7 * gap
        elif prev is not None:
            step = max(4.0, y1[prev] - y0[prev])
            y0[r] = y1[prev] + step
            y1[r] = y0[r] + 0.7 * step
        elif nxt is not None:
            step = max(4.0, y1[nxt] - y0[nxt])
            y1[r] = y0[nxt] - step
            y0[r] = y1[r] - 0.7 * step
        else:
            y0[r] = bbox.y0 + (bbox.height * r) / max(1, n)
            y1[r] = bbox.y0 + (bbox.height * (r + 1)) / max(1, n)

    bounds = [bbox.y0]
    for r in range(1, n):
        a = y1[r - 1]
        b = y0[r]
        if b > a:
            bounds.append((a + b) / 2.0)
        else:
            # overlap due to vertical-centering; keep midpoint of row centers
            bounds.append(((y0[r - 1] + y1[r - 1]) / 2.0 + (y0[r] + y1[r]) / 2.0) / 2.0)
    bounds.append(bbox.y1)
    # Monotonic + inside bbox.
    for i in range(1, len(bounds)):
        if bounds[i] <= bounds[i - 1] + 0.5:
            bounds[i] = bounds[i - 1] + max(0.5, (bbox.height / max(1, n)) * 0.5)
    bounds[0] = min(bounds[0], bbox.y0)
    bounds[-1] = max(bounds[-1], bbox.y1)
    return bounds


def _sort_row_words(words: list[PdfWord]) -> list[PdfWord]:
    """Order row words by horizontal cell clusters, then line within a cell.

    Sorting purely by x0 interleaves wrapped lines of one header cell with a
    neighbouring column; sorting purely by line y misorders vertically centred
    labels. Clustering x intervals first keeps each wrapped cell contiguous.
    """
    if not words:
        return []
    heights = [w.rect.height for w in words if w.rect.height >= 2.5]
    median_h = sorted(heights)[len(heights) // 2] if heights else 8.0
    gap_margin = max(5.0, median_h * 0.9)
    ordered = sorted(words, key=lambda w: (w.rect.x0, w.rect.y0))
    clusters: list[list[PdfWord]] = []
    cluster_x1: list[float] = []
    for word in ordered:
        if clusters and word.rect.x0 <= cluster_x1[-1] + gap_margin:
            clusters[-1].append(word)
            cluster_x1[-1] = max(cluster_x1[-1], word.rect.x1)
        else:
            clusters.append([word])
            cluster_x1.append(word.rect.x1)
    flat: list[PdfWord] = []
    for cluster in clusters:
        for line in _build_lines(cluster):
            flat.extend(line.words)
    return flat


def _row_cell_matches(
    grid: TableGrid,
    row: int,
    assigned: dict[int, list[PdfLine]],
) -> tuple[dict[tuple[int, int], list[PdfWord]], dict[tuple[int, int], float]]:
    """Match each anchored cell in one HTML row to its PDF words by x order."""
    lines = assigned.get(row) or []
    if not lines:
        return {}, {}
    words = [w for line in lines for w in line.words]
    words = _sort_row_words(words)
    pdf_tokens: list[PdfToken] = []
    for word in words:
        normalized = _DASHES_RE.sub("-", word.text).lower().replace("×", "x").replace("−", "-")
        for match in _TOKEN_RE.finditer(normalized):
            pdf_tokens.append(PdfToken(match.group(0), word.rect, ()))
    if not pdf_tokens:
        return {}, {}
    cells = [c for c in grid.cells if c.row == row]
    cells.sort(key=lambda c: c.col)
    cell_tokens: list[str] = []
    owner: list[int] = []
    expected_len: list[int] = []
    for ci, cell in enumerate(cells):
        toks = match_tokens(cell.text)
        expected_len.append(len(toks))
        cell_tokens.extend(toks)
        owner.extend([ci] * len(toks))
    if not cell_tokens:
        return {}, {}
    matcher = SequenceMatcher(None, cell_tokens, [t.text for t in pdf_tokens], autojunk=False)
    per_cell: dict[int, list[PdfToken]] = defaultdict(list)
    for a, b, size in matcher.get_matching_blocks():
        for k in range(size):
            per_cell[owner[a + k]].append(pdf_tokens[b + k])
    matches: dict[tuple[int, int], list[PdfWord]] = {}
    scores: dict[tuple[int, int], float] = {}
    for ci, cell in enumerate(cells):
        toks = per_cell.get(ci) or []
        expected = expected_len[ci]
        score = len(toks) / expected if expected else 0.0
        scores[cell.key] = min(1.0, score)
        if toks:
            matches[cell.key] = [PdfWord(t.rect, t.text) for t in toks]
    return matches, scores


def _gap_boundaries(
    lines: list[PdfLine],
    bbox: Rect,
    n_cols: int,
) -> list[float]:
    """Infer gutters from repeated horizontal gaps between words across lines."""
    if n_cols <= 1:
        return [bbox.x0, bbox.x1]
    candidates: list[tuple[float, float, int]] = []
    for li, line in enumerate(lines):
        ws = sorted(line.words, key=lambda w: w.rect.x0)
        for a, b in zip(ws, ws[1:], strict=False):
            gap = b.rect.x0 - a.rect.x1
            if gap >= 2.2:
                center = (b.rect.x0 + a.rect.x1) / 2.0
                if bbox.x0 + 4 < center < bbox.x1 - 4:
                    candidates.append((center, min(gap, 40.0), li))
    clusters: list[dict[str, Any]] = []
    for center, weight, li in sorted(candidates):
        if clusters and abs(center - clusters[-1]["center"]) <= 3.0:
            cl = clusters[-1]
            cl["xs"].append(center)
            cl["weight"] += weight
            cl["lines"].add(li)
            cl["center"] = sum(cl["xs"]) / len(cl["xs"])
        else:
            clusters.append({"center": center, "xs": [center], "weight": weight, "lines": {li}})
    # Prefer gaps recurring on many lines; within-column word spaces recur less.
    clusters.sort(
        key=lambda cl: (len(cl["lines"]), cl["weight"], cl["center"]),
        reverse=True,
    )
    min_spacing = max(6.0, bbox.width / max(2, n_cols * 2))
    picked: list[float] = []
    for cl in clusters:
        x = cl["center"]
        if all(abs(x - p) >= min_spacing for p in picked) and len(picked) < n_cols - 1:
            picked.append(x)
    # If not enough repeated gutters, use word x-start clusters as centers.
    if len(picked) < n_cols - 1:
        starts: list[float] = []
        for line in lines:
            for w in line.words:
                starts.append(w.rect.x0)
        xs = _cluster_values(starts, max(2.0, bbox.width * 0.012))
        # Drop clusters near table edges and pick evenly distributed strong ones.
        starts_scored = []
        for x in xs:
            if bbox.x0 + 4 < x < bbox.x1 - 4:
                cnt = sum(1 for s in starts if abs(s - x) <= 3.0)
                starts_scored.append((cnt, x))
        starts_scored.sort(reverse=True)
        for _, x in starts_scored:
            if len(picked) >= n_cols - 1:
                break
            if all(abs(x - p) >= min_spacing for p in picked):
                picked.append(x)
    picked.sort()
    # Fill any missing boundaries with even splits of the largest interval.
    bounds = [bbox.x0] + picked + [bbox.x1]
    while len(bounds) < n_cols + 1:
        widths = [(bounds[i + 1] - bounds[i], i) for i in range(len(bounds) - 1)]
        _, idx = max(widths)
        mid = (bounds[idx] + bounds[idx + 1]) / 2.0
        bounds.insert(idx + 1, mid)
    bounds = bounds[: n_cols + 1]
    bounds[0], bounds[-1] = bbox.x0, bbox.x1
    return bounds


def _column_bounds(
    grid: TableGrid,
    assigned: dict[int, list[PdfLine]],
    bbox: Rect,
    v_rules: list[tuple[float, float, float, float]],
) -> tuple[list[float], str]:
    if grid.cols <= 1:
        return [bbox.x0, bbox.x1], "single-column"
    rule_xs = _rule_cols(bbox, v_rules)
    if len(rule_xs) == grid.cols + 1:
        rule_xs[0] = max(bbox.x0, min(rule_xs[0], bbox.x1))
        rule_xs[-1] = min(bbox.x1, max(rule_xs[-1], bbox.x0))
        if all(rule_xs[i] < rule_xs[i + 1] for i in range(len(rule_xs) - 1)):
            return rule_xs, "vector-rules"
    if len(rule_xs) == grid.cols:
        # One edge rule is missing (common open-side table). Add outer edges.
        xs = sorted(rule_xs)
        if bbox.x0 + 2 < xs[0] - 4:
            xs = [bbox.x0] + xs
        else:
            xs = xs + [bbox.x1]
        if len(xs) == grid.cols + 1 and all(xs[i] < xs[i + 1] for i in range(len(xs) - 1)):
            return xs, "vector-rules"

    # Text anchors from every matched row: each cell's matched word bbox gives
    # reliable left/right edges, including multi-row headers whose subheaders
    # start on row 1 rather than row 0.
    n = grid.cols
    left: list[float | None] = [None] * (n + 1)
    left[0], left[n] = bbox.x0, bbox.x1
    col_lefts: dict[int, list[float]] = defaultdict(list)
    col_rights: dict[int, list[float]] = defaultdict(list)
    row_anchors: dict[int, dict[int, tuple[float, float]]] = defaultdict(dict)
    anchor_rows = 0
    # Header rows give the cleanest anchors. Additional rows are admitted only
    # for high-confidence alphabetic cells (e.g. rowspans force the first
    # single-span cells into later rows); repeated numeric cells are excluded.
    limit_rows = min(grid.rows, 2)
    if not any(c.row < limit_rows and c.text.strip() for c in grid.cells):
        limit_rows = min(grid.rows, 3)
    for r in range(grid.rows):
        row_matches, row_scores = _row_cell_matches(grid, r, assigned)
        if not row_matches:
            continue
        row_used = False
        for cell in grid.cells:
            if cell.row != r or cell.colspan != 1:
                continue
            toks = tuple(match_tokens(cell.text))
            if not toks:
                continue
            ws = row_matches.get(cell.key)
            score = row_scores.get(cell.key, 0.0)
            if not ws:
                continue
            in_header = r < limit_rows
            alpha = sum(1 for tok in toks if tok.isalpha())
            if in_header:
                if score < 0.45:
                    continue
            else:
                if score < 0.85 or alpha < 1:
                    continue
            x0 = min(w.rect.x0 for w in ws)
            x1 = max(w.rect.x1 for w in ws)
            col_lefts[cell.col].append(x0)
            col_rights[cell.col].append(x1)
            row_anchors[r][cell.col] = (x0, x1)
            row_used = True
        if row_used:
            anchor_rows += 1

    gap_samples: dict[int, list[float]] = defaultdict(list)
    for anchors_row in row_anchors.values():
        for c in range(1, n):
            a = anchors_row.get(c - 1)
            b = anchors_row.get(c)
            if a and b and b[0] > a[1] - 1:
                gap_samples[c].append((a[1] + b[0]) / 2.0)
    anchors: dict[int, tuple[float, float]] = {}
    for c in range(n):
        if col_lefts.get(c) and col_rights.get(c):
            anchors[c] = (
                sorted(col_lefts[c])[len(col_lefts[c]) // 2],
                sorted(col_rights[c])[len(col_rights[c]) // 2],
            )
    for c in range(1, n):
        if gap_samples.get(c):
            vals = sorted(gap_samples[c])
            left[c] = vals[len(vals) // 2]
        else:
            a = anchors.get(c - 1)
            b = anchors.get(c)
            if a and b and b[0] > a[1] - 1:
                left[c] = (a[1] + b[0]) / 2.0
    # Empty header cells (common for the row-label column) leave one boundary
    # unanchored. Infer it from the next column's text start minus the median
    # padding observed at anchored boundaries; this is much more stable than a
    # raw gap centre when row-label widths vary.
    right_pads: list[float] = []
    left_pads: list[float] = []
    for c in range(1, n):
        boundary = left[c]
        if boundary is None:
            continue
        right_anchor = anchors.get(c)
        if right_anchor is not None and right_anchor[0] > boundary:
            right_pads.append(right_anchor[0] - boundary)
        left_anchor = anchors.get(c - 1)
        if left_anchor is not None and boundary > left_anchor[1]:
            left_pads.append(boundary - left_anchor[1])
    med_right = sorted(right_pads)[len(right_pads) // 2] if right_pads else None
    med_left = sorted(left_pads)[len(left_pads) // 2] if left_pads else None
    for c in range(1, n):
        if left[c] is not None:
            continue
        if c in anchors and med_right is not None:
            left[c] = anchors[c][0] - med_right
        elif (c - 1) in anchors and med_left is not None:
            left[c] = anchors[c - 1][1] + med_left
    gap_bounds = _gap_boundaries(
        [ln for lines in assigned.values() for ln in lines],
        bbox,
        n,
    )
    method = "html-words"
    for c in range(1, n):
        if left[c] is None:
            left[c] = gap_bounds[c]
            if not anchor_rows:
                method = "word-gaps"
            else:
                method = "html-words+gaps"
    bounds = [bbox.x0 if x is None else float(x) for x in left]
    # Repair non-monotonic/unreasonably thin columns. A thin column almost
    # always means one anchor was a repeated short token rather than a real
    # gutter; replace that boundary from the global word-gap estimate.
    min_width = max(6.0, bbox.width * 0.015)
    for _ in range(2):
        changed = False
        for c in range(1, len(bounds) - 1):
            if bounds[c] - bounds[c - 1] < min_width or bounds[c + 1] - bounds[c] < min_width:
                target = gap_bounds[c]
                if bounds[c - 1] + min_width <= target <= bounds[c + 1] - min_width:
                    bounds[c] = target
                    changed = True
                    break
        if not changed:
            break
    for c in range(1, len(bounds)):
        if bounds[c] <= bounds[c - 1] + min_width * 0.5:
            bounds[c] = bounds[c - 1] + min_width
    bounds[-1] = max(bounds[-1], bbox.x1)
    return bounds, method


def _words_to_text(words: list[PdfWord]) -> str:
    """Join words into visual lines first so split decimals stay intact."""
    parts: list[str] = []
    for line in _build_lines(words):
        text, _ = _join_line_words(line.words)
        if text.strip():
            parts.append(text.strip())
    return " ".join(parts)


def _cells_covered_by_words(
    grid: TableGrid,
    assigned: dict[int, list[PdfLine]],
    row_bounds: list[float],
    col_bounds: list[float],
) -> dict[tuple[int, int], list[PdfWord]]:
    out: dict[tuple[int, int], list[PdfWord]] = defaultdict(list)
    for r, lines in assigned.items():
        if r < 0 or r >= grid.rows:
            continue
        for line in lines:
            for word in line.words:
                cx = word.rect.center_x
                col = grid.cols - 1
                for c in range(grid.cols):
                    if cx < col_bounds[c + 1] or c == grid.cols - 1:
                        col = c
                        break
                # A word slightly outside due to tight gutter: snap to nearest cell.
                cell = grid.cell_at(r, col)
                if cell is None:
                    # pick nearest anchored cell in row
                    row_cells = [c for c in grid.cells if c.row == r]
                    if row_cells:
                        cell = min(row_cells, key=lambda c: abs((col_bounds[c.col] + col_bounds[c.col_end]) / 2 - cx))
                if cell is None:
                    continue
                out[cell.key].append(word)
    return dict(out)


def _score_cells(
    grid: TableGrid,
    cell_words: dict[tuple[int, int], list[PdfWord]],
) -> tuple[dict[tuple[int, int], float], int, int]:
    scores: dict[tuple[int, int], float] = {}
    matched_total = 0
    total_tokens = 0
    for cell in grid.cells:
        expected = match_tokens(cell.text)
        total_tokens += len(expected)
        words = cell_words.get(cell.key) or []
        if not expected or not words:
            scores[cell.key] = 0.0
            continue
        text = _words_to_text(words)
        got = Counter(_tokenize_plain(text))
        exp = Counter(expected)
        overlap = sum(min(cnt, exp[tok]) for tok, cnt in got.items())
        score = overlap / max(1, len(expected))
        scores[cell.key] = min(1.0, score)
        matched_total += overlap
    return scores, matched_total, total_tokens


def _rotate_point(x: float, y: float, rotation: int) -> tuple[float, float]:
    rot = rotation % 360
    if rot == 90:
        return -y, x
    if rot == 180:
        return -x, -y
    if rot == 270:
        return y, -x
    return x, y


def _rotate_rect(rect: Rect, rotation: int) -> Rect:
    pts = [
        _rotate_point(rect.x0, rect.y0, rotation),
        _rotate_point(rect.x1, rect.y0, rotation),
        _rotate_point(rect.x0, rect.y1, rotation),
        _rotate_point(rect.x1, rect.y1, rotation),
    ]
    xs = [p[0] for p in pts]
    ys = [p[1] for p in pts]
    return Rect(min(xs), min(ys), max(xs), max(ys))


def _unrotate_rect(rect: Rect, rotation: int) -> Rect:
    return _rotate_rect(rect, (-rotation) % 360)


def _detect_text_rotation(
    bbox: Rect,
    spans: list[PdfSpan],
    words: list[PdfWord],
) -> int:
    """Detect sideway table text (90/180/270).

    Prefer word-box shape over raw span directions: on pages with a PDF
    ``/Rotate 90`` the words are already horizontal in display coordinates
    while the span direction can still reflect the unrotated content stream.
    """
    if words:
        # Rotated text is emitted by pdfium as one-character word boxes, so
        # multi-letter words are the strongest signal that no rotation is
        # needed. A page with /Rotate 90 still has real words in display space
        # even though span directions can point along the unrotated stream.
        multi = sum(1 for word in words if len(word.text.strip()) >= 3)
        if len(words) >= 8 and multi / max(1, len(words)) >= 0.06:
            return 0
        tall = sum(
            1
            for word in words
            if word.rect.height > word.rect.width * 1.2
        )
        if len(words) >= 8 and tall / max(1, len(words)) >= 0.6:
            pass  # strongly vertical word boxes; confirm with spans below
    inside = [
        s
        for s in spans
        if bbox.x0 - 2 <= s.rect.center_x <= bbox.x1 + 2
        and bbox.y0 - 2 <= s.rect.center_y <= bbox.y1 + 2
    ]
    if not inside:
        # Fallback: tall-narrow word boxes indicate vertical text.
        if not words:
            return 0
        vertical = sum(1 for w in words if w.rect.height > 1.6 * max(1.0, w.rect.width))
        if vertical < max(3, int(0.6 * len(words))):
            return 0
        return 90
    vertical_chars = 0
    horizontal_chars = 0
    for span in inside:
        weight = max(1, len(span.text.strip()))
        dx, dy = span.direction
        if abs(dy) > abs(dx) * 1.2 and abs(dy) > 0.25:
            vertical_chars += weight
        else:
            horizontal_chars += weight
    if horizontal_chars >= vertical_chars:
        # Fall back to box shape when span directions are unavailable.
        if words and sum(
            1 for w in words if w.rect.height > w.rect.width * 1.2
        ) > len(words) * 0.5:
            return 90
        return 0
    # Determine whether text runs up or down in display coordinates.
    up = sum(
        max(1, len(s.text.strip()))
        for s in inside
        if s.direction[1] < -0.25 and abs(s.direction[1]) > abs(s.direction[0]) * 1.2
    )
    down = sum(
        max(1, len(s.text.strip()))
        for s in inside
        if s.direction[1] > 0.25 and abs(s.direction[1]) > abs(s.direction[0]) * 1.2
    )
    # direction (0,-1) -> rotate coordinates 90; direction (0,+1) -> 270.
    return 90 if up >= down else 270


def _words_from_spans(spans: list[PdfSpan], rotation: int, bbox: Rect) -> list[PdfWord]:
    """Build word boxes from POCR spans, repairing fragment-split rotated words."""
    fragments: list[tuple[Rect, str]] = []
    for span in spans:
        inside = (
            bbox.x0 - 2 <= span.rect.center_x <= bbox.x1 + 2
            and bbox.y0 - 2 <= span.rect.center_y <= bbox.y1 + 2
        )
        if not inside or not span.text.strip():
            continue
        fragments.append((_rotate_rect(span.rect, rotation), span.text))
    if not fragments:
        return []
    heights = [r.height for r, _ in fragments if r.height >= 1.0]
    median_h = sorted(heights)[len(heights) // 2] if heights else 8.0
    tol = max(1.2, median_h * 0.55)
    ordered = sorted(fragments, key=lambda item: (item[0].center_y, item[0].x0))
    rows: list[list[tuple[Rect, str]]] = []
    anchors: list[float] = []
    for rect, text in ordered:
        cy = rect.center_y
        if rows and abs(cy - anchors[-1]) <= tol:
            rows[-1].append((rect, text))
        else:
            rows.append([(rect, text)])
            anchors.append(cy)
    out: list[PdfWord] = []
    for row in rows:
        row.sort(key=lambda item: item[0].x0)
        buf = ""
        box: Rect | None = None
        for idx, (rect, raw_text) in enumerate(row):
            pieces = raw_text.split()
            if not pieces:
                continue
            # A span with interior spaces is split proportionally across its box.
            if len(pieces) > 1:
                total_chars = sum(len(p) for p in pieces)
                cursor = rect.x0
                for pi, piece in enumerate(pieces):
                    x1 = rect.x0 + rect.width * (sum(len(p) for p in pieces[: pi + 1]) / max(1, total_chars))
                    piece_box = Rect(cursor, rect.y0, x1, rect.y1)
                    cursor = x1
                    out.append(PdfWord(piece_box, piece))
                if box is not None:
                    out.append(PdfWord(box, buf.strip()))
                    buf, box = "", None
                continue
            piece = pieces[0]
            if box is None:
                box = rect
                buf = piece
            else:
                gap = rect.x0 - box.x1
                starts_new = raw_text[:1].isspace() or (
                    row[idx - 1][1][-1:].isspace() if idx > 0 else False
                )
                if starts_new or gap > max(2.5, rect.height * 0.8):
                    out.append(PdfWord(box, buf.strip()))
                    box = rect
                    buf = piece
                else:
                    box = box.union(rect)
                    buf += piece
            ends_word = raw_text[-1:].isspace() or idx == len(row) - 1
            if ends_word and box is not None:
                out.append(PdfWord(box, buf.strip()))
                buf, box = "", None
        if box is not None and buf.strip():
            out.append(PdfWord(box, buf.strip()))
    return [w for w in out if w.text.strip()]


def _transform_rules(
    h_rules: list[tuple[float, float, float, float]],
    v_rules: list[tuple[float, float, float, float]],
    rotation: int,
) -> tuple[list[tuple[float, float, float, float]], list[tuple[float, float, float, float]]]:
    if rotation % 360 == 0:
        return h_rules, v_rules
    h_out: list[tuple[float, float, float, float]] = []
    v_out: list[tuple[float, float, float, float]] = []
    for rule in list(h_rules) + list(v_rules):
        rect = _rotate_rect(Rect(*rule), rotation)
        tup = (rect.x0, rect.y0, rect.x1, rect.y1)
        if rect.width >= rect.height:
            h_out.append(tup)
        else:
            v_out.append(tup)
    return h_out, v_out


def _looks_garbled(words: list[PdfWord]) -> bool:
    if not words:
        return False
    bad = 0
    total = 0
    for word in words:
        text = word.text
        total += max(1, len(text))
        bad += sum(1 for ch in text if ord(ch) < 0x20 or ch == "\x7f")
        # PDF custom encodings often shift ASCII letters by a constant; tokens
        # then look like btQGDXLRQ rather than English/Latin words. Recall that
        # a small share of single letters is normal in tables.
    return total > 0 and bad / total >= 0.04


def _fit_geometry_only(
    grid: TableGrid,
    bbox: Rect,
    words: list[PdfWord],
    page: int,
    h_rules: list[tuple[float, float, float, float]],
    v_rules: list[tuple[float, float, float, float]],
) -> TableFit | None:
    """Recover row/column geometry without trusting word text (broken encoding)."""
    if grid.rows == 0 or grid.cols == 0 or not words:
        return None
    ys = sorted(_rule_rows(bbox, h_rules))
    bottom = bbox.y1
    header_sep = bbox.y0 + bbox.height * 0.2
    if len(ys) >= 2:
        inside = [y for y in ys if bbox.y0 - 2 <= y <= bbox.y1 + 2]
        if len(inside) >= 2:
            header_sep = inside[1]
            bottom = inside[-1] if bbox.y1 - inside[-1] < 6 else bbox.y1
    header_sep = min(max(header_sep, bbox.y0 + 2.0), bbox.y1 - 2.0)

    header_words = [w for w in words if w.rect.center_y <= header_sep + 1.0]
    col_bounds: list[float] | None = None
    if header_words and grid.cols >= 1:
        hw = sorted(header_words, key=lambda w: w.rect.x0)
        heights = [w.rect.height for w in hw if w.rect.height >= 2.5]
        med = sorted(heights)[len(heights) // 2] if heights else 8.0
        gap_margin = max(5.0, med * 0.9)
        clusters: list[list[PdfWord]] = []
        cluster_x1: list[float] = []
        for word in hw:
            if clusters and word.rect.x0 <= cluster_x1[-1] + gap_margin:
                clusters[-1].append(word)
                cluster_x1[-1] = max(cluster_x1[-1], word.rect.x1)
            else:
                clusters.append([word])
                cluster_x1.append(word.rect.x1)
        if len(clusters) == grid.cols:
            bounds = [bbox.x0]
            for a, b in zip(clusters, clusters[1:], strict=False):
                bounds.append(
                    (max(w.rect.x1 for w in a) + min(w.rect.x0 for w in b)) / 2.0
                )
            bounds.append(bbox.x1)
            if all(bounds[i] < bounds[i + 1] for i in range(len(bounds) - 1)):
                col_bounds = bounds
    if col_bounds is None:
        col_bounds = _gap_boundaries(_build_lines(words), bbox, grid.cols)
    col_bounds[0], col_bounds[-1] = bbox.x0, bbox.x1

    data_rows = max(0, grid.rows - 1)
    row_centers: list[float] = []
    if data_rows > 0:
        left_x0, left_x1 = col_bounds[0], col_bounds[1]
        data_words = [
            w
            for w in words
            if w.rect.center_y > header_sep - 1.0
            and left_x0 - 2.0 <= w.rect.center_x <= left_x1 + 2.0
        ]
        line_centers = [ln.rect.center_y for ln in _build_lines(data_words)]
        if len(line_centers) > data_rows:
            while len(line_centers) > data_rows:
                gaps = [
                    line_centers[i + 1] - line_centers[i]
                    for i in range(len(line_centers) - 1)
                ]
                idx = gaps.index(min(gaps))
                line_centers[idx] = (line_centers[idx] + line_centers[idx + 1]) / 2.0
                del line_centers[idx + 1]
        if len(line_centers) == data_rows:
            row_centers = line_centers
        else:
            avg = max(6.0, (bottom - header_sep) / data_rows)
            row_centers = [header_sep + avg * (i + 0.5) for i in range(data_rows)]

    bounds: list[float] = [bbox.y0, header_sep]
    for i in range(data_rows):
        end = (
            bottom
            if i == data_rows - 1
            else (row_centers[i] + row_centers[i + 1]) / 2.0
        )
        bounds.append(end)
    clean = [bounds[0]]
    for y in bounds[1:]:
        if y > clean[-1] + 0.5:
            clean.append(y)
    row_bounds = clean
    if len(row_bounds) != grid.rows + 1:
        row_bounds = [
            bbox.y0 + (bbox.height * i / max(1, grid.rows))
            for i in range(grid.rows + 1)
        ]

    cell_rects: dict[tuple[int, int], Rect] = {}
    for cell in grid.cells:
        r0 = min(cell.row, grid.rows - 1)
        r1 = min(cell.row_end, grid.rows)
        c0 = min(cell.col, grid.cols - 1)
        c1 = min(cell.col_end, grid.cols)
        cell_rects[cell.key] = Rect(
            col_bounds[c0], row_bounds[r0], col_bounds[c1], row_bounds[r1]
        )
    return TableFit(
        grid=grid,
        page=page,
        bbox=bbox,
        row_bounds=row_bounds,
        col_bounds=col_bounds,
        cell_rects=cell_rects,
        cell_words={},
        cell_scores={},
        matched_tokens=0,
        total_cell_tokens=sum(len(match_tokens(c.text)) for c in grid.cells),
        covered_word_ratio=1.0,
        method="geometry-only",
        warnings=["PDF text layer encoding looks garbled; used geometry-only layout"],
    )


def _filter_words_by_allowed_tokens(
    words: list[PdfWord], allowed_texts: list[str]
) -> list[PdfWord]:
    """Drop hidden running-text words that are not part of the table block.

    Numbers and function words are kept because PDF spans split decimals and
    OCR evidence sometimes omits tiny labels. Content words must match an
    allowed token (or be a fragment of one, e.g. ``penetr`` / ``ation``).
    """
    allowed: set[str] = set()
    for text in allowed_texts:
        allowed.update(_tokenize_plain(text))
    if not allowed:
        return []
    kept: list[PdfWord] = []
    for word in words:
        toks = _tokenize_plain(word.text)
        alpha = [tok for tok in toks if tok.isalpha() and len(tok) >= 3]
        if not alpha:
            kept.append(word)
            continue
        ok = True
        for tok in alpha:
            if tok in allowed:
                continue
            if any(tok in cand or cand in tok for cand in allowed if len(cand) >= 2):
                continue
            ok = False
            break
        if ok:
            kept.append(word)
    return kept


def fit_table_grid(
    grid: TableGrid,
    bbox: Rect,
    page_evidence: PageEvidence,
    *,
    restrict_texts: list[str] | None = None,
) -> TableFit:
    """Recover row/column/cell geometry for a parsed table grid.

    ``restrict_texts`` is the OCR evidence text mapped to this table's asset
    block. PDFs often hide running body text underneath a full-width table;
    restricting to the table block's own tokens prevents that hidden layer from
    polluting row/column clustering.
    """
    bbox = Rect(bbox.x0, bbox.y0, bbox.x1, bbox.y1)
    if grid.rows == 0 or grid.cols == 0:
        return TableFit(
            grid=grid,
            page=page_evidence.page,
            bbox=bbox,
            row_bounds=[bbox.y0, bbox.y1],
            col_bounds=[bbox.x0, bbox.x1],
            cell_rects={},
            cell_words={},
            cell_scores={},
            matched_tokens=0,
            total_cell_tokens=0,
            covered_word_ratio=0.0,
            method="empty-grid",
            warnings=["empty HTML table grid"],
        )
    display_bbox = bbox
    words = [
        w
        for w in page_evidence.words
        if bbox.x0 - 1.5 <= w.rect.center_x <= bbox.x1 + 1.5
        and bbox.y0 - 1.5 <= w.rect.center_y <= bbox.y1 + 1.5
    ]
    rotation = _detect_text_rotation(bbox, page_evidence.spans, words)
    if restrict_texts is not None and not rotation:
        filtered = _filter_words_by_allowed_tokens(words, restrict_texts)
        if filtered or restrict_texts:
            words = filtered
    h_rules = list(page_evidence.h_rules)
    v_rules = list(page_evidence.v_rules)
    if rotation:
        bbox = _rotate_rect(bbox, rotation)
        words = _words_from_spans(page_evidence.spans, rotation, display_bbox)
        if restrict_texts is not None:
            words = _filter_words_by_allowed_tokens(words, restrict_texts)
        h_rules, v_rules = _transform_rules(
            page_evidence.h_rules, page_evidence.v_rules, rotation
        )
    lines = _build_lines(words)
    warnings: list[str] = []
    if rotation:
        warnings.append(f"rotated table text ({rotation} deg)")
    h_ys = _rule_rows(bbox, h_rules)
    assigned, row_warnings = _assign_lines_to_rows(grid, lines, bbox, h_ys)
    warnings.extend(row_warnings)
    row_bounds = _row_bounds_from_lines(grid, assigned, bbox, h_ys)
    col_bounds, col_method = _column_bounds(
        grid, assigned, bbox, v_rules
    )
    cell_words = _cells_covered_by_words(grid, assigned, row_bounds, col_bounds)

    cell_rects: dict[tuple[int, int], Rect] = {}
    upright_cell_rects: dict[tuple[int, int], Rect] = {}
    for cell in grid.cells:
        r0 = min(cell.row, grid.rows - 1)
        r1 = min(cell.row_end, grid.rows)
        c0 = min(cell.col, grid.cols - 1)
        c1 = min(cell.col_end, grid.cols)
        rect = Rect(
            col_bounds[c0],
            row_bounds[r0],
            col_bounds[c1],
            row_bounds[r1],
        )
        upright_cell_rects[cell.key] = rect
        cell_rects[cell.key] = _unrotate_rect(rect, rotation) if rotation else rect

    scores, matched, total = _score_cells(grid, cell_words)
    covered = 0
    if words:
        covered = sum(
            1
            for w in words
            if any(
                w.rect.x1 > cr.x0 - 1
                and w.rect.x0 < cr.x1 + 1
                and w.rect.y1 > cr.y0 - 1
                and w.rect.y0 < cr.y1 + 1
                for cr in upright_cell_rects.values()
            )
        )
    covered_ratio = covered / len(words) if words else 0.0
    if words and covered_ratio < 0.7:
        warnings.append(f"only {covered_ratio:.0%} of PDF words fall inside recovered cells")
    if total and matched / total < 0.55:
        warnings.append(f"cell text match is low ({matched}/{total} tokens)")
    # If the PDF text layer is garbled (custom font encoding), text matching is
    # impossible but the visual grid can still be recovered from rules/header
    # clusters/left-column line positions.
    if words and total and matched / max(1, total) < 0.30 and _looks_garbled(words):
        geo = _fit_geometry_only(
            grid,
            display_bbox,
            [
                PdfWord(
                    _unrotate_rect(w.rect, rotation) if rotation else w.rect, w.text
                )
                for w in words
            ],
            page_evidence.page,
            page_evidence.h_rules,
            page_evidence.v_rules,
        )
        if geo is not None:
            return geo
    method = f"rows:rules+lines, cols:{col_method}"
    return TableFit(
        grid=grid,
        page=page_evidence.page,
        bbox=display_bbox,
        row_bounds=row_bounds,
        col_bounds=col_bounds,
        cell_rects=cell_rects,
        cell_words=cell_words,
        cell_scores=scores,
        matched_tokens=matched,
        total_cell_tokens=total,
        covered_word_ratio=covered_ratio,
        method=method + (f", rotated:{rotation}" if rotation else ""),
        warnings=warnings,
    )


def fit_table_html(
    html: str,
    bbox: Rect,
    page_evidence: PageEvidence,
) -> TableFit:
    """Convenience wrapper: parse HTML then fit it to page evidence."""
    return fit_table_grid(parse_table_html(html), bbox, page_evidence)


__all__ = [
    "PageEvidence",
    "PdfLine",
    "PdfToken",
    "PdfWord",
    "TableCell",
    "TableFit",
    "TableGrid",
    "clean_cell_text",
    "extract_page_evidence",
    "fit_table_grid",
    "fit_table_html",
    "match_tokens",
    "parse_table_html",
    "rich_cell_text",
]
