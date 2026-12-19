> **实现状态（v0.2.0）**：生产引擎与 CLI 已迁移到 Rust（`rust/`，Cargo）。Rust 引擎用 `lopdf` 剥离原文本、`printpdf` 生成透明 overlay 合并，`pdfium-render`/捆绑 Pdfium 渲染预览；OCR 仍由 PaperForge-ocr 负责（发行包内置 `ocr/` sidecar）。下文保留 Python 参考实现期的设计记录；涉及 Python/ReportLab/pypdfium2 的段落仅作基线说明。

# PaperForge-trans 设计：版式保持的论文翻译

本文回答两个问题：**在版式被完全理解的前提下，怎样翻译才能保持论文版式、又不受原文 block 框的束缚**；以及对应的工程分层、性能与依赖路线。入口流程为 PDF → PaperForge-ocr OCR → bundle（L1/L2/L4）→ 翻译 → typeset → compose；GUI 只选择 PDF，已有有效 bundle 会复用。

## 1. 结论先行：版式骨架 + 双流重排

不要做“逐 block 原地替换”。正确抽象是把 PDF 拆成两类对象：

1. **固定视觉对象（anchor / float）**：图、表、公式、图内文字、页眉页脚等。它们的位置、尺寸、矢量内容永不移动。
2. **文字区域（flow region）**：由原版式推出来的“栏段矩形”。正文按阅读顺序在这些矩形里像排版引擎一样流动：
   - 双栏仍是双栏，左栏 → 右栏 → 下一页左栏；
   - 段落允许跨栏、跨页续排，不要求每一句都落在原 block 的 bbox 内；
   - 标题、摘要、图注是“锚定文字”（anchor unit），留在自己的区域里，用有界缩字适配（shrink-to-fit），既不挤占正文，也不会被正文溢出吞掉。

这解决了中英长度差的核心矛盾：**版面约束是区域级的（栏宽、栏段高度、图的位置），不是 block 级的**。原文 block 只是“这里原来有文字”的证据，不是目标文字的牢笼。

实测（PaperForge-ocr 的 `medsam_bundle` + 9 页 PDF，mock provider，含 2 页预览渲染）：**端到端约 1.0 s**，9 页保持原页数、图位置不变、双栏重排成功。

## 2. 版式理解：以 L2 几何证据为真源

`PaperForge-trans` 不复制 OCR/Layout 引擎，只消费 `PaperForge-ocr` 的 `DocumentBundle`：

| 来源 | 用途 |
|---|---|
| `derived/resolved_document.json` | L4 role、reading_order、图/表归属 |
| `derived/blocks.structured.jsonl` | provider 文本回退、span 字号 |
| `evidence/document_evidence.json` | **L2 PDF 原生 span 文本、精确 bbox、字号**（几何与文本真源） |

上游 bundle 里发现过三类真实问题，`bundle.py` 做了带 warning 的适配：

- **provider 跨栏合并文本**：例如 `p2_b6` 的 provider text 把右栏整段并进左栏 block（1778 字符 vs evidence 338 字符）。适配器按长度比（`[0.75, 1.35]`）判断，偏差大时改用 L2 evidence 文本并记录 warning。
- **L2 有文本但 L4 role=unknown**：`p2_b7` 有 32 个 L2 span（1446 字符）却是 `unknown` 且 text 为空。对“≥120 字符、≥2 行 span、非 URL、位于正文纵向区间”的 unknown 块提升为 `body_paragraph` 并记录 warning。真正的修复应回到 PaperForge-ocr 的 L4。
- **L2 span 切分噪声**：PDF 抽取会把 `fi` ligature、上标引用数字、行尾软连字符 `\x02` 拆成独立 span。适配器按**垂直中心聚类成行**、**按 x 排序**、小间距无空格拼接、软连字符跨行直连，并按字符数加权求字号（忽略上标字号）。
- **首页大字号标题被标成 `frontmatter_noise`**：页面 1 上字号 ≥ `max(14pt, 1.8×正文中位字号)` 的非空块提升为 `paper_title`。

