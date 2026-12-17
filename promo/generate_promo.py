from pathlib import Path
import json
from PIL import Image, ImageDraw, ImageFont
import pypdfium2 as pdfium

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "promo/xiaohongshu"
W, H = 1440, 1920
PAPER, INK, GREEN, RED, BLUE, MUTE, LINE, WHITE = "#f4f3ee", "#171816", "#12552e", "#b83b32", "#24799a", "#696a66", "#d5d5cf", "#ffffff"
FONT_DIR = Path("C:/Windows/Fonts")

def font(size, bold=False, mono=False):
    names = (["consola.ttf"] if mono else (["msyhbd.ttc", "simhei.ttf"] if bold else ["msyh.ttc", "simsun.ttc"]))
    for name in names:
        path = FONT_DIR / name
        if path.exists():
            return ImageFont.truetype(str(path), size)
    return ImageFont.load_default()

def load_metrics(key):
    data = json.loads((ROOT / f".tmp_final_{key}/translation.json").read_text(encoding="utf-8"))
    stages = {s["stage"]: s["duration_ms"] for s in data["performance"]["stages"]}
    return {"units": len(data["units"]), "translate": stages["translate"] / 1000,
            "typeset": stages.get("typeset", 0) / 1000, "compose": stages.get("compose", 0) / 1000,
            "total": data["performance"]["total_ms"] / 1000, "provider": data.get("provider", "")}

def page(key, num, section, title, subtitle):
    im = Image.new("RGB", (W, H), PAPER); d = ImageDraw.Draw(im)
    d.rectangle((84, 70, 101, 87), fill=GREEN if num % 2 else RED)
    d.text((116, 67), f"PAPERFORGE-TRANS · v0.1.0 · PDF TRANSLATION", font=font(22, mono=True), fill=MUTE)
    d.text((1120, 67), f"{num:02d} / 06", font=font(22, mono=True), fill=MUTE)
    d.line((84, 116, 1356, 116), fill=INK, width=2)
    d.text((84, 148), section.upper(), font=font(22), fill=GREEN)
    d.text((84, 192), title, font=font(58, True), fill=INK)
    d.text((84, 276), subtitle, font=font(27), fill=MUTE)
    d.line((84, 330, 1356, 330), fill=LINE, width=2)
    return im, d

def wrap(d, text, f, maxw):
    lines=[]; line=""
    for word in text.split():
        test=line+(" " if line else "")+word
        if d.textbbox((0,0),test,font=f)[2] <= maxw:
            line=test
            continue
        if line:
            lines.append(line); line=""
        for char in word:
            test=line+char
            if line and d.textbbox((0,0),test,font=f)[2] > maxw:
                lines.append(line); line=char
            else:
                line=test
    if line: lines.append(line)
    return lines

def textblock(d, xy, text, size=25, color=INK, maxw=560, leading=1.45):
    f=font(size); x,y=xy
    for ln in wrap(d,text,f,maxw):
        d.text((x,y),ln,font=f,fill=color); y += int(size*leading)
    return y

def box(d, xy, label, title, desc, accent=GREEN):
    x1,y1,x2,y2=xy; d.rectangle(xy,fill=WHITE,outline=LINE,width=2); d.rectangle((x1,y1,x1+6,y2),fill=accent)
    d.text((x1+24,y1+20),label.upper(),font=font(17,mono=True),fill=accent)
    d.text((x1+24,y1+52),title,font=font(28,True),fill=INK)
    textblock(d,(x1+24,y1+97),desc,21,MUTE,x2-x1-48,1.4)

def source_page(key, page_num=0, width=1100):
    pdf_path=ROOT.parent / "PaperForge-ocr/build/promo_cache" / f"{key}_sub.pdf"
    pdf=pdfium.PdfDocument(str(pdf_path)); pg=pdf[page_num]; bitmap=pg.render(scale=2); img=bitmap.to_pil().convert("RGB")
    h=max(1,round(img.height*width/img.width)); return img.resize((width,h),Image.Resampling.LANCZOS)

def fit(im, size):
    im=im.convert("RGB"); im.thumbnail(size,Image.Resampling.LANCZOS); return im

def place(d, im, xy, size, label):
    x,y=xy; w,h=size; d.rectangle((x,y,x+w,y+h),fill=WHITE,outline=LINE,width=2)
    d.text((x+18,y+12),label,font=font(17,mono=True),fill=GREEN)
    im=fit(im,(w-32,h-60)); im=im.crop((0,0,w-32,h-60)); d._image=im
    # Draw image directly onto parent canvas via parent reference supplied below.

