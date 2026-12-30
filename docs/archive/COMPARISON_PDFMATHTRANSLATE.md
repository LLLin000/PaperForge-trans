# 能力对比：PaperForge-trans vs PDFMathTranslate（pdf2zh）

比较对象为 **PDFMathTranslate 2.0 / PDFMathTranslate-next + BabelDOC**；旧 `Byaidu/PDFMathTranslate` 的 README 已说明 2.0 迁往新仓库，但旧仓库仍有实验性更新。以下基于公开 README/文档、本地代码，以及 2026-12-17 同机实测。

## 对比表

| 维度 | PDFMathTranslate 2.0 / BabelDOC | PaperForge-trans |
|---|---|---|
| 核心流程与版面 | BabelDOC 将 PDF 解析为中间表示并重建输出；列出公式、图表、目录和批注保留，DocLayout-YOLO 做版面分析；支持双语 PDF（并排/交替页）；表格文字翻译为实验功能 | 消费 PaperForge-ocr 的 DocumentBundle（role/reading order/原生 span 几何）；推断分栏、通栏、图/表障碍；正文 flow 可跨栏/跨页，标题/摘要/图注 anchor 固定；图/表/公式原位 |
| 双栏、跨页、图注 | 支持版面分析与多种兼容性/短行选项；公开文档未给出与 PaperForge 相同的“正文连续 flow、图注 anchor 固定”契约 | 显式 flow/anchor 数据模型；图注按 owner 合并，脚注独立锚定 |
| 翻译服务 | 内置多种服务（OpenAI、OpenAICompatible、DeepSeek、阿里云、智谱、SiliconFlow 等），支持 QPS、worker 池和服务专属选项 | 统一 OpenAI 兼容 `/chat/completions`；云端兼容服务与本地 Ollama 共用一套接口；地址/模型/Key 可由配置、环境变量或参数覆盖 |
| OCR / 扫描件 | 有扫描检测、OCR mode / OCR workaround；不是外接结构化 OCR provider 矩阵 | 直接接入 PaperForge-ocr：PaddleOCR API、MinerU 本机 SDK/CLI、MinerU 云 API；产出结构化 DocumentBundle 供版面/角色/阅读顺序使用 |
| 字体、公式与排版 | 目标保持原 PDF 外观；自动/指定字体（serif/sans/script）；公式识别参数与偏移处理；语言覆盖更广 | CJK 字体回退、避头尾断行、上/下标、常见公式符号 Unicode 恢复、图注/脚注排版、全局缩字与溢出续页；中文正文两端对齐、标题居中、2 字符首行缩进；已知限制：彩底遮罩采样、复杂公式为 Unicode 重建 |
| 表格/图内文字/公式 | 默认保留图表；`--translate-table-text` 为实验选项 | 图/表/公式固定不覆盖；翻译图注/表注，不翻译表格内部文字或图内文字 |
| 缓存、并发、续跑、取消 | 默认翻译缓存可禁用；worker/QPS 可配；大文档分片；Python API 有进度事件和取消传播 | 内容寻址缓存（带 `cache_version`）；每个任务完成即落盘，失败/取消后可续跑；多线程并发；超长单元切分、输出校验重试、取消事件；OCR 取消透传（PaddleOCR 远端无取消端点） |
| 产物与集成接口 | 单语/双语 PDF；按页翻译；自动术语表；WebUI、CLI、Python async stream、Docker | 译文 PDF、`layout.json`、`translation.json`、预览图、缓存；JSON 含原文/译文、block IDs、译文行 bbox；CLI `--events` JSONL；Python `transform()` |
| 安装与发布 | PyPI/uv、Docker、Windows EXE、完整用户文档 | 跨平台 CLI 便携 zip（Windows/Linux/macOS）；`setup` 交互向导 + `setup --non-interactive --json` 无头配置 + `doctor`；`INSTALLATION.md` 面向 agent；配置权限 0600；当前不发 PyPI，GUI 不随 Release 发布 |

## 同机实测（2026-12-17）

测试对象：`PaperForge-ocr/build/promo_cache/attn_sub.pdf`（Attention Is All You Need，5 页），源语言 en → 目标 zh；翻译统一使用本机 Ollama `hy-mt2-translate:latest`（RTX 5060 Laptop，Windows）。OCR bundle 已缓存（我们的 OCR 阶段不计入；PaddleOCR 实测约 2 s）。pdf2zh 1.7.9 为兼容当前 numpy 2 打了 `np.fromstring`→`np.frombuffer` 一行补丁；BabelDOC 为 0.8.2（当前 PDFMathTranslate 引擎），首轮包含模型/字体下载。

