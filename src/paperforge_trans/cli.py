"""Command-line interface for PaperForge-trans."""

from __future__ import annotations

import argparse
import getpass
import importlib.util
import json
import os
import shutil
import sys
import threading
from collections.abc import Callable, Sequence
from pathlib import Path
from urllib.parse import urlsplit

from .bundle import load_bundle
from .config import (
    OCR_PROVIDERS,
    OLLAMA_HELP,
    PROVIDER_HELP,
    AppConfig,
    ConfigError,
    EffectiveSettings,
    config_path,
    load_config,
    mask_secret,
    resolve_settings,
    save_config,
)
from .layout import build_layout
from .pipeline import TransformRequest, load_glossary, transform
from .translate import MockProvider, OllamaProvider, OpenAICompatProvider, WorkflowCancelled
from .typeset import font_source, resolve_font_path

__version__ = "0.1.2"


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
    p_run.add_argument("--ocr-provider", choices=OCR_PROVIDERS, default=None)
    p_run.add_argument("--ocr-config", type=_json_object, default=None, help="OCR provider configuration as a JSON object.")
    p_run.add_argument("--config", default=None, help="Config file path (default: standard user config directory).")
    p_run.add_argument("--base-url", default=None, help="Override translation API base URL (default: config or local Ollama).")
    p_run.add_argument("--model", default=None, help="Override translation model name.")
    p_run.add_argument("--api-key", default=None, help="Override translation API key (prefer config/env).")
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
    p_doctor.add_argument("--ocr-provider", choices=OCR_PROVIDERS, default=None)
    p_doctor.add_argument("--config", default=None)
    p_doctor.add_argument("--base-url", default=None)
    p_doctor.add_argument("--model", default=None)
    p_doctor.add_argument("--output", default=None, help="Check writability of this output directory (default: cwd).")
    p_doctor.set_defaults(func=_cmd_doctor)

    p_setup = sub.add_parser("setup", help="Configure translation and OCR providers.")
    p_setup.add_argument("--config", default=None, help="Config file path (default: standard user config directory).")
    p_setup.add_argument("--skip-test", action="store_true", help="Do not test the translation endpoint while saving.")
    p_setup.add_argument("--non-interactive", action="store_true", help="Use flags, environment, existing config, and defaults; never prompt.")
    p_setup.add_argument("--base-url", default=None)
    p_setup.add_argument("--model", default=None)
    p_setup.add_argument("--api-key", default=None)
    p_setup.add_argument("--ocr-provider", choices=OCR_PROVIDERS, default=None)
    p_setup.add_argument("--ocr-token", default=None)
    p_setup.add_argument("--json", action="store_true", help="Emit one machine-readable JSON object.")
    p_setup.set_defaults(func=_cmd_setup)
    return parser


class SetupCancelled(Exception):
    """Raised when the user cancels the interactive setup wizard."""


def _color(text: str, code: str) -> str:
    if not sys.stdout.isatty() or os.environ.get("NO_COLOR"):
        return text
    return f"\x1b[{code}m{text}\x1b[0m"


def _banner(title: str) -> None:
    line = "─" * min(64, max(24, len(title) + 8))
    print(_color(f"┌ {title}", "1;36"))
    print(_color(f"└{line}", "36"))


def _ask_text(
    label: str,
    default: str = "",
    *,
    required: bool = False,
    validate: Callable[[str], str | None] | None = None,
) -> str:
    suffix = f" [{default}]" if default else ""
    while True:
        try:
            raw = input(f"{label}{suffix}: ").strip()
        except (EOFError, KeyboardInterrupt) as exc:
            raise SetupCancelled from exc
        value = raw if raw else default
        if required and not value:
            print(_color("  该项不能为空，请重新输入。", "31"))
            continue
        error = validate(value) if validate else None
        if error:
            print(_color(f"  {error}", "31"))
            continue
        return value


def _ask_secret(label: str, existing: str = "", *, required: bool = False, env_hint: str = "") -> str:
    hint = ""
    if existing:
        hint = "（已保存；回车保留，输入 - 清除）"
    if env_hint:
        hint += f"（环境变量 {env_hint} 优先）"
    while True:
        prompt = f"{label}{hint}: "
        try:
            if sys.stdin.isatty():
                raw = getpass.getpass(prompt)
            else:
                raw = input(prompt)
        except (EOFError, KeyboardInterrupt) as exc:
            raise SetupCancelled from exc
        raw = raw.strip()
        value = existing if raw == "" else ("" if raw == "-" else raw)
        env_names = [part for part in env_hint.split(" / ") if part]
        has_env = any(os.environ.get(name) for name in env_names)
        if required and not value and not has_env:
            print(_color("  需要填写 Token/Key，或先设置对应环境变量。", "31"))
            continue
        return value


