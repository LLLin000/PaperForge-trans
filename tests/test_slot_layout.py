from paperforge_trans.bundle import LoadedBundle
from paperforge_trans.layout import build_layout
from paperforge_trans.models import Block, FloatRegion, Rect


def _block(
    block_id: str,
    role: str,
    rect: tuple[float, float, float, float],
    reading_order: int,
    text: str = "text",
    *,
    page: int = 1,
) -> Block:
    return Block(
        block_id,
        page,
        role,
        text,
        Rect(*rect),
        reading_order=reading_order,
    )


def _bundle(blocks: list[Block], *, floats: list[FloatRegion] | None = None) -> LoadedBundle:
    return LoadedBundle(
        doc_id="slots",
        bundle_dir=None,  # type: ignore[arg-type]
        pdf_path=None,
        page_sizes={1: (600.0, 800.0), 2: (600.0, 800.0)},
        blocks=blocks,
        floats=floats or [],
        warnings=["from POCR"],
    )


def test_reading_order_wins_over_geometry_and_breaks_ties_stably() -> None:
    blocks = [
        _block("later", "body_paragraph", (40, 20, 280, 60), 9),
        _block("early-right", "body_paragraph", (310, 300, 560, 340), 2),
        _block("early-left", "body_paragraph", (40, 400, 280, 440), 2),
    ]

    frames = build_layout(_bundle(blocks)).frames

    assert [frame.block_ids for frame in frames] == [["early-right"], ["early-left"], ["later"]]
    assert [frame.order for frame in frames] == [2, 2, 9]
    assert [frame.rect.x0 for frame in frames] == [310, 40, 40]
    assert [frame.rect.y0 for frame in frames] == [300, 400, 20]
    assert all(frame.rect.y1 >= block.rect.y1 for frame, block in zip(frames, (blocks[1], blocks[2], blocks[0]), strict=True))


def test_anchor_roles_each_get_their_own_exact_frame() -> None:
    blocks = [
        _block("title", "paper_title", (40, 20, 560, 70), 1),
        _block("abstract", "abstract_body", (40, 80, 560, 150), 2),
        _block("caption", "figure_caption", (50, 300, 550, 330), 3),
        _block("table-caption", "table_caption", (50, 400, 550, 430), 4),
        _block("footnote", "footnote", (40, 700, 560, 730), 5),
    ]

    frames = build_layout(_bundle(blocks)).frames

    assert [frame.block_ids for frame in frames] == [[block.block_id] for block in blocks]
    assert all(
        frame.rect.x0 == block.rect.x0
        and frame.rect.y0 == block.rect.y0
        and frame.rect.x1 == block.rect.x1
        and frame.rect.y1 >= block.rect.y1
        for frame, block in zip(frames, blocks, strict=True)
    )
    assert all(frame.column == -1 for frame in frames)


def test_fixed_blocks_are_not_frames_and_body_slots_form_ordered_chain() -> None:
    body_a = _block("body-a", "body_paragraph", (40, 100, 280, 180), 4)
    figure = _block("figure", "figure_asset", (300, 100, 560, 300), 5, "")
    body_b = _block("body-b", "body_paragraph", (320, 320, 560, 400), 6)
    formula = _block("formula", "formula", (100, 430, 500, 470), 7, "")
    float_regions = [
        FloatRegion("figure", "figure", 1, figure.rect),
        FloatRegion("formula", "formula", 1, formula.rect),
    ]

    layout = build_layout(_bundle([body_a, figure, body_b, formula], floats=float_regions))

    assert [frame.block_ids for frame in layout.frames] == [["body-a"], ["body-b"]]
    assert [(f.rect.x0, f.rect.y0, f.rect.x1) for f in layout.frames] == [
        (40, 100, 280),
        (320, 320, 560),
    ]
    assert layout.frames[0].rect.y1 >= body_a.rect.y1
    assert layout.frames[1].rect.y1 >= body_b.rect.y1
    assert layout.floats == float_regions
    assert [frame.column for frame in layout.frames] == [0, 0]


def test_extension_template_uses_single_body_column_and_valid_bounds() -> None:
    blocks = [
        _block("body-a", "body_paragraph", (40, 100, 280, 180), 1),
        _block("body-b", "body_paragraph", (320, 200, 560, 280), 2),
    ]

    layout = build_layout(_bundle(blocks))

    assert layout.template_columns == [(40, 560)]
    assert layout.column_counts == {1: 1, 2: 1}
    assert layout.column_bands[1] == [(40, 560)]
    assert layout.template_top == 100
    assert layout.template_bottom == 744
    assert layout.template_columns[0][0] < layout.template_columns[0][1]
    assert layout.template_top < layout.template_bottom


def test_two_column_footnotes_do_not_form_one_overlapping_full_width_frame() -> None:
    blocks = [
        _block("left-fn", "footnote", (50, 700, 280, 720), 1, "left note"),
        _block("right-fn", "footnote", (320, 710, 560, 730), 2, "right note"),
        _block("right-body", "body_paragraph", (320, 650, 560, 705), 3, "right body"),
    ]
    layout = build_layout(_bundle(blocks))
    footnote_frames = [f for f in layout.frames if any(bid.endswith("fn") for bid in f.block_ids)]
    assert len(footnote_frames) == 2
    assert all(f.rect.width < 300 for f in footnote_frames)
    assert not any(
        a.rect.intersection(b.rect)
        for a in footnote_frames
        for b in layout.frames
        if a is not b
    )
