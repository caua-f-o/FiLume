// Gera os ícones de tipo de arquivo (assets/filetype_<tipo>.ico).
//
// Esquema de todos os tipos: a folha preenchida do Tabler Icons ("file",
// filled) na cor do tipo, com a sigla do tipo (traços do "file-type-<tipo>"
// do Tabler) em quase branco dentro dela. Tabler Icons: MIT, @tabler/icons 3.31.0.
//
// Cada tamanho é desenhado à parte pelo Chromium (Playwright), para ficar
// nítido também em 16 e 32 px. O .ico guarda cada tamanho como PNG
// (formato aceito pelo Windows Vista em diante).
//
// Vídeo: um ícone por formato, desenhados a partir do "movie" do Tabler
// (película com perfurações), deitado: as perfurações viram as fileiras de
// cima e de baixo e o quadro do meio leva a sigla do formato. Cada família de
// formatos tem sua cor. Em 16–20 px a sigla não caberia legível: o quadro do
// meio mostra só um "play".
//
// Uso: node tools/gen_filetype_icon.js [tipo ...] [--previa pasta]
//      sem tipos, gera todos os da tabela TYPES (e os de vídeo).
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');

const ROOT = path.join(__dirname, '..');

// Quase branco (não puro), igual em todos os tipos.
const TEXT = '#F4F1EC';

// Folha preenchida (tabler-icons/filled/file.svg, viewBox 24×24).
const SHEET = [
  'M12 2l.117 .007a1 1 0 0 1 .876 .876l.007 .117v4l.005 .15a2 2 0 0 0 1.838 1.844l.157 .006h4l.117 .007a1 1 0 0 1 .876 .876l.007 .117v9a3 3 0 0 1 -2.824 2.995l-.176 .005h-10a3 3 0 0 1 -2.995 -2.824l-.005 -.176v-14a3 3 0 0 1 2.824 -2.995l.176 -.005h5z',
  'M19 7h-4l-.001 -4.001z',
];

// Cada tipo: cor e os traços da sigla, copiados do "file-type-<tipo>" do
// Tabler (a sigla ocupa x 5–20, y 15–21 no desenho original).
const TYPES = {
  pdf: {
    color: '#C8323C',
    letters: [
      'M5 18h1.5a1.5 1.5 0 0 0 0 -3h-1.5v6',
      'M17 18h2',
      'M20 15h-3v6',
      'M11 15v6h1a2 2 0 0 0 2 -2v-2a2 2 0 0 0 -2 -2h-1z',
    ],
  },
  // linhas de texto no lugar da sigla: vale para TXT, código e dados
  text: { color: '#5F7A6C', letters: ['M5.5 13.5h14', 'M5.5 18h14', 'M5.5 22.5h8'] },
};

// Formatos de vídeo: [extensão, sigla, cor]. A ordem é a mesma de VIDEO_TYPES
// do FiMotion (o ícone de recurso de cada um é 10 + posição). "video" é o
// ícone genérico (recurso 2), com "play" em todos os tamanhos.
const VIDEO = [
  ['mp4', 'MP4', '#7C4DDB'],
  ['m4v', 'M4V', '#5E35B1'],
  ['mkv', 'MKV', '#00796B'],
  ['webm', 'WEBM', '#1565C0'],
  ['avi', 'AVI', '#D84315'],
  ['mov', 'MOV', '#455A64'],
  ['wmv', 'WMV', '#283593'],
  ['flv', 'FLV', '#C62828'],
  ['mpg', 'MPG', '#AD1457'],
  ['mpeg', 'MPEG', '#AD1457'],
  ['3gp', '3GP', '#558B2F'],
  ['ts', 'TS', '#6D4C41'],
  ['m2ts', 'M2TS', '#6D4C41'],
  ['mts', 'MTS', '#6D4C41'],
  ['ogv', 'OGV', '#A35F00'],
];
for (const [ext, label, color] of VIDEO) TYPES[`video_${ext}`] = { movie: true, label, color };
TYPES.video = { movie: true, label: '', color: '#7C4DDB' };

