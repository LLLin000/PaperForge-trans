"""Inline math protection and LaTeX-to-rich-Unicode conversion.

Small translation models paraphrase or drop inline formulas (e.g. turning
``$\\frac{1}{\\sqrt{d_k}}$`` into a bare ``1``).  We replace every inline math
segment with a private placeholder before the provider sees it, require the
provider to keep placeholders intact, and restore the original math after
translation as Unicode rich text (``<sup>``/``<sub>`` tags + symbols) so the
PDF renderer never shows raw TeX.
"""

from __future__ import annotations

import re
import unicodedata

_PLACEHOLDER_RE = re.compile(
    r"[⟦\[⟨]\s*(?:MATH)?\s*(\d+)\s*[⟧\]⟩]", re.IGNORECASE
)
_MATH_RE = re.compile(
    r"(?<!\\)\$\$(?P<dd>.+?)(?<!\\)\$\$"
    r"|(?<!\\)\$(?P<d>.+?)(?<!\\)\$"
    r"|\\\((?P<p>.+?)\\\)"
    r"|\\\[(?P<b>.+?)\\\]",
    re.DOTALL,
)

_GREEK = {
    "alpha": "α", "beta": "β", "gamma": "γ", "delta": "δ", "epsilon": "ε",
    "varepsilon": "ε", "zeta": "ζ", "eta": "η", "theta": "θ", "vartheta": "ϑ",
    "iota": "ι", "kappa": "κ", "lambda": "λ", "mu": "μ", "nu": "ν", "xi": "ξ",
    "pi": "π", "varpi": "ϖ", "rho": "ρ", "varrho": "ϱ", "sigma": "σ",
    "varsigma": "ς", "tau": "τ", "upsilon": "υ", "phi": "φ", "varphi": "ϕ",
    "chi": "χ", "psi": "ψ", "omega": "ω", "Gamma": "Γ", "Delta": "Δ",
    "Theta": "Θ", "Lambda": "Λ", "Xi": "Ξ", "Pi": "Π", "Sigma": "Σ",
    "Upsilon": "Υ", "Phi": "Φ", "Psi": "Ψ", "Omega": "Ω",
}

_SYMBOLS = {
    "cdot": "·", "times": "×", "div": "÷", "pm": "±", "mp": "∓",
    "leq": "≤", "le": "≤", "geq": "≥", "ge": "≥", "neq": "≠", "ne": "≠",
    "approx": "≈", "sim": "∼", "simeq": "≃", "propto": "∝", "infty": "∞",
    "sum": "∑", "prod": "∏", "int": "∫", "partial": "∂", "nabla": "∇",
    "in": "∈", "notin": "∉", "subset": "⊂", "subseteq": "⊆", "supset": "⊃",
    "supseteq": "⊇", "cup": "∪", "cap": "∩", "emptyset": "∅", "varnothing": "∅",
    "to": "→", "rightarrow": "→", "leftarrow": "←", "leftrightarrow": "↔",
    "Rightarrow": "⇒", "Leftarrow": "⇐", "Leftrightarrow": "⇔",
    "uparrow": "↑", "downarrow": "↓", "updownarrow": "↕",
    "nearrow": "↗", "searrow": "↘", "swarrow": "↙", "nwarrow": "↖",
    "longrightarrow": "⟶", "longleftarrow": "⟵", "Longrightarrow": "⟹",
    "lfloor": "⌊", "rfloor": "⌋", "lceil": "⌈", "rceil": "⌉",
    "langle": "⟨", "rangle": "⟩", "ldots": "…", "dots": "…", "cdots": "⋯",
    "vdots": "⋮", "ddots": "⋱", "bullet": "•", "circ": "∘", "ast": "*",
    "star": "⋆", "perp": "⊥", "parallel": "∥", "mid": "|", "vert": "|",
    "lvert": "|", "rvert": "|", "lVert": "‖", "rVert": "‖", "angle": "∠",
    "triangle": "△", "prime": "′", "ell": "ℓ", "hbar": "ℏ", "Re": "ℜ",
    "Im": "ℑ", "aleph": "ℵ", "top": "⊤", "bot": "⊥", "colon": ":",
    "dagger": "†", "ddagger": "‡", "ddag": "‡", "dag": "†",
}

_FUNCTIONS = frozenset(
    {
        "max", "min", "log", "ln", "exp", "sin", "cos", "tan", "sinh", "cosh",
        "tanh", "softmax", "SoftMax", "arg", "det", "dim", "lim", "sup", "inf",
        "ker", "deg", "gcd", "lcm", "Pr", "mod", "bmod", "pmod",
    }
)

_STYLE_COMMANDS = frozenset(
    {
        "mathrm", "mathbf", "mathit", "mathsf", "mathtt", "mathcal", "mathbb",
        "text", "textrm", "textbf", "textit", "operatorname", "boldsymbol",
    }
)

