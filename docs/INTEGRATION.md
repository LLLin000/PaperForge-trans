# PaperForge-trans 接口契约

## 1. CLI（GUI 与宿主共用）

```text
paperforge-trans translate <pdf> --output <out_dir>
    [--bundle <ocr_bundle_dir>]
    [--ocr-provider <name>] [--ocr-config JSON | --ocr-config-file <path>]
    --from en --to zh
    --provider openai|ollama|mock
    [--glossary glossary.json] [--font /path/to/font.ttf]
    [--layout-only] [--no-preview] [--preview-pages 1,2]
    [--events] [--cancel-stdin]

paperforge-trans inspect <ocr_bundle_dir> [--pdf source.pdf] [--json]
paperforge-trans doctor [--json] [--config <path>] [--base-url <url>] [--model <name>] [--output <dir>]
```

- `--bundle` 可选；默认 bundle 为 `<out_dir>/ocr_bundle`。当 `derived/resolved_document.json` 不存在时，调用 PaperForge-ocr 公共 OCR API 解析 PDF；已有可用 bundle 则复用并跳过 OCR。
- `--ocr-provider` 是 PaperForge-ocr 的透传参数；省略时由 PaperForge-ocr 按源类型选择默认 provider（PDF 默认 `paddleocr`）。可用 provider、能力与认证状态以发行包内 `./ocr/paperforge-ocr providers --json`（Windows：`.\ocr\paperforge-ocr.exe providers --json`）为准；`--ocr-config`（内联 JSON）与 `--ocr-config-file <path>`（推荐用于含敏感字段的配置）均由 PaperForge-ocr 解释。
- 翻译统一走一个 **OpenAI 兼容接口**（`POST {base_url}/chat/completions`）；本地模型（Ollama `http://127.0.0.1:11434/v1`）与云端服务只是地址/模型/Key 不同，不区分两套客户端。
  - `--provider openai`：默认指向本地 Ollama 兼容地址 `http://127.0.0.1:11434/v1` 和模型 `hy-mt2-translate:latest`（与 `setup` 默认一致，除非通过 flag / 环境变量 / `config.toml` 覆盖）。读 `PAPERFORGE_TRANS_API_KEY`（回退 `OPENAI_API_KEY`，本地可留空，不发送 Authorization 头）、`PAPERFORGE_TRANS_BASE_URL`（回退 `OPENAI_BASE_URL`）、`PAPERFORGE_TRANS_MODEL`（回退 `OPENAI_MODEL`）。
  - `--provider ollama`：兼容别名，映射到同一客户端；默认 `http://127.0.0.1:11434/v1` + `hy-mt2-translate:latest`，也可用 `PAPERFORGE_TRANS_OLLAMA_URL/MODEL` 覆盖。
  - 生成与可靠性：`PAPERFORGE_TRANS_TIMEOUT`（默认 90s）、`PAPERFORGE_TRANS_MAX_TOKENS`（默认 4096）、`PAPERFORGE_TRANS_TEMPERATURE`（默认 0.2）、`PAPERFORGE_TRANS_MAX_RETRIES`（默认 4）、`PAPERFORGE_TRANS_RETRY_BACKOFF`（默认 1.0s）；429/5xx/网络错误指数退避并优先遵循 `Retry-After`；`finish_reason=length` 明确报错而不是静默截断。
- 并发翻译批任务数：`PAPERFORGE_TRANS_WORKERS`（默认 4）。每完成一个任务即原子写入翻译缓存，失败/取消后可续跑。单个超长单元按 `PAPERFORGE_TRANS_MAX_UNIT_CHARS`（默认 6000）在段落/句读边界切分翻译后拼回，不切断公式占位符。
- 取消：`--cancel-stdin` 从 stdin 读取 `cancel` / `stop` / `q`，触发后停止 OCR 轮询/翻译任务、保留已完成缓存，发出 `{"event":"cancelled"}` 并以 130 退出；MinerU Tasks v1 会同时请求远端取消，PaddleOCR 无公开取消端点、仅停止本地轮询。
- 字体解析顺序：`--font` → `PAPERFORGE_TRANS_FONT` → 系统字体（Windows 正文 `STSONG.TTF` 宋体、标题 `msyhbd.ttc` 黑体、西文 `times.ttf`）。

