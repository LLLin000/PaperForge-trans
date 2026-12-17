"""Command-line interface for PaperForge-trans."""

from __future__ import annotations

import argparse
import json
import os
import sys
import threading
from collections.abc import Sequence
from pathlib import Path

from .bundle import load_bundle
from .layout import build_layout
from .pipeline import TransformRequest, load_glossary, transform
from .translate import MockProvider, OllamaProvider, OpenAICompatProvider, WorkflowCancelled
from .typeset import font_source, resolve_font_path

__version__ = "0.1.0"


def _json_object(value: str) -> dict[str, object]:
    try:
        parsed = json.loads(value)
    except json.JSONDecodeError as exc:
        raise argparse.ArgumentTypeError(f"invalid JSON: {exc}") from exc
    if not isinstance(parsed, dict):
        raise argparse.ArgumentTypeError("must be a JSON object")
    return parsed


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="paperforge-trans",
        description="Layout-preserving academic PDF translation built on PaperForge-ocr.",
    )
    parser.add_argument("--version", action="version", version=f"%(prog)s {__version__}")
    sub = parser.add_subparsers(dest="command", required=True)

    p_run = sub.add_parser("translate", help="Translate an academic PDF preserving layout.")
    p_run.add_argument("pdf", help="Source PDF path.")
    p_run.add_argument(
        "--bundle",
        "-b",
        default=None,
        help="Existing PaperForge-ocr bundle; when omitted, OCR writes to <output>/ocr_bundle.",
    )
    p_run.add_argument("--ocr-provider", choices=("paddleocr", "mineru", "mineru-api"), default="paddleocr")
    p_run.add_argument("--ocr-config", type=_json_object, default=None, help="OCR provider configuration as a JSON object.")
    p_run.add_argument("--output", "-o", required=True, help="Output directory.")
    p_run.add_argument("--from", dest="source_lang", default="en", help="Source language (default: en).")
    p_run.add_argument("--to", dest="target_lang", default="zh", help="Target language (default: zh).")
    p_run.add_argument(
        "--provider",
        choices=("openai", "ollama", "mock"),
        default="openai",
        help="Translation provider (default: OpenAI-compatible; ollama is a local /v1 alias; mock for smoke tests).",
    )
    p_run.add_argument("--glossary", default=None, help="Optional glossary JSON path.")
    p_run.add_argument("--font", default=None, help="CJK-capable font file (auto-detected if omitted).")
    p_run.add_argument("--layout-only", action="store_true", help="Run layout + translation without PDF composition.")
    p_run.add_argument("--no-preview", action="store_true", help="Skip PNG preview rendering.")
    p_run.add_argument("--preview-pages", default=None, help="Comma-separated preview page numbers (e.g. 1,2).")
    p_run.add_argument("--events", action="store_true", help="Emit JSONL progress events on stdout.")
    p_run.add_argument("--cancel-stdin", action="store_true", help="Read cancel/stop/q from stdin.")
    p_run.set_defaults(func=_cmd_translate)

    p_inspect = sub.add_parser("inspect", help="Inspect bundle layout skeleton inference.")
    p_inspect.add_argument("bundle", help="PaperForge-ocr DocumentBundle directory.")
    p_inspect.add_argument("--pdf", default=None, help="Optional source PDF for page fallback.")
    p_inspect.add_argument("--json", action="store_true", help="Emit machine-readable JSON.")
    p_inspect.set_defaults(func=_cmd_inspect)

    p_doctor = sub.add_parser("doctor", help="Check runtime prerequisites.")
    p_doctor.add_argument("--json", action="store_true")
    p_doctor.add_argument(
        "--ocr-provider", choices=("paddleocr", "mineru", "mineru-api"), default="paddleocr"
    )
    p_doctor.set_defaults(func=_cmd_doctor)
    return parser


