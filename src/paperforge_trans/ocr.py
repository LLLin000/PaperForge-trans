"""Thin bridge to PaperForge-ocr document parsing."""

from __future__ import annotations

import hashlib
import json
from collections.abc import Callable
from pathlib import Path
from typing import Any


class OcrError(RuntimeError):
    """Raised when PaperForge-ocr cannot produce a usable bundle."""


def source_fingerprint(pdf_path: Path | str) -> dict[str, object]:
    path = Path(pdf_path)
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return {"sha256": digest.hexdigest(), "size": path.stat().st_size}


def bundle_is_ready(bundle_dir: Path | str, pdf_path: Path | str | None = None) -> bool:
    directory = Path(bundle_dir)
    if not (directory / "derived" / "resolved_document.json").is_file():
        return False
    metadata = directory / "trans_source.json"
    if pdf_path is None or not metadata.is_file():
        return True
    return json.loads(metadata.read_text(encoding="utf-8")) == source_fingerprint(pdf_path)


def ensure_bundle(
    pdf_path: Path,
    bundle_dir: Path,
    *,
    provider: str = "paddleocr",
    provider_config: dict[str, object] | None = None,
    progress: Callable[[str, dict[str, object]], None] | None = None,
    cancel_event: Any = None,
) -> Any:
    from paperforge_ocr import EngineOptions, parse_document
    from paperforge_ocr.providers.base import ProviderCancelled

    bundle_dir.mkdir(parents=True, exist_ok=True)
    try:
        result = parse_document(
            pdf_path,
            bundle_dir,
            pdf_path=pdf_path,
            provider=provider,
            provider_config=provider_config,
            options=EngineOptions(
                arbiter_mode="hybrid",
                pdf_backend="pdfium",
                materialize_assets=True,
                export_markdown=True,
            ),
            progress=progress,
            cancel_event=cancel_event,
        )
    except ProviderCancelled as exc:
        from .translate import WorkflowCancelled

        raise WorkflowCancelled("OCR cancelled") from exc
    except Exception as exc:
        raise OcrError(f"PaperForge-ocr failed to parse {pdf_path}: {exc}") from exc

    (Path(bundle_dir) / "trans_source.json").write_text(
        json.dumps(source_fingerprint(pdf_path), indent=2), encoding="utf-8"
    )
    consistency = getattr(result, "consistency", None)
    if consistency is not None and getattr(consistency, "passed", True) is False:
        errors = getattr(consistency, "errors", [])
        raise OcrError("PaperForge-ocr produced an inconsistent bundle: " + "; ".join(map(str, errors)))
    return result


def ocr_effect(result: Any, *, provider: str, bundle_dir: Path) -> dict[str, object]:
    raw_document = result.raw_document
    resolved_document = result.resolved_document
    return {
        "provider": provider,
        "bundle_dir": str(bundle_dir),
        "pages": len(raw_document.pages),
        "blocks": len(resolved_document.blocks),
        "figures": len(resolved_document.figures),
        "tables": len(resolved_document.tables),
        "cached": False,
    }
