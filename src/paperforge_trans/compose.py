"""Fast vector-preserving PDF composition without PyMuPDF.

Pipeline (all permissive-license dependencies):
1. Remove source text drawing operators that fall inside translated OCR block
   rectangles (mapped from displayed page coordinates to unrotated PDF user
   space), while leaving images, vector figures, tables and formulas intact.
2. Build a transparent ReportLab overlay PDF with only the typeset target
   text, then merge it onto each original page with pypdf.
3. Append overflow continuation pages from the overlay.
4. Render PNG previews through PaperForge-ocr's PdfiumBackend (pypdfium2).

Source text is actually stripped from the content stream instead of being
covered by opaque rectangles.  This keeps backgrounds and colored callout
boxes visible and makes translated PDFs cleanly extractable in the target
language.
"""

from __future__ import annotations

import io
from collections import defaultdict
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

from .models import LayoutSkeleton, Rect, is_translatable
from .typeset import (
    _SCRIPT_SCALE,
    PlacedLine,
    TypesetResult,
    Typography,
    iter_styled_runs,
    register_reportlab_font,
)


class ComposeError(RuntimeError):
    """Raised when PDF composition cannot proceed."""


@dataclass(frozen=True, slots=True)
class _PageGeometry:
    """Unrotated PDF page box plus the viewer rotation applied to it."""

    width: float
    height: float
    rotation: int
    left: float = 0.0
    bottom: float = 0.0


def _page_geometry(page) -> _PageGeometry:
    media = page.mediabox
    width = float(media.width)
    height = float(media.height)
    rotation = int(page.rotation or 0) % 360
    return _PageGeometry(
        width=width,
        height=height,
        rotation=rotation,
        left=float(media.left),
        bottom=float(media.bottom),
    )


def _map_layout_point(x: float, y: float, geom: _PageGeometry) -> tuple[float, float]:
    """Map displayed top-left layout coordinates to PDF user space."""
    r = geom.rotation % 360
    if r == 0:
        return geom.left + x, geom.bottom + geom.height - y
    if r == 90:
        return geom.left + y, geom.bottom + x
    if r == 180:
        return geom.left + geom.width - x, geom.bottom + y
    if r == 270:
        return geom.left + geom.width - y, geom.bottom + geom.height - x
    # PDF /Rotate is defined as a multiple of 90; fall back to unrotated.
    return geom.left + x, geom.bottom + geom.height - y


def _map_layout_rect(rect: Rect, geom: _PageGeometry) -> tuple[float, float, float, float]:
    x0, y0 = _map_layout_point(rect.x0, rect.y0, geom)
    x1, y1 = _map_layout_point(rect.x1, rect.y1, geom)
    return min(x0, x1), min(y0, y1), max(x0, x1), max(y0, y1)


def _group_lines_by_page(lines: Sequence[PlacedLine]) -> dict[int, list[PlacedLine]]:
    grouped: dict[int, list[PlacedLine]] = defaultdict(list)
    for line in lines:
        grouped[line.page].append(line)
    return grouped


def _require_compose_deps():
    try:
        from pypdf import PdfReader, PdfWriter
        from reportlab.pdfgen import canvas
    except Exception as exc:  # pragma: no cover
        raise ComposeError(
            "PDF composition requires reportlab and pypdf. Install with: pip install -e ."
        ) from exc
    return PdfReader, PdfWriter, canvas


# --- PDF content-stream text removal ---------------------------------------

_IDENTITY = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)


def _mat_mul(m1: tuple[float, ...], m2: tuple[float, ...]) -> tuple[float, ...]:
    """Multiply two PDF affine matrices (apply m2, then m1)."""
    a1, b1, c1, d1, e1, f1 = m1
    a2, b2, c2, d2, e2, f2 = m2
    return (
        a1 * a2 + c1 * b2,
        b1 * a2 + d1 * b2,
        a1 * c2 + c1 * d2,
        b1 * c2 + d1 * d2,
        a1 * e2 + c1 * f2 + e1,
        b1 * e2 + d1 * f2 + f1,
    )


def _mat_translate(tx: float, ty: float) -> tuple[float, ...]:
    return (1.0, 0.0, 0.0, 1.0, tx, ty)


def _apply_matrix(m: tuple[float, ...], x: float, y: float) -> tuple[float, float]:
    a, b, c, d, e, f = m
    return a * x + c * y + e, b * x + d * y + f


def _as_float(value, default: float = 0.0) -> float:
    try:
        return float(value)
    except (TypeError, ValueError):
        return default


def _operand_text(value) -> str:
    if value is None:
        return ""
    try:
        return str(value)
    except Exception:
        return ""