def _cmd_translate(args: argparse.Namespace) -> int:
    events_enabled = bool(args.events)

    def progress(event: str, payload: dict[str, object]) -> None:
        if events_enabled:
            print(json.dumps({"event": event, **payload}, ensure_ascii=False), flush=True)

    cancel_event = threading.Event()
    if args.cancel_stdin:
        def read_cancel() -> None:
            for line in sys.stdin:
                if line.strip().lower() in {"cancel", "stop", "q"}:
                    cancel_event.set()
                    return

        threading.Thread(target=read_cancel, daemon=True).start()
    glossary = load_glossary(args.glossary)
    try:
        workers = int(os.environ.get("PAPERFORGE_TRANS_WORKERS", "4"))
    except ValueError as exc:
        raise ValueError("PAPERFORGE_TRANS_WORKERS must be a positive integer") from exc
    if workers < 1:
        raise ValueError("PAPERFORGE_TRANS_WORKERS must be a positive integer")
    if args.provider == "mock":
        provider = MockProvider()
    elif args.provider == "ollama":
        provider = OllamaProvider.from_env()
    else:
        provider = OpenAICompatProvider.from_env()
    preview_pages = None
    if args.preview_pages:
        try:
            preview_pages = [int(x) for x in args.preview_pages.split(",")]
            if not preview_pages or any(page < 1 for page in preview_pages):
                raise ValueError
        except ValueError as exc:
            raise ValueError("--preview-pages must be comma-separated positive page numbers") from exc
    output_dir = Path(args.output).expanduser()
    request = TransformRequest(
        pdf_path=Path(args.pdf).expanduser(),
        bundle_dir=Path(args.bundle).expanduser() if args.bundle else output_dir / "ocr_bundle",
        output_dir=output_dir,
        source_lang=args.source_lang,
        target_lang=args.target_lang,
        provider=provider,
        glossary=glossary,
        font_path=Path(args.font).expanduser() if args.font else None,
        layout_only=bool(args.layout_only),
        preview=not args.no_preview,
        preview_pages=preview_pages,
        ocr_provider=args.ocr_provider,
        ocr_provider_config=args.ocr_config,
        bundle_explicit=args.bundle is not None,
        cancel_event=cancel_event,
    )
    try:
        result = transform(request, progress=progress)
    except WorkflowCancelled:
        if events_enabled:
            print(json.dumps({"event": "cancelled"}), flush=True)
        else:
            print("cancelled", file=sys.stderr)
        return 130
    if not events_enabled:
        pdf_info = str(result.translated_pdf) if result.translated_pdf else "(layout-only)"
        print(
            f"doc={result.doc_id} units={result.unit_count} frames={result.frame_count} "
            f"floats={result.float_count} scale={result.scale} "
            f"ext_pages={len(result.extension_pages)}"
        )
        print(f"pdf={pdf_info}")
        print(f"layout={result.layout_json}")
        print(f"translation={result.translation_json}")
        stages = result.performance.get("stages", [])
        if isinstance(stages, list):
            summary = " ".join(
                f"{item['stage']}={item['duration_ms']}ms"
                for item in stages
                if isinstance(item, dict)
            )
            print(f"perf: total={result.performance.get('total_ms', 0)}ms {summary}")
        for warning in result.warnings:
            print(f"warning: {warning}", file=sys.stderr)
    return 0


