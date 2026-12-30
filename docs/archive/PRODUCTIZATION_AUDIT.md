# PaperForge-trans 产品化审计（v0.1.4，Rust 发行链路）

面向“第三方拿到就能安装、独立运行”的审计与处理结果。证据来自 `src/`、`gui/`、打包与发布脚本以及独立只读审计。

## 发布形态

- 发布形态：CLI-only。GitHub Releases 提供 Windows x86_64、Linux x86_64、macOS arm64、macOS x86_64 的便携 `.zip`，内含 Rust `paperforge-trans` 二进制、冻结的 PaperForge-ocr sidecar（`ocr/`）、平台 Pdfium 库、Noto Serif/Sans SC 与 DejaVu 字体/许可。
- 首次配置：`paperforge-trans setup` 交互式终端向导（仅配置并测试翻译 API，并显示 Ollama 官方链接；OCR 提供商与凭据由 `PaperForge-ocr` 管理，通过 `--ocr-provider` / `--ocr-config-file` 透传）；配置持久化到系统标准目录，优先级为命令行 > 环境变量 > 配置文件 > 默认值。
- 当前不发布 PyPI / wheel；独立 Rune GUI 保留为实验代码，不随 Release 发布，后续接入 PaperForge 时重新设计。
- 构建入口：先 `cargo build --release --locked` 构建 Rust 二进制，再由 `packager/`（Rust：冻结 OCR sidecar、收集 Pdfium/字体/许可、zip、`--version`/`doctor`/mock 翻译预览冒烟）打包；CI 与 Release 见 `.github/workflows/`。

## 阻塞 / 主要问题与状态

| 级别 | 问题 | 状态 |
|---|---|---|
| P0 | `paperforge-ocr` 尚未在 PyPI 发布，`pip install paperforge-trans` 无法直接解析依赖 | 已决策：暂不发 PyPI，发行只提供自包含 CLI 包；源码开发用 `pip install -e` 安装两个仓库 |
| P1 | 复用不同 PDF 的 OCR bundle（默认 `<out>/ocr_bundle`）会套错版面 | 已修：`trans_source.json` 记录源 PDF SHA-256 + 大小；自动模式改用带指纹后缀的目录，显式 `--bundle` 不匹配直接报错（无指纹的旧 bundle 仍向后兼容复用） |
| P1 | OCR token 在 PaddleOCR / MinerU 之间切换时串用 | 已修：切换 provider 清空并按新 provider 环境变量回填 token |
| P1 | 全新用户按 `--provider mock` 快速开始仍被 PaddleOCR 凭据拦住 | 已在 README 明确说明 mock 仅跳过翻译、首次 OCR 仍需凭据或 `--bundle`；`doctor` 增加 `ready_to_translate` 与警告 |
| P1 | `doctor` 全绿但实际无法翻译 | 已改：区分基础依赖 `ok` 与 `ready_to_translate`；报告 OCR 凭据、翻译端点/Key、输出目录可写性与实际字体来源。未做网络连通性探测 |
| P1 | GUI “MinerU 本机”失败时错误不可操作 | 已改：GUI 给出中文安装/切换 provider 提示；OCR 侧错误不再建议无关的 preparsed 输入 |
| P1 | 密钥随子进程/本地 MinerU 泄漏 | 已改：GUI 通过会话环境传递 Key；本地 MinerU 子进程剥离 `PADDLEOCR_*`、`PAPERFORGE_TRANS_*`、`OPENAI_API_KEY`、`MINERU_API_KEY` 及 `*_TOKEN` 等。GUI 开发参数 `--api-key` 仍在（会进入进程参数），发行使用设置页/环境变量 |
| P1 | 发布包依赖系统 Python、Windows 控制台编码问题 | 已改：主 CLI 为 Rust 二进制，OCR sidecar 由 PyInstaller 冻结并随包分发，不依赖系统 Python；用户机器无需安装 Python。Python 参考 CLI 的 UTF-8 处理继续保留用于基线。 |
| P1 | macOS/Linux 缺少系统 CJK 字体、目标英文仍强制中文字体 | 已改：桌面包内置字体并通过 `PAPERFORGE_TRANS_FONT_DIR` 自动发现；非 CJK 目标允许 Latin 回退 |
| P1 | 输入路径校验晚、浪费 OCR/翻译调用 | 已改：开始前校验 PDF 可读、`%PDF-`、输出目录可写；路径 `expanduser`，术语表 `utf-8-sig` |
| P2 | GUI 未知参数吞掉后续 flag、页数提示错误 | 已修（`--settle --pdf ...` 测试与“前 2 页”文案） |
| P2 | 设置写入非原子、macOS 路径不原生 | 已改：临时文件 + rename；macOS 使用 `~/Library/Application Support`。保存失败仍不是阻塞式提示 |
| P2 | 默认输出目录不可写 | 已改：自动输出检测可写性并在必要时回退到用户目录，运行前也会报可写错误 |
| P2 | GUI/CLI 名称、字体许可、旧文档 | 已改：发行包为 CLI-only 的 `paperforge-trans(.exe)`；字体许可与 OCR LICENSE 随包；README/gui README 重写 |
| P0 | Rust 发行链路未切到新引擎，独立二进制缺 OCR/Pdfium | 已修：packager 打包 Rust 二进制 + `ocr/` sidecar + 根目录 Pdfium；release workflow 先 `cargo test/build`，packager 冒烟 `doctor --json` 与 mock 翻译/预览 |
| P1 | `doctor` 在缺 OCR/Pdfium 时仍可能报告可翻译 | 已修：`ok` 纳入 OCR 运行时、CJK 字体、Pdfium；`ready_to_translate` 以 `ok` 为前提；共享 sidecar 查找 |
| P1 | SDK 密钥走命令行、自动 OCR 改名后 bundle 路径不一致 | 已修：SDK `api_key` 改走 `PAPERFORGE_TRANS_API_KEY` 环境变量；`translation.json` 输出真实 `bundle_dir`，SDK 优先读取 |

## 仍需外部条件 / 后续项

- 正式代码签名：Windows Authenticode 需要证书；当前 CLI zip 未签名，Windows 可能触发 SmartScreen。
- PyPI 发布：当前流程已移除 wheel/PyPI job；以后如需发布，可恢复独立发布工作流。
- 真实 MinerU 云端 API 回归：需要 `MINERU_API_KEY` 在 `PaperForge-ocr` 仓库环境中执行端到端验证。
- PaddleOCR 官方无远端取消端点，取消只停止本地轮询。
- 自动更新器/安装器（MSI/DMG）未包含；当前为便携归档。
- 已改为透明 overlay + 内容流剥离匹配原文；复杂公式为 Unicode 重建而非完整 LaTeX 恢复。
