"""アプリのアイコン（Aero 調のガラス）の SVG を、このフォルダに書き出す。python3 make.py
形は単純にして、質感は「色のついた面・縁の光・上の映り込み」で出す。<名前>-32.svg と、面と縁を濃くした <名前>-16.svg を作る
PNG（webapps/<名前>/icon.png・small_icon.png、apps/<名前>/assets/）は、ブラウザの canvas で 32px と 16px に描いて書き出したもの"""
import math
import os

D = os.path.dirname(os.path.abspath(__file__))

FOLDER_BACK = 'M3 7.5 Q3 6.5 4 6.5 H10.6 Q11.2 6.5 11.6 7 L13 8.8 H27.8 Q29 8.8 29 10 V25.2 Q29 26.5 27.7 26.5 H4.3 Q3 26.5 3 25.2 Z'
FOLDER_FRONT = 'M3.6 12.6 H28.4 Q29.8 12.6 29.6 14 L28.4 25.3 Q28.3 26.5 27 26.5 H5 Q3.7 26.5 3.6 25.3 L2.4 14 Q2.2 12.6 3.6 12.6 Z'
LENS = (20, 17.6, 5.4)
HANDLE = 'M23.9 21.2 L28.6 25.9'
MAP = ['M3.5 8.8 L11.5 6.2 V25 L3.5 27.6 Z', 'M11.5 6.2 L20.5 8.8 V27.6 L11.5 25 Z', 'M20.5 8.8 L28.5 6.2 V25 L20.5 27.6 Z']
COMPASS = (22.5, 21.5, 6.3)

def circle(c):
    x, y, r = c
    return f'M{x-r} {y} a{r} {r} 0 1 0 {2*r} 0 a{r} {r} 0 1 0 {-2*r} 0 Z'

class Glass:
    def __init__(self, style, small=False):
        self.style, self.small = style, small  # 'liquid' / 'aero'
        self.defs, self.body, self.n = [], [], 0
        self.defs.append('<filter id="blur" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation=".6"/></filter>')
        self.defs.append('<filter id="shadow" x="-20%" y="-20%" width="140%" height="160%"><feGaussianBlur stdDeviation="1"/></filter>')
        # 縁の光：左上と右下が光り、間は消える（Liquid Glass の縁）
        self.defs.append('<linearGradient id="rim" x1="0" y1="0" x2="1" y2="1">'
                         '<stop offset="0" stop-color="#fff" stop-opacity="1"/><stop offset=".45" stop-color="#fff" stop-opacity=".15"/>'
                         '<stop offset=".7" stop-color="#fff" stop-opacity=".1"/><stop offset="1" stop-color="#fff" stop-opacity=".75"/></linearGradient>')
        self.defs.append('<linearGradient id="sheen" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".7"/><stop offset="1" stop-color="#fff" stop-opacity=".12"/></linearGradient>')

    def shape(self, path, color, dark, alpha=(.28, .5), width=.9, sheen_to=None, deep=None, rule='nonzero'):
        self.n += 1
        g, c = f'g{self.n}', f'c{self.n}'
        a0, a1 = (alpha[0] + .2, alpha[1] + .2) if self.style == 'liquid' else (alpha[0] + .42, alpha[1] + .4)
        if self.small:
            a0, a1, width = min(a0 + .2, .95), min(a1 + .2, .97), width * 1.8
        bottom = color
        if self.style == 'aero':
            a0, a1, bottom = .82, .95, deep or color
        self.defs.append(f'<linearGradient id="{g}" x1="0" y1="0" x2=".35" y2="1"><stop offset="0" stop-color="{color}" stop-opacity="{a0}"/><stop offset="1" stop-color="{bottom}" stop-opacity="{a1}"/></linearGradient>')
        self.defs.append(f'<clipPath id="{c}"><path d="{path}" clip-rule="{rule}"/></clipPath>')
        b = self.body
        b.append(f'<path d="{path}" fill="url(#{g})" fill-rule="{rule}"/>')
        # 内側の柔らかい光（ガラスの厚み）
        b.append(f'<g clip-path="url(#{c})"><path d="{path}" fill="none" stroke="#fff" stroke-width="2.2" opacity=".45" filter="url(#blur)"/>')
        if self.style == 'aero' and sheen_to is not None:
            b.append(f'<path d="M0 0 H32 V{sheen_to - 1} L0 {sheen_to + 1} Z" fill="url(#sheen)"/>')
        b.append('</g>')
        b.append(f'<path d="{path}" fill="none" stroke="{dark}" stroke-opacity="{(.35 if self.style == "liquid" else .7) + (.3 if self.small else 0)}" stroke-width="{1.3 if self.small else .5}" stroke-linejoin="round"/>')
        b.append(f'<path d="{path}" fill="none" stroke="url(#rim)" stroke-width="{width}" stroke-linejoin="round"/>')

    def raw(self, s):
        self.body.append(s)

    def shadow(self, cx, cy, rx):
        self.raw(f'<ellipse cx="{cx}" cy="{cy}" rx="{rx}" ry="1.3" fill="#0a1a33" opacity=".22" filter="url(#shadow)"/>')

    def svg(self):
        return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><defs>{"".join(self.defs)}</defs>{"".join(self.body)}</svg>'