这些恢复都会写入 `layout.json` / `translation.json` 的 `warnings`，便于上游回归修复后删除适配。

### 2.1 分栏识别

`infer_column_bands` 只用正文类 block（`body_paragraph` / `abstract_body` 等）：

1. 宽度 < 58% 正文内容宽度的块为“窄块候选”；
2. 按其 x 中心做间隔聚类；
3. 只有**垂直区间有重叠**的两个聚类才算并排栏（排除 URL、徽章、作者行等孤立窄块）；
4. 取包含块数最多的连通分量，得到每页栏带 `[(x0,x1), ...]`。

首页 abstract 这种宽块（>58% 内容宽）自动归为通栏。

### 2.2 流区（Frame）与障碍

- 同一栏内按 y 排序，纵向间隙 > `max(10pt, 2×中位字号)` 切成不同 run；
- 每个 run 形成一帧：x 取栏带（通栏块取自身 x 范围），y0 为首块顶部；
- 帧底 = 下方最近的障碍（所有其它 block/float，含未翻译的脚注、页眉页脚）的 `y0 - 4pt`，保证重排文字不压住图、表、脚注；
- 帧按 `(page, 最小 reading_order)` 排序，得到跨页阅读顺序。

### 2.3 翻译单元

- 正文段落：连续 `body_paragraph` 且前一段不以句末标点结尾时合并（跨栏/跨页 continuation，如 `p1_b12+p1_b13`、`p2_b6+p2_b7`、`p1_b15+p2_b2`），交给翻译器完整上下文；
- 标题/小标题、摘要、图注保持独立单元；跨栏拆开的图注不跨帧合并，避免破坏两栏图注布局；
- 最终单元顺序严格按 L4 `reading_order`。

## 3. 双流排版模型

`typeset.py` 将帧分成两个互不串流的池：

| 流 | 成员 | 行为 |
|---|---|---|
| **anchor stream** | 标题、摘要、图注（整帧只由这些 role 组成） | 每个单元绑定自己的区域；在 `[0.55, 1.0]`（摘要 `[0.65, 1.0]`）内缩字适配；不吞正文、不被正文吞；每单元结束前进到下一个 anchor 帧 |
| **flow stream** | 正文段落、栏内小标题 | 按帧顺序连续排版：段落可拆行跨帧、跨栏、跨页；帧内放不下时进入下一个 flow 帧，跳过 anchor 帧 |

为什么必须分开：实测把正文溢出流进图注帧，会把 `Fig. 1` 图注挤到下一页；反向让标题/摘要溢出进正文栏，会把正文整体推走。双流保证**图注永远贴着图、标题/摘要在原位、正文只在自己的栏里流动**。

### 3.1 长度差异处理策略（中英互译）

| 场景 | 现象 | 策略 |
|---|---|---|
| EN → ZH | 通常缩短（汉字 1em/字，英文平均 ~0.5em/字母），栏底留白变多 | 保持字号；不拉伸、不加无意义行距；允许栏底自然留白 |
| ZH → EN | 膨胀 1.2–1.6× | 先全局等比缩字 `FIT_SCALES = 1.0 → 0.85`（步长 0.03），找能放下全部 flow 内容的最大 scale；仍溢出则按文档主栏模板追加续页，正文继续流，图位置不动 |
| 标题/图注/摘要 | 局部膨胀会在区域底溢出 | 单元级 shrink-to-fit；不参与全局缩字，不换区域 |
| 段落跨栏 | 原文 block 边界与栏边界不同 | 合并翻译，排版时按帧宽重新断行；跨帧时对剩余文本重排（不是搬原行） |
| 混合 CJK / 拉丁 | 断行规则不同 | 逐字宽度度量（ReportLab TTFont metrics，与最终 PDF 完全一致）；CJK 逐字可断、拉丁按词断；避头尾标点（`，。！？）》` 不落行首，开括号不落行尾）；超宽 token 强制按字符切 |