| 工具 | 总耗时 | 说明 |
|---|---|---|
| **PaperForge-trans** | **约 19–22 s**（5 页，46 个翻译单元） | 翻译约 18–21 s；typography+typeset+compose 约 **0.45 s**；冷启动 Python 导入约 3 s；缓存命中/取消/输出校验重试可用 |
| pdf2zh 1.7.9 | 33.6 s | 4 线程翻译，包含 DocLayout-YOLO 版面推理与 PyMuPDF 重建 |
| BabelDOC 0.8.2（PDFMathTranslate 当前引擎） | 36.4 s（warm）；2m40s（首轮含下载） | 67 段翻译 + 自动术语抽取；`--skip-translation` 仅解析/排版仍需 31.5 s |

结论：在相同 PDF、相同本地翻译模型下，我们的端到端热路径约快 **1.6–1.9 倍**；去掉翻译后的版面/渲染阶段约 **0.45 s vs 31.5 s**（约 70 倍），因为我们复用结构化 OCR bundle + ReportLab overlay，而不是每次跑 DocLayout 模型并重绘整页。注意两者翻译请求粒度和自动术语抽取不同，这不是纯渲染微基准，但能代表用户实际等待时间。

### 全流程复核（含 OCR，2026-12-17 晚）

| 论文 | 页数 | 冷 OCR | 翻译 | 排版/合成 | 总计 | 结果 |
|---|---|---|---|---|---|---|
| Attention (attn_sub) | 5 | 3.1 s | 20.7 s | 0.45 s | **24.5 s** | 无泄漏/无溢出；标题居中、正文两端对齐、脚注翻译 |
| MedSAM (medsam_sub) | 4 | 58.0 s | 28.4 s | 0.77 s | **87.9 s** | OCR 主导耗时；修复作者块提示泄漏后，作者/单位保留英文，标题/摘要/正文/图注完整 |
| Swin (swin_sub) | 4 | 缓存 | 43.7 s | 0.98 s | **45.0 s** | 双栏、图、图注、脚注正常；1 次批回退，无泄漏/溢出 |
| AlphaFold (af2_sub) | 5 | 缓存 | 14.0 s | 1.26 s | **15.7 s** | 公式/图注正常；2 个单元回退原文（`Evoformer` 专名 + 1 个长图注），不再中断整个文档 |

结论：OCR 确实会计入时间，MedSAM 这类 4 页 5 MB 图像较多的论文 OCR 就占 58 s，此时我们可能比只做版面模型 + 文本层的 pdf2zh 更慢；不能笼统说全流程更快。准确率上，在当前样本上我们的结构保留（作者名、摘要标题、脚注、图注、双栏/图原位）和简体中文一致性更好，但这不是大规模基准，复杂公式/表格文字仍是 pdf2zh 更强；OCR 质量还取决于 PaddleOCR/MinerU。

复核发现并修复的问题：
- **提示词泄漏**：MedSAM 作者行被误判为正文后，模型把整段中文翻译指令输出成译文；现在检测指令泄漏、重试、剥离，仍失败时回退原文，且作者/单位行不再送入翻译。
- **正文误判为机构**：`segmentation foundation models` 误命中 `Foundation`；机构检测改为大小写敏感并补回归测试。
- **单块失败中断全文**：AF2 一个长图注连续输出无效时曾让整个任务失败；现在按单元回退原文并记录 `output_fallbacks`/warning，不缓存回退结果。
- **标题翻译不稳定**：标题使用最小系统提示 + 温度 0；Attention/MedSAM/AlphaFold 标题输出稳定且自然。
- **旧缓存复用**：缓存 key 升到 `cache_version=4`，避免复用泄漏/旧提示译文；缓存重跑约 3.7 s（29/30 cache hit）。
- **发布包缺文档**：packager 现在把 `INSTALLATION.md` 一起打进 Release zip。

### 视觉对比（同一页）

