// Gera os ícones dos apps a partir dos SVGs do autor (assets/app-icons/<App>.svg):
//   assets/logo_<id>.png (1024), assets/logo_<id>_256.png e assets/filume_<id>.ico
// (16–256 px, cada tamanho desenhado à parte pelo Chromium, fundo transparente).
// Uso: node tools/gen_app_icons.js [App ...]   (sem nomes: todos da tabela)
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');

const ROOT = path.join(__dirname, '..');
const APPS = { FiPlay: 'video', FiMotion: 'motion', FiIMG: 'image', FiTo: 'convert', FiPDF: 'pdf', FiTXT: 'text' };
const ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256];

function ico(pngs) {
  const head = Buffer.alloc(6 + 16 * pngs.length);
  head.writeUInt16LE(0, 0);
  head.writeUInt16LE(1, 2);
  head.writeUInt16LE(pngs.length, 4);
  let off = head.length;
  pngs.forEach(({ size, data }, i) => {
    const e = 6 + 16 * i;
    head.writeUInt8(size >= 256 ? 0 : size, e);
    head.writeUInt8(size >= 256 ? 0 : size, e + 1);
    head.writeUInt16LE(1, e + 4);
    head.writeUInt16LE(32, e + 6);
    head.writeUInt32LE(data.length, e + 8);
    head.writeUInt32LE(off, e + 12);
    off += data.length;
  });
  return Buffer.concat([head, ...pngs.map((p) => p.data)]);
}

(async () => {
  const names = process.argv.slice(2).length ? process.argv.slice(2) : Object.keys(APPS);
  const browser = await chromium.launch();
  const page = await browser.newPage({ deviceScaleFactor: 1 });
  for (const name of names) {
    const id = APPS[name];
    let svg = fs.readFileSync(path.join(ROOT, 'assets/app-icons', name + '.svg'), 'utf8')
      .replace(/<\?xml[^>]*>/, '').replace(/<!DOCTYPE[^>]*>/, '');
    const render = async (size) => {
      const s = svg.replace(/<svg\b[^>]*>/, (tag) =>
        tag.replace(/\s(width|height|preserveAspectRatio)="[^"]*"/g, '').replace(/^<svg/, `<svg width="${size}" height="${size}"`));
      await page.setViewportSize({ width: size, height: size });
      await page.setContent(`<html><body style="margin:0;background:transparent;overflow:hidden">${s}</body></html>`);
      return page.screenshot({ clip: { x: 0, y: 0, width: size, height: size }, omitBackground: true });
    };
    fs.writeFileSync(path.join(ROOT, `assets/logo_${id}.png`), await render(1024));
    fs.writeFileSync(path.join(ROOT, `assets/logo_${id}_256.png`), await render(256));
    const pngs = [];
    for (const size of ICO_SIZES) pngs.push({ size, data: await render(size) });
    fs.writeFileSync(path.join(ROOT, `assets/filume_${id}.ico`), ico(pngs));
    console.log(name, '→', id);
  }
  await browser.close();
})();