环境变量：
| 用途 | 变量 | 说明 |
|---|---|---|
| OpenAI 兼容翻译 | `PAPERFORGE_TRANS_API_KEY`（回退 `OPENAI_API_KEY`） | 可选；本地 Ollama 留空 |
| OpenAI 兼容翻译 | `PAPERFORGE_TRANS_BASE_URL` / `PAPERFORGE_TRANS_MODEL` | 统一 API 地址与模型；默认 `http://127.0.0.1:11434/v1` / `hy-mt2-translate:latest` |
| Ollama 兼容别名 | `PAPERFORGE_TRANS_OLLAMA_URL` / `PAPERFORGE_TRANS_OLLAMA_MODEL` | 仅 `--provider ollama` 的回退，内部仍是 `/v1/chat/completions` |
| 翻译可靠性 | `PAPERFORGE_TRANS_TIMEOUT` / `PAPERFORGE_TRANS_MAX_RETRIES` / `PAPERFORGE_TRANS_RETRY_BACKOFF` | 超时与重试参数 |
| 翻译生成 | `PAPERFORGE_TRANS_MAX_TOKENS` / `PAPERFORGE_TRANS_TEMPERATURE` | 输出上限与采样温度 |
| PaddleOCR OCR | `PADDLEOCR_ACCESS_TOKEN` / `PADDLEOCR_API_TOKEN` | PaperForge-ocr 读取的 token |
| PaddleOCR OCR | `PADDLEOCR_BASE_URL` / `PADDLEOCR_JOB_URL` | 可选服务 URL |
| PaddleOCR OCR | `PADDLEOCR_MODEL` | 默认 `PaddleOCR-VL-1.8` |
| MinerU 云端 OCR | `MINERU_API_KEY` / `MINERU_API_URL` | token；Tasks v1/旧 v4 端点可选 |
| MinerU 云端 OCR | `MINERU_API_PROTOCOL` | `auto`（默认）/ `v1` / `v4`；运行时可被 `api_protocol` 覆盖 |
| 翻译切块 | `PAPERFORGE_TRANS_MAX_UNIT_CHARS` | 超长单块切分上限，默认 6000 |