缩字下限 0.85 是工程取舍：再小影响可读性，不如续页（续页是空白页模板，只排文字，不伪造图）。

### 3.2 中文排版与阅读舒适度（zh/ja/ko 目标）

参考中文学位论文排版规范与中文阅读实验，修正“换成中文像山寨版”的根因：

| 维度 | 规范/研究结论 | 本实现 |
|---|---|---|
| 正文字体 | 学术规范：中文正文宋体；西文/数字 Times New Roman；标题黑体 | 正文 `STSONG.TTF`（回退 Noto Serif SC / SimSun），标题 `msyhbd.ttc`/SimHei，西文/数字 `times.ttf`，标题西文 `timesbd.ttf`；不再用 UI 风格微软雅黑正文 |
| 字号 | 中文论文正文小四 12pt（单栏学位论文）；双栏期刊 9–10.5pt；阅读实验字号 0.6–1° 视角 | 正文下限 **9.0pt**（原 8.2pt 英文撑不住方块汉字），小标题 ≥9.2pt，图注 ≥8.0pt；全局缩放下限 0.85 |
| 行距 | 学位论文规范 1.5 倍；华文排版舒适性研究偏好行距 150–200% | 正文 **1.5×**，图注 1.45×，小标题 1.38×，标题 1.32× |
| 首行缩进 | 中文规范：首行缩进 2 个全角字符，段间不空行 | 正文每段首行缩进 **2em**，段后 0.5em；续排跨栏后不再缩进；摘要/图注/标题不缩进 |
| 标题层级 | 中文论文：标题黑体加粗、字号递增；段前留白 | 标题/小标题黑体独立字体；优先沿用源 PDF 字号，源字号不足以区分时按 `heading_level` 相对本文正文中位字号推导（1 级 1.30×、2 级 1.18×、3 级 1.08×、4 级 1.0×）；段前留白按层级 0.70/0.55/0.40/0.30em；标题/图注 shrink-to-fit 保底 0.72 |
| 断行/标点 | 避头尾、标点占一格、混排西文用 Times | 延续避头尾规则；CJK 与拉丁/希腊/数学符号分字体渲染（Times 覆盖 Greek/±/≤/×） |
| 上标/下标 | 引用编号、单位指数、变量下标必须真实缩小并位移 | 从 L2 span 字号/基线自动识别 `<sup>`/`<sub>`，翻译提示要求原样保留，排版以 0.64em、上移 0.34em / 下移 0.20em 绘制；行宽测量计入缩放字号 |
| 公式 | 行间公式保持矢量原样，不参与翻译 | `formula/equation/...` 角色永不擦除、不翻译，作为版式障碍；unknown 但在 L2 中呈公式特征的块提升为 `formula`；行内公式/符号经提示保留并由 Times 字体兜底 |

未做项：两端对齐（当前左对齐，避免伪加字距）；彩色底纹块采样；脚注/参考文献按需翻译。

### 3.3 行内公式保护、特殊字符与脚注

