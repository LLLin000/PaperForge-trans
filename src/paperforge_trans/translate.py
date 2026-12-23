"""Translation provider protocol, deterministic mock, OpenAI-compatible client, cache."""

from __future__ import annotations

import hashlib
import json
import os
import re
import threading
import urllib.error
import urllib.request
from abc import ABC, abstractmethod
from collections.abc import Callable, Mapping, Sequence
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass, replace
from datetime import UTC, datetime
from email.utils import parsedate_to_datetime
from pathlib import Path

from .mathrich import protect_math, restore_math_with_count
from .models import TranslationUnit

LANG_NAMES = {
    "zh": "Simplified Chinese",
    "zh-cn": "Simplified Chinese",
    "en": "English",
    "ja": "Japanese",
    "ko": "Korean",
    "fr": "French",
    "de": "German",
    "es": "Spanish",
}


class TranslationError(RuntimeError):
    """Raised when a provider cannot return a translation."""


class TranslationOutputError(TranslationError):
    """Raised when a provider repeatedly returns unusable output for one unit."""


class InstructionLeakError(TranslationOutputError):
    """Raised when a provider echoes the translation prompt instead of the target text."""


class WorkflowCancelled(RuntimeError):
    """Raised when the translation workflow is cancelled."""


def _check_cancel(cancel_event: threading.Event | None) -> None:
    if cancel_event is not None and cancel_event.is_set():
        raise WorkflowCancelled("translation cancelled")



class TranslationProvider(ABC):
    name: str = "base"

    @abstractmethod
    def translate(
        self,
        units: Sequence[TranslationUnit],
        *,
        source_lang: str,
        target_lang: str,
        glossary: Mapping[str, str],
    ) -> list[str]:
        """Return one translated string per unit, in the same order."""


class MockProvider(TranslationProvider):
    """Deterministic provider for smoke tests and offline pipeline checks."""

    name = "mock"

    def translate(
        self,
        units: Sequence[TranslationUnit],
        *,
        source_lang: str,
        target_lang: str,
        glossary: Mapping[str, str],
    ) -> list[str]:
        del source_lang
        marker = "【模拟译文】" if target_lang.lower().startswith("zh") else "[mock] "
        out: list[str] = []
        for unit in units:
            text = unit.text
            for src, dst in glossary.items():
                text = text.replace(src, dst)
            if "<p>" in text:
                out.append(re.sub(r"<p>", f"<p>{marker}", text, flags=re.IGNORECASE))
            else:
                out.append(f"{marker}{text}")
        return out


_SYSTEM_PROMPT = (
    "You are a professional academic translator. Translate the user's text from "
    "{source} to {target}. Output ONLY the translation with no commentary. Use formal "
    "academic prose. Preserve LaTeX/math expressions, citation markers, numbers, "
    "symbols, URLs and figure/table references exactly. Keep inline "
    "<p>...</p>, <sup>...</sup> and <sub>...</sub> tags exactly as given. "
    "Do not summarize or omit content. For Simplified Chinese targets use "
    "Simplified Chinese characters only."
)

_HEADING_ROLES = frozenset(
    {
        "section_heading",
        "subsection_heading",
        "sub_subsection_heading",
        "abstract_heading",
        "reference_heading",
        "frontmatter_heading",
        "backmatter_heading",
    }
)


def _is_zh_target(target_lang: str) -> bool:
    return target_lang.lower().startswith("zh")


def _to_simplified_chinese(text: str) -> str:
    """Normalize Chinese output to Simplified Chinese (zh-CN)."""
    if not text:
        return text
    try:
        import zhconv

        text = zhconv.convert(text, "zh-cn")
    except Exception:
        pass
    return re.sub(r"[ \t]*\r?\n[ \t]*", " ", text).strip()