// "movie" do Tabler (outline/movie.svg) girado 90°: moldura 20×16 com cantos
// de raio 2; as divisões das colunas de perfuração (x=8 e x=16 no original)
// viram as fileiras y=7.6 e y=16.4, e as divisões das células viram os furos.
function movie(t, size) {
  const holes = [];
  const n = size <= 20 ? 3 : 4;
  for (let i = 0; i < n; i++) {
    const x = 2 + 20 * (i + 0.5) / n;
    for (const y of [5.8, 18.2]) holes.push(`<rect x="${x - 1.45}" y="${y - 0.95}" width="2.9" height="1.9" rx="0.55"/>`);
  }
  const small = size < 24 || !t.label;
  let mid;
  if (small) {
    mid = `<path d="M10 9.4v5.2l4.4 -2.6z" fill="${TEXT}" stroke="${TEXT}" stroke-width="1.1" stroke-linejoin="round"/>`;
  } else {
    // sigla em Inter ExtraBold, ajustada à largura do quadro (fica embutida no PNG)
    const w = t.label.length >= 4 ? 16.6 : t.label.length === 3 ? 14.2 : 9.6;
    mid = `<text x="12" y="14.45" text-anchor="middle" font-family="Inter" font-weight="800" font-size="6.6"
      textLength="${w}" lengthAdjust="spacingAndGlyphs" fill="${TEXT}">${t.label}</text>`;
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24">
  <defs><mask id="m"><rect width="24" height="24" fill="#fff"/><g fill="#000">${holes.join('')}</g></mask></defs>
  <rect x="2" y="4" width="20" height="16" rx="2.4" fill="${t.color}" mask="url(#m)"/>
  <rect x="3.1" y="7.6" width="17.8" height="8.8" rx="1.2" fill="#000" fill-opacity=".16"/>
  ${mid}</svg>`;
}

// Formatos de imagem: [extensão, sigla, cor]. A ordem é a mesma de IMAGE_TYPES
// do FiIMG (o ícone de recurso de cada um é 10 + posição). "image" é o
// genérico (recurso 2). Desenho: moldura de foto (cantos arredondados) com o
// "photo" do Tabler (sol e montanhas); de 24 px para cima a sigla vai numa
// faixa embaixo e a paisagem encolhe para cima.
const IMAGE = [
  ['jpg', 'JPG', '#D9650B'],
  ['jpeg', 'JPEG', '#D9650B'],
  ['jpe', 'JPE', '#D9650B'],
  ['jfif', 'JFIF', '#D9650B'],
  ['png', 'PNG', '#2E7D32'],
  ['apng', 'APNG', '#2E7D32'],
  ['gif', 'GIF', '#8E24AA'],
  ['webp', 'WEBP', '#1565C0'],
  ['bmp', 'BMP', '#546E7A'],
  ['dib', 'DIB', '#546E7A'],
  ['tif', 'TIF', '#6D4C41'],
  ['tiff', 'TIFF', '#6D4C41'],
  ['ico', 'ICO', '#00838F'],
  ['heic', 'HEIC', '#C2185B'],
  ['heif', 'HEIF', '#C2185B'],
  ['avif', 'AVIF', '#3949AB'],
  ['jxl', 'JXL', '#00796B'],
  ['svg', 'SVG', '#B86E00'],
  ['psd', 'PSD', '#1A4E8A'],
  ['tga', 'TGA', '#5D4037'],
  ['qoi', 'QOI', '#7B1FA2'],
  ['exr', 'EXR', '#37474F'],
  ['hdr', 'HDR', '#37474F'],
  ['dng', 'DNG', '#424242'],
  ['cr2', 'CR2', '#424242'],
  ['cr3', 'CR3', '#424242'],
  ['nef', 'NEF', '#424242'],
  ['arw', 'ARW', '#424242'],
  ['orf', 'ORF', '#424242'],
  ['rw2', 'RW2', '#424242'],
  ['raf', 'RAF', '#424242'],
  ['pef', 'PEF', '#424242'],
];
for (const [ext, label, color] of IMAGE) TYPES[`image_${ext}`] = { photo: true, label, color };
TYPES.image = { photo: true, label: '', color: '#1F8FD8' };

function photo(t, size) {
  const small = size < 24 || !t.label;
  let art;
  if (small) {
    art = `<circle cx="8.3" cy="8.6" r="1.9" fill="${TEXT}"/>
  <path d="M3.4 17.6l4.9 -5.2l3.6 3.7l2.6 -2.6l6.1 5.9v0.6h-17.2z" fill="${TEXT}"/>`;
  } else {
    const w = t.label.length >= 4 ? 16.2 : t.label.length === 3 ? 13.4 : 9.6;
    art = `<circle cx="8.2" cy="6.9" r="1.35" fill="${TEXT}"/>
  <path d="M4.2 12.2l3.6 -3.6l2.6 2.6l2 -2l3.7 3.0z" fill="${TEXT}" fill-opacity=".92"/>
  <rect x="3" y="13" width="18" height="7" rx="1.3" fill="#000" fill-opacity=".2"/>
  <text x="12" y="18.75" text-anchor="middle" font-family="Inter" font-weight="800" font-size="5.9"
      textLength="${w}" lengthAdjust="spacingAndGlyphs" fill="${TEXT}">${t.label}</text>`;
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24">
  <rect x="2" y="3" width="20" height="18" rx="2.6" fill="${t.color}"/>
  ${art}</svg>`;
}

const SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];