- **文本真源选择**：当 provider OCR 文本含 LaTeX 数学标记（`$...$` / `\frac` / `\sqrt`）且与 L2 证据长度比在 0.45–1.35 时，优先采用 provider 文本（保留 `$ \frac{1}{\sqrt{d_k}} $` 等结构），避免 L2 span 拼接把行内分数/取整符号拆成 `<sup>1</sup>` 或 `b...c`；无 LaTeX 时仍可用 L2 span 的 `<sup>/<sub>` 引用标记。
- **行内公式保护**：翻译前将 `$...$` / `$$...$$` / `\(...\)` / `\[...\]` 替换为 `⟦MATH0⟧` 占位符，并在提示中列出当前单元实际出现的占位符（避免模型与脚注编号混淆而重编号）；纯上/下标标记（`^{1-4}`/`^{*}`/`^4`）直接转成字面 `<sup>` 标签以更稳地保留；翻译后按占位符恢复，若模型仍重编号/把 `⟧` 写成 `⟩` 也能回填；避免小模型把 `$\frac{1}{\sqrt{d_k}}$` 丢失成 `1`。指标记录 `math_tokens` / `missing_math`。
- **LaTeX→富文本**：恢复时不再显示原始 TeX，而是转换为 Unicode + 富文本：`\frac`→`/`，`\sqrt`→`√`，上下标→`<sup>/<sub>`（嵌套上下标自动降级为 Unicode 上下标如 `M²`、`dₖ`），希腊字母/运算符/黑板体/花体/重音/取整符号等映射为 Unicode（如 `ℝ^{M²×d}`、`⌊M/2⌋`、`ẑ`）。
- **字形回退**：Typography 增加 math fallback 字体（Windows `cambria.ttc` / `segoeuib`，Linux DejaVu，mac Arial Unicode）。逐字符检查 `charToGlyph`，Times 缺字（如 `∈`、`⌊`、`⌋`）自动回退到 Cambria/宋体，避免 `□` 豆腐块；测量和绘制共用同一 `iter_styled_runs` 分字体 run。
- **脚注**：布局阶段把 `footnote` 块从正文流中拆出并锚定到页面底部独立 frame；正文流在脚注上方截止，不再跨过原脚注分隔线或把脚注搬进正文。跨栏脚注（同页、垂直重叠、无句末标点且续块无脚注标记）合并为一个单元，再均衡排入左右脚注帧。带 `*`/`†`/`‡`/`$ ^1 $` 标记的 unknown 块自动恢复为 `footnote`；`\bullet ... \operatorname{...}` 这类被误判为 formula 的列表项恢复为正文。
- **图注续写**：同一 `owner_id` 的跨栏/跨段图注块合并为同一翻译单元；无开头 `Fig./Table` 标签的续写段明确禁止模型自造“图1/表1”编号。
- **段间障碍**：正文段落只在没有公式/图表 float 夹在中间时合并，避免把公式前后的句子拼成一个单元（Attention 第 4 页 `We compute ... as:` 与公式后段落分开翻译）。
- **标题上方 frontmatter**：若页面识别到 `paper_title`，其上方长 frontmatter 文本（如会议授权声明）降级为 `frontmatter_noise`，不进入正文流，避免占位排版挤进摘要标题。
- **脚注页级合并**：同一页多个脚注块合并到一个页底 full-width/栏宽 anchor frame 与一个翻译单元；9pt 不再因逐条 10pt 高小框被压到 6.8pt。
- **未翻译重试**：中文目标下，若单段/标题输出仍为英文（无 CJK 且源文有英文单词），用通用正文提示重试一次并记录 `retranslated`；典型修复 `1 Introduction` 未翻译。
- **标题恢复**：首页 `frontmatter_noise` 单行、无 URL/邮箱、字号 ≥ max(14pt, 1.45×正文中位数) 时提升为 `paper_title`（修复 Attention 标题漏译）。

### 3.3.1 充分利用 PaperForge-ocr 的结构元数据

PaperForge-trans 不把 bundle 当成“文本 + bbox”，而是消费 OCR 的结构语义：

