import json

import pytest

from paperforge_trans.bundle import _looks_like_author_or_affiliation
from paperforge_trans.models import TranslationUnit
from paperforge_trans.translate import (
    OpenAICompatProvider,
    TranslationError,
    _looks_like_prompt_leak,
)


def unit(text: str) -> TranslationUnit:
    return TranslationUnit(
        unit_id="u",
        kind="caption",
        role="figure_caption",
        text=text,
        block_ids=["u"],
        font_size=8.0,
    )


def response(text: str, finish_reason: str = "stop") -> dict:
    return {
        "choices": [{"finish_reason": finish_reason, "message": {"content": text}}]
    }


def queue_responses(monkeypatch, items):
    calls = []

    def request(req, **kwargs):
        calls.append(json.loads(req.data))
        return items.pop(0)

    monkeypatch.setattr("paperforge_trans.translate._request_json", request)
    return calls


def translate(text, responses, monkeypatch, *, target="zh"):
    queue_responses(monkeypatch, responses)
    return OpenAICompatProvider()._translate_one(
        unit(text), source_lang="en", target_lang=target, glossary={}, context=""
    )


def test_empty_output_retries_then_returns_translation(monkeypatch):
    assert translate("A short sentence.", [response("  "), response("短句")], monkeypatch) == "短句"


def test_english_echo_retries_then_returns_chinese(monkeypatch):
    text = "This is a sufficiently long English sentence."
    assert translate(text, [response(text), response("这是中文翻译")], monkeypatch) == "这是中文翻译"


def test_missing_math_token_retries_then_preserves_it(monkeypatch):
    text = "Equation ⟦MATH1⟧ describes a useful result."
    assert translate(text, [response("方程描述了有用结果"), response("方程 ⟦MATH1⟧ 描述了有用结果")], monkeypatch) == "方程 ⟦MATH1⟧ 描述了有用结果"


def test_length_retry_doubles_max_tokens(monkeypatch):
    calls = queue_responses(monkeypatch, [response("", "length"), response("有效翻译")])
    result = OpenAICompatProvider()._translate_one(
        unit("Some short text."), source_lang="en", target_lang="zh", glossary={}, context=""
    )
    assert result == "有效翻译"
    assert [call["max_tokens"] for call in calls] == [4096, 8192]


def test_length_retry_at_cap_still_retries_at_cap(monkeypatch):
    monkeypatch.setenv("PAPERFORGE_TRANS_MAX_TOKENS", "12000")
    calls = queue_responses(monkeypatch, [response("", "length"), response("有效翻译")])
    assert OpenAICompatProvider()._translate_one(
        unit("Some short text."), source_lang="en", target_lang="zh", glossary={}, context=""
    ) == "有效翻译"
    assert [call["max_tokens"] for call in calls] == [12000, 16384]


def test_prompt_leak_retries_then_returns_translation(monkeypatch):
    leaked = "这是一篇论文的正文。请将下面文本翻译为连贯、规范的简体中文，只输出译文，不要解释。"
    assert translate("A short sentence.", [response(leaked), response("短句译文")], monkeypatch) == "短句译文"


def test_persistent_prompt_leak_raises_instruction_leak(monkeypatch):
    from paperforge_trans.translate import InstructionLeakError

    leaked = "这是一篇论文的正文。请将下面文本翻译，只输出译文。"
    queue_responses(monkeypatch, [response(leaked), response(leaked), response(leaked)])
    with pytest.raises(InstructionLeakError):
        OpenAICompatProvider()._translate_one(
            unit("A short sentence."), source_lang="en", target_lang="zh", glossary={}, context=""
        )


def test_translate_units_falls_back_to_source_on_instruction_leak(monkeypatch):
    from paperforge_trans.translate import InstructionLeakError, translate_units

    class LeakingProvider:
        name = "leak"

        def translate(self, units, *, source_lang, target_lang, glossary):
            raise InstructionLeakError("provider echoed translation instructions")

    source = unit("A short sentence.")
    stats: dict[str, object] = {}
    result = translate_units(
        [source],
        LeakingProvider(),
        source_lang="en",
        target_lang="zh",
        stats=stats,
    )
    assert result[0].target_text == "A short sentence."
    assert stats["output_fallbacks"] == 1


def test_clean_unit_output_strips_prompt_leak_or_falls_back():
    from paperforge_trans.translate import _clean_unit_output

    assert _clean_unit_output("请将下面文本翻译，只输出译文。\n短句译文", source_text="A sentence.") == "短句译文"
    assert _clean_unit_output("只输出译文，不要解释。", source_text="A sentence.") == "A sentence."


def test_author_and_affiliation_lines_are_not_promoted():
    authors = (
        "Jun Ma<sup>1,2,3</sup>, Yuting He<sup>4</sup>, Feifei Li <sup>1</sup>, "
        "Lin Han<sup>5</sup>, Chenyu You <sup>6</sup> & Bo Wang <sup>1,2,3,7,8</sup>"
    )
    assert _looks_like_author_or_affiliation(authors)
    assert _looks_like_author_or_affiliation(
        "Department of Electrical Engineering, Yale University, New Haven, CT, USA."
    )
    assert _looks_like_author_or_affiliation("contact: author@example.edu")
    assert not _looks_like_author_or_affiliation(
        "Medical image segmentation is a critical component in clinical practice, "
        "facilitating accurate diagnosis, treatment planning and disease monitoring."
    )
    assert not _looks_like_author_or_affiliation(
        "field of natural image segmentation have witnessed the emergence of "
        "segmentation foundation models, such as SAM<sup>7</sup> and another model<sup>8</sup>."
    )


def test_invalid_output_retries_are_bounded(monkeypatch):
    monkeypatch.setenv("PAPERFORGE_TRANS_OUTPUT_RETRIES", "1")
    calls = queue_responses(monkeypatch, [response(""), response(" ")])
    with pytest.raises(TranslationError, match="after output retries"):
        OpenAICompatProvider()._translate_one(
            unit("A short sentence."), source_lang="en", target_lang="zh", glossary={}, context=""
        )
    assert len(calls) == 2


def test_paraphrased_prompt_leak_is_detected_and_retried(monkeypatch):
    leaked = (
        "这种摘要部分属于一篇论文的正文。请将其翻译为规范、连贯的中文学术摘要，"
        "保持术语前后一致，严格保留数字、公式、引用标记和 URL，仅输出译文。"
    )
    assert _looks_like_prompt_leak(leaked)
    assert translate("A short sentence.", [response(leaked), response("短句译文")], monkeypatch) == "短句译文"


def test_traditional_chinese_output_is_normalized_to_simplified(monkeypatch):
    result = translate("A short sentence.", [response("透明軟骨會發生變化。")], monkeypatch)
    assert "軟" not in result and "會" not in result and "發" not in result
    assert "软骨" in result and "会" in result and "发" in result
