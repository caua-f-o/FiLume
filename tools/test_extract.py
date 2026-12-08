#!/usr/bin/env python3
"""Confere os desenhos da ferramenta Extrair contra a página.

Uso: test_extract.py pasta [pasta ...]   (pastas geradas por extract_cli)

Para cada área/objeto exportado:
  - SVG do FiPDF desenhado pelo Chromium;
  - EMF do FiPDF aberto pelo LibreOffice (exportado para PDF e desenhado pela pdfium);
  - PDF do trecho gerado pelo FiPDF, desenhado pela pdfium;
e cada um comparado com a renderização da pdfium do mesmo trecho.
Diferença = % de pixels sem correspondente (canal diferindo mais de 64) num
raio de 1 px; fontes substitutas ainda dão um pouco de diferença no texto.
Grava cmp_<nome>.png (página | SVG | EMF | diferenças) em cada pasta.
"""
import json, os, re, subprocess, sys, tempfile
from PIL import Image, ImageChops

HERE = os.path.dirname(os.path.abspath(__file__))


def diff(a, b):
    """% de pixels sem correspondente (diferença > 64 em algum canal) num raio de 1 px."""
    import numpy as np
    A = np.asarray(a.convert('RGB'), dtype=np.int16)
    B = np.asarray(b.convert('RGB').resize(a.size), dtype=np.int16)
    h, w, _ = A.shape
    P = np.pad(B, ((1, 1), (1, 1), (0, 0)), mode='edge')
    best = None
    for dy in (0, 1, 2):
        for dx in (0, 1, 2):
            d = np.abs(A - P[dy:dy + h, dx:dx + w]).max(axis=2)
            best = d if best is None else np.minimum(best, d)
    bad = best > 64
    mask = Image.fromarray((bad * 255).astype('uint8'))
    return 100.0 * bad.sum() / (w * h), mask


def main(dirs):
    rows = []
    for d in dirs:
        for line in open(os.path.join(d, 'manifest.tsv'), encoding='utf-8'):
            f = line.rstrip('\n').split('\t')
            if len(f) > 9 and f[1] in ('area', 'imagem', 'desenho', 'grupo', 'forma'):
                rows.append((d, f))
    # EMF -> SVG pelo LibreOffice, por pasta
    for d in dirs:
        lo = os.path.join(d, 'lo'); os.makedirs(lo, exist_ok=True)
        emfs = [os.path.join(d, f[0] + '.emf') for dd, f in rows if dd == d]
        if emfs:
            # SVG: só para achar onde o LibreOffice pôs o desenho na folha.
            # PDF: o desenho em si (a exportação SVG do LibreOffice perde o
            # espaçamento por caractere do EMF; a PDF não).
            for fmt in ('svg', 'pdf'):
                subprocess.run(['soffice', '--headless', '--convert-to', fmt, '--outdir', lo] + emfs,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=900)
    jobs = []
    emf_from_pdf = []
    for d, f in rows:
        name, w, h = f[0], int(f[7]), int(f[8])
        jobs.append({'svg': os.path.join(d, name + '.svg'), 'png': os.path.join(d, name + '.svg.png'), 'w': w, 'h': h})
        los = os.path.join(d, 'lo', name + '.svg')
        lop = os.path.join(d, 'lo', name + '.pdf')
        if os.path.exists(los) and os.path.exists(lop):
            m = re.search(r'class="BoundingBox"[^>]*x="(-?\d+)" y="(-?\d+)" width="(\d+)" height="(\d+)"',
                          open(los, encoding='utf-8', errors='replace').read())
            if m:
                x, y, bw, bh = (int(v) for v in m.groups())  # 1/100 mm na folha
                emf_from_pdf.append((lop, os.path.join(d, name + '.emf.png'), x, y, bw, bh, w, h))
    with tempfile.NamedTemporaryFile('w', suffix='.json', delete=False) as t:
        json.dump(jobs, t)
    subprocess.run(['node', os.path.join(HERE, 'raster_svg.js'), t.name], check=True, cwd='/tmp')
    os.unlink(t.name)
    # PDF do trecho gerado pelo FiPDF -> pdfium
    render = os.path.join(HERE, '..', 'target', 'release', 'examples', 'render')
    for d, f in rows:
        pdf = os.path.join(d, f[0] + '.pdf')
        if os.path.exists(pdf):
            subprocess.run([render, pdf, '0', '144', os.path.join(d, f[0] + '.pdf.png')], check=False,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    # PDF do LibreOffice -> pdfium (render_region) recortado na caixa do desenho
    cli = os.path.join(HERE, '..', 'target', 'release', 'examples', 'render_region')
    for pdf, png, x, y, bw, bh, w, h in emf_from_pdf:
        subprocess.run([cli, pdf, '0', str(x), str(y), str(x + bw), str(y + bh), str(w), str(h), png], check=False)
    print(f"{'arquivo':34} {'tipo':8} {'px':>9} {'cam':>4} {'txt':>4}  {'SVG %':>6} {'EMF %':>6} {'PDF %':>6}  avisos")
    for d, f in rows:
        name = f[0]
        ref = Image.open(os.path.join(d, name + '.png'))
        out = [ref.convert('RGB')]
        res = []
        for ext in ('svg', 'emf', 'pdf'):
            p = os.path.join(d, f'{name}.{ext}.png')
            if os.path.exists(p):
                im = Image.open(p)
                pct, mask = diff(ref, im)
                res.append(f'{pct:6.2f}')
                out += [im.convert('RGB'), mask.convert('RGB')]
            else:
                res.append('  falha')
        W = sum(i.size[0] for i in out) + 8 * (len(out) - 1)
        sheet = Image.new('RGB', (W, ref.size[1]), (128, 128, 128))
        x = 0
        for i in out:
            sheet.paste(i, (x, 0)); x += i.size[0] + 8
        sheet.save(os.path.join(d, f'cmp_{name}.png'))
        print(f"{os.path.basename(d) + '/' + name:34} {f[1]:8} {f[7] + 'x' + f[8]:>9} {f[9]:>4} {f[10]:>4}  {res[0]} {res[1]} {res[2]}  {f[12] if len(f) > 12 else ''}")


def text_check(dirs):
    """Palavras do texto da área (página inteira) x texto da página pela pdfium."""
    from collections import Counter
    print(f"\n{'texto da área':34} {'palavras':>8} {'faltam':>7} {'sobram':>7}")
    for d in dirs:
        for f in sorted(os.listdir(d)):
            m = re.match(r'p(\d+)_area\.txt$', f)
            if not m:
                continue
            ref = os.path.join(d, f'p{m.group(1)}_pagina.txt')
            if not os.path.exists(ref):
                continue
            a = Counter(open(os.path.join(d, f), encoding='utf-8').read().split())
            b = Counter(open(ref, encoding='utf-8').read().split())
            print(f"{os.path.basename(d) + '/' + f:34} {sum(b.values()):8} {sum((b - a).values()):7} {sum((a - b).values()):7}")


if __name__ == '__main__':
    text_check(sys.argv[1:])
    main(sys.argv[1:])
