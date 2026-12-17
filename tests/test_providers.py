import io
import json

from paperforge_trans.models import TranslationUnit
from paperforge_trans.translate import OllamaProvider


def test_ollama_provider_sends_clean_prompt(monkeypatch) -> None:
    captured: dict[str, object] = {}

    class _Resp(io.BytesIO):
        def __enter__(self):
            return self

        def __exit__(self, *args):
            return False

    def fake_urlopen(req, timeout=0):
        captured["url"] = req.full_url
        captured["payload"] = json.loads(req.data.decode("utf-8"))
        return _Resp(json.dumps({"choices": [{"message": {"content": "图1 | 训练完成。"}, "finish_reason": "stop"}]}).encode("utf-8"))

    monkeypatch.setattr("urllib.request.urlopen", fake_urlopen)
    provider = OllamaProvider(model="hy-mt2-translate:latest")
    unit = TranslationUnit(
        unit_id="u1",
        kind="caption",
        role="figure_caption",
        text="Fig. 1 | Training complete.",
        block_ids=["b1"],
        font_size=8.0,
    )
    out = provider.translate([unit], source_lang="en", target_lang="zh", glossary={"MedSAM": "MedSAM"})
    assert out == ["图1 | 训练完成。"]
    assert captured["url"].endswith("/v1/chat/completions")
    payload = captured["payload"]
    assert isinstance(payload, dict)
    assert payload["model"] == "hy-mt2-translate:latest"
    messages = payload["messages"]
    content = messages[1]["content"]
    # Instruction/glossary metadata must not look like translatable source lines.
    assert "Section context:" not in content
    assert "Source text:" not in content
    assert content.rstrip().endswith("Fig. 1 | Training complete.")
