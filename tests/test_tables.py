from __future__ import annotations

import json
from pathlib import Path

from paperforge_trans.mathrich import latex_to_rich
from paperforge_trans.models import Rect
from paperforge_trans.tables import (
    PageEvidence,
    PdfSpan,
    PdfWord,
    fit_table_grid,
    load_table_assets,
    match_tokens,
    parse_table_html,
)


def _words_for_grid(
    lines: list[list[tuple[str, float, float]]],
    row_h: float = 10.0,
    row_gap: float = 0.0,
) -> list[PdfWord]:
    words: list[PdfWord] = []
    for r, row in enumerate(lines):
        y0 = 100.0 + r * (row_h + row_gap)
        for text, x0, width in row:
            words.append(PdfWord(Rect(x0, y0, x0 + width, y0 + row_h), text))
    return words


def test_parse_table_html_spans_math_and_phantom_column() -> None:
    html = (
        "<table>"
        "<tr><th>Group</th><th>Group</th><th>Value</th><th></th></tr>"
        "<tr><td rowspan='2'>A</td><td>c1</td><td>$ 1.2 \\pm 0.3 $</td><td></td></tr>"
        "<tr><td>c2</td><td>normal</td><td></td></tr>"
        "</table>"
    )
    grid = parse_table_html(html)
    assert grid.rows == 3
    assert grid.cols == 3  # trailing empty OCR column dropped
    c00 = grid.cell_at(0, 0)
    c02 = grid.cell_at(0, 2)
    c10 = grid.cell_at(1, 0)
    c22 = grid.cell_at(2, 2)
    assert c00 is not None and c00.colspan == 2  # repeated header collapsed
    assert c02 is not None and c02.text == "Value"
    assert c10 is not None and c10.rowspan == 2
    assert c22 is not None and c22.text == "normal"


def test_fit_basic_grid_and_empty_label_column() -> None:
    html = (
        "<table>"
        "<tr><td></td><td>Grade 1</td><td>Grade 2</td></tr>"
        "<tr><td>Patients</td><td>210</td><td>96</td></tr>"
        "<tr><td>Age (y)</td><td>66.3 ± 10.2</td><td>69.7 ± 8.2</td></tr>"
        "</table>"
    )
    words = _words_for_grid(
        [
            [("Grade", 120, 28), ("1", 152, 6), ("Grade", 230, 28), ("2", 262, 6)],
            [("Patients", 20, 42), ("210", 120, 18), ("96", 230, 14)],
            [("Age", 20, 18), ("(y)", 40, 16), ("66", 120, 14), ("±", 138, 8), ("10", 150, 14)],
        ]
    )
    ev = PageEvidence(
        page=1,
        page_size=(595.0, 792.0),
        rotation=0,
        words=words,
        lines=[],
        h_rules=[(10, 99, 300, 99), (10, 111, 300, 111), (10, 130, 300, 130)],
    )
    grid = parse_table_html(html)
    fit = fit_table_grid(grid, Rect(10, 96, 300, 134), ev)
    assert fit.warnings == []
    assert fit.col_bounds[0] == 10
    assert fit.col_bounds[1] > 60  # first column is not squeezed
    assert fit.col_bounds[1] < 120
    assert fit.cell_scores[(1, 1)] >= 0.99
    assert len(fit.cell_rects) == len(grid.cells)


def test_hidden_body_text_token_filter() -> None:
    html = "<table><tr><td>Scarce</td><td>Outcome</td></tr></table>"
    table_words = [
        PdfWord(Rect(10, 100, 50, 110), "Scarce"),
        PdfWord(Rect(100, 100, 140, 110), "Outcome"),
    ]
    # Hidden running text underneath the table overlay.
    hidden = [
        PdfWord(Rect(60, 101, 140, 111), "Unrelated"),
        PdfWord(Rect(142, 101, 190, 111), "bodytext"),
    ]
    ev = PageEvidence(
        page=1,
        page_size=(595.0, 792.0),
        rotation=0,
        words=table_words + hidden,
        lines=[],
    )
    grid = parse_table_html(html)
    raw = fit_table_grid(grid, Rect(5, 95, 200, 115), ev)
    filtered = fit_table_grid(
        grid, Rect(5, 95, 200, 115), ev, restrict_texts=["Scarce", "Outcome"]
    )
    assert filtered.matched_tokens >= raw.matched_tokens
    assert filtered.cell_scores[(0, 0)] == 1.0
    assert filtered.cell_scores[(0, 1)] == 1.0


