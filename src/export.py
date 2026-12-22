import sys,json,os,datetime,html,uuid
import base64,io
from reportlab.lib.utils import ImageReader
from pathlib import Path
from reportlab.pdfgen.canvas import Canvas
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
from reportlab.lib.utils import simpleSplit
from reportlab.graphics.shapes import Drawing,PolyLine,Circle,String,Line
from reportlab.graphics import renderPDF,renderSVG
from reportlab.lib.colors import HexColor
from math import atan2,cos,sin
sys.stdout.reconfigure(encoding='utf-8')
data=json.load(sys.stdin.buffer)
session=data['session']
root=Path(sys.argv[1])
root.mkdir(parents=True,exist_ok=True)
now=datetime.datetime.now()
name=now.strftime('%Y-%m-%d_%H-%M-%S-')+uuid.uuid4().hex[:6]
folder=root/name
folder.mkdir()
(folder/'session.json').write_text(json.dumps(data,ensure_ascii=False,indent=2),encoding='utf8')
pdfmetrics.registerFont(TTFont('MathText',str(Path(os.environ['WINDIR'])/'Fonts'/'arial.ttf')))
pdf=Canvas(str(folder/'proof.pdf'),pagesize=(1080,840))
def page(title):
    pdf.setFillColorRGB(.04,.32,.34)
    pdf.setFont('MathText',23)
    pdf.drawString(40,785,title)
    pdf.setFillColorRGB(.1,.16,.2)
    pdf.setFont('MathText',17)
    return 735
y=page('Proof companion   /   '+now.strftime('%d %b %Y'))
def section(title,body):
    global y
    if not body:return
    for line in [title]+simpleSplit(body,'MathText',17,980)+['']:
        if y<45:
            pdf.showPage()
            y=page('Continued')
        pdf.drawString(40,y,line)
        y-=25
section('Problem',session['problem'])
section('My draft',session['draft'])
for i,r in enumerate(session['revisions'],1):
    section('Attempt '+str(i),r['proof'])
    section('Feedback',r['feedback'])
section('Reference proof',session['reference'])
section('Takeaway',data['note'])
pdf.showPage()
def color(item):
    return HexColor(dict(blue='#1e56cb',red='#cf263b',orange='#d05a08',purple='#8236b8',green='#248038',black='#1e2028').get(item.get('color'),'#006a63'))
def pt(p):return p[0],700-p[1]
def diagram(shapes):
    d=Drawing(1000,700)
    for s in shapes:
        green=color(s)
        width=s.get('stroke',s.get('stroke_width',2.4))
        k=s['kind']
        if k=='label':
            d.add(String(*pt(s['at']),s['text'],fontName='MathText',fontSize=24*s.get("font_scale",1),textAnchor='middle',fillColor=green))
        elif k=='circle':
            d.add(Circle(*pt(s['center']),s['radius'],fillColor=None,strokeColor=green,strokeWidth=width))
        elif k=='path':
            d.add(PolyLine([v for p in s['points'] for v in pt(p)],strokeWidth=width,strokeColor=green))
        else:
            x,y0=pt(s['from'])
            a,b=pt(s['to'])
            d.add(Line(x,y0,a,b,strokeWidth=width,strokeColor=green))
            if k=='arrow':
                for angle in (-.45,.45):
                    t=atan2(y0-b,x-a)+angle
                    d.add(Line(a,b,a+18*cos(t),b+18*sin(t),strokeWidth=width,strokeColor=green))
    return d
ink=session['strokes']
used={n for n,entries in enumerate(data['pages']) if entries} or {0}
pieces=[obj for obj in data['pieces'] if not obj['hidden']]
used.update(obj['page'] for obj in pieces)
for stroke in ink:
    used.update(int(p[1]) for p in stroke)
for n in sorted(used):
    y=page('Whiteboard   /   '+str(n+1))
    if n<len(data['pages']):
        shapes=[]
        for entry in data['pages'][n]:
            if isinstance(entry,str):section('',entry)
            elif 'text' in entry:
                pdf.saveState()
                pdf.setFillColor(color(entry))
                section('',entry['text'])
                pdf.restoreState()
            else:
                shapes.extend(entry['shapes'])
        if shapes:
            d=diagram(shapes)
            renderPDF.draw(d,pdf,40,30)
            renderSVG.drawToFile(d,str(folder/f'diagram-{n+1}.svg'))
    for index,obj in enumerate(pieces):
        if obj['page']!=n:continue
        x,top,w,h=obj['bounds']
        raw=base64.b64decode(obj['art']['png'])
        pdf.drawImage(ImageReader(io.BytesIO(raw)),40+x,730-top-h,w,h,mask='auto')
        (folder/f'piece-{index+1}.png').write_bytes(raw)
    pdf.saveState()
    clip=pdf.beginPath()
    clip.rect(40,30,1000,700)
    pdf.clipPath(clip,stroke=0)
    pdf.setLineWidth(2.5)
    for index,stroke in enumerate(ink):
        if len(stroke)<2:continue
        colors=session.get('pen_colors',[])
        pdf.setStrokeColor(color({'color':colors[index] if index<len(colors) else 'black'}))
        path=pdf.beginPath()
        for i,(x,v) in enumerate(stroke):
            (path.moveTo if i==0 else path.lineTo)(40+1000*x,730-700*(v-n))
        pdf.drawPath(path)
    pdf.restoreState()
    pdf.showPage()
pdf.save()
def clean(s):return html.escape(' '.join(s.split())).replace('|','/').replace('[','(').replace(']',')')
with (root/'Progress.md').open('a',encoding='utf8') as log:
    if log.tell()==0:log.write('# Math practice\n\n')
    log.write(f"- [{now:%d %b %Y %H:%M}]({name}/proof.pdf) · {clean(session['problem'])} · {len(session['revisions'])} reviewed attempts · {clean(data['note'])}\n")
print(folder)