_ACCENTS = {
    "hat": "\u0302",
    "widehat": "\u0302",
    "tilde": "\u0303",
    "widetilde": "\u0303",
    "bar": "\u0304",
    "overline": "\u0305",
    "vec": "\u20d7",
    "dot": "\u0307",
    "ddot": "\u0308",
    "mathring": "\u030a",
    "ring": "\u030a",
}

_BLACKBOARD = {
    "R": "ℝ", "N": "ℕ", "Z": "ℤ", "Q": "ℚ", "C": "ℂ",
}

_SUB_MAP = {
    "0": "₀", "1": "₁", "2": "₂", "3": "₃", "4": "₄", "5": "₅",
    "6": "₆", "7": "₇", "8": "₈", "9": "₉", "+": "₊", "-": "₋",
    "−": "₋", "=": "₌", "(": "₍", ")": "₎", "a": "ₐ", "e": "ₑ",
    "h": "ₕ", "i": "ᵢ", "j": "ⱼ", "k": "ₖ", "l": "ₗ", "m": "ₘ",
    "n": "ₙ", "o": "ₒ", "p": "ₚ", "r": "ᵣ", "s": "ₛ", "t": "ₜ",
    "u": "ᵤ", "v": "ᵥ", "x": "ₓ",
}

_SUP_MAP = {
    "0": "⁰", "1": "¹", "2": "²", "3": "³", "4": "⁴", "5": "⁵",
    "6": "⁶", "7": "⁷", "8": "⁸", "9": "⁹", "+": "⁺", "-": "⁻",
    "−": "⁻", "=": "⁼", "(": "⁽", ")": "⁾", "n": "ⁿ", "i": "ⁱ",
    "T": "ᵀ", "a": "ᵃ", "b": "ᵇ", "c": "ᶜ", "d": "ᵈ", "e": "ᵉ",
    "k": "ᵏ", "m": "ᵐ", "x": "ˣ", "y": "ʸ",
}


def protect_math(text: str) -> tuple[str, list[str]]:
    """Replace inline math segments with stable placeholders."""
    tokens: list[str] = []

    def repl(match: re.Match[str]) -> str:
        raw = next(g for g in match.groups() if g is not None)
        rich = latex_to_rich(raw)
        # Pure script markers like ^{*}/^{1-4}/^4 are citation/footnote
        # superscripts; sending literal <sup> tags preserves them much more
        # reliably than an opaque placeholder (small models drop/renumber them).
        if re.fullmatch(r"(?:<sup>.*?</sup>|<sub>.*?</sub>)", rich, flags=re.DOTALL):
            return rich
        tokens.append(raw)
        return f"⟦MATH{len(tokens) - 1}⟧"

    protected = _MATH_RE.sub(repl, text)
    return protected, tokens


def restore_math_with_count(text: str, tokens: list[str]) -> tuple[str, int]:
    """Restore placeholders, recovering from models that renumber them."""
    if not tokens:
        return text, 0
    rendered = [latex_to_rich(token) for token in tokens]
    used: set[int] = set()

    def repl(match: re.Match[str]) -> str:
        idx = int(match.group(1))
        if 0 <= idx < len(rendered) and idx not in used:
            used.add(idx)
            return rendered[idx]
        for candidate in range(len(rendered)):
            if candidate not in used:
                used.add(candidate)
                return rendered[candidate]
        return ""

    out = _PLACEHOLDER_RE.sub(repl, text)
    return out, len(used)


def restore_math(text: str, tokens: list[str]) -> str:
    """Restore placeholders as rendered rich Unicode math."""
    restored, _ = restore_math_with_count(text, tokens)
    return restored


def _read_group(source: str, pos: int) -> tuple[str, int]:
    """Read a balanced ``{...}`` group starting at ``pos`` (or one token)."""
    n = len(source)
    while pos < n and source[pos].isspace():
        pos += 1
    if pos >= n:
        return "", pos
    if source[pos] != "{":
        if source[pos] == "\\":
            j = pos + 1
            if j < n and source[j].isalpha():
                while j < n and source[j].isalpha():
                    j += 1
            else:
                j = min(n, j + 1)
            return source[pos:j], j
        return source[pos], pos + 1
    depth = 0
    start = pos + 1
    i = pos
    while i < n:
        ch = source[i]
        if ch == "\\":
            i += 2
            continue
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return source[start:i], i + 1
        i += 1
    return source[start:], n


def _strip_tags(text: str) -> str:
    return re.sub(r"</?(?:sup|sub)>", "", text)


def _to_sup_unicode(text: str) -> str:
    plain = _strip_tags(text)
    mapped = "".join(_SUP_MAP.get(ch, ch) for ch in plain)
    return mapped


def _to_sub_unicode(text: str) -> str:
    plain = _strip_tags(text)
    return "".join(_SUB_MAP.get(ch, ch) for ch in plain)


