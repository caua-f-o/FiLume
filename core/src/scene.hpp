// Cena extraída de um trecho da página (ferramenta Extrair): caminhos, texto e
// imagens em ordem de desenho, já em coordenadas de exibição (pontos, y para
// baixo, origem no canto superior esquerdo da página como é mostrada).
// Os gravadores (SVG, EMF) não dependem da pdfium.
#pragma once
#include <cstdint>
#include <string>
#include <vector>

struct FlImage;

namespace fl {

struct SceneSeg {
  char op;      // 'M' move, 'L' linha, 'C' curva (3 pontos), 'Z' fecha
  double p[6];  // pontos (x, y) usados conforme op
};

struct SceneItem {
  int kind = 0;  // 0 caminho, 1 texto, 2 imagem
  int clip = -1;  // índice em Scene::clips (interseção de caminhos) ou -1
  double box[4] = {0, 0, 0, 0};  // caixa em exibição (x0, y0, x1, y1)

  // caminho
  std::vector<SceneSeg> segs;
  int fill = 0;  // 0 sem preenchimento, 1 par-ímpar, 2 não zero
  bool stroke = false;
  uint32_t fill_rgba = 0, stroke_rgba = 0;  // 0xRRGGBBAA
  double width = 1;  // espessura já na escala de exibição
  std::vector<double> dash;
  double dash_phase = 0;
  int cap = 0, join = 0;  // 0 reto/canto, 1 redondo, 2 quadrado/chanfro

  // texto: um caractere por posição (origem da linha de base)
  std::u32string text;
  std::vector<double> cx, cy;
  std::vector<double> cw;  // largura de cada caractere na exibição (0 se desconhecida)
  double size = 12;   // tamanho efetivo em pontos
  double angle = 0;   // graus, sentido horário na exibição
  std::string family;
  bool bold = false, italic = false;
  uint32_t color = 0x000000ff;
  bool invisible = false;  // texto de OCR (modo 3): entra no texto, não no desenho

  // imagem: pixels RGBA (já com máscara), na orientação natural (linha 0 em
  // cima). `m` leva o quadrado unitário da imagem (s para a direita, t para
  // baixo) à exibição: X = m0*s + m2*t + m4, Y = m1*s + m3*t + m5.
  int iw = 0, ih = 0;
  double m[6] = {1, 0, 0, 1, 0, 0};
  std::vector<uint8_t> rgba;
};

struct Scene {
  double page_w = 0, page_h = 0;  // página exibida, em pontos
  double rx0 = 0, ry0 = 0, rx1 = 0, ry1 = 0;  // trecho exportado, em pontos
  bool clip_region = false;  // recortar o que passa da borda do trecho (Área)
  std::vector<std::vector<std::vector<SceneSeg>>> clips;  // cada recorte: interseção de caminhos
  std::vector<SceneItem> items;
  int unsupported = 0;  // objetos sem equivalente (degradês, padrões): a cena não é exata
  std::string notes;    // motivos, uma linha cada
};

std::string scene_svg(const Scene& s);
std::vector<uint8_t> scene_emf(const Scene& s);
std::string scene_text(const Scene& s);  // texto em ordem de leitura simples
bool png_encode(int w, int h, const uint8_t* rgba, std::vector<uint8_t>& out);

}  // namespace fl