| 元数据 | 用途 | 直观效果 |
|---|---|---|
| `exports/structure-tree.json` | 回填 `heading_level`，给每个 block 计算父章节路径（如 `Results > MedSAM: ...`） | 小标题缺失层级时仍能稳定带章节上下文；正文批翻译按章节上下文隔离，术语前后一致 |
| `figures` / `tables` / `*_inventory.json` | `asset_block_ids`、`caption_block_ids`、`legend_block_id`、`figure_number`/`table_number` | 图/表资产成为固定 float 障碍；图注/表注绑定 owner 与 `Figure N`/`Table N` 标签，不漂移、不混入正文流 |
| `owner_id` + caption metadata | 同一 owner 的 caption 续写按 owner 合并，不受页码限制 | **跨栏/跨页图注合并**：这是逐 block 原位替换或单页版面工具很难自然做到的卖点；续写不会被误当成新图注或自行编造“图1” |
| `inner_text_block_ids` | 强制保护图内文字（chart/坐标/标注） | 图表内部文字保持原样，不会被翻译模型误翻或覆盖 |
| `span_metadata` 字号/字体 | 用 L2 span 加权字号确定源字号；标题/小标题按源字号与本文正文中位字号动态映射，源字号无区分时按 `heading_level` 推导 | 不同论文保持各自的字号比例，不会把每篇都套成同一套固定字号；中文标题黑体、正文宋体 |
| 特殊文本 | 公式/公式符号、行内上/下标、URL/引用编号保持原样；字形缺失按 fallback 字体回退 | 公式不翻译不遮盖，上/下标真实缩放位移，避免豆腐块 |

**跨页图注是结构性优势**：pdf2zh/BabelDOC 等以单页或局部版面为单位的原位重建工具，通常把 caption 当成当前页/当前块文字；PaperForge-ocr 的 `owner_id` 跨页归属 + PaperForge-trans 的 anchor 流/flow 流模型可以把它作为同一个翻译与排版单元处理，同时保持图/表位置不动。

### 3.4 排版细节

- 每行输出 `rect`（页、x0/y0/x1/y1、字号、style），写入 `translation.json`，供 PaperForge 做双语定位/hover；
- 基线 = 行盒顶部 `(line_h - fs)/2 + 0.88 × fs`（宋体/黑体视觉居中）；西文 run 用 Times 字体，上/下标 run 按比例缩放并偏移；
- 双栏拆分图注按 `owner_id` 合并为同一单元，再在原始两栏 caption 帧链之间按行数均衡分配，避免“第二栏只剩一个词”。

## 4. PDF 合成路线（不使用 PyMuPDF）

用户约束：**不用 PyMuPDF，用 PaperForge 现有 PDF 工具（`paperforge_ocr.pdf.PdfiumBackend` / pypdfium2），性能要好**。

### 4.1 选型

| 方案 | 许可 | 性能 | 保真 | 结论 |
|---|---|---|---|---|
| PyMuPDF redaction + 写回 | AGPL，且核心仓库本来就在防 `fitz` 依赖 | 快 | 高 | **弃用**（用户要求 + 许可边界） |
| pypdfium2 逐页栅格化成图再重排 | Apache/BSD | 慢、文件大、图变糊 | 低 | 弃用 |
| 新建页重新画图/文字 | BSD | 中 | 需重建矢量 | 后续可选 |
| **ReportLab 透明 overlay + pypdf 合并** | BSD（ReportLab、pypdf） | **最快**：不重渲染原页，只生成覆盖层 | 原页矢量图/表/公式 100% 保留 | **采用** |

从用户选择 PDF 到译文产物的流程：

```text
PDF → PaperForge-ocr OCR → <output>/ocr_bundle（L1/L2/L4）→ PaperForge-trans translate
    → typeset → compose → translated.pdf / translation.json / previews
```

已有 bundle（显式 `--bundle` 或默认 `<output>/ocr_bundle` 中已有有效解析结果）会复用并跳过 OCR。GUI 只要求选择 PDF，不做 bundle 发现或要求用户提供 bundle。OCR provider 的适配和配置由 PaperForge-ocr 管理，见 [OCR_PROVIDER_RESEARCH.md](../../PaperForge-ocr/docs/OCR_PROVIDER_RESEARCH.md)。

