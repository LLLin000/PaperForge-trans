from __future__ import annotations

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
    (tmp_path / "source.pdf").write_bytes(b"%PDF- test")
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
    with pytest.raises(SystemExit):
        _build_parser().parse_args(["translate", "input.pdf", "--output", "out", "--ocr-config", "[]"])
