// Rasteriza SVGs no Chromium (Playwright) num tamanho exato em pixels.
// Uso: node raster_svg.js jobs.json   (lista de {svg, png, w, h, viewBox?})
// viewBox, se dado, substitui o do arquivo (recorte do gráfico no SVG do LibreOffice).
const { chromium } = require('playwright');
const fs = require('fs');
(async () => {
  const jobs = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));
  const browser = await chromium.launch();
  const page = await browser.newPage({ deviceScaleFactor: 1 });
  for (const j of jobs) {
    let svg = fs.readFileSync(j.svg, 'utf8').replace(/<!DOCTYPE[^>]*>/, '');
    // tamanho e recorte no elemento raiz
    svg = svg.replace(/<svg\b[^>]*>/, (tag) => {
      let t = tag.replace(/\s(width|height|preserveAspectRatio)="[^"]*"/g, '');
      if (j.viewBox) t = t.replace(/\sviewBox="[^"]*"/, '');
      return t.replace(/^<svg/, `<svg width="${j.w}" height="${j.h}" preserveAspectRatio="none"` +
        (j.viewBox ? ` viewBox="${j.viewBox}"` : ''));
    });
    await page.setViewportSize({ width: j.w, height: j.h });
    await page.setContent(`<html><body style="margin:0;background:#fff;overflow:hidden">${svg}</body></html>`);
    await page.screenshot({ path: j.png, clip: { x: 0, y: 0, width: j.w, height: j.h } });
  }
  await browser.close();
})();