def _choose(label: str, options: Sequence[str], default_index: int = 0) -> int:
    print(f"\n{label}")
    for index, option in enumerate(options, 1):
        marker = "●" if index - 1 == default_index else "○"
        print(f"  {marker} {index}. {option}")
    while True:
        try:
            raw = input(f"选择 [1-{len(options)}] (默认 {default_index + 1}): ").strip()
        except (EOFError, KeyboardInterrupt) as exc:
            raise SetupCancelled from exc
        if not raw:
            return default_index
        if raw.isdigit() and 1 <= int(raw) <= len(options):
            return int(raw) - 1
        print(_color(f"  请输入 1-{len(options)} 的数字。", "31"))


def _validate_url(value: str) -> str | None:
    try:
        parsed = urlsplit(value)
        valid = parsed.scheme in {"http", "https"} and bool(parsed.netloc) and not any(
            char.isspace() for char in value
        )
    except ValueError:
        valid = False
    return None if valid else "API 地址必须是有效的 http:// 或 https:// URL"


def _test_translation(settings: EffectiveSettings) -> tuple[bool, str]:
    from .models import TranslationUnit

    unit = TranslationUnit(
        unit_id="setup-check",
        kind="paragraph",
        role="body_paragraph",
        text="Hello.",
        block_ids=["setup-check"],
    )
    provider = OpenAICompatProvider(
        api_key=settings.api_key,
        base_url=settings.base_url,
        model=settings.model,
        timeout=min(15.0, float(os.environ.get("PAPERFORGE_TRANS_TIMEOUT", "15"))),
    )
    try:
        result = provider.translate([unit], source_lang="en", target_lang="zh", glossary={})
    except Exception as exc:
        return False, str(exc)
    text = result[0] if result else ""
    return True, f"连接成功，示例译文：{text[:48]}"


def _should_auto_setup(config_file: Path | None) -> bool:
    target = config_file or config_path()
    if target.exists():
        return False
    if os.environ.get("PAPERFORGE_TRANS_NO_PROMPT"):
        return False
    return bool(sys.stdin.isatty() and sys.stdout.isatty())


def _setup_wizard(config_file: Path | None, *, skip_test: bool) -> int:
    target = config_file.expanduser() if config_file else config_path()
    try:
        existing = load_config(target)
    except ConfigError as exc:
        print(_color(f"现有配置无法读取，将重新配置：{exc}", "33"))
        existing = AppConfig()

    _banner("PaperForge-trans 首次配置")
    print(f"配置文件：{target}")
    print("配置会写入本机；API Key / Token 仅保存在本机配置文件（权限 0600）。")
    print("命令行参数和环境变量优先于配置文件。\n")

    base_url = existing.base_url
    model = existing.model
    api_key = existing.api_key
    while True:
        print(_color("[1/3] 翻译 API（OpenAI 兼容接口）", "1;36"))
        print("  本地 Ollama（无需 API Key）：" + " | ".join(f"{name}: {url}" for name, url in OLLAMA_HELP))
        base_url = _ask_text("API 地址", base_url, required=True, validate=_validate_url)
        model = _ask_text("模型名称", model, required=True)
        api_key = _ask_secret(
            "API Key（本地 Ollama 可留空）",
            api_key,
            required=False,
            env_hint="PAPERFORGE_TRANS_API_KEY / OPENAI_API_KEY",
        )
        candidate = EffectiveSettings(
            base_url=base_url,
            model=model,
            api_key=api_key,
            ocr_provider=existing.ocr_provider,
            ocr_token=existing.ocr_token,
            config_path=target,
            config_exists=target.exists(),
            sources={},
        )
        if skip_test:
            break
        print("正在测试翻译连接（最多约 15 秒）...")
        ok, message = _test_translation(candidate)
        if ok:
            print(_color(f"[OK] {message}", "32"))
            break
        print(_color(f"[FAIL] 测试失败：{message}", "31"))
        choice = _choose(
            "测试失败后的处理",
            ["重新填写 API 地址/模型/Key", "仍然保存（稍后修复）"],
            default_index=0,
        )
        if choice == 1:
            break

    print(_color("\n[2/3] OCR 版式解析", "1;36"))
    labels = [
        "PaddleOCR API（默认，需要 Token）",
        "MinerU 本机（需已安装 MinerU）",
        "MinerU 云端 API（需要 API Key）",
    ]
    default_idx = OCR_PROVIDERS.index(existing.ocr_provider)
    provider = OCR_PROVIDERS[_choose("选择 OCR 提供商", labels, default_idx)]
    print("  获取 / 安装入口：")
    for name, url in PROVIDER_HELP[provider]:
        print(f"    {name}: {url}")
    token = existing.ocr_token if provider == existing.ocr_provider else ""
    if provider == "mineru":
        token = ""
        installed = any(shutil.which(name) for name in ("mineru", "mineru-kit", "magic-pdf"))
        if not installed:
            try:
                installed = importlib.util.find_spec("mineru") is not None
            except (ImportError, ValueError):
                installed = False
        if installed:
            print(_color("[OK] 检测到本机 MinerU。", "32"))
        else:
            print(_color("  ! 未检测到本机 MinerU；仍可保存配置，之后需安装 MinerU 或改用云端/PaddleOCR。", "33"))
    elif provider == "mineru-api":
        token = _ask_secret(
            "MinerU API Key",
            token,
            required=not bool(os.environ.get("MINERU_API_KEY")),
            env_hint="MINERU_API_KEY",
        )
    else:
        env_token = os.environ.get("PADDLEOCR_ACCESS_TOKEN") or os.environ.get("PADDLEOCR_API_TOKEN")
        token = _ask_secret(
            "PaddleOCR Token",
            token,
            required=not bool(env_token),
            env_hint="PADDLEOCR_ACCESS_TOKEN / PADDLEOCR_API_TOKEN",
        )

    print(_color("\n[3/3] 确认配置", "1;36"))
    print(f"  翻译 API : {base_url}")
    print(f"  模型     : {model}")
    print(f"  API Key  : {mask_secret(api_key)}")
    print(f"  OCR      : {provider}")
    print(f"  OCR Token: {mask_secret(token)}")
    confirm = _ask_text("保存配置？(Y/n)", "y", required=False).lower()
    if confirm not in ("y", "yes", "是"):
        print("已取消，未写入配置。")
        return 1
    try:
        save_config(
            AppConfig(
                base_url=base_url,
                model=model,
                api_key=api_key,
                ocr_provider=provider,
                ocr_token=token,
            ),
            target,
        )
    except OSError as exc:
        print(_color(f"保存配置失败：{exc}", "31"))
        return 1
    print(_color(f"\n[OK] 配置已保存：{target}", "32"))
    print("下一步：")
    print("  paperforge-trans doctor")
    print("  paperforge-trans translate paper.pdf --output out")
    return 0


