from __future__ import annotations

import json
from pathlib import Path
from types import SimpleNamespace

import pytest

from paperforge_trans import ocr
from paperforge_trans.cli import _build_parser
from paperforge_trans.pipeline import TransformRequest, transform
from paperforge_trans.translate import MockProvider
from test_pipeline import _write_synthetic_bundle


def test_ensure_bundle_delegates_to_paperforge_ocr(monkeypatch, tmp_path: Path) -> None:
    calls = {}
    result = SimpleNamespace(consistency=None)
    options = object()

    def parse_document(source, bundle, **kwargs):
        calls.update(source=source, bundle=bundle, **kwargs)
        return result

    monkeypatch.setattr("paperforge_ocr.parse_document", parse_document)
    monkeypatch.setattr("paperforge_ocr.EngineOptions", lambda **kwargs: (options, kwargs))

    def progress(event, payload):
        pass
    pdf, bundle = tmp_path / "source.pdf", tmp_path / "bundle"
    pdf.write_bytes(b"%PDF- test")
    (bundle / "derived").mkdir(parents=True)
    (bundle / "derived" / "resolved_document.json").write_text("{}", encoding="utf-8")
    assert ocr.ensure_bundle(pdf, bundle, provider="mineru-api", provider_config={"x": 1}, progress=progress) is result
    assert calls["source"] == pdf and calls["bundle"] == bundle
    assert calls["provider"] == "mineru-api"
    assert calls["provider_config"] == {"x": 1} and calls["progress"] is progress
    assert calls["options"] == (options, {
        "arbiter_mode": "hybrid",
        "pdf_backend": "pdfium",
        "materialize_assets": True,
        "export_markdown": True,
    })


def test_ensure_bundle_wraps_parse_errors_and_rejects_inconsistent_results(monkeypatch, tmp_path: Path) -> None:
    pdf = tmp_path / "source.pdf"
    pdf.write_bytes(b"%PDF- test")
    monkeypatch.setattr("paperforge_ocr.parse_document", lambda *args, **kwargs: (_ for _ in ()).throw(ValueError("bad PDF")))
    with pytest.raises(ocr.OcrError, match="bad PDF"):
        ocr.ensure_bundle(pdf, tmp_path / "bundle")

    monkeypatch.setattr(
        "paperforge_ocr.parse_document",
        lambda *args, **kwargs: SimpleNamespace(consistency=SimpleNamespace(passed=False, errors=["invalid page"])),
    )
    with pytest.raises(ocr.OcrError, match="invalid page"):
        ocr.ensure_bundle(pdf, tmp_path / "bundle")


def test_transform_runs_ocr_and_records_first_stage(monkeypatch, tmp_path: Path) -> None:
    bundle = tmp_path / "bundle"
    result = SimpleNamespace(
        raw_document=SimpleNamespace(pages=[1]),
        resolved_document=SimpleNamespace(blocks=[1, 2], figures=[], tables=[]),
    )

    def ensure(pdf_path, bundle_dir, **kwargs):
        _write_synthetic_bundle(bundle_dir)
        kwargs["progress"]("ocr_progress", {"provider": "paddleocr", "state": "done"})
        return result

    monkeypatch.setattr("paperforge_trans.pipeline.ensure_bundle", ensure)
    events = []
    from reportlab.pdfgen import canvas

    pdf_path = tmp_path / "source.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=(600, 800))
    c.drawString(40, 740, "test")
    c.showPage()
    c.save()
    transformed = transform(
        TransformRequest(
            pdf_path=tmp_path / "source.pdf",
            bundle_dir=bundle,
            output_dir=tmp_path / "output",
            provider=MockProvider(),
            layout_only=True,
            ocr_provider="paddleocr",
        ),
        progress=lambda event, payload: events.append((event, payload)),
    )
    names = [event for event, _ in events]
    assert names[:3] == ["ocr_start", "ocr_progress", "ocr_done"]
    stages = transformed.performance["stages"]
    assert stages[0]["stage"] == "ocr"


