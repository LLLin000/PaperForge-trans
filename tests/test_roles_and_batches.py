from paperforge_trans.bundle import _looks_like_formula
from paperforge_trans.models import Block, Rect, TranslationUnit, is_translatable
from paperforge_trans.translate import (
    MockProvider,
    TranslationProvider,
    _clean_unit_output,
    _plan_tasks,
    translate_units,
)


def _u(uid: str, kind: str, role: str, text: str, level: int | None = None) -> TranslationUnit:
    return TranslationUnit(
        unit_id=uid,
        kind=kind,
        role=role,
        text=text,
        block_ids=[f"b_{uid}"],
        font_size=10.0,
        heading_level=level,
    )


def test_formula_roles_are_never_translatable() -> None:
    block = Block(
        "f1",
        1,
        "formula",
        "E = mc^2",
        Rect(40, 40, 200, 60),
        1,
        owner_id="",
    )
    assert not is_translatable(block)


def test_plan_tasks_groups_body_chunks_but_isolates_captions() -> None:
    units = [
        _u("u1", "title", "paper_title", "A paper title"),
        _u("u2", "heading", "section_heading", "Introduction", level=1),
        _u("u3", "paragraph", "body_paragraph", "First body paragraph."),
        _u("u4", "paragraph", "body_paragraph", "Second body paragraph."),
        _u("u5", "caption", "figure_caption", "Fig. 1 | A caption."),
        _u("u6", "heading", "section_heading", "Methods", level=1),
        _u("u7", "paragraph", "body_paragraph", "Methods paragraph."),
    ]
    tasks = _plan_tasks(units)
    # title, heading, body chunk (2 paragraphs), caption, heading, body paragraph
    assert len(tasks) == 6
    body_batch = tasks[2]
    assert body_batch.batch is True
    assert len(body_batch.units) == 2
    assert "<p>First body paragraph.</p>" in body_batch.probe.text
    assert "<p>Second body paragraph.</p>" in body_batch.probe.text
    assert body_batch.probe.context == "Introduction"
    caption_task = tasks[3]
    assert caption_task.batch is False
    assert caption_task.units[0].unit_id == "u5"
    assert caption_task.units[0].context == ""
    assert tasks[1].units[0].context == ""
    methods_task = tasks[5]
    assert methods_task.units[0].context == "Methods"


def test_formula_detector_recognizes_math_but_not_prose() -> None:
    assert _looks_like_formula("E = mc^2")
    assert _looks_like_formula("x_i = (y_i + 1) / 2")
    assert not _looks_like_formula(
        "Deep learning models have shown great promise in medical image segmentation."
    )


def test_untranslated_heading_is_retried_with_generic_prompt() -> None:
    class RetryProvider(TranslationProvider):
        name = "retry-test"

        def __init__(self) -> None:
            self.calls: list[list[str]] = []

        def translate(self, units, *, source_lang, target_lang, glossary):
            del source_lang, target_lang, glossary
            texts = [u.text for u in units]
            self.calls.append(texts)
            if len(self.calls) == 1:
                return list(texts)  # model leaves the heading in English
            return ["1 引言" for _ in texts]

    provider = RetryProvider()
    unit = _u("h1", "heading", "section_heading", "1 Introduction", level=1)
    stats: dict[str, object] = {}
    out = translate_units(
        [unit],
        provider,
        source_lang="en",
        target_lang="zh",
        glossary={},
        stats=stats,
    )
    assert out[0].target_text == "1 引言"
    assert len(provider.calls) == 2
    assert stats["retranslated"] == 1
    assert stats["provider_calls"] == 2


def test_math_is_protected_from_provider_and_restored() -> None:
    class EchoProvider(TranslationProvider):
        name = "math-echo"

        def translate(self, units, *, source_lang, target_lang, glossary):
            del source_lang, target_lang, glossary
            return [f"译文 {u.text}" for u in units]

    unit = _u("m1", "paragraph", "body_paragraph", "Patch size $ 4 \\times 4 $.")
    out = translate_units(
        [unit],
        EchoProvider(),
        source_lang="en",
        target_lang="zh",
        glossary={},
    )
    assert "⟦" not in out[0].target_text
    assert "MATH" not in out[0].target_text
    assert "4 × 4" in out[0].target_text
    assert "\\times" not in out[0].target_text


def test_translation_emits_live_progress_events() -> None:
    units = [
        _u(f"p{i}", "paragraph", "body_paragraph", f"Paragraph number {i}.")
        for i in range(4)
    ]
    events: list[tuple[str, dict[str, object]]] = []
    translate_units(
        units,
        MockProvider(),
        source_lang="en",
        target_lang="zh",
        glossary={},
        progress=lambda name, payload: events.append((name, payload)),
    )
    names = [name for name, _ in events]
    assert names[0] == "translate_start"
    assert "translate_progress" in names
    assert names[-1] == "translate_done"
    progress_payloads = [payload for name, payload in events if name == "translate_progress"]
    assert progress_payloads[-1]["done"] == len(progress_payloads)
    assert progress_payloads[-1]["done"] == progress_payloads[-1]["tasks"]


def test_clean_unit_output_removes_leaks_and_hallucinated_tags() -> None:
    assert (
        _clean_unit_output("<p>医学图像分割。</p>", source_text="Medical image segmentation.")
        == "医学图像分割。"
    )
    leaked = (
        "当前章节为「Results > Quantitative and qualitative analysis」，"
        "仅供术语与风格参考，不要输出章节名。外部验证包含 60 项任务。"
    )
    cleaned = _clean_unit_output(leaked, source_text="External validation included tasks.")
    assert cleaned == "外部验证包含 60 项任务。"
    hallucinated = _clean_unit_output("<sup>1</sup>/<sub>结果</sub>", source_text="Results")
    assert hallucinated == "结果"


def test_translate_units_splits_batch_results_back_to_paragraphs() -> None:
    units = [
        _u("u1", "heading", "section_heading", "Results", level=1),
        _u("u2", "paragraph", "body_paragraph", "First paragraph."),
        _u("u3", "paragraph", "body_paragraph", "Second paragraph."),
    ]
    result = translate_units(
        units,
        MockProvider(),
        source_lang="en",
        target_lang="zh",
        glossary={},
    )
    assert len(result) == 3
    assert result[1].target_text == "【模拟译文】First paragraph."
    assert result[2].target_text == "【模拟译文】Second paragraph."