1. **阅读/版式/预览** 全部走 `paperforge_ocr.pdf.get_pdf_backend("pdfium")`（pypdfium2 C 绘图，只在需要预览时栅格化 1–2 页）。
2. `compose.py` 用 ReportLab 生成与页等尺寸的**透明 overlay**：
   - 对翻译过的 block 原 bbox（外扩 0.8pt）画白色遮盖矩形；
   - 用同一 CJK 字体绘制排好的译文行。
3. 用 `pypdf` 把 overlay `merge_page` 到原 PDF 每页；溢出续页直接来自 overlay 页。
4. 原文页面、图、表、公式、页眉页脚内容流完全不动，只在上层叠加。

### 4.2 性能

- 不栅格化正文页（9 页合成 + 2 页预览 + 翻译单元处理 < 1.1s，mock 翻译，不计 OCR）；
- 宽度测量按 `(text, font_size)` 缓存；
- ReportLab 只生成 overlay（内容量小，字体子集化：含 CJK 的测试文件仅 ~20 KB/字体子集），原 PDF 大小基本不变；
- `pypdf` 合并是纯 Python，但只处理增量 overlay；若未来超大页成为瓶颈，可换 `pikepdf`（MPL）或 Rust `lopdf`，`compose_pdf` 契约不变。

### 4.3 已知限制（明确的阶段 1 取舍）

- **遮盖而非删除原文**：原英文仍在内容流里，可被 text extraction 搜到；视觉上被白块覆盖。阶段 2 可在合并前用 pypdf 内容流过滤移除被遮盖区域的 `Tj/TJ` 文本操作（保留图/线），契约与性能模型无需改变。
- 遮盖色默认白色；彩色 callout 背景若被翻译需要采样底色（可扩展 `cover_color` / 按块底色）。
- 旋转页、扫描件（无 L2 文本）暂按 bbox 回退；扫描件翻译需要上游 OCR 文本而非 PDF span。

### 4.4 按角色翻译与并行（充分利用 PaperForge-ocr 角色）

`translate.py` 不再按 block 逐个调用翻译器，而是消费 L4 role/owner/heading_level 做任务规划：

| 角色 | 策略 |
|---|---|
| `paper_title` | 独立任务；标题专用提示（简洁、无书名号/句号）；anchor 独占帧；黑体大字 |
| `section_heading` / `subsection_heading` | 独立任务；带父级章节上下文；保留编号/缩写/层级；流内小标题 |
| `abstract_body` | 独立任务；摘要专用提示；anchor 帧；无首行缩进 |
| `body_paragraph` | **连续段落分批**（同章节内、最多 10 段 / 4200 字符），用 `<p>...</p>` 标签保持段落边界并整批送入；附当前章节路径作为术语上下文，提升跨段连贯性；返回后按段落标签拆回各翻译单元；章节标题处自动断开批次 |
| `figure_caption` / `table_caption` | 每个图表注独立任务（不混入正文上下文）；提示保留 `Fig. 1` / `Table 1` 开头标签与分图标号 a/b/c；同一 owner 的跨栏续注合并为一个单元，均衡排入原栏帧 |
| `footnote` | 独立任务、脚注专用提示 |
| 图表/公式（`figure_asset`/`table_asset`/`formula`） | 永不送翻译、永不遮盖：公式和图表保持原 PDF 矢量和位置，作为版式障碍物；unknown 但含典型公式算子的短块提升为 `formula` |

