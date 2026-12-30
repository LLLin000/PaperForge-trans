# PaperForge-trans (`v0.4.4`)

基于 [PaperForge-ocr](https://github.com/LLLin000/PaperForge-ocr)（`paperforge-ocr-rs`）的**零 Python、原生 Rust 版式保持学术论文翻译引擎**：不复制 OCR/版面引擎；输入 PDF 后自动发现并复用同级/PATH 中的 `paperforge-ocr-rs`（或复用已有 `DocumentBundle`），以“CLReq 出版级排版引擎 + 6.4 KB 纯 Rust 神经版面模型 + 双流重排 + Good-Rag DP 无孤行断行”处理中英长度差，保持图/表/公式原位、双栏顺排，并支持零网络本地缓存复现渲染（`render`）。

## 核心特性（v0.4.4 Zero-Python Rust）

- **100% 零 Python 原生 Rust 二进制**：`rust/` + 根目录 `Cargo.toml`（与 `packager/`）构建独立可执行文件；发布包内**零 Python、零 `ocr/` PyInstaller 目录**。
- **自动复用原生 `paperforge-ocr-rs`**：按 `PAPERFORGE_OCR_BIN` → 同目录 `paperforge-ocr-rs(.exe)` → `PATH` 中 `paperforge-ocr-rs` → 回退 `paperforge-ocr` 的顺序自动发现，也可通过 `--bundle` 显式复用已有 `DocumentBundle`。
- **Scheme A 零网络本地渲染（`render`）**：`paperforge-trans render <pdf> -b <bundle> --cache <cache.json> (-o <out.pdf> --json | --stdout)` 直接在内存中根据已有 OCR Bundle 与翻译缓存合成双语 PDF，零网络、零 LLM 调用、零额外落盘。
- **4 套跨平台中文字体预设（`--font-preset`）**：`medium_serif`（默认）、`editorial_serif`、`classic_song`、`modern_sans`，结合 CLReq 避头尾断行与 Good-Rag DP 无孤行排版；支持安全原位表格翻译与 Page-1 版式加固。
- **无 PyMuPDF**：Rust 引擎使用 `lopdf` 精准剥离原文文本、`printpdf` 生成透明文本 overlay 合并，原页矢量与图表保持无损；PNG 预览通过 `pdfium-render` 动态加载同级 `libpdfium`（可随 `--no-preview` 跳过）。
- **流式并发翻译与增量缓存**：按角色（标题/小标题/摘要/正文/图注/表格）构造上下文并由多线程 Rust worker 并发（`PAPERFORGE_TRANS_WORKERS` 默认 4），支持本地 Ollama（环回自动绕过代理）或任何 OpenAI 兼容 API，支持 `--cache-in` / `--cache-out` 紧凑标准缓存与 `--cancel-stdin`（退码 `130`）。
- **官方 SDK 集成**：官方外部集成层为独立的 [PaperForge-sdk](https://github.com/LLLin000/PaperForge-sdk)（`v0.3.1`，Rust，协议 `0.1.0`）。完整 CLI/JSON/JSONL 契约见 [docs/SDK.md](docs/SDK.md)，产物与宿主集成契约见 [docs/INTEGRATION.md](docs/INTEGRATION.md)，统一动态排版引擎设计见 [docs/LAYOUT_ENGINE_DESIGN.md](docs/LAYOUT_ENGINE_DESIGN.md)。

## 安装与发行包（4 平台矩阵）

从 [GitHub Releases](https://github.com/LLLin000/PaperForge-trans/releases) 下载对应系统的便携包并核对 `SHA256SUMS.txt`（无需 Python）：

| 平台 | 架构 | 产物 |
|---|---|---|
| Windows | `x86_64` | `PaperForge-trans-v0.4.4-windows-x86_64.zip` |
| Linux | `x86_64` | `PaperForge-trans-v0.4.4-linux-x86_64.zip` |
| macOS | `aarch64` (Apple Silicon) | `PaperForge-trans-v0.4.4-macos-aarch64.zip` |
| macOS | `x86_64` (Intel) | `PaperForge-trans-v0.4.4-macos-x86_64.zip` |

发行包内含顶层 `paperforge-trans(.exe)`、同级 Pdfium 动态库（`pdfium.dll` / `libpdfium.so` / `libpdfium.dylib`）、`fonts/` 与许可文件；**不包含旧版 `ocr/` PyInstaller 目录**。如需自动 OCR，请将原生 `paperforge-ocr-rs(.exe)` 放在同目录、`PATH` 或通过 `PAPERFORGE_OCR_BIN` 指定。

### 首次配置与快速开始

```powershell
# 1. 首次交互式配置翻译 API（默认本地 Ollama http://127.0.0.1:11434/v1 + hy-mt2-translate:latest）
paperforge-trans setup

# 2. 环境自检（JSON）
paperforge-trans doctor --json

# 3. 翻译整篇 PDF（自动调用 sibling paperforge-ocr-rs，或通过 --bundle 复用已有 OCR bundle）
paperforge-trans translate paper.pdf --output out --from en --to zh --events --cancel-stdin

# 4. 复用已有 bundle 并输出紧凑标准缓存（供后续零网络瞬时重渲染）
paperforge-trans translate paper.pdf --bundle path/to/ocr_bundle --output out --cache-out out/cache.json --events

# 5. 零网络本地重渲染（支持 --font-preset 切换字体，或 --stdout 直接输出 %PDF- 字节流）
paperforge-trans render paper.pdf -b path/to/ocr_bundle --cache out/cache.json -o out/rendered.pdf --font-preset editorial_serif --json

# 6. 云端 OpenAI 兼容服务（通过环境变量传入密钥）
$env:PAPERFORGE_TRANS_BASE_URL = "https://api.openai.com/v1"
$env:PAPERFORGE_TRANS_MODEL = "gpt-4o-mini"
$env:PAPERFORGE_TRANS_API_KEY = "sk-..."
paperforge-trans translate paper.pdf --output out
```

**OCR 提供商、凭证与状态归属 `PaperForge-ocr`**：`paperforge-trans` 只透传 `--ocr-provider` / `--ocr-config` / `--ocr-config-file`，不保存 OCR 凭证。请直接运行 `paperforge-ocr-rs providers --json` / `paperforge-ocr-rs doctor --json` 查看 OCR 凭证环境变量（如 `PADDLEOCR_API_TOKEN`、`MINERU_API_KEY`）与就绪状态。

自动化 / 无头配置详见 [INSTALLATION.md](INSTALLATION.md)。

## 从源码构建与验证

需要 Rust 1.89+（`Cargo.toml` 直接通过 Git tag 依赖 `PaperForge-sdk@v0.3.1`，本地联调可在 `.cargo/config.toml` 中按需配置 `[patch]`）：

```bash
# 下载测试/打包字体（一次性）
python scripts/fetch_fonts.py --outdir build/fonts

# 格式化、Lint、测试与发布构建
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked

# 构建便携发行包（无需 PyInstaller / Python OCR）
cargo run --manifest-path packager/Cargo.toml --release --locked -- \
  --fonts-dir build/fonts --pdfium build/pdfium --outdir dist-desktop
```

## 文档索引

- [INSTALLATION.md](INSTALLATION.md) — 安装、无头自动化配置、故障排查与打包说明
- [docs/SDK.md](docs/SDK.md) — `PaperForge-sdk v0.3.1` / Protocol `0.1.0` 外部契约与强制修改规则
- [docs/INTEGRATION.md](docs/INTEGRATION.md) — CLI 选项、`translation.json` / `layout.json` 与宿主集成契约
- [docs/LAYOUT_ENGINE_DESIGN.md](docs/LAYOUT_ENGINE_DESIGN.md) — 统一动态排版引擎架构设计
- [AGENTS.md](AGENTS.md) — Agent 与开发者操作规范
- [CHANGELOG.md](CHANGELOG.md) — 版本变更记录
- [gui/README.md](gui/README.md) — 实验性 Rune GUI 说明（不随 Release 发布）

## License

[Apache-2.0](LICENSE)