def _parse(source: str, *, in_sup: bool = False, in_sub: bool = False) -> str:
    out: list[str] = []
    i = 0
    n = len(source)
    while i < n:
        ch = source[i]
        if ch == "\\":
            i += 1
            if i >= n:
                break
            if source[i].isalpha():
                j = i
                while j < n and source[j].isalpha():
                    j += 1
                cmd = source[i:j]
                i = j
                if cmd in ("left", "right", "big", "Big", "bigg", "Bigg"):
                    if i < n and source[i] == ".":
                        i += 1
                    continue
                if cmd in ("frac", "dfrac", "tfrac"):
                    num, i = _read_group(source, i)
                    den, i = _read_group(source, i)
                    num_r = _parse(num, in_sup=in_sup, in_sub=in_sub)
                    den_r = _parse(den, in_sup=in_sup, in_sub=in_sub)
                    out.append(f"{num_r}/{den_r}")
                    continue
                if cmd == "sqrt":
                    while i < n and source[i].isspace():
                        i += 1
                    index = ""
                    if i < n and source[i] == "[":
                        end = source.find("]", i + 1)
                        if end != -1:
                            index = _parse(source[i + 1 : end], in_sup=in_sup, in_sub=in_sub)
                            i = end + 1
                    arg, i = _read_group(source, i)
                    arg_r = _parse(arg, in_sup=in_sup, in_sub=in_sub)
                    root = f"{index}√" if index else "√"
                    if re.search(r"[\s+\-−*/×÷±]", _strip_tags(arg_r)):
                        out.append(f"{root}({arg_r})")
                    else:
                        out.append(f"{root}{arg_r}")
                    continue
                if cmd in _STYLE_COMMANDS:
                    arg, i = _read_group(source, i)
                    if cmd == "mathbb":
                        arg = "".join(
                            _BLACKBOARD.get(c, c) for c in arg.strip()
                        )
                        out.append(_parse(arg, in_sup=in_sup, in_sub=in_sub))
                    else:
                        out.append(_parse(arg, in_sup=in_sup, in_sub=in_sub))
                    continue
                if cmd in _ACCENTS:
                    arg, i = _read_group(source, i)
                    out.append(_parse(arg, in_sup=in_sup, in_sub=in_sub) + _ACCENTS[cmd])
                    continue
                if cmd in ("begin", "end"):
                    _env, i = _read_group(source, i)
                    continue
                if cmd in ("quad", "qquad", " ", "enspace", "thinspace"):
                    out.append(" ")
                    continue
                if cmd in (";", ",", ":", "!"):
                    if cmd in (";", ",", ":", " "):
                        out.append(" ")
                    continue
                if cmd in ("%", "&", "#", "_", "$", "{", "}"):
                    out.append({"&": "", "_": "_"}.get(cmd, cmd))
                    continue
                if cmd == "\\":
                    out.append(" ")
                    continue
                if cmd in _GREEK:
                    out.append(_GREEK[cmd])
                    continue
                if cmd in _SYMBOLS:
                    out.append(_SYMBOLS[cmd])
                    continue
                if cmd in _FUNCTIONS:
                    out.append(cmd)
                    continue
                # Unknown control sequence: keep its name as plain text.
                out.append(cmd)
                continue
            # Single-character escaped symbol.
            esc = source[i]
            i += 1
            if esc in (" ", ";", ",", ":", "!"):
                if esc != "!":
                    out.append(" ")
            elif esc in ("%", "&", "#", "_", "$", "{", "}"):
                out.append(esc)
            elif esc == "\\":
                out.append(" ")
            else:
                out.append(esc)
            continue
        if ch in ("^", "_"):
            marker = ch
            i += 1
            arg, i = _read_group(source, i)
            if marker == "^":
                if in_sup or in_sub:
                    out.append(_to_sup_unicode(_parse(arg, in_sup=True, in_sub=True)))
                else:
                    out.append(f"<sup>{_parse(arg, in_sup=True)}</sup>")
            else:
                if in_sup or in_sub:
                    out.append(_to_sub_unicode(_parse(arg, in_sup=True, in_sub=True)))
                else:
                    out.append(f"<sub>{_parse(arg, in_sub=True)}</sub>")
            continue
        if ch == "{":
            group, i = _read_group(source, i)
            out.append(_parse(group, in_sup=in_sup, in_sub=in_sub))
            continue
        if ch == "}":
            i += 1
            continue
        if ch == "~":
            out.append(" ")
            i += 1
            continue
        if ch == "&":
            i += 1
            continue
        if ch == "$":
            i += 1
            continue
        if ch in "\r\n\t":
            out.append(" ")
            i += 1
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def latex_to_rich(latex: str) -> str:
    """Convert a small LaTeX math expression into rich Unicode text."""
    text = latex.strip()
    if text.startswith("$$") and text.endswith("$$") and len(text) >= 4:
        text = text[2:-2]
    elif text.startswith("$") and text.endswith("$") and len(text) >= 2:
        text = text[1:-1]
    elif text.startswith("\\(") and text.endswith("\\)"):
        text = text[2:-2]
    elif text.startswith("\\[") and text.endswith("\\]"):
        text = text[2:-2]
    rendered = _parse(text)
    rendered = unicodedata.normalize("NFC", rendered)
    rendered = re.sub(r"\s+", " ", rendered).strip()
    return rendered
