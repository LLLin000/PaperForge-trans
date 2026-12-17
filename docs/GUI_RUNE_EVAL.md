# Rune GUI 选型与架构

**评估日期：2026-12-17。** 结论：`PaperForge-trans` 桌面端使用 **Rune**（[`anomalyco/rune`](https://github.com/anomalyco/rune)）原生 GPU UI 框架，配合官方 `rune-kit` 组件；引擎继续以 Python 子进程 + `--events` JSONL / `translation.json` 为稳定契约。

> 纠正：此前评估把 Rune 误认成 `rune-rs/rune`（嵌入式脚本语言 0.14.2），因此建议保留 `egui`。实际上 `anomalyco/rune` 是自带渲染器、布局、字体与弹簧动画的 Rust UI 框架，有完整官方示例与 headless 检查工具，适合本项目的原生桌面前端。

## 实际使用版本与入口

- 依赖：`rune = { git = "https://github.com/anomalyco/rune", rev = "f9df866a8c54711daceaa5c5e51b19034071d06f" }`，`rune-kit` 同 revision、`default-features = false`（`gui/Cargo.toml`）。
- Rune 目前为 pre-release，官方建议固定 `dev` revision；升级时同步更新 `Cargo.lock` 与 `gui/Cargo.toml` 中的 pin。
- 官方参考示例（已实际对照源码）：`examples/hello`（`AppSpec` + `view` + `poll`）、`examples/drop-files`（`on_drop_files` / `Tx::open_file` / `open_folder`）、`examples/settings`（`task::spawn` / `ColorScheme` / 组件）、`examples/todo`（滚动与状态列表）、`examples/live-values`（后台线程 + `Live`）。
- 官方能力文档：`crates/rune/README.md`、`crates/rune-kit/README.md`。

## 为什么适合本项目

- **原生桌面体验**：Rune 自绘 GPU 渲染，不需要 WebView；原生文件选择器（`Tx::open_file` / `open_folder`）、文件拖放（`on_drop_files` / `on_drop_hover`）、剪贴板与无障碍语义（`role` / `label` / `focusable`）。
- **官方组件库**：`rune-kit` 提供 `Button`、`IconButton`、`SegmentedControl`、`TextInput`、`Field`、`Dialog`、`Callout`、`Progress`、`Loader` 等完整状态（hover / press / focus / disabled），不需要从零造控件。
- **headless 检查**：`--snap`、`--tree`、`--script` 可无窗口渲染指定场景、导出元素树并回放点击，用于截图回归和真实交互验证（本次已用 `--script` 点击「开始翻译」跑通 Mock 端到端）。
- **Windows 注意点**：Rune debug 构建的 headless 运行可能超过 Windows 主线程默认 1 MiB 栈；`gui/build.rs` 为 MSVC 目标加 `/STACK:8388608`。

## 架构

```text
PDF → PaperForge-ocr OCR → <output>/ocr_bundle (L1/L2/L4)
        │
Python engine (paperforge_trans CLI --events; cached bundle skips OCR)
        │ JSONL when OCR runs: ocr_start / ocr_progress / ocr_done, then:
        │        layout_done / translate_start / translate_progress / translated /
        │        typeset_done / composed / previews_done / artifacts_written
        ▼
Rune State  ── poll() drains channel; background thread forwards events + wakes UI
        │
        ├─ welcome  : 拖入/选择 PDF → 输出目录/目标语言/引擎 → 开始（不选 bundle）
        ├─ running  : OCR 实际运行时先显示 OCR 进度，随后版式/翻译/重排/合成/预览 + 批次进度、ETA、停止
        ├─ result   : 页面预览、缩略图、键盘翻页/缩放、打开 PDF/目录、结果概览
        └─ dialogs  : 设置（模型/密钥/路径/主题/高级）与运行详情（阶段耗时 + 日志）
```

- **状态**：`gui/src/app.rs` 的 `State` 持有设置、运行阶段、进度、预览 `Image`、日志与事件通道。
- **事件桥**：`gui/src/engine.rs` 启动 Python 子进程（`--cancel-stdin`）；后台线程读取 `Runner.events`，经 `mpsc::Sender` 投递给 UI 并调用 Rune `Waker`；`poll()` 每 250ms 醒一次以刷新计时与 ETA。点击停止时先向子进程 stdin 写 `cancel`，等待其优雅退出（远端可取消的作业会发取消请求），超时后才强制结束。
- **设置**：`gui/src/settings.rs` 推导 `<stem>_translated` 输出目录、管理最近项目与持久化；不扫描或要求用户选择 `*_bundle`。翻译 API 是单一 OpenAI 兼容界面：API 地址（默认本机 Ollama `/v1`）、模型、API Key（可选，本地留空；仅会话传递、不落盘）；旧版 `ollama` 配置会自动迁移。OCR provider 的 API/适配由 PaperForge-ocr 管理；GUI 可在当前会话将 PaddleOCR token（`PADDLEOCR_ACCESS_TOKEN` 或 `PADDLEOCR_API_TOKEN`）或 MinerU 云端 token（`MINERU_API_KEY`）传给子进程，也可由启动环境提供这些变量，不落盘。headless 场景不写用户配置。细节见 [PaperForge-ocr OCR provider research](../../PaperForge-ocr/docs/OCR_PROVIDER_RESEARCH.md)。
- **图片**：`ImageCache::load_scaled` 异步解码 PNG 预览，`Image::pixels` / `pixels_fit` 绘制；缩略图使用 `pixels` 填满近等比例框。
- **主题与图标**：`gui/src/theme.rs` 从 Rune `Kit` 派生暖纸张/深青编辑风格；`gui/src/icons.rs` 使用 Rune `Icon` SVG 定义一套一致的线性图标。

## 与引擎的边界（保持不变）

- GUI 只启动 `python -m paperforge_trans.cli translate ... --events`，不导入 Python 模块。
- 事件与产物契约见 `docs/INTEGRATION.md`；`translation.json.performance` 用于结果页概览和详情弹窗。
- 下游 PaperForge 宿主可直接消费同一 CLI/`translation.json`，与桌面 UI 解耦。

## 已执行的检查

- `cargo check`（无警告）、`cargo test`（10 项通过）。
- `--scene welcome/ready/running/result/settings/details/failure/dark/result4` headless 截图逐张检查。
- `--scene mock --script` 模拟点击「开始翻译」：实际调用 Python Mock 引擎，生成 `translated.pdf`/`translation.json`/预览，界面切换到「译文已完成」结果页。
- Python：`pytest` 全部通过（含 `translate_progress` 事件回归）、`ruff check` 通过。该摘要记录现有检查；OCR provider 行为由 PaperForge-ocr 实现与验证，trans 只消费其公共 API。

## 后续可做

- 用 Rune 的 `App::on_open_files` 支持系统“打开方式”关联 PDF。
- 预览页按缩略图按需解码（目前启动结果页时整组解码，页数很多时可改为懒加载）。
- 设置里增加 Ollama 连通性探测（当前失败时由运行页给出可操作提示）。
