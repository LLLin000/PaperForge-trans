# PaperForge-trans 统一动态排版引擎设计

## 1. 为什么不能继续按问题清单打补丁

先明确一个更根本的原则：**PaperForge-trans 的版面骨架必须从 PaperForge-ocr 继承，而不是在 trans 里重新推断一遍。**

POCR 已经给出：
- 每个 block 的 `role`（正文/标题/图注/脚注/图表/公式/噪声）；
- 全文档 `reading_order`；
- `owner_id`、`figures`/`tables`、`structure-tree.json`、`render-map.json`；
- L2 evidence 的精确 bbox/字号/上下标。

trans 目前又做了 `infer_column_bands`、`_assign_columns`、`_split_runs`、`_frame_bottom` 等二次推断，等于在 POCR 的阅读顺序和角色之上再造一套版面判断；两者不一致时就会产生冲突。正确的分工是：**POCR 决定“版面是什么、阅读顺序是什么”，trans 只做“译文怎么放进这些版面并适配中文排版”。**

当前排版由几段独立逻辑拼起来：

- `layout.py` 推断分栏、切 run、按“下方最近的障碍”算 frame；
- `typeset.py` 自己决定哪些 frame 属于 anchor/flow、各自缩字、全局缩字、追加续页；
- `units.py` 又在合并正文/图注/脚注；
- `compose.py` 再按 block bbox 画白色遮盖和文字。

这些规则各自看都合理，但合在一起会互相打架。具体例子：

1. **中间障碍**：一段正文中间夹着一张图或侧栏时，`layout.py` 只看这段文字最后一块下面的障碍，算出的 frame 会跨过中间的图；排版时文字就压到图上。再加一个“正文遇到图就断开”的特判，又可能和图注 anchor、跨栏 flow 冲突。
2. **图注和正文抢空间**：图注被强制拆成独立 anchor frame，正文是 flow frame；两者分别缩字，但如果图注框很小、正文又需要跨栏，局部规则没有统一优先级。
3. **标题字号 vs 缩字**：标题按源字号/层级动态映射，之后又受全局 scale 和 anchor shrink 影响；各自都有上下限，叠起来可能得到不想要的层级或溢出。
4. **彩色底纹/旋转页**：compose 只按白底和 `(0,0)` 页面坐标画遮罩；旋转页、CropBox、彩色底纹都不是“加个参数”能解决，需要统一页面几何和背景模型。
5. **元数据驱动**：图/表 owner、图内文字保护、跨页图注会影响哪些块是障碍、哪些是 anchor、哪些能合并；如果 units/layout/typeset 各自读一部分元数据，规则会再次分叉。

结论：**排版问题必须由一个统一的动态排版引擎求解，其他部分（PDF 合成、OCR 适配、CLI 输入校验）也各自收敛成一个统一模型。**

## 2. 统一模型

### 2.1 PageGeometry

每页只有一个权威坐标系：

```text
PageGeometry:
  media_box, crop_box, rotation
  width_pt, height_pt          # canonical visible page
  origin_x, origin_y
  transform_source_to_canonical
```

- 所有 block/float/line 坐标先转换到 canonical 页面坐标；
- overlay 与源页使用同一变换；
- 旋转、CropBox、非零 MediaBox 不再是 compose 的临时特判；
- 输出保留源页 rotation/box，或显式归一化并写入结果。

### 2.2 ContentItem 与 Obstacle

```text
ContentItem:
  id, role, page, rect
  text, source_style (font_size, heading_level, bold/italic optional)
  owner_id, caption_label, section_context
  stream: flow | anchor | fixed | ignore
  order
Obstacle:
  rect, kind (figure/table/formula/sidebar/chrome), owner_id
```

- `fixed`：图、表、公式、图内文字、页眉页脚，永不移动、永不翻译；
- `anchor`：标题、摘要、图注、脚注，绑定自己的区域，不参与正文流动；
- `flow`：正文、栏内小标题，按阅读顺序在可用区域流动；
- `ignore`：空块、零尺寸块、噪声。

