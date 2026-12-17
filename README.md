# PaperForge-trans

基于 [PaperForge-ocr](https://github.com/LLLin000/PaperForge-ocr) 的**版式保持学术论文翻译引擎**：不复制 OCR/版面引擎；选择 PDF 后可自动调用 PaperForge-ocr 解析并生成 `DocumentBundle`，再用“版式骨架 + 双流重排”处理中英长度差，保持图/表原位、双栏顺排；也可复用已有 bundle。提供 Python 引擎、CLI、JSON 契约与 Rust 原生 GUI 壳。

## 核心思路

- **版式真源**：L4 role/reading_order + L2 PDF 原生 span 几何/文本（`evidence/document_evidence.json`）。
- **版式骨架**：自动识别分栏、通栏区域、图/表障碍，把正文区域切成按阅读顺序排列的 flow frames。
- **双流重排**：
  - `anchor stream`（标题/摘要/图注）留在自己的区域，有界缩字适配；
  - `flow stream`（正文/小标题）按栏矩形连续排版，段落可跨栏、跨页续排。
- **长度策略**：EN→ZH 通常变短（自然留白）；ZH→EN 先全局缩字（下限 0.85），仍溢出则追加续页；图、表位置不动。
- **无 PyMuPDF**：阅读/预览走 PaperForge-ocr 的 `PdfiumBackend`（pypdfium2）；合成走 ReportLab 透明 overlay + pypdf 合并，原页矢量内容保持不动。9 页端到端（mock provider + 2 页预览）约 1 s。
- **中文排版舒适度**：正文宋体（STSong/Noto Serif SC）+ 西文/数字 Times New Roman + 标题粗黑体；正文最小 9pt、1.5 倍行距、首行缩进 2 字符、段后留白；标题/图注黑体层级；上/下标真实缩放位移；避免雅黑正文带来的“山寨感”。
- **按角色翻译 + 并行**：标题、小标题、摘要、正文、图注各自专用提示与上下文；正文同章节连续段落按 `<p>` 标签成批送入翻译再拆回；图注保持独立、同 owner 跨栏续注合并并均衡排版；公式/图表永不翻译遮盖，保持原矢量位置；多任务 `ThreadPoolExecutor` 并发（`PAPERFORGE_TRANS_WORKERS` 默认 4）。支持本地 Ollama（Hy-MT2）。
- **公式与特殊字符**：行内 `$...$`/`\(...\)` 用占位符保护后恢复为 Unicode 富文本（`\frac`→`/`、`\sqrt`→`√`、上下标→`<sup>/<sub>`、`ℝ/∈/⌊⌋/希腊字母` 等）；Times 缺字自动回退到 Cambria/宋体，避免豆腐块；脚注锚定页面底部独立区域，不再穿脚注分隔线或混入正文；跨栏图注按 `owner_id` 合并且续写段不自造编号。
- **性能记录**：每阶段耗时与效果写入 `translation.json.performance`（OCR 实际运行时先含 `ocr`，之后为 load/layout/units/translate/typography/typeset/compose/preview），CLI 输出 `perf:` 行，`--events` 事件带 `duration_ms`/`effect`；缓存 bundle 跳过 OCR 阶段；含缓存命中、批回退、重译、公式占位、缩字/溢出/续页统计。
- **可接入 PaperForge**：`translation.json` 提供 source/target 单元、上下文、每行落点与样式，供双语 hover/定位。

详细设计见 [docs/DESIGN.md](docs/DESIGN.md)，接口契约见 [docs/INTEGRATION.md](docs/INTEGRATION.md)，Rune GUI 选型与接入见 [docs/GUI_RUNE_EVAL.md](docs/GUI_RUNE_EVAL.md)。

![PaperForge-trans GUI](docs/assets/gui.png)

## 安装与独立桌面版

普通用户无需安装 Python：从 GitHub Releases 下载对应系统/架构的 `PaperForge-trans-v<version>-<os>-<arch>.zip`，解压后运行 `paperforge-trans(.exe)`；macOS 解压后打开 `PaperForge-trans.app`。桌面包自带 GUI、独立 CLI 和 Noto/DejaVu 字体。当前发布包未做商业代码签名：Windows 可能提示 SmartScreen，macOS 首次需右键「打开」（CI 会做 ad-hoc 签名，但没有 Apple Developer 公证）。目前只发布桌面便携包，不发布 PyPI。

首次运行默认 OCR 使用 PaddleOCR API（需配置 PaddleOCR token，或提供已有 OCR bundle），翻译默认使用 `http://127.0.0.1:11434/v1` 和 `hy-mt2-translate:latest`。可在设置中换成云端 OpenAI 兼容服务并填写密钥。桌面包不要求系统 Python。OCR 服务会接收上传的 PDF；具体服务条款及配额由服务提供方决定。

### 源码 / CLI 开发

CLI 适用于开发和命令行使用，要求 Python 3.11+。目前不发布 PyPI；先安装同级的 PaperForge-ocr 源码，再以 editable 方式安装本仓库：

```powershell
pip install -e ../PaperForge-ocr
pip install -e ".[dev]"
```

核心依赖包括 `paperforge-ocr`、`requests`、`reportlab`（BSD）和 `pypdf`（BSD）；不需要 PyMuPDF。

### 构建桌面包（Rust packager）

桌面包由 `packager/` 下的 Rust 工具统一构建：构建 GUI、调用 PyInstaller 冻结 CLI、收集字体/许可、生成 macOS `.app`（ad-hoc 签名）并打 zip，最后冒烟运行 CLI。需要 Rust、Python 3.11+ 和 PyInstaller：

```powershell
python -m pip install -e ../PaperForge-ocr pyinstaller setuptools
cargo run --manifest-path packager/Cargo.toml --release --locked -- `
  --ocr-src ../PaperForge-ocr --fonts-dir build/fonts --outdir dist-desktop
```

字体缺失时会自动调用 `scripts/fetch_fonts.py` 下载。生成的 `dist-desktop/PaperForge-trans-v<version>-<os>-<arch>.zip` 包含 GUI、独立 CLI、字体及第三方许可；`--skip-cargo` 可复用已构建的 GUI，`--skip-cli-build` 可复用已有 PyInstaller 输出（开发用）。发行流程见 `.github/workflows/release.yml`，推送 `v*.*.*` tag 即可在四平台构建并创建 GitHub Release。

## 快速开始

```powershell
# mock 仅跳过翻译 API；首次 OCR 仍需 PaddleOCR API 凭据。
# 或传入已有解析 bundle（--bundle）以完全跳过 OCR。
python -m paperforge_trans translate paper.pdf --output out `
  --from en --to zh --provider mock --events

# 统一使用 OpenAI 兼容接口；本地 Ollama（如 Hy-MT2）无需 API Key
$env:PAPERFORGE_TRANS_BASE_URL = "http://127.0.0.1:11434/v1"
$env:PAPERFORGE_TRANS_MODEL = "hy-mt2-translate:latest"
python -m paperforge_trans translate paper.pdf `
  --output out --from en --to zh --provider openai

# 云端 OpenAI 兼容服务：只改地址、模型，并按需填 Key
$env:PAPERFORGE_TRANS_API_KEY = "sk-..."
$env:PAPERFORGE_TRANS_BASE_URL = "https://api.openai.com/v1"
$env:PAPERFORGE_TRANS_MODEL = "gpt-4o-mini"
python -m paperforge_trans translate paper.pdf `
  --output out --from en --to zh --provider openai

# 如已有 bundle，可显式复用并跳过 OCR
python -m paperforge_trans translate paper.pdf --bundle path/to/bundle_dir `
  --output out --from en --to zh --provider mock

# 查看版式骨架推断
python -m paperforge_trans inspect path/to/bundle_dir --pdf paper.pdf

# 环境自检
python -m paperforge_trans doctor
```

产物：`out/translated.pdf`、`out/translation.json`、`out/layout.json`、`out/previews/page_*.png`。

## 原生 GUI（Rune）

`gui/` 使用 [Rune](https://github.com/anomalyco/rune)（`anomalyco/rune`，pin `dev` revision）原生 UI 框架。普通用户下载独立桌面包即可运行，无需配置 Python；GUI 使用包内 CLI，并默认附带 Noto CJK 与 DejaVu 字体。用户只选择 PDF，CLI 自动调用 PaperForge-ocr 生成 `<output>/ocr_bundle`（已有 bundle 可复用）；通过 CLI `--events`（JSONL）驱动 Python 引擎：

- **只暴露用户需要的东西**：拖入/选择 PDF → 选择「译为中文 / English」和翻译服务 → 开始；自动 OCR 生成 `<output>/ocr_bundle`，已有解析 bundle 可复用，不要求用户挑选 bundle；路径、密钥、模型、字体等收进设置弹窗。
- **运行状态**：OCR 运行时显示 OCR 进度，随后为版式分析 → 翻译 → 重排 → 合成 → 预览；引擎每完成一批翻译就发 `translate_progress`，界面实时显示批次进度、预计剩余时间和已用时，可随时停止；失败时给出可操作的中文错误说明。
- **结果页**：页面预览、缩略图、键盘翻页（←/→）、缩放（`+`/`-`/`0`）、打开译文 PDF/输出文件夹、结果概览；各阶段耗时与原始日志收进「运行详情」弹窗。
- **主题**：暖纸张/深青编辑风格，浅色与深色主题；全部控件为 Rune + `rune-kit` 官方组件，无 WebView。

Release archives and source-build instructions are in [`gui/README.md`](gui/README.md). For local GUI development:

```powershell
cd gui
cargo run -- --pdf ..\paper.pdf --out ..\out
```

For source development, the GUI can use `PAPERFORGE_TRANS_CLI` or `PAPERFORGE_TRANS_PYTHON`; release builds locate their bundled CLI automatically. More about the Rune selection: `docs/GUI_RUNE_EVAL.md`.

## 测试

```powershell
python -m pytest -q
```

测试覆盖：分栏推断（含杂散窄块）、图障碍切帧、CJK 避头尾断行、双流隔离（正文溢出不吃图注帧）、缩字适配、续页、L2 span 上标/ligature/软连字符拼接、端到端合成。

OCR 提供商由 PaperForge-ocr 负责：`paddleocr`（托管文档解析，默认模型 `PaddleOCR-VL-1.6`；读取 `PADDLEOCR_ACCESS_TOKEN` 或 `PADDLEOCR_API_TOKEN`）、`mineru`（本地 MinerU 3.x legacy payload / 4.x Python SDK 或 legacy CLI）和 `mineru-api`（默认 MinerU 4.x Tasks v1 API，端点不可用时回退 v4；读取 `MINERU_API_KEY`）。PaddleOCR 上传超过 50 MB 会被拒绝；超过 100 页会告警；托管处理会将 PDF 上传到服务端。MinerU 本地/云端限制取决于安装版本/API 配额。GUI 密钥仅在当前会话中传给子进程；环境变量也可预先设置。配置细节见 [PaperForge-ocr provider research](https://github.com/LLLin000/PaperForge-ocr/blob/main/docs/OCR_PROVIDER_RESEARCH.md)。
## 已知限制

- 阶段 1 用白色遮罩覆盖原文字而非删除内容流，原英文仍可能被文本抽取搜到；阶段 2 可在合并前做 pypdf 内容流文本移除。
- 彩色底纹区域的遮罩色可后续采样；两端对齐尚未实现（当前左对齐）。
- 上游 PaperForge-ocr 的跨栏文本合并、unknown 正文块、标题误标等缺口在本仓有带 warning 的恢复逻辑，根修应回到 PaperForge-ocr。

## License

Apache-2.0