- **我们的输出**：标题居中且译为“注意力就是你所需的一切”；摘要标题/正文翻译完整；正文两端对齐 + 2 字符首行缩进 + 黑体小标题；作者名保持英文不乱断；脚注翻译；图/表/公式原位不动。
- **BabelDOC 输出**：正文两端对齐；标题译为“注意力就是你所需的一切”；但 `Abstract` 标题未翻译，作者名被部分翻译并出现换行断裂（“谷歌大脑”跨行），红色版权声明被翻译成中文，且无中文首行缩进。
- **pdf2zh 1.7.9 输出**：正文两端对齐，但标题居中、`Abstract` 居中；部分术语译为繁体（如“循環神經網絡”），脚注未翻译，arXiv 竖排页边文字被拆成乱码；作者名也被拆断。
- **仍需承认的差距**：BabelDOC 在双语 PDF、页范围、自动术语抽取、翻译服务数量、WebUI/Docker 上更成熟；我们的复杂公式是 Unicode 重建，表格内文字和图内文字默认不翻译。

### 翻译稳定性改进

- 输出校验重试（`PAPERFORGE_TRANS_OUTPUT_RETRIES` 默认 2，上限 5）：空输出、目标为中文但输出无中文、长段原样回显、公式占位符 `⟦MATHn⟧` 丢失、翻译指令泄漏都会带纠正提示重试；`finish_reason=length` 时自动把 `max_tokens` 翻倍重试一次（上限 16384）；仍无效时按单元回退原文并记录 `output_fallbacks`，不再中断整篇文档。
- 已有：HTTP 408/409/425/429/5xx/网络错误指数退避 + `Retry-After`；批翻译段数不匹配自动回退逐段翻译；无中文输出后处理重译；每个任务完成即保存缓存；取消事件贯穿 OCR/翻译/重试。
- 标题专用最小系统提示 + 逐词直译指令，避免模型把标题意译成“只需关注即可”。
- 缓存 key 增加 `cache_version`，提示词升级不会复用旧译文。

## 结论

- **我们的优势**：OCR 与版面解析分层清晰，直接复用 PaddleOCR/MinerU 的结构化产物；显式 flow/anchor 双流模型；行级 block→译文 bbox 映射方便 PaperForge 宿主定位；CLI 首次配置向导、取消、缓存续跑与 CJK 排版有针对性设计；同机实测速度更快，中文排版更符合中文学术阅读习惯。
- **pdf2zh 的优势**：用户入口和功能面更广（双语 PDF、WebUI、Docker、Windows EXE、大量翻译服务、术语表、页范围、异步 API）；开箱即用体验更成熟。
- **风险/差距**：翻译 provider 适配较少；暂无正式双语 PDF、WebUI、自动术语抽取、页范围、Docker；Rust 引擎已改为剥离匹配原文并叠加透明文本 overlay（不再使用白色遮罩）；复杂公式是 Unicode 重建而非完整 LaTeX；中文正文对齐/标题居中已补齐，但表格/图内文字仍不翻译。

## 建议借鉴顺序（保持 CLI-first）

1. **双语 PDF 导出**：先做交替页（原文页 + 译文页），复用现有翻译与 typeset 结果，不改 OCR/翻译核心。
2. **页范围翻译**：高价值 CLI 能力，确保页范围下 OCR bundle 与缓存可复用。
3. **术语表与 prompt 可配置**：现有 glossary JSON/角色提示基础上补 CSV/多术语表和显式 prompt 覆盖；自动术语抽取暂缓。
4. **provider adapter 插槽**：支持常见非 OpenAI-compatible 服务，保持配置/重试/并发在 provider 边界内。
5. **继续把 OCR 交给 PaperForge-ocr**：不复制 pdf2zh 的 PDF 内部 OCR/workaround。
6. **暂缓 WebUI/MCP/内置 GUI**：先巩固 CLI 与 artifact schema，按 PaperForge 宿主真实需求设计界面。

已落地（本轮）：中文正文两端对齐、标题居中、标题翻译提示、输出校验重试、缓存版本化、无头 `setup --non-interactive --json` 与 `INSTALLATION.md`。

## 来源

- https://github.com/Byaidu/PDFMathTranslate#updates
- https://github.com/PDFMathTranslate/PDFMathTranslate-next
- https://github.com/funstory-ai/BabelDOC
- https://pdf2zh-next.com/advanced/advanced.html
- https://pdf2zh-next.com/advanced/Documentation-of-Translation-Services.html
- https://pdf2zh-next.com/advanced/API/python.html
