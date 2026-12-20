# 小红书发帖文案（PaperForge-trans v0.1.4 · 中英双语）

## 配图顺序（`promo/xiaohongshu/` · 4320×5760）

1. `01_cover.png` — 封面：版式原位翻译，把论文留在原样；真实旋转页原文/译文对照
2. `02_rotated_landscape.png` — 卖点 01：旋转页与横向表格，保持原版式
3. `03_background.png` — 卖点 02：灰底/彩色背景完整保留，不再白块遮盖
4. `04_formulas.png` — 卖点 03：公式密集双栏，图表公式留在原位
5. `05_long_captions.png` — 卖点 04：超长图注、多图页面锚定原位
6. `06_mixed_pages.png` — 卖点 05：混合横竖页面、表格与脚注逐页处理
7. `07_benchmark_cli.png` — 真实论文跑通 + CLI 首次配置流程

## 标题

**中文**：把论文 PDF 原位翻译成中文：版式、图表、公式、图注都尽量留在原位

**English**: Layout-preserving PDF translation for real papers — keep the layout, translate the text

## 正文（中文）

读英文论文时，最影响阅读的往往不是翻译一句话，而是翻完之后图表跑了、双栏顺序乱了、公式和图注对不上，想对照原文还得来回切文件。

PaperForge-trans 是一个论文 PDF 原位翻译工具：它接收 PaperForge-ocr 的结构化解析结果，按页面版式组织标题、正文、图注等内容，再生成中文译后 PDF。图表和公式留在原来的视觉位置，正文顺着原论文的阅读流排。

**几个真实论文卖点：**

- **旋转页与横向表格**：`/Rotate=90` 页面和横向表格保持原方向，不会竖排叠字。
- **灰底/彩色背景保留**：不是盖白块。原文从页面内容流删除，译文以透明文字层叠加，灰底摘要框和彩色区域保持原样。
- **公式密集双栏**：正文按栏流动，公式、图表和引用标记留在原位。
- **超长图注与多图**：图注锚定原图区域，长图注自动收缩适配；跨页/跨栏图注按归属合并，遇到图表间隔自动拆分。
- **混合横竖页面**：逐页保持原尺寸和方向；表注独立排版，脚注按标记拆分。
- **中文输出稳定为简体**：提示词约束 + 规范化处理，避免模型偶发输出繁体字。

这些不是合成页：我们用 6 篇真实论文做过完整流程验证，包含旋转页、灰底摘要框、72 个公式、7 条 955–1866 字符长图注和 22 页含 7 页横向表格的综述。6 篇全部 `scale 1.0`、`0 overlap`、`0 overflow`、`0 blank page`。

使用方式：

```bash
paperforge-trans setup
paperforge-trans translate paper.pdf --output out
```

首次运行会进入交互式配置向导，仅测试并保存 OpenAI-compatible 翻译 API（本地 Ollama 无需 API key）；OCR 提供商与凭据由 PaperForge-ocr 独立管理（支持 PaddleOCR、MinerU 本地或 MinerU Tasks API），通过环境变量配置或参数透传。也支持无头参数和 `INSTALLATION.md` 给 Agent 自动配置。

边界说明：OCR 质量取决于上游；复杂公式的 Unicode 重建不等于完整 LaTeX 源码恢复；不同 PDF 的结构差异仍建议逐篇检查。页面图是实际运行产物，不是人工修图。

PaperForge-trans 是 PaperForge-ocr 的下游翻译工具，Apache-2.0 开源，CLI Release 面向 Windows/macOS/Linux：`github.com/LLLin000/PaperForge-trans`

#论文阅读 #科研工具 #PDF翻译 #开源项目 #PaperForge #中英双语

## 正文（English）

The hard part of translating a paper PDF is not the sentence — it is keeping the layout: figures and tables in place, columns readable, formulas and captions where they belong.

PaperForge-trans is a layout-preserving PDF translation tool built on PaperForge-ocr. It consumes the structured OCR layout, translates role-aware units, and typesets Chinese back onto the original page. Figures and formulas stay in their original visual positions; body text flows through the original reading structure.

**Feature highlights, backed by real papers:**

- **Rotated pages & landscape tables**: `/Rotate=90` pages and landscape tables keep their orientation — no vertical text or stacked columns.
- **Shaded/colored backgrounds preserved**: no white cover boxes. Source glyphs are removed from the content stream; translated text is drawn as a transparent overlay, so shaded abstract boxes and colored areas stay intact.
- **Formula-heavy two-column papers**: body text flows per column; formulas, figures and citation marks stay in place.
- **Long captions & multi-figure pages**: captions stay anchored to their figure region and shrink-to-fit; caption continuations merge by owner and split across intervening floats.
- **Mixed page sizes**: portrait and landscape pages keep per-page geometry; table captions and footnotes are typeset separately.
- **Stable Simplified Chinese**: prompt constraints + normalization prevent occasional Traditional Chinese drift.

These are real outputs, not synthetic pages. Six real papers were tested end to end, including rotated pages, a shaded abstract box, 72 formulas, 7 long captions (955–1866 chars), and a 22-page review with 7 landscape table pages. All six: `scale 1.0`, `0 overlap`, `0 overflow`, `0 blank page`.

```bash
paperforge-trans setup
paperforge-trans translate paper.pdf --output out
```

`setup` runs an interactive CLI wizard for an OpenAI-compatible translation API (local Ollama needs no API key). OCR providers (PaddleOCR, local MinerU, or MinerU Tasks API) and credentials are managed separately by PaperForge-ocr via environment variables or pass-through flags. Config is saved locally; headless flags and `INSTALLATION.md` support agent-driven setup.

Boundaries: OCR quality comes from the upstream provider; complex formulas are Unicode reconstruction, not full LaTeX source recovery; PDF-specific layout differences still deserve a visual check. The page images are real pipeline outputs, not retouched mockups.

PaperForge-trans is a downstream translation tool built on PaperForge-ocr, Apache-2.0, with CLI releases for Windows/macOS/Linux: `github.com/LLLin000/PaperForge-trans`

## 评论区补充 / Comment follow-up

- 6 篇真实论文验证：`scale 1.0`、`0 overlap`、`0 overflow`、`0 blank page`。
- 旋转页、灰底摘要框、公式密集双栏、超长图注、混合横竖页面都作为真实卖点展示。
- 公式保护是“原页固定 + Unicode 重建”，不是完整 LaTeX 恢复；复杂公式建议对照原文。
- 翻译 API 统一为 OpenAI-compatible；本地 Ollama 示例无需 API key。OCR 支持 PaddleOCR、MinerU 本地和 MinerU Tasks API。
