import io
import json
import threading
import urllib.error
from email.message import Message

import pytest

from paperforge_trans.models import TranslationUnit
from paperforge_trans.translate import (
    OllamaProvider,
    OpenAICompatProvider,
    TranslationCache,
    TranslationError,
    WorkflowCancelled,
    translate_units,
)


def unit(text: str, *, kind: str = "caption", role: str = "figure_caption") -> TranslationUnit:
    return TranslationUnit(
        unit_id=text,
        kind=kind,
        role=role,
        text=text,
        block_ids=[text],
        font_size=8.0,
    )


class Response(io.BytesIO):
    def __enter__(self):
        return self

    def __exit__(self, *args):
        return False


def test_long_single_unit_splits_and_joins_translations(monkeypatch):
    monkeypatch.setenv("PAPERFORGE_TRANS_MAX_UNIT_CHARS", "18")

    class RecordingProvider:
        name = "recording"

        def __init__(self):
            self.calls = []

        def translate(self, units, **kwargs):
            self.calls.append(units[0].text)
            return ["中文"]

    provider = RecordingProvider()
    source = unit("First sentence. Second sentence. Third sentence.")
    translate_units([source], provider, source_lang="en", target_lang="zh", glossary={})
    assert len(provider.calls) > 1
    assert all(len(part) <= 18 for part in provider.calls)
    assert source.target_text == "中文" * len(provider.calls)


def test_short_single_unit_is_not_split(monkeypatch):
    monkeypatch.setenv("PAPERFORGE_TRANS_MAX_UNIT_CHARS", "100")

    class RecordingProvider:
        name = "recording"

        def __init__(self):
            self.calls = []

        def translate(self, units, **kwargs):
            self.calls.append(units[0].text)
            return ["中文"]

    provider = RecordingProvider()
    source = unit("Short source.")
    translate_units([source], provider, source_lang="en", target_lang="zh", glossary={})
    assert provider.calls == ["Short source."]


def test_translation_chunk_join_spacing_is_deterministic(monkeypatch):
    monkeypatch.setenv("PAPERFORGE_TRANS_MAX_UNIT_CHARS", "10")

    class RecordingProvider:
        name = "recording"

        def __init__(self):
            self.calls = 0

        def translate(self, units, **kwargs):
            self.calls += 1
            return [f"part{self.calls}"]

    provider = RecordingProvider()
    source = unit("First. Second.\nThird.")
    translate_units([source], provider, source_lang="en", target_lang="en", glossary={})
    assert source.target_text == "part1 part2\npart3"


def test_cancelled_translation_does_not_call_provider():
    class RecordingProvider:
        name = "recording"

        def translate(self, units, **kwargs):
            raise AssertionError("cancelled work reached provider")

    event = threading.Event()
    event.set()
    with pytest.raises(WorkflowCancelled):
        translate_units(
            [unit("source")],
            RecordingProvider(),
            source_lang="en",
            target_lang="zh",
            cancel_event=event,
        )


def test_openai_compat_allows_blank_key_and_parses_content_parts(monkeypatch):
    captured = {}

    def fake_urlopen(req, timeout=0):
        captured["url"] = req.full_url
        captured["headers"] = req.headers
        captured["payload"] = json.loads(req.data)
        return Response(json.dumps({"choices": [{"message": {"content": [
            {"type": "text", "text": "<think>reasoning</think>"},
            {"type": "text", "text": "译文"},
        ]}, "finish_reason": "stop"}]}).encode())

    monkeypatch.setattr("urllib.request.urlopen", fake_urlopen)
    provider = OpenAICompatProvider(api_key="", base_url="http://local/v1/chat/completions")
    assert provider.translate([unit("source")], source_lang="en", target_lang="zh", glossary={}) == ["译文"]
    assert captured["url"] == "http://local/v1/chat/completions"
    assert "Authorization" not in captured["headers"]
    assert captured["payload"]["max_tokens"] == 4096