def _role_instruction(unit: TranslationUnit, target_lang: str) -> str:
    zh = _is_zh_target(target_lang)
    role = unit.role
    kind = unit.kind
    if kind == "title" or role == "paper_title":
        if zh:
            return (
                "这是一篇学术论文的标题。逐词直译，保留所有实词，不要意译或省略。"
                "不要添加书名号或句末句号，保留专有名词和缩写，只输出中文标题。"
            )
        return (
            "This is an academic paper title. Translate every word completely and "
            "accurately into a concise academic title; do not paraphrase, summarize or "
            "omit meaning; do not add quotes or a final period; preserve proper nouns "
            "and acronyms; output only the title."
        )
    if kind == "heading" or role in _HEADING_ROLES:
        if zh:
            return (
                "这是一段章节标题。请翻译为简洁的中文章节标题，保留编号、层级和缩写，"
                "不添加句末句号，只输出标题译文。"
            )
        return (
            "This is a section heading. Translate it into a concise heading; preserve "
            "numbering, hierarchy and acronyms; no final period; output only the heading."
        )
    if kind == "caption" or role in ("figure_caption", "table_caption"):
        has_label = bool(
            re.search(
                r"^\s*(?:fig(?:ure)?\.?|table|图|表)\s*[A-Za-z0-9一二三四五六七八九十]+",
                unit.text,
                re.IGNORECASE,
            )
        )
        label_hint = f"该图注/表注属于 {unit.caption_label}。" if unit.caption_label else ""
        if zh:
            if has_label:
                return (
                    "这是一段图注或表注。请翻译为简洁准确的中文图注，保留“Fig. 1 |”"
                    "“Table 1 |”这类开头标签（可译为“图1 |”“表1 |”），保留分图标号 "
                    "a/b/c、数学符号、引用标记和数字；只输出图注译文。" + label_hint
                )
            return (
                "这是一段图注或表注的续写内容，原文没有图号或表号。不要自行添加"
                "“图1”“表1”等编号或标签，直接翻译续写内容，保留分图标号 a/b/c、"
                "数学符号、引用标记和数字；只输出译文。" + label_hint
            )
        label_hint = f" This caption belongs to {unit.caption_label}." if unit.caption_label else ""
        if has_label:
            return (
                "This is a figure/table caption. Translate it into a concise accurate caption; "
                "preserve the leading label such as 'Fig. 1 |', panel letters a/b/c, math "
                "symbols, citations and numbers; output only the caption." + label_hint
            )
        return (
            "This is a continuation of a figure/table caption with no label in the source. "
            "Do not invent 'Fig. 1' or 'Table 1' labels; translate the continuation, "
            "preserving panel letters a/b/c, math symbols, citations and numbers; output "
            "only the translation." + label_hint
        )
    if role == "abstract_body":
        if zh:
            return (
                "这是一篇论文的摘要正文。请翻译为规范、连贯的中文学术摘要，保持术语前后"
                "一致，严格保留数字、公式、引用标记和 URL，只输出译文。"
            )
        return (
            "This is the paper abstract. Translate it into formal coherent academic prose; "
            "keep terminology consistent; preserve numbers, formulas, citations and URLs; "
            "output only the translation."
        )
    if role == "footnote":
        if zh:
            return "这是一段脚注。请翻译为简洁准确的中文脚注，保留数字和符号，只输出译文。"
        return (
            "This is a footnote. Translate it into a concise footnote; preserve numbers "
            "and symbols; output only the translation."
        )
    if zh:
        return (
            "这是一篇论文的正文。请将下面文本翻译为连贯、规范的简体中文，保持术语前后"
            "一致、逻辑衔接自然；严格保留数字、公式、引用标记和 URL；只输出译文，"
            "不要解释。"
        )
    return (
        "This is academic body text. Translate it into coherent formal prose; keep "
        "terminology consistent; preserve numbers, formulas, citations and URLs; output "
        "only the translation."
    )


def _build_user_content(
    unit: TranslationUnit,
    *,
    source_lang: str,
    target_lang: str,
    glossary: Mapping[str, str],
) -> str:
    zh = _is_zh_target(target_lang)
    instruction = _role_instruction(unit, target_lang)
    if zh:
        instruction += " 必须使用简体中文（中国大陆规范汉字），不得使用繁体字。"
    lower = unit.text.lower()
    if "<p>" in lower:
        instruction += (
            "输入和输出中每个 <p>...</p> 对应一个段落，必须一一对应保留 <p> 标签，"
            "不得合并或拆分段落。"
            if zh
            else " Preserve each <p>...</p> tag one-to-one; do not merge or split paragraphs."
        )
    if "<sup>" in lower or "<sub>" in lower:
        instruction += (
            "严格保留文中的 <sup>...</sup> 与 <sub>...</sub> 标签及其中的内容。"
            if zh
            else " Keep every <sup>...</sup> and <sub>...</sub> tag and its content exactly."
        )
    if "⟦" in unit.text:
        markers = list(dict.fromkeys(re.findall(r"⟦MATH\d+⟧", unit.text)))
        listed = "、".join(markers[:6]) if markers else "⟦MATH0⟧"
        instruction += (
            f" 文中的公式占位符 {listed} 必须原样保留（包括符号与编号），"
            "不要翻译、改写、删除或调整顺序。"
            if zh
            else f" Formula placeholders {listed} must be kept verbatim (symbols and "
            "numbers); do not translate, rewrite, delete or reorder them."
        )
    if unit.context:
        if zh:
            instruction += (
                f" 当前章节为「{unit.context}」，仅供术语与风格参考，不要输出章节名。"
            )
        else:
            instruction += (
                f" Section context is '{unit.context}' for terminology/style only; do not output it."
            )
    if glossary:
        terms = "\n".join(f"- {k} => {v}" for k, v in glossary.items())
        if zh:
            instruction += f"\n\n术语表（必须遵循）：\n{terms}"
        else:
            instruction += f"\n\nGlossary (must follow):\n{terms}"
    del source_lang
    return f"{instruction}\n\n{unit.text}"