def test_cli_ocr_arguments() -> None:
    args = _build_parser().parse_args([
        "translate", "input.pdf", "--output", "out", "--ocr-provider", "mineru-api",
        "--ocr-config", '{"model":"x"}',
    ])
    assert args.bundle is None
    assert args.ocr_provider == "mineru-api"
    assert args.ocr_config == {"model": "x"}
    assert args.ocr_config_file is None
    with pytest.raises(SystemExit):
        _build_parser().parse_args(["translate", "input.pdf", "--output", "out", "--ocr-config", "[]"])


def test_cli_ocr_config_file_passes_secret_and_rejects_conflicts(monkeypatch, tmp_path: Path) -> None:
    from paperforge_trans import cli as cli_mod

    pdf = tmp_path / "sample.pdf"
    pdf.write_bytes(b"%PDF-1.4\n")
    out_dir = tmp_path / "out"
    cfg_file = tmp_path / "ocr_cfg.json"
    secret = "secret-ocr-token-99"
    cfg_file.write_text(json.dumps({"token": secret, "model": "vlm"}), encoding="utf-8")

    captured: dict[str, object] = {}

    def fake_transform(request, progress=None):
        captured["ocr_provider_config"] = request.ocr_provider_config
        return SimpleNamespace(
            doc_id="d1",
            unit_count=0,
            frame_count=0,
            float_count=0,
            scale=1.0,
            extension_pages=[],
            translated_pdf=None,
            layout_json=out_dir / "layout.json",
            translation_json=out_dir / "translation.json",
            performance={},
            warnings=[],
        )

    monkeypatch.setattr(cli_mod, "transform", fake_transform)
    rc = cli_mod.main([
        "translate",
        str(pdf),
        "--output",
        str(out_dir),
        "--provider",
        "mock",
        "--no-preview",
        "--ocr-config-file",
        str(cfg_file),
    ])
    assert rc == 0
    assert captured["ocr_provider_config"] == {"token": secret, "model": "vlm"}

    rc_conflict = cli_mod.main([
        "translate",
        str(pdf),
        "--output",
        str(out_dir),
        "--provider",
        "mock",
        "--no-preview",
        "--ocr-config",
        '{"token":"a"}',
        "--ocr-config-file",
        str(cfg_file),
    ])
    assert rc_conflict != 0

    bad_cfg = tmp_path / "bad.json"
    bad_cfg.write_text("[]", encoding="utf-8")
    rc_bad = cli_mod.main([
        "translate",
        str(pdf),
        "--output",
        str(out_dir),
        "--provider",
        "mock",
        "--no-preview",
        "--ocr-config-file",
        str(bad_cfg),
    ])
    assert rc_bad != 0


def test_failed_ocr_does_not_mark_bundle_ready(monkeypatch, tmp_path: Path) -> None:
    pdf = tmp_path / "source.pdf"
    pdf.write_bytes(b"%PDF- test")
    bundle = tmp_path / "bundle"
    (bundle / "derived").mkdir(parents=True)
    (bundle / "derived" / "resolved_document.json").write_text("{}", encoding="utf-8")

    def bad_parse(source, target, **kwargs):
        return SimpleNamespace(consistency=SimpleNamespace(passed=False, errors=["bad"]))

    monkeypatch.setattr("paperforge_ocr.parse_document", bad_parse)
    with pytest.raises(ocr.OcrError, match="bad"):
        ocr.ensure_bundle(pdf, bundle)
    assert not ocr.bundle_is_ready(bundle, pdf)


def test_malformed_fingerprint_is_cache_miss(tmp_path: Path) -> None:
    pdf = tmp_path / "source.pdf"
    pdf.write_bytes(b"%PDF- test")
    bundle = tmp_path / "bundle"
    (bundle / "derived").mkdir(parents=True)
    (bundle / "derived" / "resolved_document.json").write_text("{}", encoding="utf-8")
    (bundle / "trans_source.json").write_text("{broken", encoding="utf-8")
    assert not ocr.bundle_is_ready(bundle, pdf)
