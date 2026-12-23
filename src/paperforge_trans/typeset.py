"""Metric-driven text wrapping, CJK typography, and frame-based reflow.

Flow model:
- frames are ordered column segments (fixed geometry from the layout skeleton);
- text fills frames top-to-bottom in reading order and re-wraps when it crosses
  into a frame of a different width;
- title/abstract/captions are anchored to their own regions (shrink-to-fit);
- if content overflows all original frames, we first shrink globally within a
  bounded range (``FIT_SCALES``), then append continuation pages using the
  document's dominant column template.

CJK typography (zh/ja/ko targets) follows Chinese academic norms and reading
research: Songti/serif body + Heiti bold headings, Times-style Latin/digits,
first-line indent of 2 full-width characters, 1.5x leading for body text, and
real superscript/subscript runs from ``<sup>``/``<sub>`` inline markup.
"""

from __future__ import annotations

import os
import re
import statistics
import sys
import unicodedata
from collections.abc import Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Protocol

from .models import (
    BODY_ROLES,
    CAPTION_ROLES,
    HEADING_ROLES,
    Frame,
    LayoutSkeleton,
    Rect,
    TranslationUnit,
)

FIT_SCALES: tuple[float, ...] = (1.0, 0.97, 0.94, 0.91, 0.88, 0.85)
_SCRIPT_SCALE = 0.64
_RICH_TAG_RE = re.compile(r"<(sup|sub)>(.*?)</\1>", re.IGNORECASE)
_STRAY_TAG_RE = re.compile(r"</?(?:sup|sub)>", re.IGNORECASE)

_OPEN_PUNCT = frozenset("（《【「『“‘([{")
_CLOSE_PUNCT = frozenset("，。！？；：、）》】」』”’.,;:!?)]}%")


def _is_cjk(ch: str) -> bool:
    if not ch:
        return False
    code = ord(ch)
    return (
        0x2010 <= code <= 0x2027  # dashes, curly quotes, ellipsis, middle dot
        or 0x3000 <= code <= 0x303F
        or 0x3040 <= code <= 0x30FF
        or 0x3400 <= code <= 0x4DBF
        or 0x4E00 <= code <= 0x9FFF
        or 0xAC00 <= code <= 0xD7AF
        or 0xF900 <= code <= 0xFAFF
        or 0xFF00 <= code <= 0xFFEF
    )


def _is_open_only(text: str) -> bool:
    return bool(text) and all(ch in _OPEN_PUNCT for ch in text)


def parse_rich_text(text: str) -> list[tuple[str, str | None]]:
    """Split inline ``<sup>``/``<sub>`` markup into (text, script) segments."""
    source = text or ""
    segments: list[tuple[str, str | None]] = []
    pos = 0
    for match in _RICH_TAG_RE.finditer(source):
        if match.start() > pos:
            segments.append((source[pos : match.start()], None))
        content = match.group(2)
        if content:
            segments.append((content, match.group(1).lower()))
        pos = match.end()
    if pos < len(source):
        segments.append((source[pos:], None))
    cleaned: list[tuple[str, str | None]] = []
    for seg, script in segments:
        if script is None:
            seg = _STRAY_TAG_RE.sub("", seg)
        if seg:
            cleaned.append((seg, script))
    return cleaned


def strip_rich_tags(text: str) -> str:
    return "".join(seg for seg, _ in parse_rich_text(text))


def iter_rich_runs(text: str) -> list[tuple[str, str | None, bool]]:
    """Split text into (run_text, script, is_cjk) for font selection/drawing."""
    runs: list[tuple[str, str | None, bool]] = []
    for segment, script in parse_rich_text(text):
        current = ""
        current_cjk: bool | None = None
        for ch in segment:
            if ch.isspace():
                flag = current_cjk if current_cjk is not None else False
            else:
                flag = _is_cjk(ch)
            if current and current_cjk is not None and flag != current_cjk:
                runs.append((current, script, current_cjk))
                current = ""
            current += ch
            current_cjk = flag
        if current:
            runs.append((current, script, bool(current_cjk)))
    return runs


def _visible_last_char(text: str) -> str:
    plain = strip_rich_tags(text).rstrip()
    return plain[-1:] if plain else ""


def _visible_first_char(text: str) -> str:
    plain = strip_rich_tags(text).lstrip()
    return plain[:1] if plain else ""


class Measurer(Protocol):
    def width(self, text: str, font_size: float, *, style: str = "body") -> float: ...


class ApproxMeasurer:
    """Dependency-free fallback width estimator (CJK = 1em)."""

    def width(self, text: str, font_size: float, *, style: str = "body") -> float:
        del style
        total = 0.0
        for segment, script in parse_rich_text(text):
            scale = _SCRIPT_SCALE if script in ("sup", "sub") else 1.0
            seg_width = 0.0
            for ch in segment:
                if ch.isspace():
                    seg_width += 0.3
                elif _is_cjk(ch):
                    seg_width += 1.0
                elif unicodedata.east_asian_width(ch) in ("W", "F"):
                    seg_width += 1.0
                elif ch in _OPEN_PUNCT or ch in _CLOSE_PUNCT:
                    seg_width += 0.55
                elif ch.isupper():
                    seg_width += 0.62
                else:
                    seg_width += 0.5
            total += seg_width * scale
        return total * font_size