### 2.3 POCR 继承的 slot 模型（不重新推断版面）

不再从几何重新猜分栏和阅读顺序，而是直接使用 POCR 的 block 作为版面槽位：

1. 按 POCR 的 `reading_order` 顺序读取 blocks；不再用 x/y 重新排阅读顺序；
2. `fixed`（图/表/公式/图内文字）保持原位置，不做任何推断；
3. `anchor`（标题/摘要/图注/脚注）绑定自己的 POCR bbox，只做 shrink-to-fit；
4. `flow`（正文/栏内小标题）按 reading_order 形成 slot 链：每个 POCR 正文 block 的 bbox 就是一个可用槽位；译文先填当前槽位，放不下就流向链上的下一个正文槽位；固定对象和 anchor 槽位不参与 flow 链；
5. 图/表/公式不需要再作为“障碍物”做几何求交，因为 flow 只写入 POCR 已经切好的正文槽位，天然不会覆盖固定对象；
6. 只有所有 flow 槽位都用完仍溢出时，才按本文正文槽位的模板追加续页。

这样“中间有图/侧栏”“双栏”“跨栏图注”“跨页图注”都来自 POCR 的 block 切分、role、owner 和 reading_order；trans 不再另造一套分栏/障碍判断。

### 2.4 统一样式层级

样式由一次解析得到，之后不再层层叠加互相覆盖：

```text
resolve_style(article_metrics, item) -> TextStyle
  family: title/heading -> Heiti; body/caption/footnote -> Songti; Latin -> Times/DejaVu
  font_size: source size if it forms a consistent hierarchy,
             else article_body_median * level_ratio
  line_height, indent, alignment, space_before/after
```

- 先按本文统计正文中位字号和各 heading level 的源字号；
- 若源字号跨层单调，保留源字号；
- 否则统一按级别比例推导，保证层级单调；
- 标题/正文/图注/脚注的字体、字号、行距、缩进、对齐一次决定；
- 后续只有统一的 shrink/scale 策略，不再让 anchor 规则和全局规则各自改字号。

### 2.5 统一适配与溢出策略

优先级固定为：

1. 保持字号和行距；
2. 在允许范围内整体等比缩小；
3. 单元级 shrink-to-fit（标题/图注/摘要/脚注）；
4. 仍溢出则按目标页几何追加续页（flow 继续，anchor/fixed 不动）。

任何一次排版结束后执行统一不变量检查：

- 所有文字行在页面可见区域内；
- 文字行不与任何 obstacle 相交；
- 文字行不互相重叠；
- anchor 单元在自己的区域；
- 所有溢出都有明确 `overflow` 记录，不静默裁切。

## 3. 其他子系统的统一化

- **PDF 合成**：统一 `PageGeometry` + 背景采样 + 可选的原文内容流清理；不在 compose 里再放旋转/底纹特判。
- **OCR 适配**：一个规范化 bundle schema（roles、owner、caption、structure、evidence），下游只读统一模型。
- **CLI/输入校验**：加密/损坏/空 bundle 在进入引擎前失败；引擎不处理 I/O 错误。
- **测试**：以“几何不变量 + 页面截图 + 提取文本”为验收，不再只测某个特判函数。

## 4. 迁移方式

1. 保留现有 `load_bundle`/`compose_pdf` 外部接口，新增 `LayoutEngine` 内部接口；
2. 先把现有 4 篇真实 bundle + 合成 fixture 跑成基线截图/几何断言；
3. 用 POCR slot 模型替换 `layout.py` 中的 `infer_column_bands` / `_assign_columns` / `_split_runs` / `_frame_bottom` 二次推断，并收敛 `typeset.py` 的流式逻辑；
4. 逐项通过 fixture 后删除旧特判，不长期保留两套策略。

原则：**不再按 backlog 逐条加补丁；要么统一模型解决，要么明确标记为不支持并给出可操作提示。**
