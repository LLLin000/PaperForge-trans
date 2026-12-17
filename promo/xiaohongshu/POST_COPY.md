# 小红书发帖文案（PaperForge-trans v0.1.0）

## 配图顺序（`promo/xiaohongshu/` · 瑞士建筑画册风 · 4320×5760）

1. `01_cover.png` — Attention 原文与中文译后页面对照；版式、图表公式、双栏与 API 配置
2. `02_layout.png` — 锚点流与正文流：图表占位、跨页阅读、图注关联
3. `03_figures_formulas.png` — MedSAM 原文与译后实页；图表保留、公式边界与图注
4. `04_typography_roles.png` — Swin Transformer 译后页与正文、标题、图注角色处理
5. `05_performance_providers.png` — 四份真实本地运行的阶段耗时、OCR 与翻译接口、能力边界
6. `06_teaser.png` — CLI 工具链、首次配置 TUI 向导、配置持久化、跨平台 Release 与开源地址

## 选定标题

`把顶刊 PDF 原位翻译成中文，版式保持原样`

## 正文（直接复制）

读英文论文时，最麻烦的往往不是“翻译一句话”，而是翻完之后图表跑了、双栏顺序乱了，想对照原文还得来回切文件。

所以我做了 PaperForge-trans：一个 CLI 论文 PDF 翻译工具。首次运行 `paperforge-trans setup` 会启动交互式 TUI 向导：测试 OpenAI-compatible 翻译 API，配置 OCR 版式解析，并把配置保存到本机；之后用 `paperforge-trans translate paper.pdf --output out` 一条命令即可翻译。它接收上游 OCR 结果，按页面结构组织标题、正文、图注等内容，再生成中文译后页面。图表和公式尽量留在原来的视觉位置，方便边读边对照。

这组图用的是仓库里的真实论文样本和真实运行产物：Attention、MedSAM、Swin Transformer、AlphaFold 2。不是效果分数，也不是统一硬件基准；只是展示实际生成的页面和当次记录的耗时。

图 5 的四次本地记录使用 Ollama 提供的 Hy-MT2 1.8B Q4 翻译：
- Attention：46 个文本单元，翻译约 40.3 秒，总计约 41.9 秒。
- MedSAM：20 个文本单元，翻译约 45.9 秒，总计约 46.9 秒。
- Swin Transformer：44 个文本单元，总计约 66.3 秒。
- AlphaFold 2：35 个文本单元，总计约 61.4 秒。

耗时来自各自 `translation.json` 的单次本地运行记录，硬件、服务状态、文本量都会影响结果，不应当作跨设备速度承诺。翻译调用走统一的 OpenAI-compatible API；本地 Ollama 示例不需要 API key。首次配置向导会展示服务方官方入口：Ollama 下载与模型库（https://ollama.com/download、https://ollama.com/search）；PaddleOCR 服务与 Access Token（https://aistudio.baidu.com/paddleocr/task、https://aistudio.baidu.com/account/accessToken）；MinerU API Token 与文档（https://mineru.net/apiManage/token、https://mineru.net/apiManage/docs）。OCR 侧可接 PaddleOCR、MinerU 本地或 MinerU Tasks API。

这里还有一个其他 PDF 翻译工具很难自然做到的点：**跨栏/跨页图注合并**。PaperForge-ocr 会给出图/表资产、图注 owner、章节树和图内文字保护；PaperForge-trans 用这些信息把图注绑定到同一张图，续写图注合并成一个翻译单元，再锚定回原图区域，而不是按页按块各翻各的。图表位置不动，正文按栏流动，图注不会被正文挤走。

边界也说清楚：识别结果取决于上游 OCR；复杂公式的 Unicode 重建不等于完整 LaTeX 源码恢复，建议对照原文核查。版式与跨页阅读会受 PDF 本身结构影响，图表保留也不代表每篇论文都能做到像素级一致。图里的页面是实际输出，不是人工修图后的效果图。

PaperForge-trans v0.1.0 已开源，Apache-2.0。它是 PaperForge-ocr 之后的下游翻译工具；CLI Release 面向 Windows、macOS、Linux。GitHub 搜 `LLLin000/PaperForge-trans` 可以找到项目。

#论文阅读 #科研工具 #PDF翻译 #开源项目 #PaperForge

## 评论区补充

耗时取自仓库 `.tmp_final_* / translation.json`，阶段时间包括各运行自身的任务量差异，不是模型横向 benchmark。遇到版式复杂、译后不理想的公开论文，也欢迎带上 OCR 来源和复现步骤提 Issue。

## 与 PaperForge-ocr 置顶帖衔接

PaperForge-trans 是论文结构解析之后的翻译环节；之前分享的 PaperForge-ocr 负责把 OCR 文本重建成文献结构。两者分工不同，OCR 的准确度仍由上游识别器决定。