_PROMPT_LEAK_MARKERS = (
    "这是一篇论文的正文",
    "这是一篇学术论文的标题",
    "这是一篇论文的摘要",
    "这是一段图注",
    "这是一段脚注",
    "请将下面文本翻译",
    "请将其翻译",
    "请将其翻译为",
    "请翻译为",
    "保持术语前后一致",
    "严格保留数字",
    "严格保留公式",
    "严格保留文中",
    "只输出译文",
    "仅输出译文",
    "只输出标题",
    "只输出图注",
    "不要输出章节名",
    "属于一篇论文",
    "术语表（必须遵循）",
    "当前章节为",
    "This is academic body text",
    "This is an academic paper title",
    "This is a figure/table caption",
    "This is a footnote",
    "Translate the user's text",
    "Translate the following",
    "Output ONLY the translation",
    "Keep terminology consistent",
    "preserve numbers, formulas",
    "must be kept verbatim",
    "Do not summarize or omit content",
    "Section context is",
)

_PROMPT_LEAK_PATTERNS = (
    re.compile(r"(?:请|将).{0,24}(?:翻译为|翻译成|译成).{0,32}(?:中文|英文|学术|规范|连贯)"),
    re.compile(r"(?:保持|确保).{0,12}术语.{0,12}(?:一致|统一)"),
    re.compile(r"(?:严格)?保留.{0,24}(?:数字|公式|引用|URL|标记)"),
    re.compile(r"(?:只|仅)输出.{0,8}(?:译文|翻译|标题|图注|中文)"),
    re.compile(r"(?:这种|该|本)?(?:摘要|正文|标题|图注|脚注).{0,16}属于一篇论文"),
    re.compile(r"\b(?:translate|output)\b.{0,40}\b(?:only|following|translation)\b", re.IGNORECASE),
)


def _looks_like_prompt_leak(text: str) -> bool:
    if any(marker in text for marker in _PROMPT_LEAK_MARKERS):
        return True
    return any(pattern.search(text) for pattern in _PROMPT_LEAK_PATTERNS)


def _strip_prompt_leak(text: str) -> str:
    lines = [line for line in text.splitlines() if not _looks_like_prompt_leak(line)]
    cleaned = "\n".join(lines).strip()
    return "" if _looks_like_prompt_leak(cleaned) else cleaned


def _clean_unit_output(raw: str, *, source_text: str) -> str:
    """Remove leaked paragraph tags, context echoes and hallucinated script tags."""
    text = raw.strip()
    text = re.sub(r"</?p[^>]*>", "", text, flags=re.IGNORECASE).strip()
    text = re.sub(
        r"^当前章节(?:/上下文|为)?[：:「 ].*?不要输出章节名[。.\n「」]*\s*",
        "",
        text,
        flags=re.DOTALL,
    )
    text = re.sub(
        r"^Section context[^\n]*?(?:output it[^\n]*?\n\s*|\n\s*)",
        "",
        text,
        flags=re.IGNORECASE,
    )
    source_lower = source_text.lower()
    if "<sup>" not in source_lower:
        text = re.sub(
            r"<sup>\s*[0-9,，、–\-–—\s]+\s*</sup>", "", text, flags=re.IGNORECASE
        )
        text = re.sub(r"</?sup>", "", text, flags=re.IGNORECASE)
    if "<sub>" not in source_lower:
        text = re.sub(r"</?sub>", "", text, flags=re.IGNORECASE)
    text = text.strip()
    if len(text) > 1 and text[0] in "/／":
        text = text.lstrip("/／ ").strip()
    if _looks_like_prompt_leak(text):
        stripped = _strip_prompt_leak(text)
        if stripped:
            return stripped
        return source_text.strip() if source_text.strip() else ""
    return text