def _setup_non_interactive(args: argparse.Namespace) -> int:
    target = Path(args.config).expanduser() if args.config else config_path()
    try:
        settings = resolve_settings(
            base_url=args.base_url,
            model=args.model,
            api_key=args.api_key,
            ocr_provider=args.ocr_provider,
            path=target,
        )
        existing = load_config(target)
        if args.ocr_token is not None:
            token = args.ocr_token.strip()
        elif settings.ocr_provider == "mineru-api":
            token = os.environ.get("MINERU_API_KEY", "").strip() or (
                existing.ocr_token if existing.ocr_provider == "mineru-api" else ""
            )
        elif settings.ocr_provider == "paddleocr":
            token = (
                os.environ.get("PADDLEOCR_ACCESS_TOKEN")
                or os.environ.get("PADDLEOCR_API_TOKEN")
                or (existing.ocr_token if existing.ocr_provider == "paddleocr" else "")
            ).strip()
        else:
            token = existing.ocr_token if existing.ocr_provider == "mineru" else ""
        url_error = _validate_url(settings.base_url)
        if url_error:
            raise ValueError(url_error)
        if settings.ocr_provider == "paddleocr" and not token:
            raise ValueError("PaddleOCR requires a token: https://aistudio.baidu.com/account/accessToken")
        if settings.ocr_provider == "mineru-api" and not token:
            raise ValueError("MinerU API requires a key: https://mineru.net/apiManage/token")
        settings.ocr_token = token
        candidate = settings
        tested = False
        if not args.skip_test:
            ok, message = _test_translation(candidate)
            if not ok:
                raise RuntimeError(f"Translation API test failed: {message}")
            tested = True
        save_config(
            AppConfig(
                base_url=settings.base_url,
                model=settings.model,
                api_key=settings.api_key,
                ocr_provider=settings.ocr_provider,
                ocr_token=token,
            ),
            target,
        )
    except (ConfigError, OSError, ValueError, RuntimeError) as exc:
        if args.json:
            print(json.dumps({"ok": False, "error": str(exc)}, ensure_ascii=False))
        else:
            print(f"Setup failed: {exc}", file=sys.stderr)
        return 2 if isinstance(exc, ValueError) and (
            "PaddleOCR requires" in str(exc) or "MinerU API requires" in str(exc)
        ) else 1

    result = {
        "ok": True,
        "config_path": str(target),
        "base_url": settings.base_url,
        "model": settings.model,
        "api_key_set": bool(settings.api_key),
        "ocr_provider": settings.ocr_provider,
        "ocr_token_set": bool(token),
        "tested": tested,
    }
    if args.json:
        print(json.dumps(result, ensure_ascii=False))
    else:
        print(f"Configuration saved: {target}")
        print(f"Translation: {settings.base_url} ({settings.model}); API key: {'set' if settings.api_key else 'not set'}")
        print(f"OCR: {settings.ocr_provider}; token: {'set' if token else 'not set'}")
        print(f"Translation test: {'passed' if tested else 'skipped'}")
        print("Next: paperforge-trans doctor --json")
        print("      paperforge-trans translate paper.pdf --output out --events")
    return 0