def register_reportlab_font(font_path: Path | str) -> str:
    """Register a TTF/TTC font in ReportLab once and return its internal name."""
    import hashlib

    from reportlab.pdfbase import pdfmetrics
    from reportlab.pdfbase.ttfonts import TTFont

    path = Path(font_path)
    name = "PFTrans_" + hashlib.sha1(str(path.resolve()).encode("utf-8")).hexdigest()[:8]
    if name not in pdfmetrics.getRegisteredFontNames():
        try:
            pdfmetrics.registerFont(TTFont(name, str(path), subfontIndex=0))
        except Exception:
            pdfmetrics.registerFont(TTFont(name, str(path)))
    return name


@dataclass(frozen=True, slots=True)
class Typography:
    """Font stack used for typesetting and PDF composition."""

    body_cjk: Path
    heading_cjk: Path
    body_latin: Path | None = None
    heading_latin: Path | None = None
    fallback: Path | None = None

    def path_for(self, style: str, *, cjk: bool) -> Path:
        if style in ("title", "heading"):
            if cjk or self.heading_latin is None:
                return self.heading_cjk
            return self.heading_latin
        if cjk or self.body_latin is None:
            return self.body_cjk
        return self.body_latin

    def font_paths(self) -> tuple[Path, ...]:
        paths: list[Path] = []
        for path in (
            self.body_cjk,
            self.heading_cjk,
            self.body_latin,
            self.heading_latin,
            self.fallback,
        ):
            if path is not None and path not in paths:
                paths.append(path)
        return tuple(paths)


_GLYPH_CACHE: dict[tuple[str, int], bool] = {}


def _font_has_glyph(font_path: Path, ch: str) -> bool:
    """Whether a registered TrueType face contains a glyph for ``ch``."""
    if ch.isspace():
        return True
    key = (str(font_path), ord(ch))
    cached = _GLYPH_CACHE.get(key)
    if cached is not None:
        return cached
    from reportlab.pdfbase import pdfmetrics

    name = register_reportlab_font(font_path)
    try:
        face = pdfmetrics.getFont(name).face
        char_map = getattr(face, "charToGlyph", None)
        supported = True if char_map is None else ord(ch) in char_map
    except Exception:
        supported = False
    _GLYPH_CACHE[key] = supported
    return supported


def _font_for_char(
    ch: str,
    style: str,
    typography: Typography,
) -> Path:
    cjk = _is_cjk(ch)
    primary = typography.path_for(style, cjk=cjk)
    if _font_has_glyph(primary, ch):
        return primary
    alternatives = [
        typography.fallback,
        typography.path_for(style, cjk=not cjk),
        typography.body_cjk,
        typography.heading_cjk,
        typography.body_latin,
        typography.heading_latin,
    ]
    for candidate in alternatives:
        if candidate is not None and _font_has_glyph(candidate, ch):
            return candidate
    return primary


def iter_styled_runs(
    text: str,
    style: str,
    typography: Typography,
) -> list[tuple[str, str | None, Path]]:
    """Split rich text into (run_text, script, font_path) with glyph fallback."""
    runs: list[tuple[str, str | None, Path]] = []
    for segment, script in parse_rich_text(text):
        current = ""
        current_path: Path | None = None
        for ch in segment:
            path = _font_for_char(ch, style, typography)
            if current and current_path is not None and path != current_path:
                runs.append((current, script, current_path))
                current = ""
            current += ch
            current_path = path
        if current and current_path is not None:
            runs.append((current, script, current_path))
    if not runs and text:
        runs.append((strip_rich_tags(text), None, typography.path_for(style, cjk=False)))
    return runs


class ReportLabMeasurer:
    """Exact glyph widths from the same fonts ReportLab embeds in the PDF."""

    def __init__(
        self,
        font_path: Path | str,
        *,
        typography: Typography | None = None,
    ):
        from reportlab.pdfbase import pdfmetrics

        self.font_path = Path(font_path)
        self.typography = typography or Typography(
            body_cjk=self.font_path, heading_cjk=self.font_path
        )
        self._metrics = pdfmetrics
        self._names: dict[Path, str] = {}
        for path in self.typography.font_paths():
            self._names[path] = register_reportlab_font(path)
        self._cache: dict[tuple[str, float, str], float] = {}

    def font_name(self, style: str, *, cjk: bool) -> str:
        path = self.typography.path_for(style, cjk=cjk)
        name = self._names.get(path)
        if name is None:
            name = register_reportlab_font(path)
            self._names[path] = name
        return name

    def width(self, text: str, font_size: float, *, style: str = "body") -> float:
        key = (text, round(font_size, 2), style)
        cached = self._cache.get(key)
        if cached is not None:
            return cached
        total = 0.0
        for run_text, script, path in iter_styled_runs(text, style, self.typography):
            run_fs = font_size * (_SCRIPT_SCALE if script in ("sup", "sub") else 1.0)
            fname = self._names.get(path) or register_reportlab_font(path)
            self._names.setdefault(path, fname)
            total += float(self._metrics.stringWidth(run_text, fname, run_fs))
        self._cache[key] = total
        return total


def _windows_fonts() -> Path:
    return Path(os.environ.get("WINDIR", r"C:\Windows")) / "Fonts"


def _bundled_font_dirs() -> list[Path]:
    dirs = [Path(p) for p in os.environ.get("PAPERFORGE_TRANS_FONT_DIR", "").split(os.pathsep) if p]
    for base in (Path(sys.executable).parent, Path(getattr(sys, "_MEIPASS", ""))):
        if str(base) != ".":
            dirs.append(base / "fonts")
    return list(dict.fromkeys(p for p in dirs if p.is_dir()))


def _bundled_fonts(name: str) -> list[Path]:
    return [directory / name for directory in _bundled_font_dirs()]