def rrect(x, y, w, h, r):
    return f'M{x+r} {y} H{x+w-r} Q{x+w} {y} {x+w} {y+r} V{y+h-r} Q{x+w} {y+h} {x+w-r} {y+h} H{x+r} Q{x} {y+h} {x} {y+h-r} V{y+r} Q{x} {y} {x+r} {y} Z'

def ring(cx, cy, r1, r2):
    return circle((cx, cy, r1)) + ' ' + circle((cx, cy, r2))

def gear(cx, cy, n=8, ro=13, ri=10.2, hole=4.6):
    pts = []
    for i in range(n * 4):
        a = math.pi * 2 * i / (n * 4) - math.pi / 2
        r = ro if i % 4 in (1, 2) else ri
        pts.append(f'{cx + r * math.cos(a):.2f} {cy + r * math.sin(a):.2f}')
    return 'M' + ' L'.join(pts) + ' Z ' + circle((cx, cy, hole))

def make(style, small, draw):
    g = Glass(style, small)
    draw(g)
    return g.svg()

def folder(g):
    g.shadow(16, 28.3, 12.5)
    g.shape(FOLDER_BACK, '#f0a225', '#6b420a', sheen_to=13, deep='#b86a06')
    g.shape(FOLDER_FRONT, '#ffbb2e', '#6b420a', sheen_to=19, deep='#e07f08')

def chat(g):
    g.shadow(16, 28.5, 11)
    g.shape('M6 4.5 H26 Q29 4.5 29 7.5 V18.5 Q29 21.5 26 21.5 H13.5 L8 27 V21.5 H6 Q3 21.5 3 18.5 V7.5 Q3 4.5 6 4.5 Z', '#38c6d2', '#0a4a55', sheen_to=12, deep='#0b7f93')
    g.raw(''.join(f'<circle cx="{x}" cy="13" r="2" fill="#fff"/>' for x in (10, 16, 22)))

def memo(g):
    g.shadow(16, 29.3, 11)
    g.shape(rrect(5, 3, 22, 25.5, 1.5), '#ffe866', '#6b5210', sheen_to=13, deep='#f2b81c')
    g.shape(rrect(5, 3, 22, 5.5, 1.5), '#d9893a', '#5a3208', sheen_to=5.5, deep='#94520f')
    g.raw(''.join(f'<path d="M9 {y} H{x}" stroke="#7a5a10" stroke-opacity=".75" stroke-width="1.6" stroke-linecap="round"/>' for y, x in ((13, 23), (17, 23), (21, 23), (25, 18))))

def player(g):
    g.shadow(16, 29.5, 11)
    g.shape(rrect(3, 3, 26, 26, 6), '#c45ce6', '#3d0a5c', sheen_to=14, deep='#6e1a9e')
    note = ('M12.2 10 L25 7 V10.6 L12.2 13.6 Z M12.2 10 H14 V22 H12.2 Z M23.2 7.4 H25 V19 H23.2 Z '
            + circle((10.6, 22.2, 2.9)) + ' ' + circle((21.6, 19.2, 2.9)))
    g.shape(note, '#fff27a', '#7a5a00', sheen_to=14, deep='#f5b800')

def settings(g):
    g.shadow(16, 29.5, 11)
    g.shape(gear(16, 15.5), '#b4bfcd', '#2a3340', sheen_to=13, deep='#5a6678', rule='evenodd')

def monitor(g, screen, deep_screen):
    g.shadow(16, 29.4, 10)
    g.shape('M13 22 H19 L20.2 26.5 H11.8 Z', '#9aa6b6', '#2a3340', deep='#4a5566')
    g.shape(rrect(8.5, 26, 15, 2.6, 1.2), '#9aa6b6', '#2a3340', deep='#4a5566')
    g.shape(rrect(2.5, 4, 27, 19, 2), '#6a7688', '#1c2430', sheen_to=11, deep='#2c3444')
    g.shape(rrect(5, 6.5, 22, 14, .8), screen, '#0a1530', sheen_to=11.5, deep=deep_screen)

