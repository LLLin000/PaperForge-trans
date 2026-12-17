# PaperForge-trans

基于 [PaperForge-ocr](../PaperForge-ocr) 的**版式保持学术论文翻译引擎**：不复制 OCR/版面引擎，只消费其 `DocumentBundle`；用“版式骨架 + 双流重排”处理中英长度差，保持图/表原位、双栏顺排；提供 Python 引擎、CLI、JSON 契约与 Rust 原生 GUI 壳。

## 核心思路

- **版式真源**：L4 role/reading_order + L2 PDF 原生 span 几何/文本（`evidence/document_evidence.json`）。
- **版式骨架**：自动识别分栏、通栏区域、图/表障碍，把正文区域切成按阅读顺序排列的 flow frames。
- **双流重排**：
  - `anchor stream`（标题/摘要/图注）留在自己的区域，有界缩字适配；
  - `flow stream`（正文/小标题）按栏矩形连续排版，段落可跨栏、跨页续排。
- **长度策略**：EN→ZH 通常变短（自然留白）；ZH→EN 先全局缩字（下限 0.85），仍溢出则追加续页；图、表位置不动。
- **无 PyMuPDF**：阅读/预览走 PaperForge-ocr 的 `PdfiumBackend`（pypdfium2）；合成走 ReportLab 透明 overlay + pypdf 合并，原页矢量内容保持不动。9 页端到端（mock provider + 2 页预览）约 1 s。
- **可接入 PaperForge**：`translation.json` 提供 source/target 单元与译文每行落点，供双语 hover/定位。

详细设计见 [docs/DESIGN.md](docs/DESIGN.md)，接口契约见 [docs/INTEGRATION.md](docs/INTEGRATION.md)。

## 安装

```powershell
pip install -e ../PaperForge-ocr     # 依赖 PaperForge-ocr（本地/源码安装）
pip install -e .
```

核心依赖：`paperforge-ocr`、`reportlab`（BSD）、`pypdf`（BSD）。不需要 PyMuPDF。

## 快速开始

```powershell
# 用 PaperForge-ocr 已有 bundle + 源 PDF，mock 翻译做离线冒烟
python -m paperforge_trans translate paper.pdf `
  --bundle path/to/bundle_dir --output out `
  --from en --to zh --provider mock --events

# 真实翻译（OpenAI 兼容接口）
$env:PAPERFORGE_TRANS_API_KEY = "sk-..."
$env:PAPERFORGE_TRANS_BASE_URL = "https://api.openai.com/v1"
$env:PAPERFORGE_TRANS_MODEL = "gpt-4o-mini"
python -m paperforge_trans translate paper.pdf `
  --bundle path/to/bundle_dir --output out --from en --to zh --provider openai

# 查看版式骨架推断
python -m paperforge_trans inspect path/to/bundle_dir --pdf paper.pdf

# 环境自检
python -m paperforge_trans doctor
```

产物：`out/translated.pdf`、`out/translation.json`、`out/layout.json`、`out/previews/page_*.png`。

## Rust GUI

`gui/` 是 egui/eframe 原生壳，通过 CLI `--events`（JSONL）驱动引擎，不直接嵌入 Python：

```powershell
cd gui
cargo run -- --pdf ..\paper.pdf --bundle ..\bundle_dir --out ..\out
```

也可直接运行后填写路径、选择 `mock/openai`、点 `Translate`，日志区实时显示事件流与错误。

> 关于 Rune：`anomalyco/rune` 目前是 pre-release（只能 git pin rev），UI 壳与引擎之间已由 JSONL 契约隔离，后续可替换成 Rune 的前端而不改引擎。

## 测试

```powershell
python -m pytest -q
```

测试覆盖：分栏推断（含杂散窄块）、图障碍切帧、CJK 避头尾断行、双流隔离（正文溢出不吃图注帧）、缩字适配、续页、L2 span 上标/ligature/软连字符拼接、端到端合成。

## 已知限制

- 阶段 1 用白色遮罩覆盖原文字而非删除内容流，原英文仍可能被文本抽取搜到；阶段 2 可在合并前做 pypdf 内容流文本移除。
- 彩色底纹区域的遮罩色可后续采样；
- 上游 PaperForge-ocr 的跨栏文本合并、unknown 正文块、标题误标等缺口在本仓有带 warning 的恢复逻辑，根修应回到 PaperForge-ocr。

## License

Apache-2.0