class OpenAICompatProvider(TranslationProvider):
    """OpenAI-compatible chat client; Ollama's /v1 endpoint works directly."""

    def __init__(
        self,
        *,
        api_key: str = "",
        base_url: str = "https://api.openai.com/v1",
        model: str = "gpt-4o-mini",
        timeout: float | None = None,
    ):
        self.api_key = api_key
        self.base_url = base_url.rstrip("/")
        if self.base_url.endswith("/chat/completions"):
            self.base_url = self.base_url[: -len("/chat/completions")]
        self.model = model
        self.timeout = timeout or float(os.environ.get("PAPERFORGE_TRANS_TIMEOUT", "90"))
        self.name = f"openai:{model}"

    @classmethod
    def from_env(cls) -> OpenAICompatProvider:
        return cls(
            api_key=os.environ.get("PAPERFORGE_TRANS_API_KEY", os.environ.get("OPENAI_API_KEY", "")),
            base_url=os.environ.get("PAPERFORGE_TRANS_BASE_URL", os.environ.get("OPENAI_BASE_URL", "https://api.openai.com/v1")),
            model=os.environ.get("PAPERFORGE_TRANS_MODEL", os.environ.get("OPENAI_MODEL", "gpt-4o-mini")),
        )

    def _translate_one(
        self,
        unit: TranslationUnit,
        *,
        source_lang: str,
        target_lang: str,
        glossary: Mapping[str, str],
        context: str,
    ) -> str:
        del context
        src_name = LANG_NAMES.get(source_lang.lower(), source_lang)
        dst_name = LANG_NAMES.get(target_lang.lower(), target_lang)
        content = _build_user_content(
            unit, source_lang=source_lang, target_lang=target_lang, glossary=glossary
        )
        try:
            max_tokens = int(os.environ.get("PAPERFORGE_TRANS_MAX_TOKENS", "4096"))
            temperature = float(os.environ.get("PAPERFORGE_TRANS_TEMPERATURE", "0.2"))
            retries = min(5, max(0, int(os.environ.get("PAPERFORGE_TRANS_OUTPUT_RETRIES", "2"))))
        except ValueError as exc:
            raise TranslationError(f"invalid translation generation setting: {exc}") from exc
        is_title = unit.kind == "title" or unit.role == "paper_title"
        system_prompt = (
            "You are a professional academic translator. Output ONLY the translation."
            if is_title
            else _SYSTEM_PROMPT.format(source=src_name, target=dst_name)
        )
        payload = {
            "model": self.model,
            "temperature": 0.0 if is_title else temperature,
            "max_tokens": max_tokens,
            "messages": [
                {"role": "system", "content": system_prompt},
                {"role": "user", "content": content},
            ],
        }
        headers = {"Content-Type": "application/json"}
        if self.api_key:
            headers["Authorization"] = f"Bearer {self.api_key}"
        math_tokens = set(re.findall(r"⟦MATH\d+⟧", unit.text))
        length_retried = False
        corrective = (
            f"Translate fully into {dst_name}; do not copy the source. "
            "Preserve every ⟦MATHn⟧ token exactly."
        )
        for attempt in range(retries + 1):
            req = urllib.request.Request(
                f"{self.base_url}/chat/completions",
                data=json.dumps(payload).encode("utf-8"),
                headers=headers,
                method="POST",
            )
            data = _request_json(
                req,
                timeout=self.timeout,
                provider="provider",
                cancel_event=getattr(self, "cancel_event", None),
            )
            try:
                choice = data["choices"][0]
                message = choice["message"]
                response_content = message["content"]
            except (KeyError, IndexError, TypeError) as exc:
                raise TranslationError(f"unexpected provider response: {str(data)[:300]}") from exc
            if choice.get("finish_reason") == "length":
                if length_retried:
                    raise TranslationError(
                        "provider truncated the translation (finish_reason=length); increase PAPERFORGE_TRANS_MAX_TOKENS"
                    )
                payload["max_tokens"] = min(16384, payload["max_tokens"] * 2)
                length_retried = True
                payload["messages"][-1]["content"] = f"{content}\n\n{corrective}"
                continue
            if isinstance(response_content, str):
                text = response_content
            elif isinstance(response_content, list):
                text = "".join(
                    part.get("text", "") for part in response_content
                    if isinstance(part, dict) and isinstance(part.get("text"), str)
                )
            else:
                text = ""
            text = re.sub(r"^\s*<think>.*?</think>\s*", "", text, count=1, flags=re.IGNORECASE | re.DOTALL).strip()
            reasons: list[str] = []
            if not text:
                reasons.append("empty")
            if (
                _is_zh_target(target_lang)
                and len(re.findall(r"[A-Za-z]", unit.text)) >= 8
                and not re.search(r"[\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]", text)
            ):
                reasons.append("no target-language text")
            if len(unit.text) >= 20 and target_lang.lower() != source_lang.lower() and text.strip() == unit.text.strip():
                reasons.append("source echo")
            if any(token not in text for token in math_tokens):
                reasons.append("missing math tokens")
            leaked = _looks_like_prompt_leak(text)
            if leaked:
                reasons.append("instruction leak")
            if not reasons:
                return _to_simplified_chinese(text) if _is_zh_target(target_lang) else text
            last_reasons = reasons
            if attempt < retries:
                if leaked:
                    payload["messages"] = [
                        {
                            "role": "system",
                            "content": (
                                "You are a professional translator. Output ONLY the "
                                f"translation from {src_name} to {dst_name}."
                            ),
                        },
                        {
                            "role": "user",
                            "content": f"{unit.text}\n\n{corrective}",
                        },
                    ]
                else:
                    payload["messages"][-1]["content"] = f"{content}\n\n{corrective}"
        if leaked:
            stripped = _strip_prompt_leak(text)
            if stripped and not _looks_like_prompt_leak(stripped):
                return _to_simplified_chinese(stripped) if _is_zh_target(target_lang) else stripped
            raise InstructionLeakError(
                f"provider echoed translation instructions after output retries (unit {unit.unit_id})"
            )
        raise TranslationOutputError(
            "provider returned invalid translation after output retries "
            f"({', '.join(last_reasons)}; unit {unit.unit_id})"
        )

    def translate(
        self,
        units: Sequence[TranslationUnit],
        *,
        source_lang: str,
        target_lang: str,
        glossary: Mapping[str, str],
    ) -> list[str]:
        return [
            self._translate_one(unit, source_lang=source_lang, target_lang=target_lang,
                                glossary=glossary, context="")
            for unit in units
        ]


