"""Thin bridge to PaperForge-ocr document parsing."""

from __future__ import annotations

from collections.abc import Callable
from pathlib import Path
from typing import Any


class OcrError(RuntimeError):
    """Raised when PaperForge-ocr cannot produce a usable bundle."""


def bundle_is_ready(bundle_dir: Path | str) -> bool:
    return (Path(bundle_dir) / "derived" / "resolved_document.json").is_file()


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
