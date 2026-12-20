# PaperForge-trans

基于 [PaperForge-ocr](https://github.com/LLLin000/PaperForge-ocr) 的**版式保持学术论文翻译引擎**：不复制 OCR/版面引擎；输入 PDF 后可自动调用 PaperForge-ocr 解析并生成 `DocumentBundle`，再用“版式骨架 + 双流重排”处理中英长度差，保持图/表原位、双栏顺排；也可复用已有 bundle。核心交付是 Rust 引擎（`rust/`，Cargo）与 CLI；`src/paperforge_trans/` 保留为 Python 参考实现，用于基线与兼容回归。

## 核心思路

- **版式真源**：L4 role/reading_order + L2 PDF 原生 span 几何/文本（`evidence/document_evidence.json`）。
- **版式骨架**：自动识别分栏、通栏区域、图/表障碍，把正文区域切成按阅读顺序排列的 flow frames。
- **双流重排**：
  - `anchor stream`（标题/摘要/图注）留在自己的区域，有界缩字适配；
  - `flow stream`（正文/小标题）按栏矩形连续排版，段落可跨栏、跨页续排。
- **长度策略**：EN→ZH 通常变短（自然留白）；ZH→EN 先全局缩字（下限 0.85），仍溢出则追加续页；图、表位置不动。
- **无 PyMuPDF**：Rust 引擎用 `lopdf` 剥离原文本、`printpdf` 生成透明文本 overlay 再合并，原页矢量/背景不动；预览走 Pdfium（`pdfium-render`，加载失败时回退 pypdfium2），无需 PyMuPDF。
- **中文排版舒适度**：正文宋体（STSong/Noto Serif SC）+ 西文/数字 Times New Roman + 标题粗黑体；正文最小 9pt、1.5 倍行距、首行缩进 2 字符、段后留白；标题/小标题优先匹配源 PDF 字号，缺失层级时按 `heading_level` 相对本文正文中位字号动态推导；图注/脚注独立锚定；上/下标真实缩放位移。
- **按角色翻译 + 并行**：标题、小标题、摘要、正文、图注各自专用提示与上下文；正文同章节连续段落按 `<p>` 标签成批送入翻译再拆回；图注保持独立、同 owner 跨栏/跨页续注合并并均衡排版；图/表资产、图内文字和表注归属直接消费 PaperForge-ocr 的 figure/table 元数据；公式/图表永不翻译遮盖，保持原矢量位置；多任务 Rust worker 并发（`PAPERFORGE_TRANS_WORKERS` 默认 4）。支持本地 Ollama（Hy-MT2）或任何 OpenAI 兼容翻译 API。
- **公式与特殊字符**：行内 `$...$`/`\(...\)` 用占位符保护后恢复为 Unicode 富文本（`\frac`→`/`、`\sqrt`→`√`、上下标→`<sup>/<sub>`、`ℝ/∈/⌊⌋/希腊字母` 等）；Times 缺字自动回退到 Cambria/宋体；脚注锚定页面底部独立区域；跨栏图注按 `owner_id` 合并。
- **性能记录**：每阶段耗时与效果写入 `translation.json.performance`（OCR 实际运行时先含 `ocr`，之后为 load/layout/units/translate/typography/typeset/compose/preview），CLI 输出 `perf:` 行，`--events` 事件带 `duration_ms`/`effect`；含缓存命中、批回退、重译、公式占位、缩字/溢出/续页统计。
- **可接入 PaperForge**：`translation.json` 提供 source/target 单元、上下文、每行落点与样式，供双语 hover/定位；CLI `--events` 提供 JSONL 进度事件。

详细设计见 [docs/DESIGN.md](docs/DESIGN.md)，接口契约见 [docs/INTEGRATION.md](docs/INTEGRATION.md)。

**SDK 集成**：官方外部接口为独立的 [PaperForge-sdk](https://github.com/LLLin000/PaperForge-sdk)（Rust，协议 `0.1.0`）。本仓库的 CLI/JSON/JSONL 契约与后续开发约束见 [docs/SDK.md](docs/SDK.md)；**后续任何对外能力/字段/事件变更都必须同步更新 SDK 适配器与协议测试**。

## 安装与首次配置（CLI）

普通用户无需安装 Python：从 GitHub Releases 下载对应系统/架构的 `PaperForge-trans-v<version>-<os>-<arch>.zip`，解压后得到 `paperforge-trans(.exe)`、根目录 Pdfium 动态库、`ocr/`（冻结的 PaperForge-ocr sidecar）、`fonts/` 和许可文件。首次使用先运行交互式配置向导：

```powershell
paperforge-trans setup
paperforge-trans doctor
paperforge-trans translate paper.pdf --output out
```

`setup` 只配置**翻译 API**：默认本地 Ollama `http://127.0.0.1:11434/v1` + `hy-mt2-translate:latest`（无需 API Key）；也可填云端 OpenAI 兼容地址、模型和 Key。保存前会实际发一条测试翻译。

**OCR 接口、提供商、凭证与状态全部归 PaperForge-ocr 所有**，trans 不再重复定义或保存：`paperforge-trans` 只接受 `--ocr-provider` / `--ocr-config` / `--ocr-config-file` 透传，或复用 `--bundle`。在发行包解压目录内查看 OCR 状态（Windows 使用 `.\ocr\paperforge-ocr.exe`，macOS/Linux 使用 `./ocr/paperforge-ocr`）：

```powershell
# Windows（发行包根目录）
.\ocr\paperforge-ocr.exe providers --json   # 统一 provider 能力、ready/state、reason、credential_env、help_url
.\ocr\paperforge-ocr.exe doctor --json      # 运行时依赖、模型 bundle、provider_status

# macOS / Linux（发行包根目录）
./ocr/paperforge-ocr providers --json
./ocr/paperforge-ocr doctor --json
```

OCR 侧环境变量（如 `PADDLEOCR_ACCESS_TOKEN`、`MINERU_API_KEY`）由 PaperForge-ocr provider 直接读取；trans 不解析、不落盘。入口链接见 [OCR_PROVIDER_RESEARCH.md](https://github.com/LLLin000/PaperForge-ocr/blob/main/docs/OCR_PROVIDER_RESEARCH.md)。本地翻译入口：[Ollama 下载](https://ollama.com/download) · [Ollama 模型库](https://ollama.com/search)。

翻译配置保存到系统标准配置目录（Windows `%APPDATA%\paperforge-trans\config.toml`、macOS `~/Library/Application Support/paperforge-trans/config.toml`、Linux `$XDG_CONFIG_HOME` 或 `~/.config/paperforge-trans/config.toml`），在 Unix 系统上使用权限 `0600`（Windows 下依赖用户目录默认 ACL）；也可用 `PAPERFORGE_TRANS_CONFIG` 指定路径。优先级：命令行参数 > 环境变量 > 配置文件 > 默认值。首次 `translate` 在交互终端中且没有配置文件时会自动启动 `setup`。

OCR 服务会将 PDF 上传到对应服务端；具体条款与配额由服务方决定。发布包未做商业代码签名：Windows 可能提示 SmartScreen；当前不发布 PyPI，仅发布 CLI 便携包。

### 源码 / CLI 开发

当前分支的引擎与 CLI 是 Rust（`rust/` + 根目录 `Cargo.toml`）：

```powershell
cargo build --release
cargo test
target/release/paperforge-trans.exe setup
```

OCR 仍由 PaperForge-ocr（Python）负责：Rust CLI 自动查找 `PAPERFORGE_OCR_BIN`、同目录或 `ocr/` 下的 `paperforge-ocr(.exe)`、PATH 中的 `paperforge-ocr`，或回退到 `python -m paperforge_ocr.cli`。预览优先用 `pdfium-render` 动态加载 Pdfium（自动查找 `PAPERFORGE_TRANS_PDFIUM`、同目录库、`ocr/` 内库、pypdfium2 的 `pdfium.dll/libpdfium`），加载失败时回退 Python pypdfium2；发布包会把 Pdfium 放在二进制旁。Python 参考实现（`src/paperforge_trans/`）保留用于基线对比；注意 `pip install -e .` 安装的是遗留 Python CLI 参考实现，而 GitHub Releases 分发的是 Rust CLI。其开发依赖为 `paperforge-ocr`、`requests`、`reportlab`、`pypdf`。

### 构建发布包（Rust packager）

发布包由 `packager/` 下的 Rust 工具构建：主程序直接使用 `cargo build --release --locked` 产出的 Rust 二进制；PyInstaller 只用于冻结 `ocr/` 下的 PaperForge-ocr sidecar。packager 还会收集 Pdfium、字体与许可、打 zip，并在打包后跑 `--version`、`doctor --json`（校验 sidecar 与 Pdfium）和离线 mock 翻译/预览冒烟。需要 Rust、Python 3.11+、PyInstaller，以及可安装的 PaperForge-ocr 源码：

```powershell
python -m pip install -e ../PaperForge-ocr pyinstaller setuptools
cargo build --release --locked
cargo run --manifest-path packager/Cargo.toml --release --locked -- `
  --ocr-src ../PaperForge-ocr --fonts-dir build/fonts --outdir dist-desktop
```

版本号单一来自 `Cargo.toml`。字体缺失时会自动调用 `scripts/fetch_fonts.py` 下载。输出 `dist-desktop/PaperForge-trans-v<version>-<os>-<arch>.zip` 包含顶层 `paperforge-trans(.exe)`、`pdfium.dll`/`libpdfium.so`/`libpdfium.dylib`、`ocr/`（冻结 OCR CLI 及 `_internal/`）、`fonts/`、README、INSTALLATION 与许可。发行流程见 `.github/workflows/release.yml`；推送 `v*.*.*` tag 会在 Windows x86_64、Linux x86_64、macOS arm64/x86_64 构建并创建 GitHub Release。独立 Rune GUI 保留为实验代码（`gui/`），不随 Release 发布；后续接入 PaperForge 时重新设计界面。

## Agent / headless setup

Automated agents and scripts can use `paperforge-trans setup --non-interactive` without prompts. See [INSTALLATION.md](INSTALLATION.md) for release installation, setup examples, JSON output, and automation details.

## 快速开始

```powershell
# 首次配置（交互式终端向导；保存前测试翻译 API）
paperforge-trans setup

# 使用已保存配置
paperforge-trans translate paper.pdf --output out --from en --to zh

# 跳过翻译 API 的 smoke test（自动 OCR 仍需 OCR provider 就绪，或传入已有 bundle）
paperforge-trans translate paper.pdf --output out --provider mock --events

# 命令行/环境变量临时覆盖配置（本地 Ollama 无需 Key）
paperforge-trans translate paper.pdf --output out `
  --base-url http://127.0.0.1:11434/v1 --model hy-mt2-translate:latest

# 云端 OpenAI 兼容服务
$env:PAPERFORGE_TRANS_BASE_URL = "https://api.openai.com/v1"
$env:PAPERFORGE_TRANS_MODEL = "gpt-4o-mini"
$env:PAPERFORGE_TRANS_API_KEY = "sk-..."
paperforge-trans translate paper.pdf --output out

# 如已有 bundle，可显式复用并跳过 OCR
paperforge-trans translate paper.pdf --bundle path/to/bundle_dir `
  --output out --from en --to zh --provider mock

# 查看版式骨架推断 / 环境自检
paperforge-trans inspect path/to/bundle_dir --pdf paper.pdf
paperforge-trans doctor
paperforge-trans doctor --json
```

产物：`out/translated.pdf`、`out/translation.json`、`out/layout.json`、`out/previews/page_*.png`。

OCR 提供商由 PaperForge-ocr 负责：`paddleocr`（托管文档解析，默认模型 `PaddleOCR-VL-1.8`；读取 `PADDLEOCR_ACCESS_TOKEN` 或 `PADDLEOCR_API_TOKEN`）、`mineru`（本地 MinerU 4.x Python SDK / 3.x legacy CLI）和 `mineru-api`（默认 MinerU 4.x Tasks v1，端点不可用时回退 v4；读取 `MINERU_API_KEY` 或 OpenXLab AK/SK）。在发行包中运行 `./ocr/paperforge-ocr providers --json`（Windows：`.\ocr\paperforge-ocr.exe providers --json`）是所有 provider 能力和状态的唯一机器可读来源；trans 只透传名称/配置。PaddleOCR 上传超过 50 MB 会被拒绝；超过 100 页会告警；MinerU 本地/云端限制取决于安装版本/API 配额。配置细节见 [PaperForge-ocr provider research](https://github.com/LLLin000/PaperForge-ocr/blob/main/docs/OCR_PROVIDER_RESEARCH.md)。

## 测试

```powershell
cargo test
# Python 参考实现回归：
python -m pytest -q
```

测试覆盖：分栏推断（含杂散窄块）、图障碍切帧、CJK 避头尾断行、双流隔离（正文溢出不吃图注帧）、缩字适配、续页、L2 span 上标/ligature/软连字符拼接、端到端合成、配置向导与配置优先级。

正式多文献 benchmark 与已知问题见 [`benchmarks/README.md`](benchmarks/README.md) 和 [`benchmarks/RESULTS.md`](benchmarks/RESULTS.md)：

```powershell
python benchmarks/run_benchmark.py --out .tmp_benchmark --provider mock
python benchmarks/run_benchmark.py --out .tmp_benchmark_ollama --provider ollama --model hy-mt2-translate:latest
```

## 已知限制

- Rust 引擎从源 PDF 内容流剥离匹配的原文文本，再叠加透明文本 overlay；复杂图注/公式仍是 Unicode 重建而非完整 LaTeX 恢复。
- 字体度量与 Python ReportLab 参考实现存在细微差异，个别行换行位置会漂移，差异已纳入多文献对比；上游 PaperForge-ocr 的跨栏文本合并、unknown 正文块、标题误标等缺口在本仓有带 warning 的恢复逻辑，根修应回到 PaperForge-ocr。
- 独立 GUI 目前为实验代码，不随 Release 发布；后续接入 PaperForge 时重新设计。

## License

Apache-2.0