def _char_weight(ch: str) -> float:
    if ch.isspace():
        return 0.30
    code = ord(ch)
    if (
        0x2010 <= code <= 0x2027
        or 0x3000 <= code <= 0x303F
        or 0x3040 <= code <= 0x30FF
        or 0x3400 <= code <= 0x4DBF
        or 0x4E00 <= code <= 0x9FFF
        or 0xAC00 <= code <= 0xD7AF
        or 0xF900 <= code <= 0xFAFF
        or 0xFF00 <= code <= 0xFFEF
    ):
        return 1.0
    if ch.isupper():
        return 0.62
    return 0.50


def _show_operand_text(operands: list, op: bytes) -> str:
    if op in (b"Tj", b"'"):
        return _operand_text(operands[0]) if operands else ""
    if op == b'"':
        return _operand_text(operands[2]) if len(operands) > 2 else ""
    if op == b"TJ" and operands:
        parts: list[str] = []
        for item in operands[0]:
            if isinstance(item, (int, float)):
                continue
            parts.append(_operand_text(item))
        return "".join(parts)
    return ""


def _text_bbox(
    text: str,
    *,
    tm: tuple[float, ...],
    ctm: tuple[float, ...],
    font_size: float,
    h_scale: float,
    rise: float,
) -> tuple[float, float, float, float] | None:
    if not text:
        return None
    units = sum(_char_weight(ch) for ch in text)
    advance = units * font_size * h_scale
    m = _mat_mul(ctm, tm)
    points = [
        _apply_matrix(m, 0.0, rise),
        _apply_matrix(m, advance, rise),
        _apply_matrix(m, 0.0, rise + font_size),
        _apply_matrix(m, advance, rise + font_size),
    ]
    xs = [p[0] for p in points]
    ys = [p[1] for p in points]
    return min(xs), min(ys), max(xs), max(ys)


def _bbox_hits_rects(
    bbox: tuple[float, float, float, float],
    rects: Sequence[tuple[float, float, float, float]],
    *,
    pad: float = 1.0,
) -> bool:
    x0, y0, x1, y1 = bbox
    x0 -= pad
    y0 -= pad
    x1 += pad
    y1 += pad
    for rx0, ry0, rx1, ry1 in rects:
        if x1 > rx0 and x0 < rx1 and y1 > ry0 and y0 < ry1:
            return True
    return False


def _strip_text_intersecting(
    page,
    rects: Sequence[tuple[float, float, float, float]],
) -> int:
    """Remove text-show operators intersecting ``rects`` from a page.

    Returns the number of removed show operations.  Graphics, images, paths
    and text outside translated block rectangles are left untouched.
    """
    if not rects:
        return 0
    content = page.get_contents()
    if content is None:
        return 0

    ctm = _IDENTITY
    ctm_stack: list[tuple[float, ...]] = []
    tm = _IDENTITY
    tlm = _IDENTITY
    font_size = 1.0
    h_scale = 1.0
    char_spacing = 0.0
    word_spacing = 0.0
    leading = 0.0
    rise = 0.0
    in_text = False
    removed = 0
    new_operations: list[tuple[list, bytes]] = []

    def advance(amount: float) -> None:
        nonlocal tm
        tm = _mat_mul(tm, _mat_translate(amount, 0.0))

    def next_line() -> None:
        nonlocal tm, tlm
        tlm = _mat_mul(tlm, _mat_translate(0.0, -leading))
        tm = tlm

    for operands, op in content.operations:
        if op == b"q":
            ctm_stack.append(ctm)
            new_operations.append((operands, op))
            continue
        if op == b"Q":
            if ctm_stack:
                ctm = ctm_stack.pop()
            new_operations.append((operands, op))
            continue
        if op == b"cm":
            if len(operands) >= 6:
                matrix = tuple(_as_float(v) for v in operands[:6])
                ctm = _mat_mul(ctm, matrix)
            new_operations.append((operands, op))
            continue
        if op == b"BT":
            in_text = True
            tm = _IDENTITY
            tlm = _IDENTITY
            new_operations.append((operands, op))
            continue
        if op == b"ET":
            in_text = False
            new_operations.append((operands, op))
            continue
        if not in_text:
            new_operations.append((operands, op))
            continue
        if op == b"Tf":
            if len(operands) >= 2:
                font_size = abs(_as_float(operands[1], 1.0))
            new_operations.append((operands, op))
            continue
        if op == b"Tm":
            if len(operands) >= 6:
                tm = tuple(_as_float(v) for v in operands[:6])
                tlm = tm
            new_operations.append((operands, op))
            continue
        if op in (b"Td", b"TD"):
            if len(operands) >= 2:
                tx = _as_float(operands[0])
                ty = _as_float(operands[1])
                tlm = _mat_mul(tlm, _mat_translate(tx, ty))
                tm = tlm
                if op == b"TD":
                    leading = -ty
            new_operations.append((operands, op))
            continue
        if op == b"T*":
            next_line()
            new_operations.append((operands, op))
            continue
        if op == b"TL":
            if operands:
                leading = _as_float(operands[0])
            new_operations.append((operands, op))
            continue
        if op == b"Tc":
            if operands:
                char_spacing = _as_float(operands[0])
            new_operations.append((operands, op))
            continue
        if op == b"Tw":
            if operands:
                word_spacing = _as_float(operands[0])
            new_operations.append((operands, op))
            continue
        if op == b"Tz":
            if operands:
                h_scale = _as_float(operands[0], 100.0) / 100.0
            new_operations.append((operands, op))
            continue
        if op == b"Ts":
            if operands:
                rise = _as_float(operands[0])
            new_operations.append((operands, op))
            continue
        if op in (b"Tj", b"TJ", b"'", b'"'):
            if op in (b"'", b'"'):
                if op == b'"' and len(operands) >= 2:
                    word_spacing = _as_float(operands[0])
                    char_spacing = _as_float(operands[1])
                next_line()
            text = _show_operand_text(operands, op)
            bbox = _text_bbox(
                text,
                tm=tm,
                ctm=ctm,
                font_size=font_size,
                h_scale=h_scale,
                rise=rise,
            )
            hit = bbox is not None and _bbox_hits_rects(bbox, rects)
            if hit:
                removed += 1
                if op == b"'":
                    new_operations.append(([], b"T*"))
                elif op == b'"':
                    if len(operands) >= 2:
                        new_operations.append(([operands[0]], b"Tw"))
                        new_operations.append(([operands[1]], b"Tc"))
                    new_operations.append(([], b"T*"))
            else:
                new_operations.append((operands, op))
            units = sum(_char_weight(ch) for ch in text)
            advance(
                units * font_size * h_scale
                + char_spacing * max(0, len(text) - 1)
                + word_spacing * text.count(" ")
            )
            continue
        new_operations.append((operands, op))

    if removed:
        content.operations = new_operations
        page.replace_contents(content)
    return removed