def test_rotated_content_table_recovers_display_rects() -> None:
    def rotate(rect: Rect, rot: int) -> Rect:
        if rot == 90:
            return Rect(-rect.y1, rect.x0, -rect.y0, rect.x1)
        if rot == 270:
            return Rect(rect.y0, -rect.x1, rect.y1, -rect.x0)
        return rect

    html = "<table><tr><td>Alpha</td><td>Beta</td></tr><tr><td>Gamma</td><td>Delta</td></tr></table>"
    # Upright table coordinates before rotation.
    upright_bbox = Rect(-120.0, 0.0, -60.0, 20.0)
    col_bounds = [-120.0, -90.0, -60.0]
    row_bounds = [0.0, 10.0, 20.0]
    cells_text = [["Alpha", "Beta"], ["Gamma", "Delta"]]
    spans: list[PdfSpan] = []
    for r in range(2):
        for c in range(2):
            rect_u = Rect(
                col_bounds[c] + 2,
                row_bounds[r] + 1,
                col_bounds[c] + 28,
                row_bounds[r] + 9,
            )
            # Forward rotation used by the fitter is 90; display is inverse.
            rect_d = rotate(rect_u, 270)
            spans.append(PdfSpan(rect_d, cells_text[r][c] + " ", direction=(0.0, -1.0)))
    display_bbox = rotate(upright_bbox, 270)
    ev = PageEvidence(
        page=1,
        page_size=(595.0, 792.0),
        rotation=0,
        words=[],
        lines=[],
        spans=spans,
    )
    grid = parse_table_html(html)
    fit = fit_table_grid(grid, display_bbox, ev)
    assert "rotated:90" in fit.method
    assert fit.matched_tokens == fit.total_cell_tokens
    # Cell rects are returned in display coordinates (tall and narrow).
    rect = fit.cell_rects[(0, 0)]
    assert rect.width == 10.0
    assert rect.height == 30.0
    assert rect.height > rect.width


def test_geometry_only_fallback_for_garbled_pdf_layer() -> None:
    html = "<table><tr><td>Alpha</td><td>Beta</td></tr><tr><td>One</td><td>Two</td></tr></table>"
    words = [
        PdfWord(Rect(10, 10, 42, 16), "Whaha\x03"),
        PdfWord(Rect(90, 10, 122, 16), "Wheta\x03"),
        PdfWord(Rect(10, 30, 28, 36), "Qne\x03"),
        PdfWord(Rect(90, 30, 108, 36), "Tzr\x03"),
    ]
    ev = PageEvidence(
        page=1,
        page_size=(595.0, 792.0),
        rotation=0,
        words=words,
        lines=[],
        h_rules=[(5, 5, 130, 5), (5, 22, 130, 22), (5, 40, 130, 40)],
    )
    grid = parse_table_html(html)
    fit = fit_table_grid(grid, Rect(5, 5, 130, 40), ev)
    assert fit.method == "geometry-only"
    assert fit.cell_rects[(0, 0)].width > 40
    assert fit.cell_rects[(1, 1)].y0 >= fit.cell_rects[(0, 1)].y1


def test_no_pdf_words_is_a_clear_warning() -> None:
    ev = PageEvidence(
        page=1,
        page_size=(595.0, 792.0),
        rotation=0,
        words=[],
        lines=[],
    )
    fit = fit_table_grid(
        parse_table_html("<table><tr><td>A</td></tr></table>"),
        Rect(10, 10, 100, 50),
        ev,
    )
    assert any("no PDF words" in w for w in fit.warnings)
    assert fit.matched_tokens == 0


def test_load_table_assets_reads_resolved_block_html_and_bbox(tmp_path: Path) -> None:
    bundle = tmp_path / "bundle"
    (bundle / "derived").mkdir(parents=True)
    (bundle / "evidence").mkdir()
    html = "<table><tr><td>A</td><td>B</td></tr></table>"
    (bundle / "derived" / "resolved_document.json").write_text(
        json.dumps(
            {
                "blocks": [
                    {
                        "block_id": "p1_b1",
                        "page": 1,
                        "role": "table_asset",
                        "bbox": {"space": "provider", "x0": 100, "y0": 200, "x1": 900, "y1": 400},
                        "text": html,
                    }
                ],
                "tables": [],
            }
        ),
        encoding="utf-8",
    )
    (bundle / "derived" / "blocks.structured.jsonl").write_text(
        json.dumps({"page": 1, "page_width": 1200, "page_height": 1600}) + "\n",
        encoding="utf-8",
    )
    (bundle / "evidence" / "document_evidence.json").write_text(
        json.dumps(
            {
                "pages": [
                    {"page": 1, "page_width_pt": 600, "page_height_pt": 800}
                ]
            }
        ),
        encoding="utf-8",
    )
    assets = load_table_assets(bundle)
    assert len(assets) == 1
    asset = assets[0]
    assert asset.page == 1
    assert asset.html == html
    assert asset.bbox.to_list() == [50.0, 100.0, 450.0, 200.0]


def test_math_helpers_cover_table_arrows_and_ring() -> None:
    assert latex_to_rich(r"\uparrow") == "↑"
    assert latex_to_rich(r"\downarrow") == "↓"
    assert latex_to_rich(r"\mathring{A}") == "Å"
    assert match_tokens("P. aeruginosa 4-5") == ["p", "aeruginosa", "4", "5"]
    assert match_tokens("项目 得分") == ["项目", "得分"]
