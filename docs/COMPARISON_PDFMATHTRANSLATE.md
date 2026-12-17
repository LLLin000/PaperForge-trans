# 能力对比：PaperForge-trans vs PDFMathTranslate（pdf2zh）

比较对象为 **PDFMathTranslate 2.0 / PDFMathTranslate-next + BabelDOC**；旧 `Byaidu/PDFMathTranslate` 的 README 已说明 2.0 迁往新仓库，但旧仓库仍有实验性更新。以下基于公开 README/文档与本地代码，不包含同一批 PDF 的视觉/翻译质量基准。

## 对比表

| 维度 | PDFMathTranslate 2.0 / BabelDOC | PaperForge-trans |
|---|---|---|
| 核心流程与版面 | BabelDOC 将 PDF 解析为中间表示并重建输出；列出公式、图表、目录和批注保留，DocLayout-YOLO 做版面分析；支持双语 PDF（并排/交替页）；表格文字翻译为实验功能 | 消费 PaperForge-ocr 的 DocumentBundle（role/reading order/原生 span 几何）；推断分栏、通栏、图/表障碍；正文 flow 可跨栏/跨页，标题/摘要/图注 anchor 固定；图/表/公式原位 |
| 双栏、跨页、图注 | 支持版面分析与多种兼容性/短行选项；公开文档未给出与 PaperForge 相同的“正文连续 flow、图注 anchor 固定”契约 | 显式 flow/anchor 数据模型；图注按 owner 合并，脚注独立锚定 |
| 翻译服务 | 内置多种服务（OpenAI、OpenAICompatible、DeepSeek、阿里云、智谱、SiliconFlow 等），支持 QPS、worker 池和服务专属选项 | 统一 OpenAI 兼容 `/chat/completions`；云端兼容服务与本地 Ollama 共用一套接口；地址/模型/Key 可由配置、环境变量或参数覆盖 |
| OCR / 扫描件 | 有扫描检测、OCR mode / OCR workaround；不是外接结构化 OCR provider 矩阵 | 直接接入 PaperForge-ocr：PaddleOCR API、MinerU 本机 SDK/CLI、MinerU 云 API；产出结构化 DocumentBundle 供版面/角色/阅读顺序使用 |
| 字体、公式与排版 | 目标保持原 PDF 外观；自动/指定字体（serif/sans/script）；公式识别参数与偏移处理；语言覆盖更广 | CJK 字体回退、避头尾断行、上/下标、常见公式符号 Unicode 恢复、图注/脚注排版、全局缩字与溢出续页；已知限制：左对齐、彩底遮罩采样 |
| 表格/图内文字/公式 | 默认保留图表；`--translate-table-text` 为实验选项 | 图/表/公式固定不覆盖；翻译图注/表注，不翻译表格内部文字或图内文字 |
| 缓存、并发、续跑、取消 | 默认翻译缓存可禁用；worker/QPS 可配；大文档分片；Python API 有进度事件和取消传播 | 内容寻址缓存；每个任务完成即落盘，失败/取消后可续跑；多线程并发；超长单元切分、重试、取消事件；OCR 取消透传（PaddleOCR 远端无取消端点） |
| 产物与集成接口 | 单语/双语 PDF；按页翻译；自动术语表；WebUI、CLI、Python async stream、Docker | 译文 PDF、`layout.json`、`translation.json`、预览图、缓存；JSON 含原文/译文、block IDs、译文行 bbox；CLI `--events` JSONL；Python `transform()` |
| 安装与发布 | PyPI/uv、Docker、Windows EXE、完整用户文档 | 跨平台 CLI 便携 zip（Windows/Linux/macOS）；`setup` 交互向导 + `doctor`；配置权限 0600；当前不发 PyPI，GUI 不随 Release 发布 |

## 结论

- **我们的优势**：OCR 与版面解析分层清晰，直接复用 PaddleOCR/MinerU 的结构化产物；显式 flow/anchor 双流模型；行级 block→译文 bbox 映射方便 PaperForge 宿主定位；CLI 首次配置向导、取消、缓存续跑与 CJK 排版有针对性设计。
- **pdf2zh 的优势**：用户入口和功能面更广（双语 PDF、WebUI、Docker、Windows EXE、大量翻译服务、术语表、页范围、异步 API）；开箱即用体验更成熟。
- **风险/差距**：翻译 provider 适配较少；暂无正式双语 PDF、WebUI、自动术语抽取、页范围、Docker；PDF 覆盖用白色遮罩，文本抽取仍可能搜到英文；复杂公式是 Unicode 重建而非完整 LaTeX。

## 建议借鉴顺序（保持 CLI-first）

1. **双语 PDF 导出**：先做交替页（原文页 + 译文页），复用现有翻译与 typeset 结果，不改 OCR/翻译核心。
2. **页范围翻译**：高价值 CLI 能力，确保页范围下 OCR bundle 与缓存可复用。
3. **术语表与 prompt 可配置**：现有 glossary JSON/角色提示基础上补 CSV/多术语表和显式 prompt 覆盖；自动术语抽取暂缓。
4. **provider adapter 插槽**：支持常见非 OpenAI-compatible 服务，保持配置/重试/并发在 provider 边界内。
5. **继续把 OCR 交给 PaperForge-ocr**：不复制 pdf2zh 的 PDF 内部 OCR/workaround。
6. **暂缓 WebUI/MCP/内置 GUI**：先巩固 CLI 与 artifact schema，按 PaperForge 宿主真实需求设计界面。

## 来源

- https://github.com/Byaidu/PDFMathTranslate#updates
- https://github.com/PDFMathTranslate/PDFMathTranslate-next
- https://github.com/funstory-ai/BabelDOC
- https://pdf2zh-next.com/advanced/advanced.html
- https://pdf2zh-next.com/advanced/Documentation-of-Translation-Services.html
- https://pdf2zh-next.com/advanced/API/python.html
