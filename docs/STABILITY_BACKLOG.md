# PaperForge-trans 稳定性问题清单与最优解法

> **v0.1.4 注记**：核心引擎与 CLI 已迁移至 Rust（`rust/`）；下文部分实现与行号引用源自早期 Python 参考实现（`src/paperforge_trans/`），仅作历史问题背景。当前仍需关注的已知限制包括：Windows 发行包未签名/macOS 未公证、复杂公式为 Unicode 重建而非完整 LaTeX 源码恢复、PaddleOCR 官方无远端取消端点、以及旋转页/背景色/混排等边界需在 Rust 引擎上持续回归验证。

范围：不评估翻译模型本身的语义正确性；只处理版式、PDF 合成、OCR bundle、CLI/产品稳定性。

> 说明：本文件是“问题症状清单”，不是逐条打补丁的实施计划。排版相关问题（#6–#16）必须在一个统一的动态排版引擎里一起解决；单独修任何一条都可能与其他约束冲突。统一设计见 `docs/LAYOUT_ENGINE_DESIGN.md`。

原则：**OCR 质量警告不向用户展示**（用户无法修复）；内部诊断保留在 bundle 中但不进入用户提示。

状态说明：`Done` 已在当前代码实现并有测试；`Open` 已明确最优解法，待排期实现。

## P0 — 数据正确性 / 静默错误

| # | 问题 | 根因/证据 | 最优解法 | 验收 | 状态 |
|---|---|---|---|---|---|
| 1 | OCR 失败结果被当成可复用 bundle | `ensure_bundle` 曾在 consistency 检查前写 `trans_source.json`；失败后 `resolved_document.json` 残留会被 `bundle_is_ready` 接受 | 先校验 consistency 与 `resolved_document.json`，最后原子写指纹；任何异常/取消删除指纹和 resolved 文件 | 失败 OCR 后 `bundle_is_ready(bundle, pdf)` 为 False | Done |
| 2 | 损坏的指纹文件让缓存永远崩溃 | `bundle_is_ready` 直接 `json.loads` | 把不可读/非法 JSON 当作 cache miss，重新 OCR | 写入 `{broken` 后 `bundle_is_ready` 为 False | Done |
| 3 | 空/无可用 block 的 bundle 静默生成空输出 | `load_bundle` 允许 0 blocks；pipeline 直接 layout/translate | 加载后检查 `bundle.blocks`，为空时在调用翻译前给出明确错误（扫描/加密/损坏） | 空 bundle 明确报错，不生成 artifact | Done |
| 4 | 加密/损坏 PDF 到合成阶段才炸，且报错依赖内部异常 | pipeline 只查 `%PDF-`；compose 直接 `PdfReader` | 输入阶段用 pypdf 探测：空密码加密可继续；需密码/结构损坏立即给可操作错误；compose 同样处理 | 加密、坏 PDF 测试；不产生半成品 | Done |
| 5 | 合成丢失文档元数据、书签/大纲 | 新 `PdfWriter()` 只 add_page，不复制 reader 文档结构 | 用 `PdfWriter(clone_from=reader)` 克隆源文档，再 merge overlay；保留 metadata/outlines/annotations | fixture 检查 metadata、outline、annotation、译文同时存在 | Done |

## P1 — 版面/视觉正确性