def _retry_after(value: str | None) -> float | None:
    if not value:
        return None
    try:
        return max(0.0, float(value))
    except ValueError:
        try:
            return max(0.0, (parsedate_to_datetime(value) - datetime.now(UTC)).total_seconds())
        except (TypeError, ValueError, OverflowError):
            return None


def _request_json(
    req: urllib.request.Request,
    *,
    timeout: float,
    provider: str,
    cancel_event: threading.Event | None = None,
) -> dict[str, object]:
    import random
    import time

    retries = max(0, int(os.environ.get("PAPERFORGE_TRANS_MAX_RETRIES", "4")))
    backoff = max(0.0, float(os.environ.get("PAPERFORGE_TRANS_RETRY_BACKOFF", "1.0")))
    for attempt in range(retries + 1):
        _check_cancel(cancel_event)
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                result = json.loads(resp.read().decode("utf-8"))
            if not isinstance(result, dict):
                raise TranslationError(f"unexpected {provider} response: {str(result)[:300]}")
            return result
        except urllib.error.HTTPError as exc:
            body = exc.read().decode("utf-8", errors="replace")[:500]
            if exc.code not in (408, 409, 425, 429, 500, 502, 503, 504) or attempt == retries:
                raise TranslationError(f"{provider} HTTP {exc.code}: {body}") from exc
            delay = _retry_after(exc.headers.get("Retry-After")) if exc.headers else None
        except (urllib.error.URLError, TimeoutError) as exc:
            if attempt == retries:
                raise TranslationError(f"{provider} request failed: {exc}") from exc
            delay = None
        except (json.JSONDecodeError, UnicodeDecodeError) as exc:
            raise TranslationError(f"unexpected {provider} response: {exc}") from exc
        wait = delay if delay is not None else backoff * (2**attempt) + random.uniform(0, backoff)
        if cancel_event is None:
            time.sleep(wait)
        elif cancel_event.wait(wait):
            raise WorkflowCancelled("translation cancelled")
    raise AssertionError("unreachable")


class OllamaProvider(OpenAICompatProvider):
    """Compatibility name for Ollama's OpenAI-compatible /v1 endpoint."""

    def __init__(
        self,
        *,
        api_key: str = "",
        base_url: str = "http://127.0.0.1:11434/v1",
        model: str = "hy-mt2-translate:latest",
        timeout: float | None = None,
    ):
        base_url = base_url.rstrip("/")
        if not base_url.endswith("/v1") and not base_url.endswith("/chat/completions"):
            base_url += "/v1"
        super().__init__(api_key=api_key, base_url=base_url, model=model, timeout=timeout)

    @classmethod
    def from_env(cls) -> OllamaProvider:
        return cls(
            api_key=os.environ.get("PAPERFORGE_TRANS_API_KEY", os.environ.get("OPENAI_API_KEY", "")),
            base_url=os.environ.get(
                "PAPERFORGE_TRANS_BASE_URL",
                os.environ.get("PAPERFORGE_TRANS_OLLAMA_URL", "http://127.0.0.1:11434/v1"),
            ),
            model=os.environ.get(
                "PAPERFORGE_TRANS_MODEL",
                os.environ.get("PAPERFORGE_TRANS_OLLAMA_MODEL", "hy-mt2-translate:latest"),
            ),
        )


