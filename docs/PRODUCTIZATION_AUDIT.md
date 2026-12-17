# PaperForge-trans 产品化审计（v0.1.0）

面向“第三方拿到就能安装、独立运行”的审计与处理结果。证据来自 `src/`、`gui/`、打包与发布脚本以及独立只读审计。

## 发布形态

- 桌面端：GitHub Releases 提供 Windows x86_64、Linux x86_64、macOS arm64、macOS x86_64 的便携 `.zip`，内含 Rune GUI、PyInstaller 独立 CLI、Noto Serif/Sans SC 与 DejaVu 字体及许可。
- CLI：同一 Release 提供 `paperforge_ocr-*.whl` 与 `paperforge_trans-*.whl`；PyPI 发布通过手动 workflow 开关。
- 构建入口：`scripts/fetch_fonts.py`、`scripts/build_desktop.py`、`scripts/build_wheel.py`；CI 与 Release 见 `.github/workflows/`。

## 阻塞 / 主要问题与状态

| 级别 | 问题 | 状态 |
|---|---|---|
| P0 | `paperforge-ocr` 尚未在 PyPI 发布，`pip install paperforge-trans` 无法直接解析依赖 | 已缓解：Release 同时附带两个 wheel，桌面包完全自包含；PyPI 发布保留手动触发，正式发布前仍需执行 |
| P1 | 复用不同 PDF 的 OCR bundle（默认 `<out>/ocr_bundle`）会套错版面 | 已修：`trans_source.json` 记录源 PDF SHA-256 + 大小；自动模式改用带指纹后缀的目录，显式 `--bundle` 不匹配直接报错（无指纹的旧 bundle 仍向后兼容复用） |
| P1 | OCR token 在 PaddleOCR / MinerU 之间切换时串用 | 已修：切换 provider 清空并按新 provider 环境变量回填 token |
| P1 | 全新用户按 `--provider mock` 快速开始仍被 PaddleOCR 凭据拦住 | 已在 README 明确说明 mock 仅跳过翻译、首次 OCR 仍需凭据或 `--bundle`；`doctor` 增加 `ready_to_translate` 与警告 |
| P1 | `doctor` 全绿但实际无法翻译 | 已改：区分基础依赖 `ok` 与 `ready_to_translate`；报告 OCR 凭据、翻译端点/Key、输出目录可写性与实际字体来源。未做网络连通性探测 |
| P1 | GUI “MinerU 本机”失败时错误不可操作 | 已改：GUI 给出中文安装/切换 provider 提示；OCR 侧错误不再建议无关的 preparsed 输入 |
| P1 | 密钥随子进程/本地 MinerU 泄漏 | 已改：GUI 通过会话环境传递 Key；本地 MinerU 子进程剥离 `PADDLEOCR_*`、`PAPERFORGE_TRANS_*`、`OPENAI_API_KEY`、`MINERU_API_KEY` 及 `*_TOKEN` 等。GUI 开发参数 `--api-key` 仍在（会进入进程参数），发行使用设置页/环境变量 |
| P1 | 桌面包依赖系统 Python、Windows 控制台乱码/闪窗 | 已改：GUI 自动定位同包 `paperforge-trans-cli`；子进程强制 `PYTHONUTF8=1` / UTF-8 IO；Windows 隐藏子进程控制台与 release GUI 控制台 |
| P1 | macOS/Linux 缺少系统 CJK 字体、目标英文仍强制中文字体 | 已改：桌面包内置字体并通过 `PAPERFORGE_TRANS_FONT_DIR` 自动发现；非 CJK 目标允许 Latin 回退 |
| P1 | 输入路径校验晚、浪费 OCR/翻译调用 | 已改：开始前校验 PDF 可读、`%PDF-`、输出目录可写；路径 `expanduser`，术语表 `utf-8-sig` |
| P2 | GUI 未知参数吞掉后续 flag、页数提示错误 | 已修（`--settle --pdf ...` 测试与“前 2 页”文案） |
| P2 | 设置写入非原子、macOS 路径不原生 | 已改：临时文件 + rename；macOS 使用 `~/Library/Application Support`。保存失败仍不是阻塞式提示 |
| P2 | 默认输出目录不可写 | 已改：自动输出检测可写性并在必要时回退到用户目录，运行前也会报可写错误 |
| P2 | GUI/CLI 名称、字体许可、旧文档 | 已改：桌面包 GUI 为 `paperforge-trans`、CLI 为 `paperforge-trans-cli`；字体许可与 OCR LICENSE 随包；README/gui README 重写 |

## 仍需外部条件 / 后续项

- 正式代码签名：Windows Authenticode 与 macOS Developer ID + notarization 需要证书/账号；当前 macOS 仅 ad-hoc 签名，Windows 可能触发 SmartScreen。
- PyPI 首次发布：需要配置 Trusted Publishing 后运行 `workflow_dispatch`（`publish_pypi=true`）。
- 真实 MinerU 云端 API 回归：需要 `MINERU_API_KEY` 并运行 `PAPERFORGE_LIVE_MINERU=1 pytest tests/test_mineru_live.py`。
- PaddleOCR 官方无远端取消端点，取消只停止本地轮询。
- 自动更新器/安装器（MSI/DMG）未包含；当前为便携归档。
- 阶段 1 仍以白色遮罩覆盖原文（文本抽取可能仍检出英文）；复杂公式为 Unicode 重建而非完整 LaTeX 恢复。