| # | 问题 | 根因/证据 | 最优解法 | 验收 | 状态 |
|---|---|---|---|---|---|
| 6 | 旋转页/非零 MediaBox/CropBox 坐标错位或裁切 | 模型只有 `page_sizes`，无 box origin/rotation；overlay 固定以 `(0,0)` 裁剪；merge 不做变换 | 在 bundle 载入建立统一 canonical page 坐标系：记录 `(width,height,rotation,box_origin,crop)`；坐标转换到 canonical；overlay 用同一变换；输出保留原页 rotation/box 或显式归一化并记录 | 90°/270° 旋转、MediaBox 偏移、CropBox 小于 MediaBox 的 fixture，渲染与文本位置对齐 | Open |
| 7 | 白色遮盖矩形覆盖彩色底纹/高亮 | `compose.py` 全局 `cover_color=(1,1,1)`；未采样源背景 | 用 PdfiumBackend 低 DPI 渲染源页，按 block 边缘/背景采样中位色，按块绘制 cover；纯白走快速路径；采样失败回退白并记录内部 warning | 彩色底纹 fixture 视觉保持背景，译文可读；纯白页性能无明显回退 | Open |
| 8 | 原文仍可从内容流提取 | overlay 只覆盖不删除原文 | 阶段 2：在 merge 前用 pypdf 内容流过滤，移除被覆盖区域内的 `Tj/TJ` 文本操作（保留图/线/未覆盖文本）；文本状态跟踪复杂，先做保守实现和逐页验证 | 提取文本含译文、不含被覆盖原文，未翻译 chrome 仍可提取 | Open |
| 9 | 同一栏内浮动图/侧栏夹在正文之间时，frame 可能跨过障碍 | `_frame_bottom` 只看 `y0 >= content_y1`，忽略 run 内部障碍 | 在构造 run/frame 时按所有 obstacle（float + 非翻译 block）切分 y 区间，产生障碍上/下多个 frame 段；frame 不跨障碍 | 中间放 float/sidebar 的双正文块测试，frame/排版不交叠 | Open |
| 10 | 混合页面尺寸/旋转文档的续页模板使用第 1 页几何 | `template_bottom` 取 page 1 高度；extension frame 统一用模板坐标 | 扩展页按目标页几何（或文档主模板按尺寸分组）生成；每个 extension page 独立计算 bounds/columns | 多尺寸页强制溢出，所有行在对应页边界内 | Open |
| 11 | 3+ 栏、非对称栏可能丢栏/合栏 | `infer_column_bands` 只取最强连通分量，缺校验 | 保留中心聚类启发式，增加基于 block 覆盖/垂直重叠的 band 验证；按 x 投影/空白带补全；对无法确认的页记录内部诊断并回退单栏 | 三栏不等宽 + 杂散窄块 fixture；每块归入正确栏 | Open |
| 12 | 标题层级可能非单调（低级别字号大于高级别） | 源字号 ≥1.05×正文时直接沿用，未比较相邻层级 | 先按本文统计每个 heading_level 的源字号；若跨层单调则保留源字号，否则统一按正文中位字号 × 级别比例（1.30/1.18/1.08/1.0）并保持单调 | 冲突源字号 fixture 输出层级单调；一致源字号保留原比例 | Open |
| 13 | 正文单元合并可能跨过非 float 的侧栏/障碍 | `units.py` 只检查 `layout.floats` 中间障碍 | 合并前检查同页所有非翻译 block 的几何/阅读顺序；任何夹在两段之间的 obstacle 都断开合并；正常跨栏/跨页续段仍合并 | sidebar obstacle 测试断句；普通续段测试仍合并 | Open |
| 14 | 超宽不可断 token 可能视觉裁切但不报 overflow | `_split_token` 输出超宽片段，放置时 `min(width, max_line_width)` 缩小 bbox | 保持 bbox 与真实测量宽度一致；单字符仍超宽时按最小 shrink 或标记 unit overflow，不伪造 bbox | 单字符宽于 frame 的测试触发 shrink/overflow，不静默裁切 | Open |
| 15 | 强制 token 切分时避头尾失效 | 逐字符 split 没有 kinsoku 约束 | 把禁止行首/行尾标点约束放入最终 line-break 决策；超宽 token 也遵守 | 窄 frame 下中文/ASCII 标点不落行首/行尾 | Open |
| 16 | unknown/空/零尺寸 block 无明确契约 | 不翻译但可能作为障碍，缺诊断 | 保留不翻译；零尺寸/空块忽略障碍；有意义 unknown 记录内部 disposition（不打扰用户），保证不产生非法 frame | 混合块 fixture 无非法 frame，unknown 不进入单元 | Open |

## P2 — CLI / 产品体验

| # | 问题 | 根因/证据 | 最优解法 | 验收 | 状态 |
|---|---|---|---|---|---|
| 17 | `doctor` 检查 cwd 而非实际 `--output` | `cli.py` 用 `Path.cwd()` 可写性 | 增加 `--output`，探测目标路径最近存在祖先的可写性并输出 `output_path` | 指定不可写/可写路径时 doctor 报告准确 | Done |
| 18 | 文档未说明翻译取消退出码 130 | `INSTALLATION.md` 只写 setup 取消 | 补充 `--cancel-stdin` 翻译取消同样返回 130 | 文档检查 | Done |
| 19 | 缺失 L2 evidence 时无提示 | bundle 只有 provider 文本也能继续 | 内部 warnings/效果字段记录 `missing_evidence`，**不向最终用户展示 OCR 质量警告**；供调试/宿主使用 | bundle warning 存在但不进入用户提示 | Open |
| 20 | 依赖/签名/平台发布 | CLI-only zip；Windows 未签名；macOS 无 notarization | 保持 CLI-only；后续接证书签名/公证；不在功能代码中增加平台分支 | Release 构建冒烟 | Open（外部条件） |

## 已实现的元数据能力（非问题，记录为卖点）

- 结构树：heading level 回填 + 父章节上下文；正文批翻译按章节上下文拆批。
- 图/表元数据：asset/caption/legend/inner_text 归属；跨栏/跨页图注按 owner 合并；table asset 固定；图内文字保护。
- 动态标题：源字号优先，缺失/无区分时按 `heading_level` 相对本文正文中位字号推导；字体映射为标题黑体、正文宋体，不复用源字体。
- 特殊文本：公式块保留矢量、行内公式占位保护、上/下标真实缩放位移、缺字 fallback；中文不合成假斜体。
- OCR readiness 质量提示已从用户输出移除（按要求）。

## 推荐实施顺序

1. 旋转/页面盒（#6）——影响面最大且是 PDF 合成的坐标基础。
2. 彩色底纹采样（#7）——直接影响“美观”和第三方论文常见版式。
3. 不规则障碍切帧（#9）+ 混合页续页（#10）——复杂论文版面稳定性。
4. 三栏推断（#11）+ 标题单调（#12）+ 合并障碍（#13）——结构正确性。
5. 文本提取残留（#8）——产品契约级改动，最后做，避免和坐标改造叠加。