class TranslationCache:
    """Content-addressed translation cache (resumable jobs, no re-billing)."""

    def __init__(self, path: Path):
        self.path = path
        self._data: dict[str, str] = {}
        if path.is_file():
            try:
                raw = json.loads(path.read_text(encoding="utf-8"))
                if isinstance(raw, dict):
                    self._data = {str(k): str(v) for k, v in raw.items()}
            except Exception:
                self._data = {}

    @staticmethod
    def key(
        provider_name: str,
        source_lang: str,
        target_lang: str,
        glossary: Mapping[str, str],
        unit: TranslationUnit,
    ) -> str:
        payload = {
            "cache_version": 5,
            "provider": provider_name,
            "source_lang": source_lang,
            "target_lang": target_lang,
            "glossary": sorted(glossary.items()),
            "kind": unit.kind,
            "text": unit.text,
            "context": unit.context,
            "caption_label": unit.caption_label,
        }
        blob = json.dumps(payload, ensure_ascii=False, sort_keys=True).encode("utf-8")
        return hashlib.sha256(blob).hexdigest()

    def get(self, key: str) -> str | None:
        return self._data.get(key)

    def put(self, key: str, value: str) -> None:
        self._data[key] = value

    def save(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.path.with_suffix(self.path.suffix + ".tmp")
        tmp.write_text(
            json.dumps(self._data, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )
        os.replace(tmp, self.path)


_MAX_BATCH_CHARS = 4200
_MAX_BATCH_PARAGRAPHS = 10


@dataclass(slots=True)
class _TranslationTask:
    units: list[TranslationUnit]
    probe: TranslationUnit
    batch: bool = False
    cache_key: str = ""


def _plain_tags(text: str) -> str:
    return re.sub(r"</?(?:p|sup|sub)>", "", text, flags=re.IGNORECASE).strip()


def _plan_tasks(units: Sequence[TranslationUnit]) -> list[_TranslationTask]:
    """Group units by role: coherent body chunks, isolated captions/headings."""
    tasks: list[_TranslationTask] = []
    section_path: list[tuple[int, str]] = []

    def context() -> str:
        return " > ".join(label for _, label in section_path if label)

    i = 0
    while i < len(units):
        unit = units[i]
        kind = unit.kind
        role = unit.role
        if kind == "title" or role == "paper_title":
            unit.context = ""
            tasks.append(_TranslationTask([unit], unit))
            i += 1
            continue
        if kind == "heading" or role in _HEADING_ROLES:
            parent_context = unit.context or context()
            level = unit.heading_level if isinstance(unit.heading_level, int) and unit.heading_level > 0 else 1
            while section_path and section_path[-1][0] >= level:
                section_path.pop()
            section_path.append((level, _plain_tags(unit.text)[:80]))
            unit.context = parent_context
            tasks.append(_TranslationTask([unit], unit))
            i += 1
            continue
        if kind == "caption" or role in ("figure_caption", "table_caption"):
            unit.context = ""
            tasks.append(_TranslationTask([unit], unit))
            i += 1
            continue
        if kind == "paragraph" and role == "body_paragraph":
            group: list[TranslationUnit] = [unit]
            total = len(unit.text)
            j = i + 1
            while (
                j < len(units)
                and len(group) < _MAX_BATCH_PARAGRAPHS
                and total < _MAX_BATCH_CHARS
            ):
                nxt = units[j]
                if not (nxt.kind == "paragraph" and nxt.role == "body_paragraph"):
                    break
                if nxt.context and unit.context and nxt.context != unit.context:
                    break
                if total + len(nxt.text) > _MAX_BATCH_CHARS:
                    break
                group.append(nxt)
                total += len(nxt.text)
                j += 1
            ctx = unit.context or context()
            for member in group:
                member.context = ctx
            if len(group) == 1:
                tasks.append(_TranslationTask(group, group[0]))
            else:
                chunk = "\n".join(f"<p>{member.text.strip()}</p>" for member in group)
                probe = TranslationUnit(
                    unit_id=f"batch_{len(tasks) + 1:04d}",
                    kind="paragraph",
                    role="body_paragraph",
                    text=chunk,
                    block_ids=[bid for member in group for bid in member.block_ids],
                    font_size=group[0].font_size,
                    heading_level=None,
                    context=ctx,
                )
                tasks.append(_TranslationTask(group, probe, batch=True))
            i = j
            continue
        unit.context = unit.context or context()
        tasks.append(_TranslationTask([unit], unit))
        i += 1
    return tasks


def _parse_batch(raw: str, expected: int) -> list[str] | None:
    matches = re.findall(r"<p[^>]*>(.*?)</p>", raw, flags=re.IGNORECASE | re.DOTALL)
    parts = [m.strip() for m in matches if m.strip()]
    if len(parts) == expected:
        return parts
    if "<p" not in raw.lower() and expected > 1:
        alt = [p.strip() for p in re.split(r"\n\s*\n", raw) if p.strip()]
        if len(alt) == expected:
            return alt
    return None


def _split_long_text(text: str, limit: int) -> list[str]:
    """Split at paragraph/sentence boundaries when possible, never inside math tokens."""
    math_spans = list(re.finditer(r"⟦MATH\d+⟧", text))
    chunks: list[str] = []
    start = 0
    token_index = 0
    while start < len(text):
        while token_index < len(math_spans) and math_spans[token_index].end() <= start:
            token_index += 1
        end = min(len(text), start + limit)
        if end == len(text):
            chunks.append(text[start:])
            break
        if token_index < len(math_spans):
            token = math_spans[token_index]
            if token.start() < end < token.end():
                end = token.start() if token.start() > start else token.end()
        segment = text[start:end]
        paragraph = max(segment.rfind("\n"), segment.rfind("\r"))
        sentence = max(segment.rfind(mark) for mark in ".!?。！？；;")
        whitespace = max(segment.rfind(" "), segment.rfind("\t"))
        boundary = paragraph if paragraph >= 0 else sentence if sentence >= 0 else whitespace
        if boundary >= 0:
            end = start + boundary + 1
        chunks.append(text[start:end])
        start = end
    return chunks


def _join_translations(
    parts: Sequence[str], source_chunks: Sequence[str], target_lang: str
) -> str:
    joined: list[str] = []
    for index, part in enumerate(parts):
        joined.append(part)
        if index + 1 < len(parts):
            if source_chunks[index].endswith(("\n", "\r")):
                joined.append("\n")
            elif not _is_zh_target(target_lang):
                joined.append(" ")
    return "".join(joined)


def _needs_retranslate(source: str, target: str, target_lang: str) -> bool:
    """Detect outputs the model left in English when the target is Chinese."""
    if not _is_zh_target(target_lang):
        return False
    src_plain = _plain_tags(source)
    tgt_plain = _plain_tags(target)
    if re.search(r"[\u4e00-\u9fff]", tgt_plain):
        return False
    if len(re.findall(r"[A-Za-z]", src_plain)) < 8:
        return False
    return bool(re.search(r"[A-Za-z]{3,}", tgt_plain))


def translate_units(
    units: Sequence[TranslationUnit],
    provider: TranslationProvider,
    *,
    source_lang: str,
    target_lang: str,
    glossary: Mapping[str, str] | None = None,
    cache: TranslationCache | None = None,
    progress: Callable[[str, dict[str, object]], None] | None = None,
    stats: dict[str, object] | None = None,
    cancel_event: threading.Event | None = None,
) -> list[TranslationUnit]:
    """Translate units with role prompts, paragraph chunks, math protection, retries."""
    _check_cancel(cancel_event)
    if cancel_event is not None and isinstance(provider, OpenAICompatProvider):
        provider.cancel_event = cancel_event
    glossary = glossary or {}
    originals = list(units)
    work_units: list[TranslationUnit] = []
    tokens_by_uid: dict[str, list[str]] = {}
    for unit in originals:
        _check_cancel(cancel_event)
        protected, tokens = protect_math(unit.text)
        tokens_by_uid[unit.unit_id] = tokens
        work = replace(unit, text=protected, target_text="")
        work_units.append(work)

    tasks = _plan_tasks(work_units)
    pending: list[_TranslationTask] = []
    cache_hits = 0
    single_key_by_uid: dict[str, str] = {}
    batch_uids: set[str] = set()
    for task in tasks:
        _check_cancel(cancel_event)
        if cache is not None:
            task.cache_key = cache.key(
                provider.name, source_lang, target_lang, glossary, task.probe
            )
            if not task.batch:
                single_key_by_uid[task.units[0].unit_id] = task.cache_key
            else:
                batch_uids.update(member.unit_id for member in task.units)
            cached = cache.get(task.cache_key)
            if cached is not None and not _looks_like_prompt_leak(cached):
                if task.batch:
                    parts = _parse_batch(cached, len(task.units))
                    if parts is not None and not any(
                        _looks_like_prompt_leak(part) for part in parts
                    ):
                        for member, target in zip(task.units, parts, strict=True):
                            member.target_text = _clean_unit_output(
                                target, source_text=member.text
                            )
                        cache_hits += 1
                        continue
                elif not task.batch:
                    task.units[0].target_text = _clean_unit_output(
                        cached, source_text=task.units[0].text
                    )
                    cache_hits += 1
                    continue
        pending.append(task)

    batch_fallbacks = 0
    output_fallbacks = 0
    fallback_uids: set[str] = set()
    if pending:
        if progress:
            progress(
                "translate_start",
                {
                    "count": sum(len(t.units) for t in pending),
                    "tasks": len(pending),
                    "provider": provider.name,
                },
            )

        def run_task(task: _TranslationTask) -> tuple[list[str], str | None, bool]:
            _check_cancel(cancel_event)
            if task.batch:
                raw: str | None = None
                try:
                    raw = provider.translate(
                        [task.probe],
                        source_lang=source_lang,
                        target_lang=target_lang,
                        glossary=glossary,
                    )[0]
                except TranslationOutputError:
                    raw = None
                _check_cancel(cancel_event)
                parts = _parse_batch(raw, len(task.units)) if raw is not None else None
                if parts is not None:
                    cleaned = [
                        _clean_unit_output(part, source_text=member.text)
                        for part, member in zip(parts, task.units, strict=True)
                    ]
                    return cleaned, raw, False
                _check_cancel(cancel_event)
                cleaned = []
                any_ok = False
                for member in task.units:
                    _check_cancel(cancel_event)
                    try:
                        part = provider.translate(
                            [member],
                            source_lang=source_lang,
                            target_lang=target_lang,
                            glossary=glossary,
                        )[0]
                        cleaned.append(_clean_unit_output(part, source_text=member.text))
                        any_ok = True
                    except TranslationOutputError:
                        cleaned.append(member.text)
                if not any_ok:
                    raise TranslationOutputError(
                        "provider returned invalid translation after output retries (batch fallback)"
                    )
                return cleaned, None, True
            limit = max(1, int(os.environ.get("PAPERFORGE_TRANS_MAX_UNIT_CHARS", "6000")))
            if len(task.probe.text) > limit:
                chunks = _split_long_text(task.probe.text, limit)
                translated: list[str] = []
                for chunk in chunks:
                    _check_cancel(cancel_event)
                    chunk_unit = replace(task.probe, text=chunk)
                    result = provider.translate(
                        [chunk_unit],
                        source_lang=source_lang,
                        target_lang=target_lang,
                        glossary=glossary,
                    )[0]
                    _check_cancel(cancel_event)
                    translated.append(_clean_unit_output(result, source_text=chunk))
                joined = _join_translations(translated, chunks, target_lang)
                return [joined], joined, False
            raw = provider.translate(
                [task.probe],
                source_lang=source_lang,
                target_lang=target_lang,
                glossary=glossary,
            )[0]
            _check_cancel(cancel_event)
            cleaned = _clean_unit_output(raw, source_text=task.probe.text)
            return [cleaned], cleaned, False

        total_tasks = len(pending)
        total_units = sum(len(t.units) for t in pending)
        done_tasks = 0
        done_units = 0

        def complete(task: _TranslationTask, result: tuple[list[str], str | None, bool]) -> None:
            nonlocal batch_fallbacks, done_tasks, done_units
            parts, cache_value, fallback = result
            if len(parts) != len(task.units):
                raise TranslationError(
                    f"provider returned {len(parts)} translations for {len(task.units)} units"
                )
            if fallback:
                batch_fallbacks += 1
            for member, target in zip(task.units, parts, strict=True):
                member.target_text = target
            if cache is not None and cache_value is not None:
                cache.put(task.cache_key, cache_value)
                cache.save()
            done_tasks += 1
            done_units += len(task.units)
            if progress:
                progress(
                    "translate_progress",
                    {
                        "done": done_tasks,
                        "tasks": total_tasks,
                        "units_done": done_units,
                        "units_total": total_units,
                    },
                )

        workers = max(1, int(os.environ.get("PAPERFORGE_TRANS_WORKERS", "4")))
        if workers > 1 and len(pending) > 1:
            with ThreadPoolExecutor(max_workers=min(workers, len(pending))) as pool:
                futures = {pool.submit(run_task, task): task for task in pending}
                for future in as_completed(futures):
                    task = futures[future]
                    try:
                        result = future.result()
                    except TranslationOutputError:
                        output_fallbacks += 1
                        fallback_uids.update(member.unit_id for member in task.units)
                        result = ([member.text for member in task.units], None, False)
                    complete(task, result)
        else:
            for task in pending:
                _check_cancel(cancel_event)
                try:
                    result = run_task(task)
                except TranslationOutputError:
                    output_fallbacks += 1
                    fallback_uids.update(member.unit_id for member in task.units)
                    result = ([member.text for member in task.units], None, False)
                complete(task, result)
        if progress:
            progress("translate_done", {"count": sum(len(t.units) for t in pending)})

    retranslated = 0

    for work in work_units:
        _check_cancel(cancel_event)
        target = work.target_text or ""
        if work.unit_id in fallback_uids or not _needs_retranslate(work.text, target, target_lang):
            continue
        _check_cancel(cancel_event)
        generic = replace(work, kind="paragraph", role="body_paragraph", context="")
        raw = provider.translate(
            [generic],
            source_lang=source_lang,
            target_lang=target_lang,
            glossary=glossary,
        )[0]
        _check_cancel(cancel_event)
        cleaned = _clean_unit_output(raw, source_text=work.text)
        if not _needs_retranslate(work.text, cleaned, target_lang):
            work.target_text = cleaned
            retranslated += 1
            cache_key = single_key_by_uid.get(work.unit_id)
            if cache is not None and cache_key is not None and work.unit_id not in batch_uids:
                cache.put(cache_key, cleaned)
                cache.save()

    math_tokens = 0
    missing_math = 0
    for original, work in zip(originals, work_units, strict=True):
        tokens = tokens_by_uid.get(original.unit_id, [])
        raw_target = work.target_text or ""
        restored, restored_count = restore_math_with_count(raw_target, tokens)
        math_tokens += len(tokens)
        missing_math += max(0, len(tokens) - restored_count)
        original.target_text = (
            _to_simplified_chinese(restored)
            if _is_zh_target(target_lang)
            else restored
        )

    if stats is not None:
        stats.update(
            {
                "tasks": len(tasks),
                "cache_hits": cache_hits,
                "provider_calls": len(pending) + batch_fallbacks + retranslated,
                "batch_fallbacks": batch_fallbacks,
                "retranslated": retranslated,
                "math_tokens": math_tokens,
                "missing_math": missing_math,
                "output_fallbacks": output_fallbacks,
            }
        )
    return originals
