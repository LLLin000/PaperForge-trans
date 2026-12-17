from paperforge_trans.bundle import LoadedBundle
from paperforge_trans.layout import build_layout, infer_column_bands
from paperforge_trans.models import Block, FloatRegion, Rect


def _block(bid: str, role: str, rect: tuple[float, float, float, float], order: int, text: str = "x") -> Block:
    return Block(
        block_id=bid,
        page=1,
        role=role,
        text=text,
        rect=Rect(*rect),
        reading_order=order,
        font_size=10.0,
    )


def test_column_bands_two_columns_with_stray_narrow_block() -> None:
    blocks = [
        _block("l1", "body_paragraph", (40, 100, 290, 180), 1),
        _block("l2", "body_paragraph", (40, 180, 290, 260), 2),
        _block("r1", "body_paragraph", (310, 100, 560, 180), 3),
        _block("r2", "body_paragraph", (310, 180, 560, 260), 4),
        _block("stray", "body_paragraph", (400, 20, 560, 30), 5),
    ]
    bands = infer_column_bands(blocks, 600.0)
    assert len(bands) == 2
    assert bands[0][0] == 40 and bands[0][1] == 290
    assert bands[1][0] == 310 and bands[1][1] == 560


def test_column_bands_single_column() -> None:
    blocks = [
        _block("a", "body_paragraph", (40, 60, 560, 160), 1),
        _block("b", "body_paragraph", (40, 160, 560, 260), 2),
    ]
    bands = infer_column_bands(blocks, 600.0)
    assert len(bands) == 1
    assert bands[0] == (40, 560)


def test_build_layout_splits_frames_around_full_width_float_and_caption() -> None:
    blocks = [
        _block("l1", "body_paragraph", (40, 60, 290, 190), 1, "left one"),
        _block("l2", "body_paragraph", (40, 190, 290, 300), 2, "left two"),
        _block("r1", "body_paragraph", (310, 60, 560, 190), 3, "right one"),
        _block("r2", "body_paragraph", (310, 190, 560, 300), 4, "right two"),
        _block("fig", "figure_asset", (80, 320, 520, 520), 5, ""),
        _block("cap", "figure_caption", (80, 530, 520, 560), 6, "Fig. 1 | caption"),
    ]
    bundle = LoadedBundle(
        doc_id="synthetic",
        bundle_dir=None,  # type: ignore[arg-type]
        pdf_path=None,
        page_sizes={1: (600.0, 800.0)},
        blocks=blocks,
        floats=[FloatRegion("fig", "figure", 1, Rect(80, 320, 520, 520))],
    )
    layout = build_layout(bundle)
    assert layout.column_counts[1] == 2
    assert len(layout.frames) == 3
    left, right, caption = layout.frames
    assert left.column == 0 and left.rect.x0 == 40 and left.rect.x1 == 290
    assert right.column == 1 and right.rect.x0 == 310 and right.rect.x1 == 560
    # frames stop above the fixed figure
    assert left.rect.y1 <= 320 and right.rect.y1 <= 320
    # caption is its own full-width anchor frame below the figure
    assert caption.column == -1
    assert caption.rect.y0 == 530
    assert caption.block_ids == ["cap"]
    assert [f.order for f in layout.frames] == [1, 2, 3]


def test_footnote_gets_its_own_anchor_frame_below_body() -> None:
    blocks = [
        _block("b1", "body_paragraph", (40, 100, 290, 600), 1, "body"),
        _block("fn", "footnote", (40, 620, 290, 650), 2, "footnote"),
    ]
    bundle = LoadedBundle(
        doc_id="synthetic",
        bundle_dir=None,  # type: ignore[arg-type]
        pdf_path=None,
        page_sizes={1: (600.0, 800.0)},
        blocks=blocks,
        floats=[],
    )
    layout = build_layout(bundle)
    assert len(layout.frames) == 2
    body, foot = layout.frames
    assert body.block_ids == ["b1"]
    assert body.rect.y1 <= 620
    assert foot.block_ids == ["fn"]
    assert foot.rect.y0 == 620
    assert foot.rect.y1 > foot.rect.y0
    assert foot.order > body.order