def _cmd_setup(args: argparse.Namespace) -> int:
    if args.non_interactive:
        return _setup_non_interactive(args)
    try:
        return _setup_wizard(
            Path(args.config).expanduser() if args.config else None,
            skip_test=bool(args.skip_test),
        )
    except SetupCancelled:
        print("\n已取消配置。")
        return 130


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
    config_file = Path(args.config).expanduser() if args.config else None
    if args.provider != "mock" and not events_enabled and _should_auto_setup(config_file):
        print("首次使用：先完成配置向导（之后可用 `paperforge-trans setup` 修改）。")
        try:
            status = _setup_wizard(config_file, skip_test=False)
        except SetupCancelled:
            print("已取消配置。", file=sys.stderr)
            return 130
        if status != 0:
            return status
    settings = resolve_settings(
        base_url=args.base_url,
        model=args.model,
        api_key=args.api_key,
        ocr_provider=args.ocr_provider,
        path=config_file,
    )
    if args.provider == "mock":
        provider = MockProvider()
    elif args.provider == "ollama":
        provider = OllamaProvider(
            api_key=settings.api_key, base_url=settings.base_url, model=settings.model
        )
    else:
        provider = OpenAICompatProvider(
            api_key=settings.api_key, base_url=settings.base_url, model=settings.model
        )
    ocr_config = dict(args.ocr_config or {})
    if settings.ocr_token and settings.ocr_provider in ("paddleocr", "mineru-api"):
        ocr_config.setdefault("token", settings.ocr_token)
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
        ocr_provider=settings.ocr_provider,
        ocr_provider_config=ocr_config or None,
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
    config_file = Path(args.config).expanduser() if args.config else None
    settings = resolve_settings(
        base_url=args.base_url,
        model=args.model,
        ocr_provider=args.ocr_provider,
        path=config_file,
    )
    ocr_provider = settings.ocr_provider
    ocr_token = settings.ocr_token
    base_url = settings.base_url
    local_endpoint = any(host in base_url for host in ("127.0.0.1", "localhost", "[::1]"))
    checks["config_path"] = str(settings.config_path)
    checks["config_exists"] = settings.config_exists
    checks["ocr_provider"] = ocr_provider
    if ocr_provider == "mineru":
        mineru_ready = any(shutil.which(name) for name in ("mineru", "mineru-kit", "magic-pdf"))
        if not mineru_ready:
            try:
                mineru_ready = importlib.util.find_spec("mineru") is not None
            except (ImportError, ValueError):
                mineru_ready = False
        checks["ocr_provider_ready"] = mineru_ready
    else:
        checks["ocr_provider_ready"] = bool(ocr_token)
    checks["translation_endpoint"] = base_url
    checks["translation_model"] = settings.model
    checks["translation_key_ready"] = bool(local_endpoint or settings.api_key)
    output_target = Path(args.output).expanduser() if args.output else Path.cwd()
    probe = output_target
    while not probe.exists() and probe.parent != probe:
        probe = probe.parent
    checks["output_path"] = str(output_target)
    checks["output_writable"] = probe.exists() and os.access(probe, os.W_OK)
    warnings: list[str] = []
    if not checks["config_exists"]:
        warnings.append("No config file yet; run: paperforge-trans setup")
    if not checks["ocr_provider_ready"]:
        links = "; ".join(f"{name}: {url}" for name, url in PROVIDER_HELP.get(ocr_provider, ()))
        warnings.append(
            f"OCR provider {ocr_provider} is not configured; run: paperforge-trans setup"
            + (f" ({links})" if links else "")
        )
    if not checks["translation_key_ready"]:
        warnings.append(
            "Translation API key is missing for a remote endpoint; run: paperforge-trans setup "
            "or set PAPERFORGE_TRANS_API_KEY."
        )
    if not checks["output_writable"]:
        warnings.append(f"Output path is not writable: {output_target}")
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


def _configure_stdio() -> None:
    """Keep Unicode output safe on legacy Windows code pages and pipes."""
    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is None:
            continue
        try:
            if stream.isatty():
                reconfigure(errors="replace")
            else:
                reconfigure(encoding="utf-8", errors="replace")
        except (OSError, ValueError, AttributeError):
            pass


def main(argv: Sequence[str] | None = None) -> int:
    _configure_stdio()
    parser = _build_parser()
    args = parser.parse_args(argv)
    try:
        return int(args.func(args))
    except Exception as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
