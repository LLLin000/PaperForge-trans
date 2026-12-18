from pathlib import Path
import json
from PIL import Image, ImageDraw, ImageFont
import pypdfium2 as pdfium

ROOT = Path(__file__).resolve().parents[1]
CASE_ROOT = ROOT / ".tmp_real_hard"
OUT = ROOT / "promo/xiaohongshu"
W, H = 1440, 1920
SCALE = 3
PAPER, INK, GREEN, RED, BLUE, MUTE, LINE, WHITE = (
    "#f4f3ee", "#171816", "#12552e", "#b83b32", "#24799a",
    "#696a66", "#d5d5cf", "#ffffff",
)
FONT_DIR = Path("C:/Windows/Fonts")


def font(size, bold=False, mono=False):
    names = (
        ["consola.ttf"]
        if mono
        else (["msyhbd.ttc", "simhei.ttf"] if bold else ["msyh.ttc", "simsun.ttc"])
    )
    for name in names:
        path = FONT_DIR / name
        if path.exists():
            return ImageFont.truetype(str(path), size)
    return ImageFont.load_default()


class ScaledDraw:
    """Draw in 1440x1920 layout coordinates onto a SCALE-times larger canvas."""

    def __init__(self, draw, scale):
        self._d = draw
        self._s = scale
        self._fonts = {}

    def _font(self, f):
        size = getattr(f, "size", None)
        key = (getattr(f, "path", None), size, getattr(f, "index", None))
        if key not in self._fonts:
            self._fonts[key] = f.font_variant(size=max(1, round(size * self._s))) if size else f
        return self._fonts[key]

    def _xy(self, xy):
        return tuple(int(round(v * self._s)) for v in xy)

    def text(self, xy, text, font=None, fill=None):
        self._d.text(self._xy(xy), text, font=self._font(font) if font else None, fill=fill)

    def textbbox(self, xy, text, font=None):
        box = self._d.textbbox(self._xy(xy), text, font=self._font(font) if font else None)
        return tuple(v / self._s for v in box)

    def rectangle(self, xy, fill=None, outline=None, width=1):
        self._d.rectangle(self._xy(xy), fill=fill, outline=outline, width=max(1, round(width * self._s)))

    def line(self, xy, fill=None, width=1):
        self._d.line(self._xy(xy), fill=fill, width=max(1, round(width * self._s)))

    def ellipse(self, xy, fill=None):
        self._d.ellipse(self._xy(xy), fill=fill)

    def rounded_rectangle(self, xy, radius=0, fill=None, outline=None, width=1):
        self._d.rounded_rectangle(
            self._xy(xy), radius=round(radius * self._s), fill=fill, outline=outline,
            width=max(1, round(width * self._s)),
        )


def wrap(d, text, f, maxw):
    lines = []
    for paragraph in str(text).split("\n"):
        line = ""
        tokens = paragraph.split(" ")
        for token in tokens:
            candidate = f"{line} {token}".strip() if line else token
            if d.textbbox((0, 0), candidate, font=f)[2] <= maxw:
                line = candidate
                continue
            if line:
                lines.append(line)
                line = ""
            if d.textbbox((0, 0), token, font=f)[2] <= maxw:
                line = token
                continue
            for ch in token:
                candidate = line + ch
                if line and d.textbbox((0, 0), candidate, font=f)[2] > maxw:
                    lines.append(line)
                    line = ch
                else:
                    line = candidate
        if line:
            lines.append(line)
    return lines or [""]


def textblock(d, xy, text, size=24, color=INK, maxw=560, leading=1.42):
    f = font(size)
    x, y = xy
    for line in wrap(d, text, f, maxw):
        d.text((x, y), line, font=f, fill=color)
        y += int(size * leading)
    return y


def page_header(d, num, total, section, title, subtitle):
    d.rectangle((84, 70, 101, 87), fill=GREEN if num % 2 else RED)
    d.text((116, 67), "PAPERFORGE-TRANS · v0.1.2 · PDF TRANSLATION", font=font(21, mono=True), fill=MUTE)
    d.text((1120, 67), f"{num:02d} / {total:02d}", font=font(21, mono=True), fill=MUTE)
    d.line((84, 116, 1356, 116), fill=INK, width=2)
    d.text((84, 146), section.upper(), font=font(21), fill=GREEN)
    d.text((84, 186), title, font=font(54, True), fill=INK)
    d.text((84, 268), subtitle, font=font(25), fill=MUTE)
    d.line((84, 322, 1356, 322), fill=LINE, width=2)


