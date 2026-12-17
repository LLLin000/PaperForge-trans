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
            ocr_provider="mineru-api",
            ocr_token="config-ocr",
        ),
        target,
    )
    loaded = load_config(target)
    assert loaded.base_url == "http://config/v1"
    assert loaded.model == "config-model"
    assert loaded.api_key == "config-key"
    assert loaded.ocr_provider == "mineru-api"
    assert loaded.ocr_token == "config-ocr"

    # Config is used when no flag/env overrides it.
    settings = resolve_settings(path=target, env={})
    assert settings.base_url == "http://config/v1"
    assert settings.ocr_token == "config-ocr"
    assert settings.sources["base_url"] == "config"

    # Env beats config; flags beat env.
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
    assert settings.ocr_token == "env-ocr"
    assert settings.sources["ocr_token"] == "env:MINERU_API_KEY"


def test_setup_wizard_saves_config_and_prints_path(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys) -> None:
    target = tmp_path / "nested" / "config.toml"
    answers = iter(["", "", "", "", "paddle-token", ""])
    monkeypatch.setattr("builtins.input", lambda prompt="": next(answers))
    assert cli.main(["setup", "--skip-test", "--config", str(target)]) == 0
    assert target.is_file()
    config = load_config(target)
    assert config.base_url == "http://127.0.0.1:11434/v1"
    assert config.model == "hy-mt2-translate:latest"
    assert config.ocr_provider == "paddleocr"
    assert config.ocr_token == "paddle-token"
    out = capsys.readouterr().out
    assert str(target) in out
    assert "paddle-token" not in out
    assert "https://aistudio.baidu.com/paddleocr/task" in out
    assert "https://aistudio.baidu.com/account/accessToken" in out
    assert "https://ollama.com/download" in out


def test_setup_shows_mineru_links(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys) -> None:
    target = tmp_path / "config.toml"
    answers = iter(["", "", "", "3", "mineru-key", ""])
    monkeypatch.setattr("builtins.input", lambda prompt="": next(answers))
    assert cli.main(["setup", "--skip-test", "--config", str(target)]) == 0
    out = capsys.readouterr().out
    assert "https://mineru.net/apiManage/token" in out
    assert "https://mineru.net/apiManage/docs" in out
    assert "mineru-key" not in out
def test_setup_non_interactive_ollama_json(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys) -> None:
    target = tmp_path / "config.toml"
    monkeypatch.delenv("PADDLEOCR_ACCESS_TOKEN", raising=False)
    monkeypatch.delenv("PADDLEOCR_API_TOKEN", raising=False)
    secret = "should-not-appear"
    assert cli.main([
        "setup", "--non-interactive", "--config", str(target), "--skip-test", "--json",
        "--api-key", secret, "--ocr-provider", "mineru",
    ]) == 0
    out = capsys.readouterr().out
    payload = json.loads(out)
    assert payload == {
        "ok": True, "config_path": str(target),
        "base_url": "http://127.0.0.1:11434/v1",
        "model": "hy-mt2-translate:latest", "api_key_set": True,
        "ocr_provider": "mineru", "ocr_token_set": False, "tested": False,
    }
    assert secret not in out
    assert load_config(target).api_key == secret


def test_setup_non_interactive_missing_paddle_token_does_not_write(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys
) -> None:
    target = tmp_path / "config.toml"
    monkeypatch.delenv("PADDLEOCR_ACCESS_TOKEN", raising=False)
    monkeypatch.delenv("PADDLEOCR_API_TOKEN", raising=False)
    assert cli.main(["setup", "--non-interactive", "--config", str(target), "--skip-test"]) == 2
    assert "https://aistudio.baidu.com/account/accessToken" in capsys.readouterr().err
    assert not target.exists()


def test_setup_non_interactive_env_token_and_flag_overrides(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys
) -> None:
    target = tmp_path / "config.toml"
    monkeypatch.setenv("PADDLEOCR_ACCESS_TOKEN", "env-ocr-secret")
    assert cli.main([
        "setup", "--non-interactive", "--config", str(target), "--skip-test", "--json",
        "--base-url", "https://example.test/v1", "--model", "flag-model",
    ]) == 0
    payload = json.loads(capsys.readouterr().out)
    assert payload["base_url"] == "https://example.test/v1"
    assert payload["model"] == "flag-model"
    assert payload["ocr_token_set"] is True
    assert "env-ocr-secret" not in json.dumps(payload)
    assert load_config(target).ocr_token == "env-ocr-secret"


def test_setup_non_interactive_test_failure_does_not_write(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys
) -> None:
    target = tmp_path / "config.toml"
    monkeypatch.setenv("PADDLEOCR_ACCESS_TOKEN", "ocr-token")
    monkeypatch.setattr(cli, "_test_translation", lambda settings: (False, "connection refused"))
    assert cli.main(["setup", "--non-interactive", "--config", str(target), "--json"]) == 1
    assert json.loads(capsys.readouterr().out) == {
        "ok": False, "error": "Translation API test failed: connection refused"
    }
    assert not target.exists()


def test_setup_wizard_failed_connection_can_continue(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    target = tmp_path / "config.toml"
    monkeypatch.setattr(cli, "_test_translation", lambda settings: (False, "connection refused"))
    answers = iter(["", "", "", "2", "3", "mineru-token", ""])
    monkeypatch.setattr("builtins.input", lambda prompt="": next(answers))
    assert cli.main(["setup", "--config", str(target)]) == 0
    config = load_config(target)
    assert config.ocr_provider == "mineru-api"
    assert config.ocr_token == "mineru-token"


def test_setup_wizard_cancel_returns_130(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    target = tmp_path / "config.toml"

    def interrupted(prompt: str = "") -> str:
        raise KeyboardInterrupt

    monkeypatch.setattr("builtins.input", interrupted)
    assert cli.main(["setup", "--skip-test", "--config", str(target)]) == 130
    assert not target.exists()


def test_doctor_reads_config_and_reports_actionable_warnings(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys
) -> None:
    target = tmp_path / "config.toml"
    save_config(
        AppConfig(
            base_url="http://127.0.0.1:11434/v1",
            model="local-model",
            api_key="",
            ocr_provider="paddleocr",
            ocr_token="token",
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
    assert payload["checks"]["ocr_provider_ready"] is True
    assert payload["checks"]["output_path"] == str(Path.cwd())


def test_translate_uses_config_for_provider_and_ocr(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    target = tmp_path / "config.toml"
    save_config(
        AppConfig(
            base_url="http://127.0.0.1:11434/v1",
            model="hy-mt2-translate:latest",
            api_key="",
            ocr_provider="paddleocr",
            ocr_token="ocr-token",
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
    status = cli.main(["translate", str(pdf), "--output", str(tmp_path / "out"), "--layout-only"])
    assert status == 0
    request = captured["request"]
    assert request.provider.base_url == "http://127.0.0.1:11434/v1"
    assert request.provider.model == "hy-mt2-translate:latest"
    assert request.ocr_provider == "paddleocr"
    assert request.ocr_provider_config == {"token": "ocr-token"}


def test_default_config_path_respects_env(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    target = tmp_path / "custom.toml"
    monkeypatch.setenv("PAPERFORGE_TRANS_CONFIG", str(target))
    assert config_path() == target
    assert not target.exists()
    assert os.access(tmp_path, os.W_OK)
