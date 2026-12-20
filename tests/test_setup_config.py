from __future__ import annotations

import json
import os
from pathlib import Path
from types import SimpleNamespace

import pytest

from paperforge_trans import cli
from paperforge_trans.config import (
    AppConfig,
    config_path,
    load_config,
    resolve_settings,
    save_config,
)


def test_config_roundtrip_and_resolution_precedence(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    target = tmp_path / "config.toml"
    save_config(
        AppConfig(
            base_url="http://config/v1",
            model="config-model",
            api_key="config-key",
        ),
        target,
    )
    loaded = load_config(target)
    assert loaded.base_url == "http://config/v1"
    assert loaded.model == "config-model"
    assert loaded.api_key == "config-key"
    assert "[ocr]" not in target.read_text(encoding="utf-8")

    settings = resolve_settings(path=target, env={})
    assert settings.base_url == "http://config/v1"
    assert settings.sources["base_url"] == "config"

    settings = resolve_settings(
        base_url="http://flag/v1",
        path=target,
        env={
            "PAPERFORGE_TRANS_BASE_URL": "http://env/v1",
            "PAPERFORGE_TRANS_MODEL": "env-model",
            "PAPERFORGE_TRANS_OCR_PROVIDER": "mineru-api",
            "MINERU_API_KEY": "env-ocr",
        },
    )
    assert settings.base_url == "http://flag/v1"
    assert settings.sources["base_url"] == "flag"
    assert settings.model == "env-model"
    assert "ocr_provider" not in settings.sources
    assert "ocr_token" not in settings.sources


def test_config_ignores_legacy_ocr_table(tmp_path: Path, capsys) -> None:
    target = tmp_path / "config.toml"
    target.write_text(
        '[translation]\nbase_url = "http://config/v1"\nmodel = "m"\napi_key = "k"\n'
        '[ocr]\nprovider = "mineru-api"\ntoken = "legacy-token"\n',
        encoding="utf-8",
    )
    config = load_config(target)
    assert config.base_url == "http://config/v1"
    assert config.model == "m"
    assert config.api_key == "k"
    err = capsys.readouterr().err
    assert "legacy [ocr]" in err
    assert "legacy-token" not in err


def test_setup_non_interactive_invalid_url_exits_1(tmp_path: Path, capsys) -> None:
    target = tmp_path / "config.toml"
    status = cli.main([
        "setup", "--non-interactive", "--config", str(target), "--skip-test", "--json",
        "--base-url", "not-a-url",
    ])
    assert status == 1
    payload = json.loads(capsys.readouterr().out)
    assert payload["ok"] is False
    assert not target.exists()


def test_setup_wizard_saves_translation_config_only(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys
) -> None:
    target = tmp_path / "nested" / "config.toml"
    answers = iter(["", "", "", ""])
    monkeypatch.setattr("builtins.input", lambda prompt="": next(answers))
    assert cli.main(["setup", "--skip-test", "--config", str(target)]) == 0
    assert target.is_file()
    config = load_config(target)
    assert config.base_url == "http://127.0.0.1:11434/v1"
    assert config.model == "hy-mt2-translate:latest"
    content = target.read_text(encoding="utf-8")
    assert "[translation]" in content
    assert "[ocr]" not in content
    out = capsys.readouterr().out
    assert str(target) in out
    assert "PaperForge-ocr" in out
    assert "https://ollama.com/download" in out


def test_setup_non_interactive_json_does_not_require_ocr_credentials(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys
) -> None:
    target = tmp_path / "config.toml"
    monkeypatch.delenv("PADDLEOCR_ACCESS_TOKEN", raising=False)
    monkeypatch.delenv("PADDLEOCR_API_TOKEN", raising=False)
    secret = "should-not-appear"
    assert cli.main([
        "setup", "--non-interactive", "--config", str(target), "--skip-test", "--json",
        "--api-key", secret,
    ]) == 0
    out = capsys.readouterr().out
    payload = json.loads(out)
    assert payload == {
        "ok": True, "config_path": str(target),
        "base_url": "http://127.0.0.1:11434/v1",
        "model": "hy-mt2-translate:latest", "api_key_set": True, "tested": False,
    }
    assert secret not in out
    assert load_config(target).api_key == secret


def test_setup_non_interactive_env_and_flag_overrides(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys
) -> None:
    target = tmp_path / "config.toml"
    assert cli.main([
        "setup", "--non-interactive", "--config", str(target), "--skip-test", "--json",
        "--base-url", "https://example.test/v1", "--model", "flag-model",
    ]) == 0
    payload = json.loads(capsys.readouterr().out)
    assert payload["base_url"] == "https://example.test/v1"
    assert payload["model"] == "flag-model"
    assert "ocr_provider" not in payload
    assert load_config(target).model == "flag-model"


def test_setup_non_interactive_test_failure_does_not_write(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys
) -> None:
    target = tmp_path / "config.toml"
    monkeypatch.setattr(cli, "_test_translation", lambda settings: (False, "connection refused"))
    assert cli.main(["setup", "--non-interactive", "--config", str(target), "--json"]) == 1
    assert json.loads(capsys.readouterr().out) == {
        "ok": False, "error": "Translation API test failed: connection refused"
    }
    assert not target.exists()


def test_setup_wizard_failed_connection_can_continue(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    target = tmp_path / "config.toml"
    monkeypatch.setattr(cli, "_test_translation", lambda settings: (False, "connection refused"))
    answers = iter(["", "", "", "2", ""])
    monkeypatch.setattr("builtins.input", lambda prompt="": next(answers))
    assert cli.main(["setup", "--config", str(target)]) == 0
    assert target.is_file()


def test_setup_wizard_cancel_returns_130(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    target = tmp_path / "config.toml"

    def interrupted(prompt: str = "") -> str:
        raise KeyboardInterrupt

    monkeypatch.setattr("builtins.input", interrupted)
    assert cli.main(["setup", "--skip-test", "--config", str(target)]) == 130
    assert not target.exists()


def test_doctor_delegates_ocr_status_to_paperforge_ocr(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys
) -> None:
    target = tmp_path / "config.toml"
    save_config(
        AppConfig(
            base_url="http://127.0.0.1:11434/v1",
            model="local-model",
            api_key="",
        ),
        target,
    )
    monkeypatch.setenv("PAPERFORGE_TRANS_CONFIG", str(target))
    font = tmp_path / "font.ttf"
    font.touch()
    monkeypatch.setenv("PAPERFORGE_TRANS_FONT", str(font))
    assert cli.main(["doctor", "--json"]) == 0
    payload = json.loads(capsys.readouterr().out)
    assert payload["ok"] is True
    assert payload["ready_to_translate"] is True
    assert payload["checks"]["config_exists"] is True
    assert payload["checks"]["translation_model"] == "local-model"
    assert "ocr_provider_ready" not in payload["checks"]
    statuses = payload["checks"]["ocr_provider_status"]
    assert isinstance(statuses, list) and statuses
    assert {"paddleocr", "mineru-api"} <= {item["name"] for item in statuses}
    assert payload["checks"]["output_path"] == str(Path.cwd())


def test_translate_uses_translation_config_and_passes_ocr_arguments_through(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    target = tmp_path / "config.toml"
    save_config(
        AppConfig(
            base_url="http://127.0.0.1:11434/v1",
            model="hy-mt2-translate:latest",
            api_key="",
        ),
        target,
    )
    monkeypatch.setenv("PAPERFORGE_TRANS_CONFIG", str(target))
    for key in ("PADDLEOCR_ACCESS_TOKEN", "PADDLEOCR_API_TOKEN", "PAPERFORGE_TRANS_API_KEY"):
        monkeypatch.delenv(key, raising=False)
    pdf = tmp_path / "paper.pdf"
    pdf.write_bytes(b"%PDF-1.4\n")
    captured = {}

    def fake_transform(request, *, progress=None):
        captured["request"] = request
        return SimpleNamespace(
            doc_id="doc",
            unit_count=1,
            frame_count=1,
            float_count=0,
            scale=1.0,
            extension_pages=[],
            translated_pdf=None,
            layout_json=tmp_path / "layout.json",
            translation_json=tmp_path / "translation.json",
            performance={"total_ms": 1, "stages": []},
            warnings=[],
        )

    monkeypatch.setattr(cli, "transform", fake_transform)
    status = cli.main([
        "translate", str(pdf), "--output", str(tmp_path / "out"), "--layout-only",
        "--ocr-provider", "mineru-api", "--ocr-config", '{"tier":"standard"}',
    ])
    assert status == 0
    request = captured["request"]
    assert request.provider.base_url == "http://127.0.0.1:11434/v1"
    assert request.provider.model == "hy-mt2-translate:latest"
    assert request.ocr_provider == "mineru-api"
    assert request.ocr_provider_config == {"tier": "standard"}

    status = cli.main(["translate", str(pdf), "--output", str(tmp_path / "out2"), "--layout-only"])
    assert status == 0
    assert captured["request"].ocr_provider is None
    assert captured["request"].ocr_provider_config is None


def test_default_config_path_respects_env(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    target = tmp_path / "custom.toml"
    monkeypatch.setenv("PAPERFORGE_TRANS_CONFIG", str(target))
    assert config_path() == target
    assert not target.exists()
    assert os.access(tmp_path, os.W_OK)
