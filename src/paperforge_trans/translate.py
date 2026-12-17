"""Translation provider protocol, deterministic mock, OpenAI-compatible client, cache."""

from __future__ import annotations

import hashlib
import json
import os
import urllib.error
import urllib.request
from abc import ABC, abstractmethod
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path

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
        marker = "【模拟译文】" if target_lang.lower().startswith("zh") else "[mock] "
        out: list[str] = []
        for unit in units:
            text = unit.text
            for src, dst in glossary.items():
                text = text.replace(src, dst)
            out.append(f"{marker}{text}")
        return out


_SYSTEM_PROMPT = (
    "You are a professional academic translator. Translate the user's text from "
    "{source} to {target}. Output ONLY the translation with no commentary. Use formal "
    "academic prose. Preserve LaTeX/math expressions, citation markers, numbers, "
    "symbols, URLs and figure/table references exactly. Do not summarize or omit content."
)


class OpenAICompatProvider(TranslationProvider):
    """Minimal OpenAI-compatible /chat/completions client (stdlib urllib only)."""

    def __init__(
        self,
        *,
        api_key: str,
        base_url: str = "https://api.openai.com/v1",
        model: str = "gpt-4o-mini",
        timeout: float = 90.0,
    ):
        if not api_key:
            raise TranslationError("OpenAI-compatible provider requires an API key")
        self.api_key = api_key
        self.base_url = base_url.rstrip("/")
        self.model = model
        self.timeout = timeout
        self.name = f"openai:{model}"

    @classmethod
    def from_env(cls) -> OpenAICompatProvider:
        api_key = (
            os.environ.get("PAPERFORGE_TRANS_API_KEY")
            or os.environ.get("OPENAI_API_KEY")
            or ""
        )
        base_url = os.environ.get("PAPERFORGE_TRANS_BASE_URL", "https://api.openai.com/v1")
        model = os.environ.get("PAPERFORGE_TRANS_MODEL", "gpt-4o-mini")
        return cls(api_key=api_key, base_url=base_url, model=model)

    def _translate_one(
        self,
        unit: TranslationUnit,
        *,
        source_lang: str,
        target_lang: str,
        glossary: Mapping[str, str],
        context: str,
    ) -> str:
        src_name = LANG_NAMES.get(source_lang.lower(), source_lang)
        dst_name = LANG_NAMES.get(target_lang.lower(), target_lang)
        system = _SYSTEM_PROMPT.format(source=src_name, target=dst_name)
        parts: list[str] = []
        if glossary:
            terms = "\n".join(f"- {k} => {v}" for k, v in glossary.items())
            parts.append(f"Glossary (must follow):\n{terms}")
        if context:
            parts.append(f"Section context: {context}")
        parts.append(f"Block kind: {unit.kind}")
        parts.append(f"Source text:\n{unit.text}")
        payload = {
            "model": self.model,
            "temperature": 0.2,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": "\n\n".join(parts)},
            ],
        }
        req = urllib.request.Request(
            f"{self.base_url}/chat/completions",
            data=json.dumps(payload).encode("utf-8"),
            headers={
                "Content-Type": "application/json",
                "Authorization": f"Bearer {self.api_key}",
            },
            method="POST",
        )
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                data = json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            body = exc.read().decode("utf-8", errors="replace")[:500]
            raise TranslationError(f"provider HTTP {exc.code}: {body}") from exc
        except Exception as exc:
            raise TranslationError(f"provider request failed: {exc}") from exc
        try:
            content = data["choices"][0]["message"]["content"]
        except (KeyError, IndexError, TypeError) as exc:
            raise TranslationError(f"unexpected provider response: {str(data)[:300]}") from exc
        text = str(content).strip()
        if not text:
            raise TranslationError("provider returned empty translation")
        return text

    def translate(
        self,
        units: Sequence[TranslationUnit],
        *,
        source_lang: str,
        target_lang: str,
        glossary: Mapping[str, str],
    ) -> list[str]:
        results: list[str] = []
        context = ""
        for unit in units:
            if unit.kind in ("heading", "title"):
                context = unit.text.strip()[:300]
            results.append(
                self._translate_one(
                    unit,
                    source_lang=source_lang,
                    target_lang=target_lang,
                    glossary=glossary,
                    context=context,
                )
            )
        return results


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
            "provider": provider_name,
            "source_lang": source_lang,
            "target_lang": target_lang,
            "glossary": sorted(glossary.items()),
            "kind": unit.kind,
            "text": unit.text,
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


def translate_units(
    units: Sequence[TranslationUnit],
    provider: TranslationProvider,
    *,
    source_lang: str,
    target_lang: str,
    glossary: Mapping[str, str] | None = None,
    cache: TranslationCache | None = None,
    progress: Callable[[str, dict[str, object]], None] | None = None,
) -> list[TranslationUnit]:
    """Fill ``unit.target_text`` in place, using cache when available."""
    glossary = glossary or {}
    pending: list[tuple[TranslationUnit, str]] = []
    for unit in units:
        cached: str | None = None
        cache_key = ""
        if cache is not None:
            cache_key = cache.key(provider.name, source_lang, target_lang, glossary, unit)
            cached = cache.get(cache_key)
        if cached is not None:
            unit.target_text = cached
            continue
        pending.append((unit, cache_key))

    if pending:
        pending_units = [u for u, _ in pending]
        if progress:
            progress("translate_start", {"count": len(pending_units), "provider": provider.name})
        translations = provider.translate(
            pending_units,
            source_lang=source_lang,
            target_lang=target_lang,
            glossary=glossary,
        )
        if len(translations) != len(pending_units):
            raise TranslationError(
                f"provider returned {len(translations)} translations for {len(pending_units)} units"
            )
        for (unit, cache_key), target in zip(pending, translations, strict=True):
            unit.target_text = target
            if cache is not None:
                cache.put(cache_key, target)
        if cache is not None:
            cache.save()
        if progress:
            progress("translate_done", {"count": len(pending_units)})
    return list(units)
