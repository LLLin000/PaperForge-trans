import json

import pytest

from paperforge_trans.models import TranslationUnit
from paperforge_trans.translate import OpenAICompatProvider, TranslationError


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


def test_invalid_output_retries_are_bounded(monkeypatch):
    monkeypatch.setenv("PAPERFORGE_TRANS_OUTPUT_RETRIES", "1")
    calls = queue_responses(monkeypatch, [response(""), response(" ")])
    with pytest.raises(TranslationError, match="after output retries"):
        OpenAICompatProvider()._translate_one(
            unit("A short sentence."), source_lang="en", target_lang="zh", glossary={}, context=""
        )
    assert len(calls) == 2