- **提示注入防护**：标题/小标题没有 `<sup>/<sub>` 时不提标签，避免模型幻觉出 `<sup>1</sup>`；有标签才追加保留指令；输出再按源文清理泄漏的 `<p>`、上下文回显与幻觉标签。
- **超长单元与取消**：超过 `PAPERFORGE_TRANS_MAX_UNIT_CHARS`（默认 6000）的单元在段落/句读边界切分，保护公式占位符后拼回；CLI `--cancel-stdin` 触发取消事件，OCR 轮询与翻译重试会尽快中断，已完成任务缓存已落盘，退出码 130 并发 `cancelled` 事件。
- **并行与容错**：批任务通过 `ThreadPoolExecutor` 并发（`PAPERFORGE_TRANS_WORKERS`，默认 4）；单个请求对网络错误与 408/409/425/429/5xx 做指数退避（优先 `Retry-After`），401/403/400 等客户端错误直接报错；每完成一个任务立即原子保存缓存，失败或取消后已完成的段落可复用；输出被 `finish_reason=length` 截断时明确报错，不静默丢内容。
- **统一翻译 API**：不区分“本地”和“云端”两套客户端；统一走 OpenAI 兼容 `/chat/completions`。本地 Ollama 使用 `http://127.0.0.1:11434/v1`、可留空 API Key；云端只填地址、模型和 Key。CLI 的 `--provider ollama` 是兼容别名（映射到同一客户端）；GUI 设置页只展示 API 地址 / 模型 / API Key（可选）。实测本机 Ollama `hy-mt2-translate:latest` 经 `/v1/chat/completions` 无 Key 可用。

## 5. 上游 PaperForge-ocr 需要补的洞

以下修复后，`bundle.py` 的对应 warning 恢复逻辑可以删除：

1. provider 文本跨栏合并（`p1_b12`、`p2_b6`、`p3_b8`）：L4 block text 应与对应 L2 span 对齐；
2. L2 有完整 span 但 L4 role=unknown/text 为空（`p2_b7`、`p3_b9`）：应进入正文 role；
3. 首页大字号标题被标成 `frontmatter_noise`、徽章被标成 `body_paragraph`；
4. `figure_asset` 中出现 3–5pt 的碎片块（如 `p3_b2`）。

## 6. GUI 与 PaperForge 接入

- **GUI（实验性，不随 Release 发布）**：`gui/` 保留 Rune 原型代码；当前发行以 CLI-only 为主，后续接入 PaperForge 时重新设计界面。引擎通过 `--events` JSONL 与宿主解耦。
  - 选型：Rune 的 `State + view + poll` 与官方示例（`hello`、`drop-files`、`settings`、`todo`）足以构建原生文件拖放、原生文件选择器、对话框与动画；提供 `--snap/--tree/--script` headless 工具，便于截图回归与交互测试。Rune 仍为 pre-release，因此固定 `dev` revision（见 `gui/Cargo.toml` 与 `docs/GUI_RUNE_EVAL.md`）。
  - 面向用户的交互：拖入/选择 PDF 后推导输出目录，自动调用 PaperForge-ocr 生成 `<output>/ocr_bundle`；若有效解析 bundle 已存在则复用，无需 bundle 发现/选择。运行页在 OCR 实际运行时先展示 OCR 进度，再展示后续阶段及 `translate_progress` 的 done/tasks/units_done/units_total、ETA；结果页以预览为主，阶段耗时和日志放进按需打开的「运行详情」。
  - 翻译 API 也只有一个统一界面：API 地址（默认 `http://127.0.0.1:11434/v1`）、模型（默认 `hy-mt2-translate:latest`）、API Key（可选，本地留空，云端填写；仅会话传递、不落盘）；本地/云端不拆成两个 provider。
  - OCR provider 设置由 PaperForge-ocr 负责，GUI 在当前会话将 PaddleOCR token（`PADDLEOCR_ACCESS_TOKEN`/`PADDLEOCR_API_TOKEN`）或 MinerU 云端 token（`MINERU_API_KEY`）以环境变量传给子进程；密钥不落盘。headless 场景不写用户配置。provider 细节见 [PaperForge-ocr OCR provider research](../../PaperForge-ocr/docs/OCR_PROVIDER_RESEARCH.md)。
- **PaperForge 接入**：见 `docs/INTEGRATION.md`。核心产物 `translation.json` 提供 source/target 对齐与每行落点，PaperForge 可直接做原文/译文 hover、定位、bilingual 视图。