def footer(im, d, credit="PAPERFORGE-TRANS · GITHUB.COM/LLLIN000/PAPERFORGE-TRANS"):
    d.line((84,1810,1356,1810),fill=INK,width=2)
    d.text((84,1832),credit,font=font(18,mono=True),fill=MUTE)
    d.text((1160,1832),"APACHE-2.0",font=font(18,mono=True),fill=GREEN)

def paste_panel(im,d,img,xy,size,label):
    x,y=xy; w,h=size; d.rectangle((x,y,x+w,y+h),fill=WHITE,outline=LINE,width=2)
    d.text((x+18,y+12),label,font=font(17,mono=True),fill=GREEN)
    img=fit(img,(w-32,h-60)); im.paste(img,(x+16,y+48))

def main():
    OUT.mkdir(parents=True,exist_ok=True)
    metrics={k:load_metrics(k) for k in ("attn","medsam","swin_sub","af2")}
    # alias key to existing folder names
    # Source and translated page renders are actual project artifacts.
    attn_after=Image.open(ROOT/".tmp_final_attn/previews/page_001.png").convert("RGB")
    med_after=Image.open(ROOT/".tmp_final_medsam/previews/page_001.png").convert("RGB")
    swin_after=Image.open(ROOT/".tmp_final_swin_sub/previews/page_001.png").convert("RGB")
    attn_before=source_page("attn")
    med_before=source_page("medsam")
    swin_before=source_page("swin")

    # 01 cover
    im,d=page("attn",1,"原位翻译 · 保留论文阅读结构","把顶刊 PDF 原位翻译成中文，版式保持原样","真实论文页面实测 · 本地翻译模型 · 保留原文图表与公式")
    paste_panel(im,d,attn_before,(84,370),(570,700),"SOURCE / ATTENTION · P.1")
    paste_panel(im,d,attn_after,(690,370),(666,700),"TRANSLATED / HY-MT2")
    for i,(t,desc,col) in enumerate([("版式尽量保持","按原页面结构排版，避免整篇变成纯文本。",GREEN),("图表与公式保留","图表作为原 PDF 内容保留；公式不承诺完整 LaTeX 重建。",RED),("双栏跨页阅读","识别页面布局与段落角色，再组织译文。",BLUE),("统一 API 配置","OpenAI-compatible 接口，也可连本地 Ollama。",GREEN)]):
        x=84+(i%2)*646; y=1100+(i//2)*180; box(d,(x,y,x+620,y+150),f"0{i+1} / FEATURES",t,desc,col)
    d.text((84,1480),"真实运行记录",font=font(25,True),fill=INK)
    labels=[("版式 / 图表公式","保留原页面视觉"),("双栏跨页","按页面结构组织"),("统一 API","本地或兼容接口"),("CLI 工具链","TUI 首次配置")]
    for i,(a,b) in enumerate(labels):
        x=84+i*318; d.text((x,1530),a,font=font(23,True),fill=GREEN); d.text((x,1570),b,font=font(18),fill=MUTE)
    footer(im,d); im.resize((4320,5760),Image.Resampling.LANCZOS).save(OUT/"01_cover.png")
    # 02 layout
    im,d=page("attn",2,"LAYOUT · ANCHOR + FLOW","图表占位，正文顺着原来的阅读流","锚点流与正文流分开组织：图表稳定，段落按结构重排。")
    paste_panel(im,d,attn_after,(84,370),(700,950),"TRANSLATED PAGE · ATTENTION")
    box(d,(820,370,1356,625),"ANCHOR STREAM","图表 / 公式 / 页面锚点","视觉对象保留在原页位置，作为正文流的页面参照。",GREEN)
    box(d,(820,650,1356,905),"FLOW STREAM","正文 / 标题 / 跨页段落","文本按结构角色组织；双栏与跨页内容按文档顺序连接。",BLUE)
    box(d,(820,930,1356,1185),"CAPTION BINDING","图注跟随对应图表","图表与说明保持关联；具体效果受 PDF 结构和上游 OCR 结果影响。",RED)
    box(d,(84,1370,490,1650),"01 · LAYOUT","先看页面结构","区分文本流与视觉对象，不把所有内容压成一列。")
    box(d,(516,1370,922,1650),"02 · READING ORDER","再排阅读顺序","双栏论文按栏组织，兼顾跨页延续。",BLUE)
    box(d,(948,1370,1356,1650),"03 · RENDER","最后生成译文","保持图文空间关系；无法保证所有 PDF 完全一致。",RED)
    footer(im,d,"SAMPLE: VASWANI ET AL., NEURIPS 2017 · TRANSLATED PREVIEW")
    im.resize((4320,5760),Image.Resampling.LANCZOS).save(OUT/"02_layout.png")
    # 03 figures/formulas
    im,d=page("medsam",3,"FIGURES + MATH · SOURCE PRESERVED","看图表和公式：保留原页，不重画内容","原始 PDF 与真实译后预览并列；图表像素来自论文原页。")
    paste_panel(im,d,med_before,(84,370),(600,880),"ORIGINAL PDF · MEDSAM")
    paste_panel(im,d,med_after,(720,370),(636,880),"TRANSLATED PREVIEW · PAGE 1")
    box(d,(84,1310,488,1610),"01 / FIGURES","图表保持原样","图像与矢量内容留在原页面，不把图中内容重新绘制。",GREEN)
    box(d,(516,1310,920,1610),"02 / EQUATIONS","公式尽可能保留","公式保护不等于完整 LaTeX 源码恢复；复杂公式仍需核对。",RED)
    box(d,(948,1310,1356,1610),"03 / CAPTIONS","说明与位置关联","图注作为文本角色处理，页面呈现依赖原始布局。",BLUE)
    footer(im,d,"SOURCE: MA ET AL., NATURE COMMUNICATIONS 15:654 (2024) · CC-BY")
    im.resize((4320,5760),Image.Resampling.LANCZOS).save(OUT/"03_figures_formulas.png")
    # 04 roles/typography
    im,d=page("swin",4,"ROLE-AWARE TRANSLATION","段落、标题、图注：按角色组织文本","批次沿用文档结构；字体样式由排版环节分别处理。")
    paste_panel(im,d,swin_after,(84,370),(690,1000),"TRANSLATED PREVIEW · SWIN")
    box(d,(810,370,1356,610),"BODY / CONTINUOUS","正文段落","按连续段落组织输入，保留上下文，而非拆成孤立句子。",GREEN)
    box(d,(810,630,1356,870),"CAPTION / STANDALONE","图注独立成单元","图注与正文角色区分，方便保持说明归属。",BLUE)
    box(d,(810,890,1356,1130),"FORMULA / PROTECTED","公式与标记保护","公式 token 尽量保护；不意味着能还原完整 LaTeX。",RED)
    d.text((84,1430),"排版策略",font=font(28,True),fill=INK)
    for i,(tag,desc) in enumerate([("宋体正文","正文采用中文衬线字体"),("黑体标题","标题强调层级"),("上标 / 符号","原页非文本区域保留"),("图注","与图表关联处理")]):
        x=84+i*318; d.rectangle((x,1490,x+292,1630),fill=WHITE,outline=LINE,width=2); d.text((x+18,1510),tag,font=font(23,True),fill=GREEN); textblock(d,(x+18,1554),desc,18,MUTE,255)
    d.text((84,1685),"说明：不同论文页面结构不同，译文效果与可读性需要逐篇检查。",font=font(19),fill=RED)
    footer(im,d,"SOURCE: LIU ET AL., ICCV 2021 · SWIN TRANSFORMER")
    im.resize((4320,5760),Image.Resampling.LANCZOS).save(OUT/"04_typography_roles.png")
    # 05 measured stages and providers
    im,d=page("runs",5,"LOCAL RUNS · PERFORMANCE + PROVIDERS","翻译耗时主要看模型与文本量","四份本地运行记录；Hy-MT2 1.8B Q4，经 Ollama 本地服务。")
    d.text((84,370),"阶段耗时（秒）",font=font(29,True),fill=INK)
    d.text((84,424),"读取 JSON 记录；不代表跨设备基准。",font=font(20),fill=MUTE)
    x0,y0=84,490; cols=[84,360,570,790,1040]; headers=["论文样本","翻译","排版","合成","总计"]
    for x,t in zip(cols,headers): d.text((x,y0),t,font=font(19,True),fill=MUTE)
    for j,key in enumerate(("attn","medsam","swin_sub","af2")):
        m=metrics[key]; yy=y0+62+j*100
        name={"attn":"Attention · 46 units","medsam":"MedSAM · 20 units","swin_sub":"Swin · 44 units","af2":"AlphaFold 2 · 35 units"}[key]
        d.line((84,yy-12,1356,yy-12),fill=LINE,width=1)
        vals=[name,f"{m['translate']:.1f}s",f"{m['typeset']:.2f}s",f"{m['compose']:.2f}s",f"{m['total']:.1f}s"]
        for x,t in zip(cols,vals): d.text((x,yy),t,font=font(21, x==1040),fill=GREEN if x==1040 else INK)
    box(d,(84,1010,680,1240),"OCR PROVIDERS","PaddleOCR / MinerU","支持 PaddleOCR、MinerU 本地与 MinerU Tasks API；识别质量依赖上游。",BLUE)
    box(d,(710,1010,1356,1240),"TRANSLATION API","统一 OpenAI-compatible 接口","本地示例使用 Ollama + Hy-MT2；本地 Ollama 场景无需 API key。",GREEN)
    d.rectangle((84,1290,1356,1600),fill=INK)
    d.text((118,1320),"边界说明",font=font(24,True),fill="#81d3aa")
    textblock(d,(118,1370),"这些是本机单次运行数据，耗时受硬件、服务状态与文本量影响。上游 OCR 准确度、复杂公式 Unicode 重建和不同 PDF 的布局差异，均需要单独核查。",24,WHITE,1170,1.5)
    footer(im,d,"MEASURED FROM .tmp_final_* / translation.json · LOCAL RUNS, NOT BENCHMARKS")
    im.resize((4320,5760),Image.Resampling.LANCZOS).save(OUT/"05_performance_providers.png")
    # 06 product / teaser
    im,d=page("product",6,"PAPERFORGE-TRANS · CLI TOOLCHAIN","从首次配置到论文翻译，一条命令完成","交互式 TUI 向导测试翻译 API、引导 OCR 凭据；配置保存后即可翻译。")
    x,y,w,h=84,370,1272,760
    d.rounded_rectangle((x,y,x+w,y+h),radius=12,fill="#171816",outline=LINE,width=2)
    d.rounded_rectangle((x,y,x+w,y+48),radius=12,fill="#252723")
    d.rectangle((x,y+30,x+w,y+48),fill="#252723")
    for i,col in enumerate((RED,"#c99a2e",GREEN)):
        d.ellipse((x+20+i*25,y+16,x+32+i*25,y+28),fill=col)
    d.text((x+112,y+13),"PAPERFORGE-TRANS  /  FIRST-RUN SETUP",font=font(16,mono=True),fill="#c5c7c1")
    lines=[
        ("$ paperforge-trans setup", "#81d3aa"),
        ("┌ PaperForge-trans 首次配置", WHITE),
        ("[1/3] 翻译 API（OpenAI 兼容接口）", "#81d3aa"),
        ("  本地 Ollama（无需 API Key）: https://ollama.com/download", "#c5c7c1"),
        ("  ✓ 连接成功，示例译文：您好。", "#81d3aa"),
        ("[2/3] OCR 版式解析", "#81d3aa"),
        ("  PaddleOCR 服务: https://aistudio.baidu.com/paddleocr/task", "#c5c7c1"),
        ("  PaddleOCR Token: https://aistudio.baidu.com/account/accessToken", "#c5c7c1"),
        ("  MinerU API Token: https://mineru.net/apiManage/token", "#c5c7c1"),
        ("[3/3] 确认配置", "#81d3aa"),
        ("  ✓ 配置已保存", "#81d3aa"),
        ("", WHITE),
        ("$ paperforge-trans translate paper.pdf --output out", WHITE),
    ]
    for i,(line,col) in enumerate(lines):
        line_y=y+68+i*40
        if line.startswith("  ✓ "):
            d.line((x+38,line_y+16,x+43,line_y+21,x+52,line_y+10),fill=col,width=3)
            line=line[4:]
            line_x=x+58
        else:
            line_x=x+28
        d.text((line_x,line_y),line,font=font(19),fill=col)
    cards=[
        ("01 / CLI + TUI","命令行工具链","首次运行进入交互式配置向导。",GREEN),
        ("02 / CONFIG","配置持久化","翻译 API 与 OCR 提供商配置保存到本机。",BLUE),
        ("03 / LICENSE","开源 Apache-2.0","代码与发行版本公开，欢迎提 Issue。",RED),
        ("04 / RELEASE","Windows / macOS / Linux","跨平台 CLI Release。",GREEN),
    ]
    for i,(label,title,desc,col) in enumerate(cards):
        cx=84+(i%2)*646; cy=1170+(i//2)*175
        box(d,(cx,cy,cx+620,cy+150),label,title,desc,col)
    d.text((84,1535),"github.com/LLLin000/PaperForge-trans",font=font(25,mono=True),fill=GREEN)
    footer(im,d,"OPEN SOURCE CLI · DOWNSTREAM OF PAPERFORGE-OCR")
    im.resize((4320,5760),Image.Resampling.LANCZOS).save(OUT/"06_teaser.png")

if __name__ == "__main__":
    main()