def _cmd_inspect(args: argparse.Namespace) -> int:
    bundle = load_bundle(Path(args.bundle), pdf_path=Path(args.pdf) if args.pdf else None)
    layout = build_layout(bundle)
    summary = {
        "doc_id": layout.doc_id,
        "pages": layout.page_count,
        "column_counts": layout.column_counts,
        "column_bands": layout.column_bands,
        "template": {
            "columns": layout.template_columns,
            "top": layout.template_top,
            "bottom": layout.template_bottom,
        },
        "frames": [f.to_dict() for f in layout.frames],
        "floats": [f.to_dict() for f in layout.floats],
        "warnings": layout.warnings,
    }
    if args.json:
        print(json.dumps(summary, ensure_ascii=False, indent=2))
    else:
        print(f"doc={layout.doc_id} pages={layout.page_count}")
        for page in range(1, layout.page_count + 1):
            print(
                f"page {page}: columns={layout.column_counts.get(page, 0)} "
                f"bands={layout.column_bands.get(page, [])}"
            )
        for frame in layout.frames:
            print(
                f"{frame.frame_id} order={frame.order} col={frame.column} "
                f"rect={[round(v, 1) for v in frame.rect.to_list()]} blocks={frame.block_ids}"
            )
        for flt in layout.floats:
            print(
                f"float {flt.float_id} kind={flt.kind} page={flt.page} "
                f"rect={[round(v, 1) for v in flt.rect.to_list()]}"
            )
        for warning in layout.warnings:
            print(f"warning: {warning}")
    return 0


def _cmd_doctor(args: argparse.Namespace) -> int:
    checks: dict[str, object] = {}
    checks["paperforge_ocr"] = _probe_import("paperforge_ocr")
    checks["pypdfium2"] = _probe_import("pypdfium2")
    checks["reportlab"] = _probe_import("reportlab")
    checks["pypdf"] = _probe_import("pypdf")
    checks["requests"] = _probe_import("requests")
    font = resolve_font_path("zh")
    checks["font_zh"] = str(font) if font else None
    checks["font_dir"] = str(font.parent) if font else None
    checks["font_source"] = font_source(font)
    ocr_provider = args.ocr_provider
    ocr_token = (
        os.environ.get("MINERU_API_KEY", "")
        if ocr_provider == "mineru-api"
        else os.environ.get("PADDLEOCR_ACCESS_TOKEN", os.environ.get("PADDLEOCR_API_TOKEN", ""))
    )
    base_url = os.environ.get("PAPERFORGE_TRANS_BASE_URL", "https://api.openai.com/v1")
    local_endpoint = "127.0.0.1" in base_url or "localhost" in base_url
    checks["ocr_provider"] = ocr_provider
    checks["ocr_provider_ready"] = bool(ocr_provider == "mineru" or ocr_token)
    checks["translation_endpoint"] = base_url
    checks["translation_key_ready"] = bool(local_endpoint or os.environ.get("PAPERFORGE_TRANS_API_KEY") or os.environ.get("OPENAI_API_KEY"))
    checks["output_writable"] = os.access(Path.cwd(), os.W_OK)
    warnings = []
    if not checks["ocr_provider_ready"]:
        warnings.append(f"Set credentials/configuration for OCR provider {ocr_provider}.")
    if not checks["translation_key_ready"]:
        warnings.append("Set PAPERFORGE_TRANS_API_KEY for the configured remote translation endpoint.")
    ready = bool(checks["ocr_provider_ready"] and checks["translation_key_ready"] and checks["output_writable"])
    ok = (
        bool(checks["paperforge_ocr"])
        and bool(checks["pypdfium2"])
        and bool(checks["reportlab"])
        and bool(checks["pypdf"])
        and bool(checks["requests"])
        and bool(font)
    )
    payload = {"ok": ok, "ready_to_translate": ready, "warnings": warnings, "checks": checks}
    if args.json:
        print(json.dumps(payload, ensure_ascii=False, indent=2))
    else:
        for key, value in checks.items():
            print(f"{key}: {value}")
        print(f"ready_to_translate: {ready}")
        for warning in warnings:
            print(f"warning: {warning}")
        print(f"ok: {ok}")
    return 0 if ok else 1


def _probe_import(module: str) -> str | None:
    try:
        mod = __import__(module)
    except Exception:
        return None
    return str(getattr(mod, "__version__", "ok"))


def main(argv: Sequence[str] | None = None) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)
    try:
        return int(args.func(args))
    except Exception as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