def footer(im, d, credit="PAPERFORGE-TRANS · GITHUB.COM/LLLIN000/PAPERFORGE-TRANS"):
    d.line((84, 1810, 1356, 1810), fill=INK, width=2)
    d.text((84, 1832), credit, font=font(17, mono=True), fill=MUTE)
    d.text((1168, 1832), "APACHE-2.0", font=font(17, mono=True), fill=GREEN)


def box(d, xy, label, title, desc, accent=GREEN):
    x1, y1, x2, y2 = xy
    d.rectangle(xy, fill=WHITE, outline=LINE, width=2)
    d.rectangle((x1, y1, x1 + 6, y2), fill=accent)
    d.text((x1 + 22, y1 + 18), label.upper(), font=font(16, mono=True), fill=accent)
    title_font = font(21, True)
    title_lines = wrap(d, title, title_font, x2 - x1 - 44)
    ty = y1 + 44
    for line in title_lines[:2]:
        d.text((x1 + 22, ty), line, font=title_font, fill=INK)
        ty += 27
    textblock(d, (x1 + 22, ty + 7), desc, 17, MUTE, x2 - x1 - 44, 1.34)


def render_page(pdf_path: Path, page_num: int, width: int = 2400) -> Image.Image:
    pdf = pdfium.PdfDocument(str(pdf_path))
    page = pdf[page_num - 1]
    bitmap = page.render(scale=4)
    image = bitmap.to_pil().convert("RGB")
    height = max(1, round(image.height * width / image.width))
    return image.resize((width, height), Image.Resampling.LANCZOS)


def fit_image(image: Image.Image, box_w: int, box_h: int) -> Image.Image:
    image = image.convert("RGB")
    image.thumbnail((box_w * SCALE, box_h * SCALE), Image.Resampling.LANCZOS)
    return image


def paste_panel(im, d, image, xy, size, label, note=""):
    x, y = xy
    w, h = size
    d.rectangle((x, y, x + w, y + h), fill=WHITE, outline=LINE, width=2)
    d.text((x + 18, y + 12), label, font=font(16, True), fill=GREEN)
    if note:
        d.text((x + w - 18 - d.textbbox((0, 0), note, font=font(15))[2], y + 13), note, font=font(15), fill=MUTE)
    fitted = fit_image(image, w - 32, h - 58)
    px = round(x * SCALE + (w * SCALE - fitted.width) / 2)
    py = round(y * SCALE + 44 * SCALE + (h * SCALE - 58 * SCALE - fitted.height) / 2)
    im.paste(fitted, (px, py))


def page(title, subtitle, num, total, section):
    im = Image.new("RGB", (W * SCALE, H * SCALE), PAPER)
    d = ScaledDraw(ImageDraw.Draw(im), SCALE)
    page_header(d, num, total, section, title, subtitle)
    return im, d


def save(im, name):
    im.save(OUT / name)


def source(case, page_num, width=2400):
    return render_page(CASE_ROOT / "libpdfs" / f"{case}.pdf", page_num, width)


def translated(case, page_num, width=2400):
    return render_page(CASE_ROOT / case / "translated.pdf", page_num, width)


def page_aspect(case: str, page_num: int) -> float:
    pdf = pdfium.PdfDocument(str(CASE_ROOT / "libpdfs" / f"{case}.pdf"))
    width, height = pdf[page_num - 1].get_size()
    return float(width) / float(height)


def pair_height(case: str, page_num: int, left_w: int = 616, right_w: int = 636) -> int:
    aspect = page_aspect(case, page_num)
    return max(
        round((left_w - 32) / aspect + 58),
        round((right_w - 32) / aspect + 58),
    )


def paste_pair(im, d, case: str, page_num: int, y: int, *, source_note: str = "", translated_note: str = "") -> int:
    height = pair_height(case, page_num)
    paste_panel(im, d, source(case, page_num), (84, y), (616, height), "SOURCE / 原文", source_note)
    paste_panel(im, d, translated(case, page_num), (720, y), (636, height), "TRANSLATED / 译文", translated_note)
    return y + height