def sysinfo(g):
    monitor(g, '#3a7cf0', '#0f2a9a')
    g.raw('<path d="M8 10 H19" stroke="#7ff0ff" stroke-width="1.6" stroke-linecap="round"/>'
          '<path d="M8 13.5 H23" stroke="#fff" stroke-opacity=".85" stroke-width="1.4" stroke-linecap="round"/>'
          '<path d="M8 17 H16" stroke="#fff" stroke-opacity=".85" stroke-width="1.4" stroke-linecap="round"/>')

def taskmgr(g):
    monitor(g, '#34465c', '#0b121c')
    for x, y in ((8, 15), (12.5, 11.5), (17, 13.5), (21.5, 9)):
        g.shape(rrect(x, y, 3, 19 - y, .5), '#6af07e', '#0a4a18', deep='#18a03a')

def i3js(g):
    g.shadow(16, 29, 10)
    g.raw(''.join(f'<rect x="{x}" y="{y}" width="3.5" height="1.8" rx=".5" fill="#8a94a4"/>' for x in (2.8, 25.7) for y in (8.5, 12.5, 16.5, 20.5)))
    g.shape(rrect(6, 5, 20, 21, 2), '#5d6676', '#11161e', sheen_to=13, deep='#1e242e')
    g.raw('<text x="16" y="20.2" text-anchor="middle" font-family="Helvetica, Arial, sans-serif" font-weight="bold" font-size="12" fill="#fff">i3</text>')

def webapp(g):
    g.shadow(16, 29.5, 10)
    g.shape(circle((16, 15.5, 12.5)), '#4aa0f5', '#0a2a6a', sheen_to=11, deep='#1450c0')
    for d in ('M8 8.5 Q12 6 15 8.5 Q16 12 12.5 13.5 Q10 16 7 14 Q5 11 8 8.5 Z',
              'M17.5 15 Q22 13 25.5 15.5 Q27 19.5 23.5 22.5 Q20 25 17.5 22 Q16 18.5 17.5 15 Z',
              'M9 20 Q11.5 19.5 12.5 22 Q12 24.5 10 24.5 Q8 23 9 20 Z'):
        g.shape(d, '#62dc6a', '#0a4a18', deep='#1a9a32')

def code(g):
    g.shadow(16, 29.5, 11)
    g.shape(rrect(3, 4, 26, 24, 4), '#4a86e8', '#0a2a6a', sheen_to=13, deep='#1a48a8')
    g.raw('<path d="M12 10.5 L6.8 16 L12 21.5 M20 10.5 L25.2 16 L20 21.5 M17.6 9.5 L14.4 22.5" fill="none" stroke="#fff" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"/>')

def calc(g):
    g.shadow(16, 29.5, 10)
    g.shape(rrect(5, 2.5, 22, 26.5, 3), '#6a7688', '#1c2430', sheen_to=13, deep='#2c3444')
    g.shape(rrect(8, 5.5, 16, 6.5, 1), '#c8f0a0', '#2a4a14', deep='#86c060')
    for y in (14.5, 19, 23.5):
        for x in (8, 13.9, 19.8):
            hot = x > 19
            g.shape(rrect(x, y, 4.2, 3.2, .7), '#ffb04a' if hot else '#ffffff', '#5a3208' if hot else '#2a3340', width=.5, deep='#e8700f' if hot else '#c4ccd8')

def explorer_(g):
    folder(g)
    g.raw(f'<path d="{HANDLE}" stroke="#24344d" stroke-opacity=".85" stroke-width="3" stroke-linecap="round"/>')
    g.raw('<path d="M24.6 21.2 L28.3 24.9" stroke="#fff" stroke-opacity=".7" stroke-width=".6" stroke-linecap="round"/>')
    g.shape(circle(LENS), '#6fb4f5', '#1d3a66', width=1.5, sheen_to=17.6, deep='#1f6fc8')

def web_(g):
    g.shadow(16, 28.4, 13)
    for p, top, deep in zip(MAP, ['#3cc24c', '#1f9a33', '#3cc24c'], ['#13772a', '#0b5a1f', '#13772a']):
        g.shape(p, top, '#0d4416', sheen_to=14, deep=deep)
    g.shape(circle(COMPASS), '#ffc52e', '#6b420a', width=1.2, sheen_to=19.5, deep='#d98a06')
    x, y, _ = COMPASS
    g.raw(f'<path d="M{x} {y} L{x+3} {y-3}" stroke="#e8432f" stroke-width="1.5" stroke-linecap="round"/>'
          f'<path d="M{x} {y} L{x-3} {y+3}" stroke="#fff" stroke-opacity=".9" stroke-width="1.5" stroke-linecap="round"/>')

