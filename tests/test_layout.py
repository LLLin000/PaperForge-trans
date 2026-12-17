from paperforge_trans.bundle import LoadedBundle
from paperforge_trans.layout import build_layout
from paperforge_trans.models import Block, FloatRegion, Rect


def test_build_layout_preserves_slot_geometry_floats_and_warnings() -> None:
    block = Block("body", 1, "body_paragraph", "Text", Rect(40, 100, 290, 180), 7)
    fixed = Block("figure", 1, "figure_asset", "", Rect(80, 200, 520, 400), 8)
    floating = FloatRegion("figure", "figure", 1, fixed.rect)
    bundle = LoadedBundle(
        doc_id="synthetic",
        bundle_dir=None,  # type: ignore[arg-type]
        pdf_path=None,
        page_sizes={1: (600.0, 800.0)},
        blocks=[block, fixed],
        floats=[floating],
        warnings=["upstream warning"],
    )

    layout = build_layout(bundle)

    assert len(layout.frames) == 1
    frame = layout.frames[0]
    assert (frame.rect.x0, frame.rect.y0, frame.rect.x1) == (40, 100, 290)
    assert frame.rect.y1 >= block.rect.y1
    assert frame.block_ids == ["body"]
    assert layout.frames[0].order == 7
    assert layout.floats == [floating]
    assert layout.warnings == ["upstream warning"]
    assert layout.column_counts == {1: 1}
    assert layout.template_columns == [(40, 290)]
