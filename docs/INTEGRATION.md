# PaperForge-trans 接口契约

## 1. CLI（GUI 与宿主共用）

```text
paperforge-trans translate <pdf> --bundle <ocr_bundle_dir> --output <out_dir>
    --from en --to zh
    --provider openai|ollama|mock
    [--glossary glossary.json] [--font /path/to/font.ttf]
    [--layout-only] [--no-preview] [--preview-pages 1,2]
    [--events]

paperforge-trans inspect <ocr_bundle_dir> [--pdf source.pdf] [--json]
paperforge-trans doctor [--json]
```

- `--provider openai` 读环境变量：
  - `PAPERFORGE_TRANS_API_KEY`（回退 `OPENAI_API_KEY`）
  - `PAPERFORGE_TRANS_BASE_URL`（默认 `https://api.openai.com/v1`）
  - `PAPERFORGE_TRANS_MODEL`（默认 `gpt-4o-mini`）
- `--provider ollama` 使用本地 Ollama `/api/chat`（如 Hy-MT2）：
  - `PAPERFORGE_TRANS_OLLAMA_URL`（默认 `http://127.0.0.1:11434`）
  - `PAPERFORGE_TRANS_OLLAMA_MODEL`（默认 `hy-mt2-translate:latest`）
- 并发翻译批任务数：`PAPERFORGE_TRANS_WORKERS`（默认 4）。
- 字体解析顺序：`--font` → `PAPERFORGE_TRANS_FONT` → 系统字体（Windows 正文 `STSONG.TTF` 宋体、标题 `msyhbd.ttc` 黑体、西文 `times.ttf`）。
- `--events` 时 stdout 每行一个 JSON 事件（GUI/宿主消费）：

```json
{"event":"layout_done","doc_id":"...","pages":9,"frames":14,"floats":7,"warnings":7}
{"event":"translate_start","count":20,"tasks":6,"provider":"openai:gpt-4o-mini"}
{"event":"translate_done","count":20}
{"event":"translated","units":20,"provider":"openai:gpt-4o-mini"}
{"event":"typeset_done","scale":1.0,"lines":273,"extension_pages":0,"overflow":false}
{"event":"composed","pdf":"out/translated.pdf"}
{"event":"artifacts_written","output_dir":"out"}
```

## 2. 产物（`--output` 目录）

| 文件 | 说明 |
|---|---|
| `translated.pdf` | 版式保持的译文 PDF；原页矢量/图表不动，译文叠加；溢出时追加续页 |
| `layout.json` | 版式骨架：页尺寸、分栏数/栏带、frames、floats、blocks（含 role/bbox/reading_order/font_size）、warnings |
| `translation.json` | 翻译映射：units（`unit_id`, `kind`, `role`, `block_ids`, `source_text`, `target_text`, `font_size`, `placed_lines[{page,bbox,text,font_size}]`）、frames、floats、scale、extension_pages、warnings |
| `previews/page_NNN.png` | 通过 `PaperForge-ocr` 的 `PdfiumBackend` 渲染的预览 |
| `.translation_cache.json` | 内容寻址缓存（provider + 语言 + glossary + kind + 原文 → 译文），断点续跑不重复计费 |

`layout.json` 与 `translation.json` 均带 `schema_version: "0.1.0"`。

## 3. Python API

```python
from paperforge_trans import TransformRequest, TransformResult, transform, MockProvider

result = transform(TransformRequest(
    pdf_path="paper.pdf",
    bundle_dir="bundle_dir",
    output_dir="out",
    source_lang="en",
    target_lang="zh",
    provider=MockProvider(),   # or OpenAICompatProvider.from_env()
    glossary={"MedSAM": "MedSAM"},
    preview=False,
))
```

可注入 `measurer`（实现 `width(text, font_size) -> float`）做自定义字体度量；`progress` 回调接收 `(event, payload)`。

## 4. 接入 PaperForge 宿主

1. 宿主先用 `paperforge-ocr` 产出 DocumentBundle（`paperforge-ocr parse ... --bundle <dir>`）。
2. 调用 `paperforge_trans.transform(...)`，或子进程调 CLI + `--events`。
3. 把 `translation.json` 读入宿主：
- `performance`：每次运行的逐阶段耗时与效果指标：
  - `total_ms` 总耗时；
  - `stages[]` 每项 `{stage, duration_ms, effect}`，阶段顺序为 `load_bundle → layout → build_units → translate → typography → typeset → compose → preview`；
  - `translate.effect` 含 `tasks`、`provider_calls`、`cache_hits`、`batch_fallbacks`、`retranslated`、`math_tokens`、`missing_math`、`source_chars`、`target_chars`、`target_source_ratio`、`provider`；
  - `typeset.effect` 含 `scale`、`lines`、`lines_by_style`、`extension_pages`、`overflow`、`overflow_units`、`min_font_ratio`、`shrunken_units`；
  - `compose.effect` 含 `pages`、`lines_drawn`、`bytes`；`preview.effect` 含 `previews`、`pages`、`bytes`。
  - CLI 普通模式输出 `perf: total=... load_bundle=...ms ...`，`--events` 在每个事件附带 `duration_ms` / `effect` 并最终输出 `artifacts_written` 的 `performance`。
   - `units[].block_ids` 关联原 L4 block；`units[].source_text` / `target_text` 做双语对照；`units[].context` 为章节路径上下文；
   - `units[].placed_lines[].bbox` 做译文定位/hover 高亮，`style` 为 body/heading/caption/title；
   - 译文行内可能含 `<sup>...</sup>` / `<sub>...</sub>` 富文本标记（渲染到 PDF 时已解析为真实上下标）；
   - `frames` / `floats` 对应版面骨架，可直接在宿主预览中画出来源区域。
4. 宿主只需持久化 `translated.pdf` 和 `translation.json`；缓存可放项目目录复用。

最小适配示例（Python 宿主）：

```python
import json, subprocess, sys
proc = subprocess.run([
    sys.executable, "-m", "paperforge_trans.cli", "translate",
    str(pdf), "--bundle", str(bundle), "-o", str(out),
    "--from", "en", "--to", "zh", "--provider", "openai", "--events",
], capture_output=True, text=True)
for line in proc.stdout.splitlines():
    event = json.loads(line)   # 进度上报
mapping = json.loads((out / "translation.json").read_text(encoding="utf-8"))
```

## 5. 性能契约

- 版式/重排/JSON 生成不调用 PDF 渲染；只有 `--preview` 时用 `PdfiumBackend` 渲染指定页；
- 9 页样例（mock provider + 2 页预览）实测约 1.0 s；
- 真实 LLM 翻译耗时由 provider 决定；缓存命中时重跑不产生网络请求。