function svg(t, size) {
  if (t.movie) return movie(t, size);
  if (t.photo) return photo(t, size);
  // a sigla é reduzida para caber na parte de baixo da folha; o traço é
  // engrossado na mesma proporção para continuar legível em 16 px
  const sw = size <= 24 ? 2.7 : size <= 48 ? 2.5 : 2.3;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24">
  <g fill="${t.color}">${SHEET.map((d) => `<path d="${d}"/>`).join('')}</g>
  <g transform="translate(12 15.6) scale(0.66) translate(-12.5 -18)" fill="${t.fill ? TEXT : 'none'}" stroke="${TEXT}"
     stroke-width="${sw}" stroke-linecap="round" stroke-linejoin="round">
    ${t.letters.map((d) => `<path d="${d}"/>`).join('\n    ')}
  </g></svg>`;
}

function ico(pngs) {
  const head = Buffer.alloc(6 + 16 * pngs.length);
  head.writeUInt16LE(0, 0);
  head.writeUInt16LE(1, 2); // ícone
  head.writeUInt16LE(pngs.length, 4);
  let offset = head.length;
  pngs.forEach(({ size, data }, i) => {
    const e = 6 + 16 * i;
    head.writeUInt8(size >= 256 ? 0 : size, e);
    head.writeUInt8(size >= 256 ? 0 : size, e + 1);
    head.writeUInt8(0, e + 2); // sem paleta
    head.writeUInt8(0, e + 3);
    head.writeUInt16LE(1, e + 4); // planos
    head.writeUInt16LE(32, e + 6); // bits por pixel
    head.writeUInt32LE(data.length, e + 8);
    head.writeUInt32LE(offset, e + 12);
    offset += data.length;
  });
  return Buffer.concat([head, ...pngs.map((p) => p.data)]);
}

(async () => {
  const args = process.argv.slice(2);
  const pi = args.indexOf('--previa');
  const preview = pi >= 0 ? args.splice(pi, 2)[1] : '';
  const names = args.length ? args : Object.keys(TYPES);
  const browser = await chromium.launch();
  const page = await browser.newPage({ deviceScaleFactor: 1 });
  for (const name of names) {
    const t = TYPES[name];
    if (!t) throw new Error(`tipo desconhecido: ${name}`);
    const pngs = [];
    for (const size of SIZES) {
      await page.setViewportSize({ width: size, height: size });
      await page.setContent(`<html><body style="margin:0;background:transparent">${svg(t, size)}</body></html>`);
      const data = await page.locator('svg').screenshot({ omitBackground: true });
      pngs.push({ size, data });
      if (preview) fs.writeFileSync(path.join(preview, `filetype_${name}_${size}.png`), data);
    }
    const out = path.join(ROOT, 'assets', `filetype_${name}.ico`);
    fs.writeFileSync(out, ico(pngs));
    console.log(`${out}: ${SIZES.join(', ')} px`);
  }
  await browser.close();
})();