def _font_candidates() -> list[Path]:
    """Body font candidates in preference order (Songti/serif first for zh)."""
    bundled = _bundled_fonts("NotoSerifSC-VF.ttf") + _bundled_fonts("NotoSansSC-VF.ttf")
    if os.name == "nt":
        fonts = _windows_fonts()
        names = [
            "STSONG.TTF",  # 华文宋体, elegant academic serif
            "NotoSerifSC-VF.ttf",
            "simsun.ttc",
            "simsun.ttf",
            "msyh.ttc",
            "simhei.ttf",
            "NotoSansSC-VF.ttf",
        ]
        return bundled + [fonts / n for n in names]
    return bundled + [
        Path("/System/Library/Fonts/Supplemental/Songti.ttc"),
        Path("/System/Library/Fonts/PingFang.ttc"),
        Path("/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc"),
        Path("/usr/share/fonts/truetype/noto/NotoSerifCJK-Regular.ttc"),
        Path("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
        Path("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc"),
    ]


def _heading_candidates() -> list[Path]:
    """Heading font candidates (bold Heiti/sans for Chinese academic style)."""
    bundled = _bundled_fonts("NotoSansSC-VF.ttf")
    if os.name == "nt":
        fonts = _windows_fonts()
        return bundled + [fonts / n for n in ("msyhbd.ttc", "simhei.ttf", "msyh.ttc", "NotoSansSC-VF.ttf")]
    return bundled + [
        Path("/System/Library/Fonts/STHeiti Medium.ttc"),
        Path("/System/Library/Fonts/PingFang.ttc"),
        Path("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc"),
        Path("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
    ]


def _fallback_candidates() -> list[Path]:
    """Math/symbol fallback faces (covers ∈ ℝ ⌊⌋ etc. missing in Times/宋体)."""
    bundled = _bundled_fonts("DejaVuSans.ttf")
    if os.name == "nt":
        fonts = _windows_fonts()
        return bundled + [fonts / n for n in ("cambria.ttc", "seguisym.ttf", "segoeui.ttf")]
    return bundled + [
        Path("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
        Path("/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf"),
        Path("/Library/Fonts/Arial Unicode.ttf"),
    ]


def _resolve_fallback() -> Path | None:
    for candidate in _fallback_candidates():
        if candidate.is_file():
            return candidate
    return None


def _latin_candidates() -> tuple[Path | None, Path | None]:
    """Bundled DejaVu wins; otherwise Times-style system fonts when available."""
    bundled_path = next((p for p in _bundled_fonts("DejaVuSans.ttf") if p.is_file()), None)
    if bundled_path is not None:
        return bundled_path, bundled_path
    if os.name == "nt":
        fonts = _windows_fonts()
        regular = fonts / "times.ttf"
        bold = fonts / "timesbd.ttf"
    else:
        regular = next((p for p in (
            Path("/System/Library/Fonts/Supplemental/Times New Roman.ttf"),
            Path("/Library/Fonts/Arial.ttf"),
            Path("/usr/share/fonts/truetype/liberation/LiberationSerif-Regular.ttf"),
        ) if p.is_file()), None)
        bold = next((p for p in (
            Path("/System/Library/Fonts/Supplemental/Times New Roman Bold.ttf"),
            Path("/Library/Fonts/Arial Bold.ttf"),
            Path("/usr/share/fonts/truetype/liberation/LiberationSerif-Bold.ttf"),
        ) if p.is_file()), None)
    return regular, bold


def font_source(path: Path | None) -> str | None:
    if path is None:
        return None
    if os.environ.get("PAPERFORGE_TRANS_FONT") and path == Path(os.environ["PAPERFORGE_TRANS_FONT"]):
        return "PAPERFORGE_TRANS_FONT"
    if any(path.parent == directory for directory in _bundled_font_dirs()):
        return "bundled"
    return "system"


def resolve_font_path(
    target_lang: str = "zh", explicit: str | Path | None = None
) -> Path | None:
    """Resolve a CJK-capable body font. Explicit path wins; env var next."""
    del target_lang
    if explicit:
        path = Path(explicit).expanduser()
        if not path.is_file():
            raise FileNotFoundError(f"Font file not found: {path}")
        return path
    env = os.environ.get("PAPERFORGE_TRANS_FONT")
    if env and Path(env).expanduser().is_file():
        return Path(env).expanduser()
    for candidate in _font_candidates():
        if candidate.is_file():
            return candidate
    return None


def resolve_typography(
    target_lang: str = "zh", explicit: str | Path | None = None
) -> Typography | None:
    """Resolve the full CJK/Latin body + heading font stack."""
    body = resolve_font_path(target_lang, explicit)
    if body is None:
        return None
    if explicit:
        heading = body
    else:
        heading = body
        for candidate in _heading_candidates():
            if candidate.is_file():
                heading = candidate
                break
    body_latin, heading_latin = _latin_candidates()
    return Typography(
        body_cjk=body,
        heading_cjk=heading,
        body_latin=body_latin,
        heading_latin=heading_latin or body_latin,
        fallback=_resolve_fallback(),
    )


@dataclass(slots=True)
class _Token:
    text: str
    space_before: bool = False


def _tokenize(line: str) -> list[_Token]:
    tokens: list[_Token] = []
    i = 0
    n = len(line)
    pending_space = False
    while i < n:
        ch = line[i]
        if ch.isspace():
            pending_space = True
            i += 1
            continue
        if ch == "<" and (line.startswith("<sup>", i) or line.startswith("<sub>", i)):
            end_tag = "</sup>" if line.startswith("<sup>", i) else "</sub>"
            end = line.find(end_tag, i)
            if end != -1:
                chunk = line[i : end + len(end_tag)]
                i = end + len(end_tag)
                if tokens and not pending_space:
                    tokens[-1].text += chunk
                else:
                    tokens.append(_Token(chunk, pending_space))
                pending_space = False
                continue
        if _is_cjk(ch):
            i += 1
            if ch in _CLOSE_PUNCT and tokens:
                tokens[-1].text += ch
                pending_space = False
                continue
            space_before = pending_space
            pending_space = False
            if tokens and _is_open_only(tokens[-1].text):
                tokens[-1].text += ch
            else:
                tokens.append(_Token(ch, space_before))
            continue
        j = i
        while j < n and not line[j].isspace() and not _is_cjk(line[j]):
            j += 1
        chunk = line[i:j]
        i = j
        space_before = pending_space
        pending_space = False
        if tokens and _is_open_only(tokens[-1].text):
            tokens[-1].text += chunk
        else:
            tokens.append(_Token(chunk, space_before))
    return tokens


def _split_token(
    token: str,
    max_width: float,
    font_size: float,
    measurer: Measurer,
    *,
    style: str,
) -> list[str]:
    pieces: list[str] = []
    cur = ""
    for ch in token:
        if cur and measurer.width(cur + ch, font_size, style=style) > max_width:
            pieces.append(cur)
            cur = ch
        else:
            cur += ch
    if cur:
        pieces.append(cur)
    return pieces or [token]


def wrap_text(
    text: str,
    max_width: float,
    font_size: float,
    measurer: Measurer,
    *,
    style: str = "body",
    first_indent: float = 0.0,
) -> list[str]:
    """Wrap mixed CJK/Latin text using metric widths and basic kinsoku rules.

    ``first_indent`` reserves horizontal space on the first output line (used
    for the 2-character Chinese paragraph indent). Inline ``<sup>``/``<sub>``
    markup is measured at reduced size and never split across lines.
    """
    if max_width <= 0:
        plain = strip_rich_tags(text).strip()
        return [plain] if plain else []
    lines: list[str] = []
    for hard_line in text.split("\n"):
        if not hard_line.strip():
            continue
        tokens = _tokenize(hard_line)
        cur = ""
        for tok in tokens:
            limit = max_width - (first_indent if not lines else 0.0)
            prefix = " " if (tok.space_before and cur) else ""
            candidate = cur + prefix + tok.text
            if measurer.width(candidate, font_size, style=style) <= limit:
                cur = candidate
                continue
            if cur:
                lines.append(cur.rstrip())
                cur = ""
            limit = max_width - (first_indent if not lines else 0.0)
            if measurer.width(tok.text, font_size, style=style) <= limit:
                cur = tok.text
            else:
                tok_text = tok.text
                if "<sup>" in tok_text or "<sub>" in tok_text:
                    tok_text = strip_rich_tags(tok_text)
                pieces = _split_token(tok_text, limit, font_size, measurer, style=style)
                lines.extend(pieces[:-1])
                cur = pieces[-1]
        if cur:
            lines.append(cur.rstrip())
    return lines


def _join_wrapped(lines: Sequence[str]) -> str:
    result = ""
    for line in lines:
        line = line.strip()
        if not line:
            continue
        if not result:
            result = line
        elif _is_cjk(_visible_last_char(result)) and _is_cjk(_visible_first_char(line)):
            result += line
        else:
            result += " " + line
    return result


@dataclass(slots=True)
class PlacedLine:
    unit_id: str
    page: int
    text: str
    rect: Rect
    font_size: float
    style: str = "body"
    justify: bool = False
    char_spacing: float = 0.0

    def to_dict(self) -> dict[str, object]:
        return {
            "unit_id": self.unit_id,
            "page": self.page,
            "text": self.text,
            "bbox": self.rect.to_list(),
            "font_size": self.font_size,
            "style": self.style,
            **(
                {"justify": True, "char_spacing": self.char_spacing}
                if self.justify
                else {}
            ),
        }


@dataclass(slots=True)
class TypesetResult:
    scale: float
    lines: list[PlacedLine] = field(default_factory=list)
    extension_pages: list[int] = field(default_factory=list)
    overflow: bool = False
    overflow_units: list[str] = field(default_factory=list)
    frames: list[Frame] = field(default_factory=list)
    rendered_block_ids: set[str] = field(default_factory=set)


ANCHOR_ROLES = frozenset(
    {
        "paper_title",
        "abstract_heading",
        "abstract_body",
        "figure_caption",
        "table_caption",
        "footnote",
    }
)
ANCHOR_KINDS = frozenset({"title", "caption", "footnote"})


def _unit_style(unit: TranslationUnit) -> str:
    if unit.kind == "title" or unit.role == "paper_title":
        return "title"
    if unit.kind == "heading" or unit.role in HEADING_ROLES:
        return "heading"
    if unit.kind == "caption" or unit.role in CAPTION_ROLES:
        return "caption"
    if unit.kind == "footnote" or unit.role == "footnote":
        return "footnote"
    return "body"


def _is_anchor_unit(unit: TranslationUnit, anchor_block_ids: set[str]) -> bool:
    if not unit.block_ids:
        return False
    if not all(bid in anchor_block_ids for bid in unit.block_ids):
        return False
    return unit.role in ANCHOR_ROLES or unit.kind in ANCHOR_KINDS


_CJK_MIN_FONT = {"body": 9.0, "heading": 7.5, "caption": 7.0, "footnote": 6.5, "title": 0.0}
_CJK_LINE_FACTOR = {"body": 1.5, "heading": 1.15, "caption": 1.32, "footnote": 1.3, "title": 1.25}


def _effective_font_size(unit: TranslationUnit, body_median: float) -> float:
    """Map source font size to target while preserving article-specific hierarchy.

    If the source already distinguishes a heading/title from body text, keep its
    measured size. If OCR/PDF has no usable size distinction, derive a modest
    hierarchy from ``heading_level`` relative to this article's body median.
    """
    raw = max(1.0, float(unit.font_size or body_median))
    if unit.kind == "title" or unit.role == "paper_title":
        return raw if raw >= body_median * 1.25 else max(raw, body_median * 1.8)
    if unit.kind == "heading" or unit.role in HEADING_ROLES:
        level = unit.heading_level if isinstance(unit.heading_level, int) and unit.heading_level > 0 else 1
        ratios = {1: 1.30, 2: 1.18, 3: 1.08, 4: 1.0}
        if raw >= body_median * 1.05:
            return raw
        return body_median * ratios.get(min(max(level, 1), 4), 1.0)
    return raw


def _merge_flow_frames(
    frames: list[Frame],
    anchor_frames: list[Frame],
    layout: LayoutSkeleton,
) -> list[Frame]:
    """Join consecutive flow slots into continuous column regions.

    POCR emits one block per slot, and a paragraph is often split into several
    blocks.  Keeping every slot as a separate frame makes each translated
    paragraph restart at the source block's y-coordinate (large blank gaps) and
    wastes short line-slots.  Flow frames are merged only when they are on the
    same page, share a column horizontally, are vertically adjacent, and no
    anchor or float sits between them.  Anchor frames stay exact.
    """
    if not frames:
        return []
    merged: list[Frame] = []
    for frame in frames:
        if not merged:
            merged.append(
                Frame(
                    frame_id=frame.frame_id,
                    page=frame.page,
                    column=frame.column,
                    rect=frame.rect,
                    order=frame.order,
                    block_ids=list(frame.block_ids),
                )
            )
            continue
        prev = merged[-1]
        same_page = prev.page == frame.page
        overlap = prev.rect.horizontal_overlap(frame.rect)
        min_width = min(prev.rect.width, frame.rect.width)
        gap = frame.rect.y0 - prev.rect.y1
        candidate = Rect(
            min(prev.rect.x0, frame.rect.x0),
            min(prev.rect.y0, frame.rect.y0),
            max(prev.rect.x1, frame.rect.x1),
            max(prev.rect.y1, frame.rect.y1),
        )
        blocked = False
        if same_page:
            for other in [*anchor_frames, *layout.floats]:
                if other.page != frame.page:
                    continue
                if other.rect.horizontal_overlap(candidate) <= 1.0:
                    continue
                if other.rect.y0 >= prev.rect.y0 - 1.0 and other.rect.y1 <= frame.rect.y1 + 1.0:
                    if other.rect.vertical_overlap(candidate) > 1.0:
                        blocked = True
                        break
        max_width = max(prev.rect.width, frame.rect.width)
        page_width = layout.page_sizes.get(frame.page, (595.276, 790.866))[0]
        width_ratio = max_width / min_width if min_width > 0 else float("inf")
        aligned = (
            abs(prev.rect.x0 - frame.rect.x0) <= 24.0
            or abs(prev.rect.x1 - frame.rect.x1) <= 24.0
        )
        column_like = max_width <= 0.75 * page_width
        can_merge = (
            same_page
            and min_width > 0
            and overlap >= 0.70 * min_width
            and -max(60.0, 0.8 * min(prev.rect.height, frame.rect.height)) <= gap <= 24.0
            and aligned
            and (width_ratio <= 1.8 or column_like)
            and not blocked
        )
        if can_merge:
            prev.rect = candidate
            prev.block_ids.extend(frame.block_ids)
            prev.order = min(prev.order, frame.order)
        else:
            merged.append(
                Frame(
                    frame_id=frame.frame_id,
                    page=frame.page,
                    column=frame.column,
                    rect=frame.rect,
                    order=frame.order,
                    block_ids=list(frame.block_ids),
                )
            )
    return merged


def typeset_units(
    units: Sequence[TranslationUnit],
    layout: LayoutSkeleton,
    measurer: Measurer,
    *,
    scale: float = 1.0,
    allow_extension: bool = False,
    cjk: bool = False,
) -> TypesetResult:
    """Place units in two parallel streams over disjoint frame pools.

    * Flow stream: body paragraphs and inline headings reflow through column
      frames and can spill into later flow frames/pages.
    * Anchor stream: title, abstract, and captions stay in their own page
      regions (shrink-to-fit bounded); they never absorb or donate body flow.
    """
    role_by_id = {b.block_id: b.role for b in layout.blocks}
    body_sizes = [
        b.font_size for b in layout.blocks
        if b.role in BODY_ROLES and b.font_size > 0
    ]
    body_median = statistics.median(body_sizes) if body_sizes else 10.0

    def frame_is_anchor(frame: Frame) -> bool:
        if not frame.block_ids:
            return False
        return all(role_by_id.get(bid, "unknown") in ANCHOR_ROLES for bid in frame.block_ids)

    anchor_frames = [f for f in layout.frames if frame_is_anchor(f)]
    raw_flow_frames = [f for f in layout.frames if not frame_is_anchor(f)]
    flow_frames = _merge_flow_frames(raw_flow_frames, anchor_frames, layout)
    anchor_block_ids = {bid for f in anchor_frames for bid in f.block_ids}

    anchor_units = [u for u in units if _is_anchor_unit(u, anchor_block_ids)]
    flow_units = [u for u in units if not _is_anchor_unit(u, anchor_block_ids)]

    ext_next = layout.page_count + 1
    extension_pages: list[int] = []

    def add_extension_frames(pool: list[Frame], *, full_width: bool) -> None:
        nonlocal ext_next
        page = ext_next
        ext_next += 1
        extension_pages.append(page)
        cols = layout.template_columns
        if full_width:
            if cols:
                x0 = min(c[0] for c in cols)
                x1 = max(c[1] for c in cols)
            else:
                page_w = layout.page_sizes.get(1, (595.276, 790.866))[0]
                x0, x1 = 0.07 * page_w, 0.93 * page_w
            pool.append(
                Frame(
                    frame_id=f"ext_p{page}_anchor",
                    page=page,
                    column=-1,
                    rect=Rect(x0, layout.template_top, x1, layout.template_bottom),
                    order=10**9 + len(pool),
                    block_ids=[],
                )
            )
            return
        for idx, (x0, x1) in enumerate(cols):
            pool.append(
                Frame(
                    frame_id=f"ext_p{page}_f{idx}",
                    page=page,
                    column=idx,
                    rect=Rect(x0, layout.template_top, x1, layout.template_bottom),
                    order=10**9 + len(pool),
                    block_ids=[],
                )
            )

    def run_stream(
        stream_units: list[TranslationUnit],
        base_frames: list[Frame],
        *,
        anchor_stream: bool,
    ) -> tuple[list[PlacedLine], list[str], bool]:
        frames_pool: list[Frame] = list(base_frames)
        lines: list[PlacedLine] = []
        overflow_units: list[str] = []
        fi = 0
        cursor_y = frames_pool[0].rect.y0 if frames_pool else 0.0

        def ensure_first_frame() -> bool:
            nonlocal fi, cursor_y
            if frames_pool:
                return True
            if not allow_extension:
                return False
            add_extension_frames(frames_pool, full_width=anchor_stream)
            if frames_pool:
                cursor_y = frames_pool[0].rect.y0
                return True
            return False

        def advance_frame() -> bool:
            nonlocal fi, cursor_y
            fi += 1
            if fi < len(frames_pool):
                cursor_y = frames_pool[fi].rect.y0
                return True
            if allow_extension:
                before = len(frames_pool)
                add_extension_frames(frames_pool, full_width=anchor_stream)
                if len(frames_pool) > before:
                    cursor_y = frames_pool[fi].rect.y0
                    return True
            return False

        if stream_units and not ensure_first_frame():
            return lines, [u.unit_id for u in stream_units], True

        # Flow units inherit their first POCR block slot. When a unit ends
        # early, the next unit must still start at its own slot instead of
        # filling leftover space on an earlier page/column.
        initial_block_frame: dict[str, int] = {}
        for frame_index, frame in enumerate(frames_pool):
            for block_id in frame.block_ids:
                initial_block_frame.setdefault(block_id, frame_index)

        stop = False
        for unit_idx, unit in enumerate(stream_units):
            target_frame = next(
                (
                    initial_block_frame[block_id]
                    for block_id in unit.block_ids
                    if block_id in initial_block_frame
                ),
                None,
            )
            if target_frame is not None and (
                anchor_stream or target_frame > fi
            ):
                fi = target_frame
                cursor_y = frames_pool[fi].rect.y0
            text = (unit.target_text or "").strip()
            if not text:
                continue
            has_next_unit = any(
                (later.target_text or "").strip() for later in stream_units[unit_idx + 1 :]
            )
            style = _unit_style(unit)
            raw_fs = _effective_font_size(unit, body_median)
            if cjk:
                raw_fs = max(raw_fs, _CJK_MIN_FONT.get(style, 9.0))
            base_fs = max(4.0, raw_fs * scale)
            line_factor = _CJK_LINE_FACTOR.get(style, 1.5) if cjk else 1.32
            fs = base_fs
            first_line_done = False
            indent_enabled = bool(
                cjk
                and style == "body"
                and unit.kind == "paragraph"
                and unit.role != "abstract_body"
            )

            anchor_min: float | None = None
            if anchor_stream:
                if cjk:
                    anchor_min = 0.72
                else:
                    anchor_min = 0.65 if unit.role == "abstract_body" else 0.55
            elif unit.kind in ("title", "heading", "caption"):
                anchor_min = 0.55

            # A caption split across columns (same owner, several anchor frames)
            # is placed across its original frame chain at one consistent size.
            chain: list[int] = []
            if anchor_stream and len(unit.block_ids) > 1:
                unit_blocks = set(unit.block_ids)
                chain = [
                    idx
                    for idx, candidate in enumerate(frames_pool)
                    if unit_blocks & set(candidate.block_ids)
                ]
            if len(chain) >= 2:
                chain_frames = [frames_pool[idx] for idx in chain]
                chain_width = min(cf.rect.width for cf in chain_frames)
                chosen_fs: float | None = None
                all_lines: list[str] = []
                min_k = 0.72 if cjk else 0.55
                k = 1.0
                while k >= min_k - 1e-6:
                    cand_fs = max(4.0, base_fs * k)
                    cand_lh = cand_fs * line_factor
                    candidate_lines = wrap_text(
                        text, chain_width, cand_fs, measurer, style=style
                    )
                    total_capacity = sum(
                        max(0, int((cf.rect.height + 0.5) / cand_lh))
                        for cf in chain_frames
                    )
                    if len(candidate_lines) <= total_capacity:
                        chosen_fs = cand_fs
                        all_lines = candidate_lines
                        break
                    k -= 0.03
                if chosen_fs is None:
                    chosen_fs = max(4.0, base_fs * min_k)
                    all_lines = wrap_text(
                        text, chain_width, chosen_fs, measurer, style=style
                    )
                chain_lh = chosen_fs * line_factor
                capacities = [
                    max(0, int((cf.rect.height + 0.5) / chain_lh)) for cf in chain_frames
                ]
                counts = [0] * len(chain_frames)
                remaining_count = len(all_lines)
                for idx in range(len(chain_frames)):
                    cap = capacities[idx]
                    cap_after = sum(capacities[idx + 1 :])
                    min_needed = max(0, remaining_count - cap_after)
                    remaining_frames = len(chain_frames) - idx
                    target = (remaining_count + remaining_frames - 1) // remaining_frames
                    take = min(cap, max(min_needed, target))
                    take = min(take, remaining_count)
                    counts[idx] = take
                    remaining_count -= take
                if remaining_count > 0:
                    overflow_units.append(unit.unit_id)
                    stop = True
                    break
                cursor = 0
                for cf, count in zip(chain_frames, counts, strict=True):
                    y = cf.rect.y0
                    for line in all_lines[cursor : cursor + count]:
                        width = min(
                            measurer.width(line, chosen_fs, style=style), cf.rect.width
                        )
                        lines.append(
                            PlacedLine(
                                unit_id=unit.unit_id,
                                page=cf.page,
                                text=line,
                                rect=Rect(
                                    cf.rect.x0,
                                    y,
                                    cf.rect.x0 + width,
                                    y + chain_lh,
                                ),
                                font_size=chosen_fs,
                                style=style,
                            )
                        )
                        y += chain_lh
                    cursor += count
                if has_next_unit:
                    fi = chain[-1]
                continue

            # Extra leading space before a CJK heading in the flow stream.
            heading_level = (
                unit.heading_level
                if isinstance(unit.heading_level, int) and unit.heading_level > 0
                else 1
            )
            if cjk and style == "heading" and fi < len(frames_pool):
                frame = frames_pool[fi]
                if cursor_y > frame.rect.y0 + 1.0:
                    gap_factor = {1: 0.70, 2: 0.55, 3: 0.40}.get(heading_level, 0.30)
                    gap = gap_factor * base_fs
                    if cursor_y + gap + base_fs * line_factor <= frame.rect.y1 + 0.5:
                        cursor_y += gap

            # Make sure a frame can host the first line at base size.
            while True:
                if fi >= len(frames_pool):
                    if not allow_extension:
                        overflow_units.append(unit.unit_id)
                        stop = True
                        break
                    before = len(frames_pool)
                    add_extension_frames(frames_pool, full_width=anchor_stream)
                    if len(frames_pool) > before:
                        cursor_y = frames_pool[fi].rect.y0
                        break
                    overflow_units.append(unit.unit_id)
                    stop = True
                    break
                frame = frames_pool[fi]
                if anchor_min is not None:
                    # Shrink-to-fit below decides whether this frame can host the
                    # anchor unit; do not skip a short footnote/caption frame at
                    # base size before trying the shrink budget.
                    break
                if cursor_y + fs * line_factor > frame.rect.y1 + 0.05:
                    if not advance_frame():
                        overflow_units.append(unit.unit_id)
                        stop = True
                    break
                break
            if stop:
                break

            if anchor_min is not None:
                attempts = 0
                while attempts < 3 and fi < len(frames_pool):
                    frame = frames_pool[fi]
                    avail = frame.rect.y1 - cursor_y
                    fitted: tuple[float, float] | None = None
                    k = 1.0
                    while k >= anchor_min - 1e-6:
                        cand_fs = max(4.0, base_fs * k)
                        cand_lh = cand_fs * line_factor
                        n_lines = len(
                            wrap_text(text, frame.rect.width, cand_fs, measurer, style=style)
                        )
                        if n_lines * cand_lh <= avail + 0.05:
                            fitted = (cand_fs, cand_lh)
                            break
                        k -= 0.03
                    if fitted is not None:
                        fs = fitted[0]
                        break
                    if cursor_y > frame.rect.y0 + 1.0 and advance_frame():
                        attempts += 1
                        continue
                    if anchor_stream and fi + 1 < len(frames_pool) and advance_frame():
                        attempts += 1
                        continue
                    break

            line_h = fs * line_factor
            if not anchor_stream and fi < len(frames_pool):
                # A short paragraph split across adjacent POCR slots can leave
                # one or two orphan lines. Shrink it slightly inside its current
                # slot instead of spilling into a later column/page.
                probe_frame = frames_pool[fi]
                probe_indent = (
                    2.0 * fs
                    if (indent_enabled and not first_line_done and probe_frame.rect.width >= 4.0 * fs)
                    else 0.0
                )
                probe_avail = probe_frame.rect.y1 - cursor_y
                probe_lines = wrap_text(
                    text,
                    probe_frame.rect.width,
                    fs,
                    measurer,
                    style=style,
                    first_indent=probe_indent,
                )
                if (
                    0 < len(probe_lines) <= 6
                    and len(probe_lines) * line_h > probe_avail + 0.05
                ):
                    k = 0.97
                    while k >= 0.75 - 1e-6:
                        cand_fs = max(4.0, fs * k)
                        cand_lh = cand_fs * line_factor
                        cand_indent = (
                            2.0 * cand_fs
                            if (
                                indent_enabled
                                and not first_line_done
                                and probe_frame.rect.width >= 4.0 * cand_fs
                            )
                            else 0.0
                        )
                        cand_lines = wrap_text(
                            text,
                            probe_frame.rect.width,
                            cand_fs,
                            measurer,
                            style=style,
                            first_indent=cand_indent,
                        )
                        if len(cand_lines) * cand_lh <= probe_avail + 0.05:
                            fs = cand_fs
                            line_h = cand_lh
                            break
                        k -= 0.03
            if cjk:
                if style == "heading":
                    after_gap = fs * {1: 0.50, 2: 0.42, 3: 0.35}.get(heading_level, 0.30)
                else:
                    after_gap = fs * (0.5 if style == "body" else 0.35)
            else:
                after_gap = fs * 0.28

            while text:
                while True:
                    if fi >= len(frames_pool):
                        if not allow_extension:
                            overflow_units.append(unit.unit_id)
                            stop = True
                            break
                        before = len(frames_pool)
                        add_extension_frames(frames_pool, full_width=anchor_stream)
                        if len(frames_pool) > before:
                            cursor_y = frames_pool[fi].rect.y0
                            break
                        overflow_units.append(unit.unit_id)
                        stop = True
                        break
                    frame = frames_pool[fi]
                    if cursor_y + line_h > frame.rect.y1 + 0.05:
                        if not advance_frame():
                            overflow_units.append(unit.unit_id)
                            stop = True
                            break
                        continue
                    break
                if stop:
                    break

                frame = frames_pool[fi]
                indent = (
                    2.0 * fs
                    if (indent_enabled and not first_line_done and frame.rect.width >= 4.0 * fs)
                    else 0.0
                )
                wrapped = wrap_text(
                    text,
                    frame.rect.width,
                    fs,
                    measurer,
                    style=style,
                    first_indent=indent,
                )
                if not wrapped:
                    text = ""
                    break
                consumed = 0
                for line in wrapped:
                    if cursor_y + line_h > frame.rect.y1 + 0.05:
                        break
                    line_indent = indent if not first_line_done else 0.0
                    max_line_width = max(1.0, frame.rect.width - line_indent)
                    width = min(measurer.width(line, fs, style=style), max_line_width)
                    # A consumed line ending at a frame boundary still continues
                    # in the next frame when wrapped lines remain.
                    continues = consumed < len(wrapped) - 1
                    is_cjk_line = cjk and any(_is_cjk(ch) for ch in strip_rich_tags(line))
                    justify = False
                    char_spacing = 0.0
                    available = max_line_width
                    if (
                        is_cjk_line
                        and style in ("body", "caption")
                        and continues
                        and available > 0
                    ):
                        extra = available - width
                        if extra > 0 and extra <= max(0.12 * available, 2.2 * fs):
                            char_spacing = extra / max(1, len(strip_rich_tags(line)))
                            justify = True
                    x0 = frame.rect.x0 + line_indent
                    if style == "title" and width <= frame.rect.width:
                        x0 = frame.rect.x0 + max(0.0, (frame.rect.width - width) / 2.0)
                    lines.append(
                        PlacedLine(
                            unit_id=unit.unit_id,
                            page=frame.page,
                            text=line,
                            rect=Rect(
                                x0,
                                cursor_y,
                                x0 + width,
                                cursor_y + line_h,
                            ),
                            font_size=fs,
                            style=style,
                            justify=justify,
                            char_spacing=char_spacing,
                        )
                    )
                    cursor_y += line_h
                    consumed += 1
                    first_line_done = True

                if consumed == len(wrapped):
                    text = ""
                    cursor_y += after_gap
                    if anchor_stream:
                        # Each anchor region is its own object (title / abstract /
                        # caption); the next anchor unit starts fresh in the next.
                        if has_next_unit:
                            advance_frame()
                    elif frames_pool[fi].column == -1 and fi + 1 < len(frames_pool):
                        advance_frame()
                else:
                    text = _join_wrapped(wrapped[consumed:])
                    if not advance_frame():
                        overflow_units.append(unit.unit_id)
                        stop = True
                        break
            if stop:
                break

        return lines, overflow_units, stop

    anchor_lines, anchor_over, anchor_stop = run_stream(
        anchor_units, anchor_frames, anchor_stream=True
    )
    flow_lines, flow_over, flow_stop = run_stream(
        flow_units, flow_frames, anchor_stream=False
    )
    overflow_units = anchor_over + flow_over
    all_lines = anchor_lines + flow_lines
    rendered_unit_ids = {line.unit_id for line in all_lines}
    rendered_block_ids = {
        bid for unit in units if unit.unit_id in rendered_unit_ids for bid in unit.block_ids
    }
    return TypesetResult(
        scale=scale,
        lines=all_lines,
        extension_pages=extension_pages,
        overflow=bool(overflow_units) or anchor_stop or flow_stop,
        overflow_units=overflow_units,
        frames=[*anchor_frames, *flow_frames],
        rendered_block_ids=rendered_block_ids,
    )


def fit_typeset(
    units: Sequence[TranslationUnit],
    layout: LayoutSkeleton,
    measurer: Measurer,
    *,
    scales: Sequence[float] = FIT_SCALES,
    cjk: bool = False,
) -> TypesetResult:
    """Find the largest uniform scale that fits original frames; else spill."""
    for scale in scales:
        result = typeset_units(
            units, layout, measurer, scale=scale, allow_extension=False, cjk=cjk
        )
        if not result.overflow:
            return result
    return typeset_units(
        units,
        layout,
        measurer,
        scale=scales[-1],
        allow_extension=True,
        cjk=cjk,
    )