# --- overlay drawing -------------------------------------------------------


def _draw_rich_line(
    c,
    line: PlacedLine,
    typography: Typography,
    font_names: dict[Path, str],
    geom: _PageGeometry | float,
) -> None:
    from reportlab.pdfbase import pdfmetrics

    if not isinstance(geom, _PageGeometry):
        geom = _PageGeometry(width=0.0, height=float(geom), rotation=0)
    fs = float(line.font_size)
    line_h = max(1.0, line.rect.height)
    baseline_top = line.rect.y0 + (line_h - fs) / 2.0 + 0.88 * fs
    origin_x, origin_y = _map_layout_point(line.rect.x0, baseline_top, geom)
    c.saveState()
    c.translate(origin_x, origin_y)
    if geom.rotation % 360:
        # Content is in unrotated page space; the viewer applies /Rotate.
        c.rotate(geom.rotation % 360)
    x = 0.0
    for run_text, script, path in iter_styled_runs(line.text, line.style, typography):
        fname = font_names.get(path)
        if fname is None:
            fname = register_reportlab_font(path)
            font_names[path] = fname
        scale = _SCRIPT_SCALE if script in ("sup", "sub") else 1.0
        run_fs = fs * scale
        dy = 0.0
        if script == "sup":
            dy = 0.34 * fs
        elif script == "sub":
            dy = -0.20 * fs
        if line.char_spacing:
            text_obj = c.beginText(x, dy)
            text_obj.setFont(fname, run_fs)
            text_obj.setCharSpace(line.char_spacing)
            text_obj.textOut(run_text)
            c.drawText(text_obj)
            x += float(pdfmetrics.stringWidth(run_text, fname, run_fs))
            x += line.char_spacing * len(run_text)
        else:
            c.setFont(fname, run_fs)
            c.drawString(x, dy, run_text)
            x += float(pdfmetrics.stringWidth(run_text, fname, run_fs))
    c.restoreState()


