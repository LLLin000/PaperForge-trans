"""Metric-driven text wrapping and frame-based reflow.

Flow model:
- frames are ordered column segments (fixed geometry from the layout skeleton);
- text fills frames top-to-bottom in reading order and re-wraps when it crosses
  into a frame of a different width;
- if content overflows all original frames, we first shrink globally within a
  bounded range (``FIT_SCALES``), then append continuation pages using the
  document's dominant column template.
"""

from __future__ import annotations

import os
import unicodedata
from collections.abc import Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Protocol

from .models import Frame, LayoutSkeleton, Rect, TranslationUnit

FIT_SCALES: tuple[float, ...] = (1.0, 0.97, 0.94, 0.91, 0.88, 0.85)

_OPEN_PUNCT = frozenset("（《【「『“‘([{")
_CLOSE_PUNCT = frozenset("，。！？；：、）》】」』”’.,;:!?)]}%")


def _is_cjk(ch: str) -> bool:
    if not ch:
        return False
    code = ord(ch)
    return (
        0x3000 <= code <= 0x303F
        or 0x3040 <= code <= 0x30FF
        or 0x3400 <= code <= 0x4DBF
        or 0x4E00 <= code <= 0x9FFF
        or 0xAC00 <= code <= 0xD7AF
        or 0xF900 <= code <= 0xFAFF
        or 0xFF00 <= code <= 0xFFEF
    )


def _is_open_only(text: str) -> bool:
    return bool(text) and all(ch in _OPEN_PUNCT for ch in text)


class Measurer(Protocol):
    def width(self, text: str, font_size: float) -> float: ...


class ApproxMeasurer:
    """Dependency-free fallback width estimator (CJK = 1em)."""

    def width(self, text: str, font_size: float) -> float:
        total = 0.0
        for ch in text:
            if ch.isspace():
                total += 0.3
            elif _is_cjk(ch):
                total += 1.0
            elif unicodedata.east_asian_width(ch) in ("W", "F"):
                total += 1.0
            elif ch in _OPEN_PUNCT or ch in _CLOSE_PUNCT:
                total += 0.55
            elif ch.isupper():
                total += 0.62
            else:
                total += 0.5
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


class ReportLabMeasurer:
    """Exact glyph widths from the same font ReportLab embeds in the PDF."""

    def __init__(self, font_path: Path | str):
        from reportlab.pdfbase import pdfmetrics

        self.font_path = Path(font_path)
        self.font_name = register_reportlab_font(self.font_path)
        self._metrics = pdfmetrics
        self._cache: dict[tuple[str, float], float] = {}

    def width(self, text: str, font_size: float) -> float:
        key = (text, round(font_size, 2))
        cached = self._cache.get(key)
        if cached is None:
            cached = float(self._metrics.stringWidth(text, self.font_name, font_size))
            self._cache[key] = cached
        return cached


def _font_candidates() -> list[Path]:
    candidates: list[str] = []
    if os.name == "nt":
        windir = os.environ.get("WINDIR", r"C:\Windows")
        candidates += [
            rf"{windir}\Fonts\msyh.ttc",
            rf"{windir}\Fonts\msyh.ttf",
            rf"{windir}\Fonts\simhei.ttf",
            rf"{windir}\Fonts\simsun.ttc",
            rf"{windir}\Fonts\NotoSansSC-VF.ttf",
            rf"{windir}\Fonts\NotoSerifSC-VF.ttf",
        ]
    else:
        candidates += [
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/Library/Fonts/Arial Unicode.ttf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ]
    return [Path(c) for c in candidates]


def resolve_font_path(
    target_lang: str = "zh", explicit: str | Path | None = None
) -> Path | None:
    """Resolve a CJK-capable font file.  Explicit path wins; env var next."""
    if explicit:
        path = Path(explicit)
        if not path.is_file():
            raise FileNotFoundError(f"Font file not found: {path}")
        return path
    env = os.environ.get("PAPERFORGE_TRANS_FONT")
    if env and Path(env).is_file():
        return Path(env)
    for candidate in _font_candidates():
        if candidate.is_file():
            return candidate
    return None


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
    token: str, max_width: float, font_size: float, measurer: Measurer
) -> list[str]:
    pieces: list[str] = []
    cur = ""
    for ch in token:
        if cur and measurer.width(cur + ch, font_size) > max_width:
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
) -> list[str]:
    """Wrap mixed CJK/Latin text using metric widths and basic kinsoku rules."""
    if max_width <= 0:
        return [text.strip()] if text.strip() else []
    lines: list[str] = []
    for hard_line in text.split("\n"):
        if not hard_line.strip():
            continue
        tokens = _tokenize(hard_line)
        cur = ""
        for tok in tokens:
            prefix = " " if (tok.space_before and cur) else ""
            candidate = cur + prefix + tok.text
            if measurer.width(candidate, font_size) <= max_width:
                cur = candidate
                continue
            if cur:
                lines.append(cur.rstrip())
                cur = ""
            if measurer.width(tok.text, font_size) <= max_width:
                cur = tok.text
            else:
                pieces = _split_token(tok.text, max_width, font_size, measurer)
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
        elif _is_cjk(result[-1]) and _is_cjk(line[0]):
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

    def to_dict(self) -> dict[str, object]:
        return {
            "unit_id": self.unit_id,
            "page": self.page,
            "text": self.text,
            "bbox": self.rect.to_list(),
            "font_size": self.font_size,
        }