def stats_strip(d, y: int, items, color=GREEN):
    d.line((84, y, 1356, y), fill=INK, width=2)
    for i, (value, label) in enumerate(items):
        x = 84 + i * 424
        d.text((x, y + 16), value, font=font(42, True), fill=color)
        d.text((x, y + 72), label, font=font(17), fill=MUTE)


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    total = 7

    # 01 — Cover
    im, d = page(
        "版式原位翻译，把论文留在原样",
        "Layout-preserving PDF translation — keep the paper, translate the text",
        1, total,
        "FEATURES · 真实论文卖点实测",
    )
    bottom = paste_pair(
        im, d, "59NZGLN4", 2, 350,
        source_note="59NZGLN4 · P.2",
        translated_note="Hy-MT2 · 简体中文",
    )
    d.text((84, bottom + 18), "真实论文实测，不是合成页 / Real papers, not mock pages", font=font(25, True), fill=INK)
    cards = [
        ("01 / ROTATED PAGES", "旋转页按原版式排", "Rotated pages and landscape tables stay in place.\n旋转页和横向表格保持原版式。", GREEN),
        ("02 / BACKGROUND", "灰底彩色背景完整保留", "No white masks; shaded and colored backgrounds stay intact.\n不再白块遮盖；灰底和彩色背景完整保留。", BLUE),
        ("03 / FORMULAS", "公式密集双栏也能读", "Formula-heavy two-column pages stay readable.\n公式密集双栏保持可读，公式与图表留在原位。", RED),
        ("04 / CAPTIONS", "超长图注、多图页面稳", "Long captions and multi-figure pages stay anchored.\n超长图注和多图页面锚定原位。", GREEN),
    ]
    card_y = bottom + 62
    for i, (label, title, desc, accent) in enumerate(cards):
        x = 84 + (i % 2) * 646
        y = card_y + (i // 2) * 165
        box(d, (x, y, x + 620, y + 155), label, title, desc, accent)
    d.text((84, card_y + 342), "Built on PaperForge-ocr · CLI + TUI · PaddleOCR / MinerU · OpenAI-compatible API", font=font(19), fill=MUTE)
    d.text((84, card_y + 380), "6 篇真实论文实测：0 overlap · 0 overflow · 0 blank page · scale 1.0", font=font(21, True), fill=GREEN)
    d.text((84, card_y + 420), "旋转页 · 灰底背景 · 公式双栏 · 超长图注 · 混合页面", font=font(21, True), fill=BLUE)
    footer(im, d)
    save(im, "01_cover.png")

    # 02 — Rotated pages & landscape tables
    im, d = page(
        "旋转页和横向表格，照样按原版式排",
        "Feature 01 — Rotated pages & landscape tables stay in place",
        2, total,
        "FEATURE 01 · ROTATED PAGES · LANDSCAPE TABLES",
    )
    y = paste_pair(im, d, "4UZNVQSG", 7, 350, source_note="4UZNVQSG · P.7 · /Rotate=90", translated_note="4UZNVQSG · P.7")
    y = paste_pair(im, d, "72L6AEAN", 4, y + 24, source_note="72L6AEAN · P.4 · /Rotate=90", translated_note="72L6AEAN · P.4")
    box_y = y + 28
    box(d, (84, box_y, 484, box_y + 200), "LAYOUT", "原版式保留 / Layout preserved", "旋转页、横向表格保持原方向。\nRotated pages and tables keep their orientation.", GREEN)
    box(d, (500, box_y, 900, box_y + 200), "TEXT", "原文移除 / Clean text removal", "源文字从页面内容流删除，译文透明叠加。\nSource glyphs are removed; translated text is a transparent overlay.", BLUE)
    box(d, (916, box_y, 1356, box_y + 200), "PROOF", "真实论文实测 / Real-paper proof", "4UZNVQSG 13 页 + 72L6AEAN 9 页，页数不变。\n4UZNVQSG (13p) + 72L6AEAN (9p), page counts unchanged.", RED)
    stats_strip(d, box_y + 232, [
        ("22", "总页数 / total pages"),
        ("2", "旋转页论文 / rotated papers"),
        ("0", "重叠 / overlap"),
    ])
    footer(im, d)
    save(im, "02_rotated_landscape.png")

    # 03 — Colored / gray background
    im, d = page(
        "灰底、彩色背景，不再被白块盖住",
        "Feature 02 — Shaded and colored backgrounds stay intact",
        3, total,
        "FEATURE 02 · BACKGROUND PRESERVATION",
    )
    y = paste_pair(im, d, "59NZGLN4", 2, 350, source_note="59NZGLN4 · P.2", translated_note="灰底摘要框保留")
    box_y = y + 28
    box(d, (84, box_y, 700, box_y + 200), "BACKGROUND", "背景保真 / Background preserved", "灰底摘要框、彩色区域保持原样。\nShaded boxes and colored areas stay intact.", GREEN)
    box(d, (720, box_y, 1356, box_y + 200), "OVERLAY", "透明文字层 / Transparent text", "译文不画底色；原文从页面内容流删除。\nNo background fill; source glyphs are removed from the content stream.", BLUE)
    stats_strip(d, box_y + 232, [
        ("16", "页数 / pages"),
        ("2", "非白背景块 / non-white blocks"),
        ("0", "重叠 / overlap"),
    ])
    footer(im, d)
    save(im, "03_background.png")

    # 04 — Formula-heavy two-column
    im, d = page(
        "公式密集双栏，图表公式留在原位",
        "Feature 03 — Formula-heavy two-column papers stay readable",
        4, total,
        "FEATURE 03 · FORMULAS · TWO COLUMNS · SIMPLIFIED CHINESE",
    )
    y = paste_pair(im, d, "62WG35CZ", 3, 350, source_note="62WG35CZ · P.3", translated_note="公式/引用/上下标保留")
    box_y = y + 28
    box(d, (84, box_y, 844, box_y + 200), "TWO COLUMNS", "双栏与公式 / Two-column & formulas", "正文按栏流动，公式、图表和引用标记留在原位。\nBody text flows per column; formulas, figures and citation marks stay in place.", GREEN)
    box(d, (864, box_y, 1356, box_y + 200), "SIMPLIFIED + GUARD", "简体与校验 / Simplified + guard", "强制简体输出；拦截指令泄漏并自动重试。\nSimplified Chinese enforced; instruction leaks retried.", BLUE)
    stats_strip(d, box_y + 232, [
        ("15", "页数 / pages"),
        ("72", "公式 / formulas"),
        ("0", "重叠 / overlap"),
    ])
    footer(im, d)
    save(im, "04_formulas.png")

    # 05 — Long captions & multi-figure
    im, d = page(
        "超长图注、多图页面，图注不跑位",
        "Feature 04 — Long captions and multi-figure pages stay anchored",
        5, total,
        "FEATURE 04 · CAPTION ANCHORS · MULTI-FIGURE",
    )
    y = paste_pair(im, d, "6CITK8L2", 2, 350, source_note="6CITK8L2 · P.2", translated_note="7 条长图注 · 955–1866 字符")
    box_y = y + 28
    box(d, (84, box_y, 484, box_y + 200), "ANCHOR", "图注锚定 / Anchored captions", "图注独立锚定原图区域。\nCaptions stay anchored to their figure region.", GREEN)
    box(d, (500, box_y, 900, box_y + 200), "AUTO FIT", "长图注适配 / Long-caption fit", "长图注在自身区域收缩适配。\nLong captions shrink-to-fit in place.", BLUE)
    box(d, (916, box_y, 1356, box_y + 200), "OWNER", "图注归属 / Owner binding", "续写图注按 owner 合并，遇到图表间隔拆分。\nContinuations merge by owner; split across floats.", RED)
    stats_strip(d, box_y + 232, [
        ("14", "页数 / pages"),
        ("7", "长图注 / long captions"),
        ("955–1866", "字符 / chars"),
    ])
    footer(im, d)
    save(im, "05_long_captions.png")

    # 06 — Mixed page sizes & landscape tables
    im, d = page(
        "混合横竖页面，逐页保持原尺寸",
        "Feature 05 — Mixed page sizes, landscape tables, footnotes",
        6, total,
        "FEATURE 05 · MIXED PAGE SIZES · LANDSCAPE TABLES",
    )
    y = paste_pair(im, d, "6BSIRCUB", 12, 350, source_note="6BSIRCUB · P.12 landscape", translated_note="页面方向与表格保留")
    y = paste_pair(im, d, "6BSIRCUB", 10, y + 22, source_note="6BSIRCUB · P.10 landscape", translated_note="表注/表头保留")
    box_y = y + 26
    box(d, (84, box_y, 844, box_y + 200), "PAGE SIZES", "逐页尺寸 / Per-page geometry", "竖版、横版页面保持原尺寸与方向。\nPortrait and landscape pages keep size and orientation.", GREEN)
    box(d, (864, box_y, 1356, box_y + 200), "CAPTIONS", "表注与脚注 / Captions & footnotes", "表注独立排版；脚注按标记拆分。\nTable captions isolated; footnotes split at markers.", BLUE)
    stats_strip(d, box_y + 232, [
        ("22", "页数 / pages"),
        ("7", "横向表格页 / landscape pages"),
        ("0", "空白页 / blank pages"),
    ])
    footer(im, d)
    save(im, "06_mixed_pages.png")

    # 07 — Real-paper proof + CLI
    im, d = page(
        "真实论文跑通，CLI 开箱即用",
        "Tested on real papers — ready from the CLI",
        7, total,
        "FEATURES · REAL-PAPER PROOF · CLI + TUI",
    )
    rows = [
        ("4UZNVQSG", "13", "旋转页 p7/p9 · 表格 / rotated + tables", "0", "0", "1.0"),
        ("72L6AEAN", "9", "旋转页 p4 · 脚注 / rotated + footnotes", "0", "0", "1.0"),
        ("59NZGLN4", "16", "混合页尺寸 · 灰底框 / mixed sizes + gray box", "0", "0", "1.0"),
        ("6BSIRCUB", "22", "横向表格 · 混合方向 / landscape tables", "0", "0", "1.0"),
        ("62WG35CZ", "15", "72 公式 · 双栏 / 72 formulas + two columns", "0", "0", "1.0"),
        ("6CITK8L2", "14", "7 条长图注 / 7 long captions", "0", "0", "1.0"),
    ]
    cols = [84, 300, 430, 1010, 1135, 1260]
    headers = [
        ["CASE / 论文"],
        ["PAGES / 页"],
        ["FEATURE PROOF / 卖点"],
        ["OVERLAP", "重叠"],
        ["OVERFLOW", "溢出"],
        ["SCALE", "缩放"],
    ]
    y0 = 366
    for x, hlines in zip(cols, headers):
        for i, h in enumerate(hlines):
            d.text((x, y0 + i * 22), h, font=font(15, True), fill=MUTE)
    for j, row in enumerate(rows):
        yy = y0 + 72 + j * 78
        d.line((84, yy - 14, 1356, yy - 14), fill=LINE, width=1)
        for idx, (x, value) in enumerate(zip(cols, row)):
            color = GREEN if idx >= 3 else INK
            d.text((x, yy), value, font=font(19, True if idx in (0, 3, 4, 5) else False), fill=color)
    d.text((84, 930), "All 6 real papers: scale 1.0 · 0 overlap · 0 overflow · 0 blank page", font=font(23, True), fill=GREEN)

    x, y, w, h = 84, 990, 1272, 500
    d.rounded_rectangle((x, y, x + w, y + h), radius=12, fill="#171816", outline=LINE, width=2)
    d.rounded_rectangle((x, y, x + w, y + 46), radius=12, fill="#252723")
    d.rectangle((x, y + 28, x + w, y + 46), fill="#252723")
    for i, col in enumerate((RED, "#c99a2e", GREEN)):
        d.ellipse((x + 20 + i * 25, y + 15, x + 32 + i * 25, y + 27), fill=col)
    d.text((x + 110, y + 12), "PAPERFORGE-TRANS  /  CLI + TUI", font=font(16, mono=True), fill="#c5c7c1")
    lines = [
        ("$ paperforge-trans setup", "#81d3aa"),
        ("[1/3] Translation API (OpenAI-compatible) / 翻译 API", WHITE),
        ("  Local Ollama, no API key / 本地 Ollama，无需 API Key", "#c5c7c1"),
        ("[2/3] OCR provider: PaddleOCR / MinerU (local or Tasks API)", "#81d3aa"),
        ("  Official links shown for keys / 向导内提供官方取 key 链接", "#c5c7c1"),
        ("[3/3] Save config / 保存配置", "#81d3aa"),
        ("$ paperforge-trans translate paper.pdf --output out", WHITE),
    ]
    for i, (line, col) in enumerate(lines):
        d.text((x + 28, y + 68 + i * 48), line, font=font(19), fill=col)
    box(d, (84, 1535, 490, 1765), "CLI", "可脚本化 / Scriptable", "无头配置；Agent 可按 INSTALLATION.md 自动完成。\nHeadless setup; agents can follow INSTALLATION.md.", GREEN)
    box(d, (516, 1535, 922, 1765), "OCR", "PaddleOCR / MinerU", "PaddleOCR、MinerU 本地、MinerU Tasks API。\nPaddleOCR, local MinerU, MinerU Tasks API.", BLUE)
    box(d, (948, 1535, 1356, 1765), "LICENSE", "Apache-2.0 · 开源", "github.com/LLLin000/PaperForge-trans", RED)
    footer(im, d)
    save(im, "07_benchmark_cli.png")


if __name__ == "__main__":
    main()