OCR provider 配置、认证、状态与适配均由 PaperForge-ocr 负责（`providers --json` / `doctor --json` 是唯一机器可读状态接口）；trans 只透传 provider 名称和可选配置，不保存 OCR 凭证。GUI 密钥仅在会话期间传给子进程，环境变量也可预先设置。PaddleOCR 上传超过 50 MB 会被拒绝，超过 100 页会告警；托管服务会接收上传的 PDF。MinerU 本地/云端文件与页数限制依其版本/API 配额。细节见 [PaperForge-ocr provider research](https://github.com/LLLin000/PaperForge-ocr/blob/main/docs/OCR_PROVIDER_RESEARCH.md)。
- `--events` 时 stdout 每行一个 JSON 事件（GUI/宿主消费）。如 OCR 阶段实际运行，会先发 OCR 事件；复用 bundle 时跳过这些事件：

```json
{"event":"ocr_start","provider":"paddleocr","bundle_dir":"out/ocr_bundle"}
{"event":"ocr_progress","provider":"paddleocr","state":"running","job_id":"...","extracted_pages":4,"total_pages":9}
{"event":"ocr_done","duration_ms":12000,"effect":{"provider":"paddleocr","pages":9,"blocks":120,"figures":7,"tables":2,"bundle_dir":"out/ocr_bundle","cached":false}}
{"event":"layout_done","doc_id":"...","pages":9,"frames":14,"floats":7,"warnings":7}
{"event":"translate_start","count":20,"tasks":6,"provider":"openai:gpt-4o-mini"}
{"event":"translate_progress","done":1,"tasks":6,"units_done":3,"units_total":20}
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
| `ocr_bundle/` | OCR 本次运行时生成的 PaperForge-ocr bundle；已有 bundle 复用时不复制 |
| `layout.json` | 版式骨架：页尺寸、分栏数/栏带、frames、floats、blocks（含 role/bbox/reading_order/font_size）、warnings |
| `translation.json` | 翻译映射：`bundle_dir`（本次实际使用的 OCR bundle，自动改名时也是真实路径）、units（`unit_id`, `kind`, `role`, `block_ids`, `source_text`, `target_text`, `font_size`, `placed_lines[{page,bbox,text,font_size}]`）、frames、floats、scale、extension_pages、warnings |
| `previews/page_NNN.png` | 通过捆绑/系统 Pdfium (`pdfium-render`) 渲染的预览；开发环境无 Pdfium 时回退 pypdfium2 |
| `.translation_cache.json` | 内容寻址缓存（provider + 语言 + glossary + kind + 原文 → 译文），断点续跑不重复计费 |

`layout.json` 与 `translation.json` 均带 `schema_version: "0.1.0"`。

## 3. Python 参考 API 与 Rust API

Python 实现保留为兼容基线，不是正式发行入口；正式接入请使用 CLI + `PaperForge-sdk`。

```python
from paperforge_trans import TransformRequest, TransformResult, transform, MockProvider

result = transform(TransformRequest(
    pdf_path="paper.pdf",
    bundle_dir="out/ocr_bundle",
    output_dir="out",
    source_lang="en",
    target_lang="zh",
    provider=MockProvider(),   # or OpenAICompatProvider.from_env()
    glossary={"MedSAM": "MedSAM"},
    preview=False,
    ocr_provider="paddleocr",  # 可选；已有 bundle 时不会运行 OCR
    ocr_provider_config={},    # 可选，交由 PaperForge-ocr 解释
))
```

可注入 `measurer`（实现 `width(text, font_size) -> float`）做自定义字体度量；`progress` 回调接收 `(event, payload)`。

Rust crate 直接调用：

```rust
use paperforge_trans::{transform, TransformRequest};
let mut request = TransformRequest::new("paper.pdf", "out/ocr_bundle", "out");
request.provider = Some(std::sync::Arc::new(paperforge_trans::translate::MockProvider));
request.ocr_provider = Some("paddleocr".into());
let result = transform(&request, &mut |_event, _payload| {})?;
```

## 4. 接入 PaperForge 宿主

1. 宿主可传入已有 DocumentBundle（`--bundle <dir>`）以跳过 OCR；也可只传 PDF，由 trans 调用 PaperForge-ocr 并写入 `<output>/ocr_bundle`。
2. 调用 `paperforge_trans.transform(...)`（Rust/Python 参考），或通过 `PaperForge-sdk` / 子进程调 CLI + `--events`；OCR 运行时先有 `ocr_start`、`ocr_progress`、`ocr_done` 事件。
3. 把 `translation.json` 读入宿主：
- `performance`：每次运行的逐阶段耗时与效果指标：
  - `total_ms` 总耗时；
  - `stages[]` 每项 `{stage, duration_ms, effect}`，OCR 运行时阶段顺序为 `ocr → load_bundle → layout → build_units → translate → typography → typeset → compose → preview`；复用 bundle 时不含 `ocr`；
  - `translate.effect` 含 `tasks`、`provider_calls`、`cache_hits`、`batch_fallbacks`、`retranslated`、`math_tokens`、`missing_math`、`source_chars`、`target_chars`、`target_source_ratio`、`provider`；
  - `typeset.effect` 含 `scale`、`lines`、`lines_by_style`、`extension_pages`、`overflow`、`overflow_units`、`min_font_ratio`、`shrunken_units`；
  - `compose.effect` 含 `pages`、`lines_drawn`、`bytes`；`preview.effect` 含 `previews`、`pages`、`bytes`。
  - CLI 普通模式输出 `perf: total=... load_bundle=...ms ...`，`--events` 在每个事件附带 `duration_ms` / `effect` 并最终输出 `artifacts_written` 的 `performance`。
   - `units[].block_ids` 关联原 L4 block；`units[].source_text` / `target_text` 做双语对照；`units[].context` 为章节路径上下文；
   - `units[].placed_lines[].bbox` 做译文定位/hover 高亮，`style` 为 body/heading/caption/title；
   - 译文行内可能含 `<sup>...</sup>` / `<sub>...</sub>` 富文本标记（渲染到 PDF 时已解析为真实上下标）；
   - `frames` / `floats` 对应版面骨架，可直接在宿主预览中画出来源区域。
4. 宿主只需持久化 `translated.pdf` 和 `translation.json`；缓存可放项目目录复用。

最小适配示例（Rust CLI 子进程，或直接使用 `PaperForge-sdk` 的 `trans.translate`）：

```rust
use paperforge_sdk::{PaperForgeClient, RunOptions, ToolRequest};

let client = PaperForgeClient::new();
let request = ToolRequest::trans_translate("paper.pdf", "out")
    .option("source_lang", "en")
    .option("target_lang", "zh")
    .option("provider", "openai")
    .option("ocr_provider", "paddleocr");
let result = client.run(&request, RunOptions::new());
```

等价 CLI 调用：

```sh
paperforge-trans translate paper.pdf --output out \
  --ocr-provider paddleocr --from en --to zh --provider openai --events
```

## 5. 性能契约

- 版式/重排/JSON 生成不调用 PDF 渲染；只有 `--preview` 时用 `PdfiumBackend` 渲染指定页；
- 9 页样例（mock 翻译 + 2 页预览，不计远程 OCR）实测约 1.0 s；
- 真实 LLM 翻译耗时由 provider 决定；缓存命中时重跑不产生网络请求。