def compose_pdf(
    source_pdf: Path | str,
    output_pdf: Path | str,
    layout: LayoutSkeleton,
    typeset: TypesetResult,
    *,
    font_path: Path | str | None = None,
    typography: Typography | None = None,
    cover_color: tuple[float, float, float] = (1.0, 1.0, 1.0),
) -> Path:
    """Write a translated PDF preserving figure/table positions and columns."""
    del cover_color  # kept for API compatibility; no opaque cover is drawn
    PdfReader, PdfWriter, canvas = _require_compose_deps()

    src = Path(source_pdf)
    dst = Path(output_pdf)
    if typography is None:
        if font_path is None:
            raise ComposeError("compose_pdf requires typography or font_path")
        font_file = Path(font_path)
        if not font_file.is_file():
            raise ComposeError(f"Font file not found: {font_file}")
        typography = Typography(body_cjk=font_file, heading_cjk=font_file)
    if not src.is_file():
        raise ComposeError(f"Source PDF not found: {src}")

    reader = PdfReader(str(src))
    if reader.is_encrypted:
        try:
            decrypted = reader.decrypt("")
        except Exception:
            decrypted = 0
        if not decrypted:
            raise ComposeError(f"PDF is password-protected and cannot be composed: {src}")
    if len(reader.pages) != layout.page_count:
        raise ComposeError(
            f"PDF page count ({len(reader.pages)}) does not match bundle layout ({layout.page_count})"
        )

    font_names: dict[Path, str] = {}
    for path in typography.font_paths():
        font_names[path] = register_reportlab_font(path)
    lines_by_page = _group_lines_by_page(typeset.lines)
    rendered_ids = typeset.rendered_block_ids
    erase_rects_by_page: dict[int, list[Rect]] = defaultdict(list)
    for block in layout.blocks:
        if rendered_ids:
            if block.block_id not in rendered_ids:
                continue
        elif not is_translatable(block):
            continue
        erase_rects_by_page[block.page].append(block.rect.expand(1.5))

    total_pages = max(
        [layout.page_count]
        + list(lines_by_page)
        + list(typeset.extension_pages)
    )

    # Build page geometry from source pages; extension pages are unrotated.
    page_geometries: dict[int, _PageGeometry] = {}
    for page_no in range(1, layout.page_count + 1):
        page_geometries[page_no] = _page_geometry(reader.pages[page_no - 1])
    for page_no in range(layout.page_count + 1, total_pages + 1):
        page_w, page_h = layout.page_sizes.get(
            page_no, layout.page_sizes.get(1, (595.276, 790.866))
        )
        page_geometries[page_no] = _PageGeometry(page_w, page_h, 0)

    # 1) Transparent overlay PDF (one page per output page).
    overlay_buf = io.BytesIO()
    c = canvas.Canvas(overlay_buf, pagesize=(595.276, 790.866), pageCompression=1)
    for page_no in range(1, total_pages + 1):
        geom = page_geometries[page_no]
        c.setPageSize((geom.width, geom.height))
        lines = lines_by_page.get(page_no, [])
        if lines:
            c.setFillColorRGB(0.0, 0.0, 0.0)
            for line in lines:
                _draw_rich_line(c, line, typography, font_names, geom)
        c.showPage()
    c.save()
    overlay_buf.seek(0)
    overlay_reader = PdfReader(overlay_buf)

    # 2) Clone source document, strip translated source text from content
    # streams, then merge the transparent text overlay.
    writer = PdfWriter(clone_from=reader)
    for page_no in range(1, layout.page_count + 1):
        page = writer.pages[page_no - 1]
        geom = page_geometries[page_no]
        rects_user = [
            _map_layout_rect(rect, geom)
            for rect in erase_rects_by_page.get(page_no, [])
        ]
        _strip_text_intersecting(page, rects_user)
        if page_no <= len(overlay_reader.pages):
            page.merge_page(overlay_reader.pages[page_no - 1], over=True)
    for page_no in range(layout.page_count + 1, total_pages + 1):
        writer.add_page(overlay_reader.pages[page_no - 1])

    dst.parent.mkdir(parents=True, exist_ok=True)
    with dst.open("wb") as fh:
        writer.write(fh)
    return dst


def render_previews(
    pdf_path: Path | str,
    output_dir: Path | str,
    *,
    pages: Sequence[int] | None = None,
    dpi: float = 110.0,
) -> list[Path]:
    """Render page PNG previews via PaperForge-ocr's PdfiumBackend (pypdfium2)."""
    from paperforge_ocr.pdf import get_pdf_backend

    src = Path(pdf_path)
    out_dir = Path(output_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    written: list[Path] = []
    with get_pdf_backend("pdfium").open(src) as handle:
        total = handle.page_count
        target_pages = list(pages) if pages else list(range(1, min(total, 2) + 1))
        for page_no in target_pages:
            if page_no < 1 or page_no > total:
                continue
            image = handle.render_page_rgb(page_no - 1, dpi=dpi)
            path = out_dir / f"page_{page_no:03d}.png"
            image.save(path)
            written.append(path)
    return written
