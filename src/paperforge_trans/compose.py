"""Fast vector-preserving PDF composition without PyMuPDF.

Pipeline (all permissive-license dependencies):
1. Build a ReportLab overlay PDF: opaque cover rectangles over the source
   text blocks that were translated, plus the typeset target text lines.
2. Merge the overlay onto each original page with pypdf (original page stays a
   vector page: figures, tables, formulas, and untranslated chrome untouched).
3. Append overflow continuation pages from the overlay.
4. Render PNG previews through PaperForge-ocr's PdfiumBackend (pypdfium2).

Known trade-off (phase 1): source glyphs are covered, not stripped from the
content stream, so original-language text remains extractable underneath the
overlay.  Phase 2 can strip covered text operators in-flow with a pypdf
content-stream filter without changing this contract.
"""

from __future__ import annotations

import io
import re
from collections import defaultdict
from collections.abc import Sequence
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


def _draw_rich_line(
    c,
    line: PlacedLine,
    typography: Typography,
    font_names: dict[Path, str],
    page_h: float,
) -> None:
    from reportlab.pdfbase import pdfmetrics

    fs = float(line.font_size)
    line_h = max(1.0, line.rect.height)
    baseline_top = line.rect.y0 + (line_h - fs) / 2.0 + 0.88 * fs
    x = line.rect.x0
    run_style = "heading" if line.bold else line.style
    italic = bool(line.italic) and not re.search(r"[\u3400-\u9fff]", line.text)
    for run_text, script, path in iter_styled_runs(line.text, run_style, typography):
        fname = font_names.get(path)
        if fname is None:
            fname = register_reportlab_font(path)
            font_names[path] = fname
        scale = _SCRIPT_SCALE if script in ("sup", "sub") else 1.0
        run_fs = fs * scale
        dy_top = 0.0
        if script == "sup":
            dy_top = -0.34 * fs
        elif script == "sub":
            dy_top = 0.20 * fs
        y = page_h - (baseline_top + dy_top)
        if line.char_spacing or italic:
            # Canvas has no setCharSpace; PDF Tc lives on the text object and is
            # reset automatically when the object ends. Italic is a synthetic
            # shear only for Latin-only runs; CJK output never uses faux italics.
            text_obj = c.beginText(x, y)
            text_obj.setFont(fname, run_fs)
            if italic:
                text_obj.setTextTransform(1, 0, 0.18, 1, x, y)
            if line.char_spacing:
                text_obj.setCharSpace(line.char_spacing)
            text_obj.textOut(run_text)
            c.drawText(text_obj)
            x += float(pdfmetrics.stringWidth(run_text, fname, run_fs))
            if line.char_spacing:
                x += line.char_spacing * len(run_text)
        else:
            c.setFont(fname, run_fs)
            c.drawString(x, y, run_text)
            x += float(pdfmetrics.stringWidth(run_text, fname, run_fs))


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
    if len(reader.pages) != layout.page_count:
        raise ComposeError(
            f"PDF page count ({len(reader.pages)}) does not match bundle layout ({layout.page_count})"
        )

    font_names: dict[Path, str] = {}
    for path in typography.font_paths():
        font_names[path] = register_reportlab_font(path)
    lines_by_page = _group_lines_by_page(typeset.lines)
    erase_rects_by_page: dict[int, list[Rect]] = defaultdict(list)
    for block in layout.blocks:
        if not is_translatable(block):
            continue
        erase_rects_by_page[block.page].append(block.rect.expand(0.8))

    total_pages = max(
        [layout.page_count]
        + list(lines_by_page)
        + list(typeset.extension_pages)
    )

    # 1) Overlay PDF (one page per output page, in points).
    overlay_buf = io.BytesIO()
    c = canvas.Canvas(overlay_buf, pagesize=(595.276, 790.866), pageCompression=1)
    for page_no in range(1, total_pages + 1):
        page_w, page_h = layout.page_sizes.get(
            page_no, layout.page_sizes.get(1, (595.276, 790.866))
        )
        c.setPageSize((page_w, page_h))

        rects = erase_rects_by_page.get(page_no, [])
        if rects:
            c.setFillColorRGB(*cover_color)
            for rect in rects:
                x0 = max(0.0, rect.x0)
                x1 = min(page_w, rect.x1)
                y0 = max(0.0, rect.y0)
                y1 = min(page_h, rect.y1)
                if x1 <= x0 or y1 <= y0:
                    continue
                # PDF coordinate system is bottom-left origin; layout is top-left.
                c.rect(x0, page_h - y1, x1 - x0, y1 - y0, stroke=0, fill=1)

        lines = lines_by_page.get(page_no, [])
        if lines:
            c.setFillColorRGB(0.0, 0.0, 0.0)
            for line in lines:
                _draw_rich_line(c, line, typography, font_names, page_h)
        c.showPage()
    c.save()
    overlay_buf.seek(0)
    overlay_reader = PdfReader(overlay_buf)

    # 2) Merge overlay onto original pages, append continuation pages.
    writer = PdfWriter()
    for page_no in range(1, layout.page_count + 1):
        page = reader.pages[page_no - 1]
        if page_no <= len(overlay_reader.pages):
            page.merge_page(overlay_reader.pages[page_no - 1], over=True)
        writer.add_page(page)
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