def test_remote_401_surfaces_status_and_body(monkeypatch):
    def unauthorized(*args, **kwargs):
        raise urllib.error.HTTPError(
            "https://api.example/v1/chat/completions", 401, "Unauthorized", Message(),
            io.BytesIO(b"invalid key"),
        )

    monkeypatch.setattr("urllib.request.urlopen", unauthorized)
    monkeypatch.setenv("PAPERFORGE_TRANS_MAX_RETRIES", "0")
    provider = OpenAICompatProvider(api_key="bad", base_url="https://api.example/v1")
    with pytest.raises(TranslationError, match=r"HTTP 401: invalid key"):
        provider.translate([unit("source")], source_lang="en", target_lang="zh", glossary={})


def test_retries_rate_limit_and_honors_retry_after(monkeypatch):
    calls = 0
    sleeps = []

    def flaky(req, timeout=0):
        nonlocal calls
        calls += 1
        if calls == 1:
            headers = Message()
            headers["Retry-After"] = "3"
            raise urllib.error.HTTPError(req.full_url, 429, "slow down", headers, io.BytesIO(b"wait"))
        return Response(b'{"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}]}')

    monkeypatch.setenv("PAPERFORGE_TRANS_MAX_RETRIES", "1")
    monkeypatch.setattr("urllib.request.urlopen", flaky)
    monkeypatch.setattr("time.sleep", sleeps.append)
    assert OpenAICompatProvider().translate([unit("source")], source_lang="en", target_lang="zh", glossary={}) == ["ok"]
    assert sleeps == [3.0]


def test_truncation_reports_max_tokens_setting(monkeypatch):
    monkeypatch.setattr(
        "urllib.request.urlopen",
        lambda *a, **k: Response(b'{"choices":[{"message":{"content":"partial"},"finish_reason":"length"}]}'),
    )
    with pytest.raises(TranslationError, match="PAPERFORGE_TRANS_MAX_TOKENS"):
        OpenAICompatProvider().translate([unit("source")], source_lang="en", target_lang="zh", glossary={})


def test_ollama_compatibility_alias_uses_same_client(monkeypatch):
    captured = {}

    def fake_urlopen(req, timeout=0):
        captured["url"] = req.full_url
        return Response(b'{"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}]}')

    monkeypatch.setattr("urllib.request.urlopen", fake_urlopen)
    assert OllamaProvider().translate([unit("source")], source_lang="en", target_lang="zh", glossary={}) == ["ok"]
    assert captured["url"] == "http://127.0.0.1:11434/v1/chat/completions"


class FailingProvider:
    name = "test"

    def __init__(self, fail_on: str, *, first_done: threading.Event | None = None):
        self.fail_on = fail_on
        self.first_done = first_done

    def translate(self, units, **kwargs):
        text = units[0].text
        if text == self.fail_on:
            if self.first_done:
                assert self.first_done.wait(2)
            raise TranslationError("expected failure")
        if self.first_done:
            self.first_done.set()
        return [f"译:{text}"]


@pytest.mark.parametrize("workers,parallel", [("1", False), ("2", True)])
def test_completed_task_is_cached_before_later_failure(tmp_path, monkeypatch, workers, parallel):
    monkeypatch.setenv("PAPERFORGE_TRANS_WORKERS", workers)
    first_done = threading.Event() if parallel else None
    cache = TranslationCache(tmp_path / "cache.json")
    first, failing = unit("first"), unit("fail")
    provider = FailingProvider("fail", first_done=first_done)
    with pytest.raises(TranslationError, match="expected failure"):
        translate_units(
            [first, failing], provider, source_lang="en", target_lang="zh", cache=cache
        )
    persisted = TranslationCache(cache.path)
    key = TranslationCache.key("test", "en", "zh", {}, first)
    assert persisted.get(key) == "译:first"


def test_retranslation_updates_cache_immediately(tmp_path, monkeypatch):
    monkeypatch.setenv("PAPERFORGE_TRANS_WORKERS", "1")

    class Retranslate:
        name = "retry"
        calls = 0

        def translate(self, units, **kwargs):
            self.calls += 1
            return ["Still English text" if self.calls == 1 else "中文译文"]

    cache = TranslationCache(tmp_path / "cache.json")
    source = unit("This is a sufficiently long English sentence.", kind="paragraph", role="body_paragraph")
    translate_units([source], Retranslate(), source_lang="en", target_lang="zh", cache=cache)
    key = TranslationCache.key("retry", "en", "zh", {}, source)
    assert TranslationCache(cache.path).get(key) == "中文译文"