def clock(g):
    g.shadow(16, 29.5, 11)
    g.shape(circle((16, 15.5, 12.5)), '#ff8a5c', '#6b1e0a', sheen_to=11, deep='#d8401f')
    g.shape(circle((16, 15.5, 9)), '#ffffff', '#6b1e0a', deep='#dfe6ee')
    g.raw('<path d="M16 9.2 V15.5 L20.4 18" fill="none" stroke="#24344d" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>')

def store(g):
    g.shadow(16, 29.5, 11)
    g.raw(f'<path d="M11 12 V8.5 Q11 3.5 16 3.5 Q21 3.5 21 8.5 V12" fill="none" stroke="#0a4a2a" stroke-width="{3 if g.small else 2.4}" stroke-linecap="round"/>')
    g.shape('M5.5 9 H26.5 L28 26.2 Q28.2 28.5 26 28.5 H6 Q3.8 28.5 4 26.2 Z', '#3ccf8a', '#0a4a2a', sheen_to=16, deep='#0f8a55')
    g.raw('<path d="M16 13.5 V23 M11.8 19 L16 23.2 L20.2 19" fill="none" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"/>')

def paint(g):
    g.shadow(16, 29.3, 11)
    g.shape('M15 4 Q28.5 3.5 29 14.5 Q29 20.5 23 20.5 H20 Q17.6 20.5 18.4 23.2 Q19.4 27.5 15 27.5 Q3 27 3 16 Q3.5 4.5 15 4 Z', '#e8b878', '#5a3208', sheen_to=13, deep='#b0702c')
    for x, y, color, dark in ((9, 13, '#f0503c', '#6b1008'), (15.5, 9.2, '#ffd83a', '#6b5210'), (22.5, 12.5, '#4ac45a', '#0a4a18'), (9.5, 20.5, '#3a8cf0', '#0a2a6a')):
        g.shape(circle((x, y, 2.6)), color, dark)

def format_(g):
    g.shadow(16, 29.5, 8)
    g.shape(rrect(11, 2.5, 10, 9, 1), '#e4eaf2', '#2a3340', sheen_to=7, deep='#a4b0c0')
    g.raw(''.join(f'<rect x="{x}" y="5.5" width="2.2" height="2.6" fill="#24344d"/>' for x in (13, 16.8)))
    g.shape(rrect(8, 10.5, 16, 18.5, 3), '#4aa0f5', '#0a2a6a', sheen_to=18, deep='#1450c0')
    g.raw('<path d="M12 15.5 L20 23.5 M20 15.5 L12 23.5" fill="none" stroke="#fff" stroke-width="2.6" stroke-linecap="round"/>')

def reversi(g):
    g.shadow(16, 29.5, 11)
    g.shape(rrect(3, 3, 26, 26, 5), '#34a85a', '#0d4420', sheen_to=13, deep='#146b34')
    g.raw('<path d="M16 4.5 V27.5 M4.5 16 H27.5" stroke="#0d4420" stroke-opacity=".55" stroke-width="1"/>')
    g.shape(circle((10.5, 10.5, 4)), '#ffffff', '#5a6470', width=.7, deep='#cfd6e0')
    g.shape(circle((21.5, 21.5, 4)), '#ffffff', '#5a6470', width=.7, deep='#cfd6e0')
    g.shape(circle((21.5, 10.5, 4)), '#485260', '#0a0e14', width=.7, deep='#181c24')
    g.shape(circle((10.5, 21.5, 4)), '#485260', '#0a0e14', width=.7, deep='#181c24')

def print_(g):
    g.shadow(16, 28.8, 12)
    g.shape(rrect(8, 3, 16, 11, 1), '#ffffff', '#5a6470', deep='#dfe5ee')
    g.shape(rrect(3, 10.5, 26, 13, 2.5), '#8d9bb0', '#1c2430', sheen_to=16, deep='#4a576c')
    g.shape(rrect(8, 18.5, 16, 10, 1), '#ffffff', '#5a6470', deep='#e4e9f1')
    g.raw('<path d="M11 22 H21 M11 25.2 H18" stroke="#2f7fd6" stroke-width="1.5" stroke-linecap="round"/><circle cx="25" cy="14.2" r="1.3" fill="#7df08a"/>')

APPS = dict(webtraveler=web_, explorer=explorer_, chat=chat, memo=memo, player=player, settings=settings,
            sysinfo=sysinfo, taskmgr=taskmgr, i3js=i3js, webapp=webapp, desktop=folder, code=code, calc=calc, clock=clock, store=store, paint=paint, format=format_, reversi=reversi, print=print_)
OUT = D
for name, draw in APPS.items():
    open(os.path.join(OUT, f'{name}-32.svg'), 'w').write(make('aero', False, draw))
    open(os.path.join(OUT, f'{name}-16.svg'), 'w').write(make('aero', True, draw))
print(' '.join(APPS))
