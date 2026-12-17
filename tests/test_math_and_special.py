from pathlib import Path

from paperforge_trans.mathrich import latex_to_rich, protect_math, restore_math
from paperforge_trans.models import Block, Frame, LayoutSkeleton, Rect, TranslationUnit
from paperforge_trans.typeset import (
    ApproxMeasurer,
    iter_styled_runs,
    resolve_typography,
)
from paperforge_trans.units import build_units


def test_protect_and_restore_math() -> None:
    source = "Use a patch size of $ 4 \\times 4 $ and $ \\frac{H}{4} $ tokens."
    protected, tokens = protect_math(source)
    assert "⟦MATH0⟧" in protected and "⟦MATH1⟧" in protected
    assert len(tokens) == 2
    assert restore_math(protected, tokens) == "Use a patch size of 4 × 4 and H/4 tokens."
    # Recover when a model renumbers a single placeholder.
    assert restore_math("⟦1⟧ tokens", [r"4 \times 4"]) == "4 × 4 tokens"
    # Pure citation/footnote scripts become literal rich tags, not placeholders.
    script_protected, script_tokens = protect_math("work $ ^{31} $ and $ ^{*} $ done")
    assert script_tokens == []
    assert "<sup>31</sup>" in script_protected
    assert "<sup>*</sup>" in script_protected


def test_latex_to_rich_flattens_nested_scripts_and_symbols() -> None:
    assert latex_to_rich(r"$ \frac{1}{\sqrt{d_k}} $") == "1/√d<sub>k</sub>"
    assert latex_to_rich(r"$ \lfloor \frac{M}{2} \rfloor $") == "⌊ M/2 ⌋"
    assert latex_to_rich(r"$ \mathbb{R}^{M^2 \times d_k} $") == "ℝ<sup>M² × dₖ</sup>"
    assert latex_to_rich(r"$ \hat{\mathbf{z}}^{l}=\mathrm{W-MSA} $") == "ẑ<sup>l</sup>=W-MSA"
    assert "<sup>M² × d<sub>k</sub></sup>" not in latex_to_rich(
        r"$ \mathbb{R}^{M^2 \times d_k} $"
    )


def test_unicode_special_symbols_use_fallback_font() -> None:
    typo = resolve_typography("zh")
    if typo is None or typo.fallback is None:
        return
    runs = iter_styled_runs("B ∈ ℝ × α χ ⌊", "body", typo)
    assert runs
    by_char: dict[str, Path] = {}
    for run_text, _script, path in runs:
        for ch in run_text:
            by_char[ch] = path
    # ∈ and ⌊ are absent from Times New Roman -> math fallback face.
    assert by_char["∈"] == typo.fallback
    assert by_char["⌊"] == typo.fallback
    assert by_char["ℝ"] != typo.fallback or by_char["ℝ"].is_file()


def test_caption_owner_merge_across_split_blocks() -> None:
    layout = LayoutSkeleton(
        doc_id="doc",
        page_sizes={1: (600, 800)},
        blocks=[
            Block(
                "c1",
                1,
                "figure_caption",
                "Fig. 1 | First half of the caption.",
                Rect(40, 40, 280, 80),
                1,
                font_size=8.0,
                owner_id="fig1",
            ),
            Block(
                "c2",
                1,
                "figure_caption",
                "Second half continues with panel b.",
                Rect(320, 40, 560, 80),
                2,
                font_size=8.0,
                owner_id="fig1",
            ),
            Block(
                "c3",
                1,
                "figure_caption",
                "Fig. 2 | A different figure.",
                Rect(40, 200, 280, 240),
                3,
                font_size=8.0,
                owner_id="fig2",
            ),
        ],
        floats=[],
        frames=[],
        column_counts={1: 2},
        column_bands={1: [(40, 280), (320, 560)]},
        template_columns=[(40, 280), (320, 560)],
        template_top=40,
        template_bottom=740,
    )
    units = build_units(layout)
    captions = [u for u in units if u.kind == "caption"]
    assert len(captions) == 2
    merged = captions[0]
    assert merged.owner_id == "fig1"
    assert merged.block_ids == ["c1", "c2"]
    assert "First half" in merged.text and "Second half" in merged.text
    assert captions[1].block_ids == ["c3"]


def test_footnote_continuation_across_columns_merges() -> None:
    layout = LayoutSkeleton(
        doc_id="doc",
        page_sizes={1: (600, 800)},
        blocks=[
            Block(
                "fn_l",
                1,
                "footnote",
                "See the note spanning from the left column to the",
                Rect(40, 700, 280, 720),
                1,
                font_size=8.0,
            ),
            Block(
                "fn_r",
                1,
                "footnote",
                "right column, which continues the same footnote.",
                Rect(320, 700, 560, 720),
                2,
                font_size=8.0,
            ),
        ],
        floats=[],
        frames=[],
        column_counts={1: 2},
        column_bands={1: [(40, 280), (320, 560)]},
        template_columns=[(40, 280), (320, 560)],
        template_top=40,
        template_bottom=740,
    )
    units = build_units(layout)
    assert len(units) == 1
    assert units[0].block_ids == ["fn_l", "fn_r"]
    assert "right column" in units[0].text


def test_body_paragraphs_do_not_merge_across_a_formula_float() -> None:
    from paperforge_trans.models import FloatRegion

    layout = LayoutSkeleton(
        doc_id="doc",
        page_sizes={1: (600, 800)},
        blocks=[
            Block(
                "b1",
                1,
                "body_paragraph",
                "We compute the matrix of outputs as:",
                Rect(40, 80, 560, 100),
                1,
                font_size=10.0,
            ),
            Block(
                "b2",
                1,
                "body_paragraph",
                "The two most commonly used attention functions are additive attention.",
                Rect(40, 180, 560, 210),
                2,
                font_size=10.0,
            ),
        ],
        floats=[FloatRegion("eq1", "formula", 1, Rect(150, 110, 450, 160))],
        frames=[],
        column_counts={1: 1},
        column_bands={1: [(40, 560)]},
        template_columns=[(40, 560)],
        template_top=40,
        template_bottom=740,
    )
    units = build_units(layout)
    assert [u.block_ids for u in units] == [["b1"], ["b2"]]


def test_typeset_does_not_overflow_with_special_glyphs() -> None:
    frames = [Frame("f1", 1, 0, Rect(40, 40, 300, 740), 1, ["b1"])]
    layout = LayoutSkeleton(
        doc_id="doc",
        page_sizes={1: (600, 800)},
        blocks=[
            Block(
                "b1",
                1,
                "body_paragraph",
                "text",
                Rect(40, 40, 300, 740),
                1,
                font_size=9.0,
            )
        ],
        floats=[],
        frames=frames,
        column_counts={1: 1},
        column_bands={1: [(40, 300)]},
        template_columns=[(40, 300)],
        template_top=40,
        template_bottom=740,
    )
    unit = TranslationUnit(
        unit_id="u1",
        kind="paragraph",
        role="body_paragraph",
        text="source",
        block_ids=["b1"],
        font_size=9.0,
        target_text="公式：B ∈ ℝ<sup>M² × dₖ</sup>，⌊M/2⌋ ≤ α × χ → Å。",
    )
    from paperforge_trans.typeset import typeset_units

    result = typeset_units([unit], layout, ApproxMeasurer(), cjk=True)
    assert result.lines
    assert not result.overflow
    typo = resolve_typography("zh")
    if typo is not None:
        from paperforge_trans.typeset import ReportLabMeasurer

        measurer = ReportLabMeasurer(typo.body_cjk, typography=typo)
        assert measurer.width(result.lines[0].text, 9.0) > 0