@dataclass(slots=True)
class TypesetResult:
    scale: float
    lines: list[PlacedLine] = field(default_factory=list)
    extension_pages: list[int] = field(default_factory=list)
    overflow: bool = False
    overflow_units: list[str] = field(default_factory=list)


ANCHOR_ROLES = frozenset({"paper_title", "abstract_body", "figure_caption", "table_caption"})
ANCHOR_KINDS = frozenset({"title", "caption"})


def _is_anchor_unit(unit: TranslationUnit, anchor_block_ids: set[str]) -> bool:
    if not unit.block_ids:
        return False
    if not all(bid in anchor_block_ids for bid in unit.block_ids):
        return False
    return unit.role in ANCHOR_ROLES or unit.kind in ANCHOR_KINDS


def typeset_units(
    units: Sequence[TranslationUnit],
    layout: LayoutSkeleton,
    measurer: Measurer,
    *,
    scale: float = 1.0,
    allow_extension: bool = False,
) -> TypesetResult:
    """Place units in two parallel streams over disjoint frame pools.

    * Flow stream: body paragraphs and inline headings reflow through column
      frames and can spill into later flow frames/pages.
    * Anchor stream: title, abstract, and captions stay in their own page
      regions (shrink-to-fit bounded); they never absorb or donate body flow.
    """
    role_by_id = {b.block_id: b.role for b in layout.blocks}

    def frame_is_anchor(frame: Frame) -> bool:
        if not frame.block_ids:
            return False
        return all(role_by_id.get(bid, "unknown") in ANCHOR_ROLES for bid in frame.block_ids)

    anchor_frames = [f for f in layout.frames if frame_is_anchor(f)]
    flow_frames = [f for f in layout.frames if not frame_is_anchor(f)]
    anchor_block_ids = {bid for f in anchor_frames for bid in f.block_ids}

    anchor_units = [u for u in units if _is_anchor_unit(u, anchor_block_ids)]
    flow_units = [u for u in units if not _is_anchor_unit(u, anchor_block_ids)]

    ext_state: dict[str, object] = {"next": layout.page_count + 1, "pages": []}
    extension_pages: list[int] = ext_state["pages"]  # type: ignore[assignment]

    def add_extension_frames(pool: list[Frame], *, full_width: bool) -> None:
        page = int(ext_state["next"])  # type: ignore[arg-type]
        ext_state["next"] = page + 1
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

        stop = False
        for unit_idx, unit in enumerate(stream_units):
            text = (unit.target_text or "").strip()
            if not text:
                continue
            has_next_unit = any(
                (later.target_text or "").strip() for later in stream_units[unit_idx + 1 :]
            )
            base_fs = max(4.0, float(unit.font_size or 10.0) * scale)
            fs = base_fs
            anchor_min: float | None = None
            if anchor_stream:
                anchor_min = 0.65 if unit.role == "abstract_body" else 0.55
            elif unit.kind in ("title", "heading", "caption"):
                anchor_min = 0.55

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
                if cursor_y + base_fs * 1.32 > frame.rect.y1 + 0.5:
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
                        cand_lh = cand_fs * 1.32
                        n_lines = len(wrap_text(text, frame.rect.width, cand_fs, measurer))
                        if n_lines * cand_lh <= avail + 0.5:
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

            line_h = fs * 1.32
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
                    if cursor_y + line_h > frame.rect.y1 + 0.5:
                        if not advance_frame():
                            overflow_units.append(unit.unit_id)
                            stop = True
                            break
                        continue
                    break
                if stop:
                    break

                frame = frames_pool[fi]
                wrapped = wrap_text(text, frame.rect.width, fs, measurer)
                if not wrapped:
                    text = ""
                    break
                consumed = 0
                for line in wrapped:
                    if cursor_y + line_h > frame.rect.y1 + 0.5:
                        break
                    width = min(measurer.width(line, fs), frame.rect.width)
                    lines.append(
                        PlacedLine(
                            unit_id=unit.unit_id,
                            page=frame.page,
                            text=line,
                            rect=Rect(
                                frame.rect.x0,
                                cursor_y,
                                frame.rect.x0 + width,
                                cursor_y + line_h,
                            ),
                            font_size=fs,
                        )
                    )
                    cursor_y += line_h
                    consumed += 1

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
    return TypesetResult(
        scale=scale,
        lines=anchor_lines + flow_lines,
        extension_pages=extension_pages,
        overflow=bool(overflow_units) or anchor_stop or flow_stop,
        overflow_units=overflow_units,
    )

def fit_typeset(
    units: Sequence[TranslationUnit],
    layout: LayoutSkeleton,
    measurer: Measurer,
    *,
    scales: Sequence[float] = FIT_SCALES,
) -> TypesetResult:
    """Find the largest uniform scale that fits original frames; else spill."""
    for scale in scales:
        result = typeset_units(units, layout, measurer, scale=scale, allow_extension=False)
        if not result.overflow:
            return result
    return typeset_units(
        units,
        layout,
        measurer,
        scale=scales[-1],
        allow_extension=True,
    )
