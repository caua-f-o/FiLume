// Compressão de PDF: reconstrói o arquivo com qpdf e recodifica as imagens.
//
// Estratégia (nesta ordem):
//  1. Une fluxos idênticos (fontes, imagens, perfis ICC repetidos em PDFs mesclados).
//  2. Remove recursos que nenhuma página desenha e, se pedido, metadados XMP,
//     miniaturas, dados privados de editores (PieceInfo) e imagens alternativas.
//  3. Lê o conteúdo de cada página acompanhando a matriz (cm/q/Q/Do, inclusive
//     formulários) para saber o tamanho REAL em que cada imagem aparece.
//  4. Recodifica cada imagem: reduz só o que passa da resolução-alvo (digitalizações
//     de página inteira nunca ficam abaixo de 150 dpi), converte para cinza quando a
//     imagem já é cinza, usa JPEG progressivo otimizado para fotos, paleta + Flate
//     com preditor PNG para gráficos e CCITT G4 (1 bit) para texto digitalizado.
//     A imagem nova só entra se for menor que a original.
//  5. Recomprime todos os demais fluxos com Flate nível 9 e grava com object streams.
//  6. Se o resultado não ficar menor, mantém o arquivo original.
#include <algorithm>
#include <cmath>
#include <deque>
#include <csetjmp>
#include <map>
#include <functional>
#include <memory>
#include <string_view>
#include <set>
#include <unordered_map>

#include <qpdf/Buffer.hh>
#include <qpdf/Pl_Buffer.hh>
#include <qpdf/Pl_Flate.hh>
#include <qpdf/Pl_String.hh>
#include <qpdf/QPDFTokenizer.hh>
#include <qpdf/QPDF.hh>
#include <qpdf/QPDFExc.hh>
#include <qpdf/QPDFObjectHandle.hh>
#include <qpdf/QPDFPageDocumentHelper.hh>
#include <qpdf/QPDFPageObjectHelper.hh>
#include <qpdf/QPDFWriter.hh>

#include <zlib.h>

#include "common.hpp"
#include "filume_core.h"
#include "pdfium_bridge.hpp"

namespace fl {
int subset_pdf_fonts(QPDF& pdf);  // compress_fonts.cpp
}

extern "C" {
#include <jpeglib.h>
}

namespace {

using QH = QPDFObjectHandle;

// ------------------------------------------------------------ utilidades

// FILUME_COMPRESS_DEBUG=1 explica a decisão tomada para cada imagem (stderr).
bool debug_on() {
  static const bool on = std::getenv("FILUME_COMPRESS_DEBUG") != nullptr;
  return on;
}
#define DBG(...)                              \
  do {                                        \
    if (debug_on()) std::fprintf(stderr, __VA_ARGS__); \
  } while (0)

struct Matrix {
  double a = 1, b = 0, c = 0, d = 1, e = 0, f = 0;
  // this × m (aplica this primeiro, depois m), como no PDF: novo CTM = M × CTM
  Matrix then(const Matrix& m) const {
    return {a * m.a + b * m.c, a * m.b + b * m.d, c * m.a + d * m.c, c * m.b + d * m.d,
            e * m.a + f * m.c + m.e, e * m.b + f * m.d + m.f};
  }
};

bool name_is(QH o, const char* n) { return o.isName() && o.getName() == n; }

double num(QH o, double dflt = 0) { return o.isNumber() ? o.getNumericValue() : dflt; }

std::vector<std::string> filters_of(QH dict) {
  std::vector<std::string> out;
  QH f = dict.getKey("/Filter");
  if (f.isName())
    out.push_back(f.getName());
  else if (f.isArray())
    for (int i = 0; i < f.getArrayNItems(); ++i)
      if (f.getArrayItem(i).isName()) out.push_back(f.getArrayItem(i).getName());
  return out;
}

bool lossless_filter(const std::string& f) {
  static const char* ok[] = {"/FlateDecode", "/Fl", "/LZWDecode", "/LZW", "/ASCII85Decode", "/A85",
                             "/ASCIIHexDecode", "/AHx", "/RunLengthDecode", "/RL"};
  for (auto* k : ok)
    if (f == k) return true;
  return false;
}

bool zlib_compress(const uint8_t* data, size_t n, std::string& out) {
  uLongf cap = compressBound((uLong)n);
  out.resize(cap);
  if (compress2(reinterpret_cast<Bytef*>(&out[0]), &cap, data, (uLong)n, 9) != Z_OK) return false;
  out.resize(cap);
  return true;
}

// Decodifica filtros "de transporte" que às vezes envolvem o JPEG
// (ex.: [/ASCII85Decode /DCTDecode] do reportlab). Sem preditores.
bool decode_simple(const std::string& f, const std::string& in, std::string& out) {
  out.clear();
  if (f == "/ASCII85Decode" || f == "/A85") {
    uint32_t tuple = 0;
    int n = 0;
    for (size_t i = 0; i < in.size(); ++i) {
      char c = in[i];
      if (c == '~') break;
      if (std::isspace((unsigned char)c)) continue;
      if (c == 'z' && n == 0) {
        out.append(4, '\0');
        continue;
      }
      if (c < '!' || c > 'u') return false;
      tuple = tuple * 85 + (uint32_t)(c - '!');
      if (++n == 5) {
        for (int k = 3; k >= 0; --k) out.push_back((char)(tuple >> (k * 8)));
        tuple = 0;
        n = 0;
      }
    }
    if (n > 1) {
      for (int k = n; k < 5; ++k) tuple = tuple * 85 + 84;
      for (int k = 0; k < n - 1; ++k) out.push_back((char)(tuple >> ((3 - k) * 8)));
    }
    return true;
  }
  if (f == "/ASCIIHexDecode" || f == "/AHx") {
    int hi = -1;
    for (char c : in) {
      if (c == '>') break;
      int v = std::isdigit((unsigned char)c) ? c - '0' : (c >= 'a' && c <= 'f') ? c - 'a' + 10 : (c >= 'A' && c <= 'F') ? c - 'A' + 10 : -1;
      if (v < 0) continue;
      if (hi < 0)
        hi = v;
      else {
        out.push_back((char)(hi * 16 + v));
        hi = -1;
      }
    }
    if (hi >= 0) out.push_back((char)(hi * 16));
    return true;
  }
  if (f == "/FlateDecode" || f == "/Fl") {
    z_stream z{};
    if (inflateInit(&z) != Z_OK) return false;
    z.next_in = reinterpret_cast<Bytef*>(const_cast<char*>(in.data()));
    z.avail_in = (uInt)in.size();
    char buf[65536];
    int r;
    do {
      z.next_out = reinterpret_cast<Bytef*>(buf);
      z.avail_out = sizeof buf;
      r = inflate(&z, Z_NO_FLUSH);
      out.append(buf, sizeof buf - z.avail_out);
    } while (r == Z_OK);
    inflateEnd(&z);
    return r == Z_STREAM_END || !out.empty();
  }
  return false;
}

// ------------------------------------------------------------ JPEG (libjpeg-turbo)

struct JErr {
  jpeg_error_mgr pub;
  jmp_buf jump;
};
void jerr_exit(j_common_ptr c) { longjmp(reinterpret_cast<JErr*>(c->err)->jump, 1); }
void jerr_silent(j_common_ptr, int) {}

struct Pixels {
  int w = 0, h = 0, ch = 0;  // ch: 1 cinza, 3 RGB, 4 CMYK
  std::vector<uint8_t> px;
  bool adobe = false;  // CMYK: gravar o marcador Adobe do JPEG (como no original)
};

// Decodifica JPEG. `adobe` informa se havia o marcador Adobe (CMYK invertido).
// `quality` recebe a qualidade estimada pela tabela de quantização (ou 0).
bool jpeg_decode(const uint8_t* data, size_t n, Pixels& out, bool& adobe, int& quality) {
  jpeg_decompress_struct c;
  JErr err;
  c.err = jpeg_std_error(&err.pub);
  err.pub.error_exit = jerr_exit;
  err.pub.emit_message = jerr_silent;
  if (setjmp(err.jump)) {
    jpeg_destroy_decompress(&c);
    return false;
  }
  jpeg_create_decompress(&c);
  jpeg_mem_src(&c, const_cast<unsigned char*>(data), (unsigned long)n);
  jpeg_read_header(&c, TRUE);
  // estima a qualidade comparando com a tabela padrão de luminância do IJG
  static const int std_lum[64] = {16, 11, 10, 16, 24,  40,  51,  61,  12, 12, 14, 19, 26,  58,  60,  55,
                                  14, 13, 16, 24, 40,  57,  69,  56,  14, 17, 22, 29, 51,  87,  80,  62,
                                  18, 22, 37, 56, 68,  109, 103, 77,  24, 35, 55, 64, 81,  104, 113, 92,
                                  49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99};
  quality = 0;
  if (c.quant_tbl_ptrs[0]) {
    double s = 0, t = 0;
    for (int i = 0; i < 64; ++i) {
      s += c.quant_tbl_ptrs[0]->quantval[i];
      t += std_lum[i];
    }
    double scale = s / t * 100.0;
    quality = scale <= 100 ? (int)std::lround((200 - scale) / 2) : (int)std::lround(5000 / scale);
    quality = std::clamp(quality, 1, 100);
  }
  adobe = c.saw_Adobe_marker;
  if (c.num_components == 1)
    c.out_color_space = JCS_GRAYSCALE;
  else if (c.num_components == 3)
    c.out_color_space = JCS_RGB;
  else if (c.num_components == 4)
    c.out_color_space = JCS_CMYK;
  else {
    jpeg_destroy_decompress(&c);
    return false;
  }
  jpeg_start_decompress(&c);
  out.w = (int)c.output_width;
  out.h = (int)c.output_height;
  out.ch = c.output_components;
  if ((int64_t)out.w * out.h > 150LL * 1000 * 1000) {
    jpeg_destroy_decompress(&c);
    return false;
  }
  out.px.resize((size_t)out.w * out.h * out.ch);
  while (c.output_scanline < c.output_height) {
    JSAMPROW row = &out.px[(size_t)c.output_scanline * out.w * out.ch];
    jpeg_read_scanlines(&c, &row, 1);
  }
  jpeg_finish_decompress(&c);
  jpeg_destroy_decompress(&c);
  return true;
}

bool jpeg_encode(const Pixels& in, int quality, std::string& out) {
  jpeg_compress_struct c;
  JErr err;
  unsigned char* mem = nullptr;
  unsigned long size = 0;
  c.err = jpeg_std_error(&err.pub);
  err.pub.error_exit = jerr_exit;
  err.pub.emit_message = jerr_silent;
  if (setjmp(err.jump)) {
    jpeg_destroy_compress(&c);
    free(mem);
    return false;
  }
  jpeg_create_compress(&c);
  jpeg_mem_dest(&c, &mem, &size);
  c.image_width = (JDIMENSION)in.w;
  c.image_height = (JDIMENSION)in.h;
  c.input_components = in.ch;
  c.in_color_space = in.ch == 1 ? JCS_GRAYSCALE : in.ch == 4 ? JCS_CMYK : JCS_RGB;
  jpeg_set_defaults(&c);
  if (in.ch == 4) {
    // CMYK passa direto, sem conversão; o marcador Adobe segue o do original para
    // que cada leitor interprete os valores (e o /Decode) exatamente como antes
    jpeg_set_colorspace(&c, JCS_CMYK);
    c.write_Adobe_marker = in.adobe ? TRUE : FALSE;
  }
  jpeg_set_quality(&c, std::clamp(quality, 5, 100), TRUE);
  c.optimize_coding = TRUE;
  c.write_JFIF_header = FALSE;
  if (in.ch == 3 && quality >= 90) {  // qualidade alta: sem subamostragem de cor
    c.comp_info[0].h_samp_factor = c.comp_info[0].v_samp_factor = 1;
  }
  jpeg_simple_progression(&c);
  jpeg_start_compress(&c, TRUE);
  while (c.next_scanline < c.image_height) {
    JSAMPROW row = const_cast<JSAMPROW>(&in.px[(size_t)c.next_scanline * in.w * in.ch]);
    jpeg_write_scanlines(&c, &row, 1);
  }
  jpeg_finish_compress(&c);
  out.assign(reinterpret_cast<char*>(mem), size);
  jpeg_destroy_compress(&c);
  free(mem);
  return true;
}

// ------------------------------------------------------------ reamostragem por área

// Redução de alta qualidade: cada pixel novo é a média exata (com pesos
// fracionários) da área de pixels originais que ele cobre.
Pixels resample(const Pixels& in, int nw, int nh) {
  Pixels out;
  out.w = nw;
  out.h = nh;
  out.ch = in.ch;
  const int ch = in.ch;
  struct Tap {
    int src;
    float w;
  };
  auto taps = [](int src_n, int dst_n) {
    std::vector<std::vector<Tap>> t(dst_n);
    double scale = (double)src_n / dst_n;
    for (int i = 0; i < dst_n; ++i) {
      double a = i * scale, b = (i + 1) * scale;
      int ia = (int)std::floor(a), ib = std::min(src_n, (int)std::ceil(b));
      for (int s = ia; s < ib; ++s) {
        double w = std::min(b, (double)s + 1) - std::max(a, (double)s);
        if (w > 1e-6) t[i].push_back({s, (float)(w / scale)});
      }
    }
    return t;
  };
  auto tx = taps(in.w, nw), ty = taps(in.h, nh);
  std::vector<float> tmp((size_t)nw * in.h * ch);
  for (int y = 0; y < in.h; ++y) {
    const uint8_t* row = &in.px[(size_t)y * in.w * ch];
    float* dst = &tmp[(size_t)y * nw * ch];
    for (int x = 0; x < nw; ++x)
      for (int k = 0; k < ch; ++k) {
        float acc = 0;
        for (const Tap& t : tx[x]) acc += row[t.src * ch + k] * t.w;
        dst[x * ch + k] = acc;
      }
  }
  out.px.resize((size_t)nw * nh * ch);
  std::vector<float> acc((size_t)nw * ch);
  for (int y = 0; y < nh; ++y) {
    std::fill(acc.begin(), acc.end(), 0.f);
    for (const Tap& t : ty[y]) {
      const float* src = &tmp[(size_t)t.src * nw * ch];
      for (size_t i = 0; i < acc.size(); ++i) acc[i] += src[i] * t.w;
    }
    uint8_t* dst = &out.px[(size_t)y * nw * ch];
    for (size_t i = 0; i < acc.size(); ++i) dst[i] = (uint8_t)std::clamp((int)std::lround(acc[i]), 0, 255);
  }
  return out;
}

// ------------------------------------------------------------ cores

Pixels cmyk_to_rgb(const Pixels& in, bool inverted) {
  Pixels out;
  out.w = in.w;
  out.h = in.h;
  out.ch = 3;
  out.px.resize((size_t)in.w * in.h * 3);
  for (size_t i = 0, n = (size_t)in.w * in.h; i < n; ++i) {
    int c = in.px[i * 4], m = in.px[i * 4 + 1], y = in.px[i * 4 + 2], k = in.px[i * 4 + 3];
    if (inverted) {
      c = 255 - c;
      m = 255 - m;
      y = 255 - y;
      k = 255 - k;
    }
    out.px[i * 3] = (uint8_t)((255 - c) * (255 - k) / 255);
    out.px[i * 3 + 1] = (uint8_t)((255 - m) * (255 - k) / 255);
    out.px[i * 3 + 2] = (uint8_t)((255 - y) * (255 - k) / 255);
  }
  return out;
}

Pixels to_gray(const Pixels& in) {
  if (in.ch == 1) return in;
  Pixels out;
  out.w = in.w;
  out.h = in.h;
  out.ch = 1;
  out.px.resize((size_t)in.w * in.h);
  for (size_t i = 0, n = (size_t)in.w * in.h; i < n; ++i) {
    const uint8_t* p = &in.px[i * 3];
    out.px[i] = (uint8_t)((p[0] * 77 + p[1] * 150 + p[2] * 29 + 128) >> 8);
  }
  return out;
}

// Imagem colorida que na prática é cinza (digitalização em cores de papel P&B).
bool looks_gray(const Pixels& in) {
  if (in.ch != 3) return in.ch == 1;
  size_t n = (size_t)in.w * in.h, off = 0;
  size_t step = std::max<size_t>(1, n / 400000);
  size_t seen = 0;
  for (size_t i = 0; i < n; i += step, ++seen) {
    const uint8_t* p = &in.px[i * 3];
    int mx = std::max({p[0], p[1], p[2]}), mn = std::min({p[0], p[1], p[2]});
    if (mx - mn > 14) ++off;
  }
  return off * 1000 <= seen * 3;  // ≤ 0,3% de pixels com cor
}

// Página de texto digitalizada: quase só papel e tinta, sem tons médios nem cor.
bool looks_text_scan(const Pixels& gray, const Pixels* color) {
  size_t n = (size_t)gray.w * gray.h;
  size_t step = std::max<size_t>(1, n / 500000), seen = 0, mid = 0, dark = 0, sat = 0;
  for (size_t i = 0; i < n; i += step, ++seen) {
    int v = gray.px[i];
    if (v > 64 && v < 192) ++mid;
    if (v < 128) ++dark;
    if (color && color->ch == 3) {
      const uint8_t* p = &color->px[i * 3];
      if (std::max({p[0], p[1], p[2]}) - std::min({p[0], p[1], p[2]}) > 48) ++sat;
    }
  }
  if (!seen) return false;
  double fm = (double)mid / seen, fd = (double)dark / seen, fs = (double)sat / seen;
  return fm < 0.06 && fd > 0.003 && fd < 0.35 && fs < 0.01;
}

// Limiar de Otsu (separa papel e tinta).
int otsu(const Pixels& g) {
  std::vector<double> hist(256, 0);
  for (uint8_t v : g.px) hist[v] += 1;
  double total = (double)g.px.size(), sum = 0;
  for (int i = 0; i < 256; ++i) sum += i * hist[i];
  double sb = 0, wb = 0, best = -1;
  int t = 128;
  for (int i = 0; i < 256; ++i) {
    wb += hist[i];
    if (wb == 0) continue;
    double wf = total - wb;
    if (wf == 0) break;
    sb += i * hist[i];
    double mb = sb / wb, mf = (sum - sb) / wf;
    double between = wb * wf * (mb - mf) * (mb - mf);
    if (between > best) {
      best = between;
      t = i;
    }
  }
  return std::clamp(t, 80, 210);
}

// ------------------------------------------------------------ CCITT G4 (T.6)

struct BitWriter {
  std::string out;
  uint32_t acc = 0;
  int n = 0;
  void put(uint32_t code, int len) {
    for (int i = len - 1; i >= 0; --i) {
      acc = (acc << 1) | ((code >> i) & 1);
      if (++n == 8) {
        out.push_back((char)acc);
        acc = 0;
        n = 0;
      }
    }
  }
  void put_bits(const char* bits) {
    for (const char* p = bits; *p; ++p) put(*p == '1', 1);
  }
  void flush() {
    if (n) {
      out.push_back((char)(acc << (8 - n)));
      acc = 0;
      n = 0;
    }
  }
};

const char* kWhiteTerm[64] = {
    "00110101", "000111",   "0111",     "1000",     "1011",     "1100",     "1110",     "1111",
    "10011",    "10100",    "00111",    "01000",    "001000",   "000011",   "110100",   "110101",
    "101010",   "101011",   "0100111",  "0001100",  "0001000",  "0010111",  "0000011",  "0000100",
    "0101000",  "0101011",  "0010011",  "0100100",  "0011000",  "00000010", "00000011", "00011010",
    "00011011", "00010010", "00010011", "00010100", "00010101", "00010110", "00010111", "00101000",
    "00101001", "00101010", "00101011", "00101100", "00101101", "00000100", "00000101", "00001010",
    "00001011", "01010010", "01010011", "01010100", "01010101", "00100100", "00100101", "01011000",
    "01011001", "01011010", "01011011", "01001010", "01001011", "00110010", "00110011", "00110100"};
const char* kWhiteMakeup[27] = {"11011",     "10010",     "010111",    "0110111",   "00110110",  "00110111",
                                "01100100",  "01100101",  "01101000",  "01100111",  "011001100", "011001101",
                                "011010010", "011010011", "011010100", "011010101", "011010110", "011010111",
                                "011011000", "011011001", "011011010", "011011011", "010011000", "010011001",
                                "010011010", "011000",    "010011011"};
const char* kBlackTerm[64] = {
    "0000110111",   "010",          "11",           "10",           "011",          "0011",
    "0010",         "00011",        "000101",       "000100",       "0000100",      "0000101",
    "0000111",      "00000100",     "00000111",     "000011000",    "0000010111",   "0000011000",
    "0000001000",   "00001100111",  "00001101000",  "00001101100",  "00000110111",  "00000101000",
    "00000010111",  "00000011000",  "000011001010", "000011001011", "000011001100", "000011001101",
    "000001101000", "000001101001", "000001101010", "000001101011", "000011010010", "000011010011",
    "000011010100", "000011010101", "000011010110", "000011010111", "000001101100", "000001101101",
    "000011011010", "000011011011", "000001010100", "000001010101", "000001010110", "000001010111",
    "000001100100", "000001100101", "000001010010", "000001010011", "000000100100", "000000110111",
    "000000111000", "000000100111", "000000101000", "000001011000", "000001011001", "000000101011",
    "000000101100", "000001011010", "000001100110", "000001100111"};
const char* kBlackMakeup[27] = {
    "0000001111",    "000011001000",  "000011001001",  "000001011011",  "000000110011",  "000000110100",
    "000000110101",  "0000001101100", "0000001101101", "0000001001010", "0000001001011", "0000001001100",
    "0000001001101", "0000001110010", "0000001110011", "0000001110100", "0000001110101", "0000001110110",
    "0000001110111", "0000001010010", "0000001010011", "0000001010100", "0000001010101", "0000001011010",
    "0000001011011", "0000001100100", "0000001100101"};
const char* kExtMakeup[13] = {"00000001000",  "00000001100",  "00000001101",  "000000010010", "000000010011",
                              "000000010100", "000000010101", "000000010110", "000000010111", "000000011100",
                              "000000011101", "000000011110", "000000011111"};

void put_run(BitWriter& bw, int run, bool black) {
  while (run >= 2560 + 64) {  // 2560 + resto ainda grande
    bw.put_bits(kExtMakeup[12]);
    run -= 2560;
  }
  if (run >= 64) {
    int m = run / 64;  // 1..40
    if (m <= 27)
      bw.put_bits(black ? kBlackMakeup[m - 1] : kWhiteMakeup[m - 1]);
    else
      bw.put_bits(kExtMakeup[m - 28]);
    run -= m * 64;
  }
  bw.put_bits(black ? kBlackTerm[run] : kWhiteTerm[run]);
}

// `rows`: 1 byte por pixel, 1 = preto. Saída: fluxo /CCITTFaxDecode com /K -1.
std::string ccitt_g4(const std::vector<uint8_t>& px, int w, int h) {
  BitWriter bw;
  std::vector<uint8_t> white(w, 0);
  const uint8_t* ref = white.data();
  // próxima mudança de cor em `line` depois da posição `x` (cor anterior a 0 é branco)
  auto next_change = [w](const uint8_t* line, int x) {
    int prev = x < 0 ? 0 : line[x];
    for (int i = x + 1; i < w; ++i) {
      if (line[i] != prev) return i;
      prev = line[i];
    }
    return w;
  };
  for (int y = 0; y < h; ++y) {
    const uint8_t* cur = &px[(size_t)y * w];
    int a0 = -1;
    int color = 0;  // 0 branco, 1 preto
    while (a0 < w) {
      int a1 = next_change(cur, a0);
      // b1: primeira mudança na linha de referência à direita de a0 com cor oposta a a0
      int b1 = next_change(ref, a0);
      while (b1 < w && ref[b1] == color) b1 = next_change(ref, b1);
      int b2 = b1 < w ? next_change(ref, b1) : w;
      if (b2 < a1) {  // modo passagem
        bw.put(0x1, 4);
        a0 = b2;
        continue;
      }
      int d = a1 - b1;
      if (d >= -3 && d <= 3) {  // modo vertical
        static const char* vcode[7] = {"0000010", "000010", "010", "1", "011", "000011", "0000011"};
        bw.put_bits(vcode[d + 3]);
        a0 = a1;
        color ^= 1;
        continue;
      }
      // modo horizontal
      int a2 = a1 < w ? next_change(cur, a1) : w;
      bw.put(0x1, 3);
      int start = a0 < 0 ? 0 : a0;
      put_run(bw, a1 - start, color == 1);
      put_run(bw, a2 - a1, color == 0);
      a0 = a2;
    }
    ref = cur;
  }
  bw.put(0x001, 12);  // EOFB
  bw.put(0x001, 12);
  bw.flush();
  return bw.out;
}

// ------------------------------------------------------------ lossless (Flate + preditor PNG)

// Filtro PNG adaptativo por linha (escolhe o que minimiza a soma absoluta) + zlib 9.
std::string png_predict_flate(const uint8_t* data, int w, int h, int ch, int bpc) {
  size_t stride = ((size_t)w * ch * bpc + 7) / 8;
  int bpp = std::max(1, ch * bpc / 8);
  std::string filtered;
  filtered.resize((stride + 1) * h);
  std::vector<uint8_t> cand(stride);
  std::vector<uint8_t> zero(stride, 0);
  for (int y = 0; y < h; ++y) {
    const uint8_t* row = data + (size_t)y * stride;
    const uint8_t* up = y ? data + (size_t)(y - 1) * stride : zero.data();
    int best_t = 0;
    long best = -1;
    uint8_t* dst = reinterpret_cast<uint8_t*>(&filtered[(stride + 1) * y]);
    for (int t = 0; t < 5; ++t) {
      long sum = 0;
      for (size_t i = 0; i < stride; ++i) {
        int a = i >= (size_t)bpp ? row[i - bpp] : 0, b = up[i], c = i >= (size_t)bpp ? up[i - bpp] : 0;
        int v;
        switch (t) {
          case 0: v = row[i]; break;
          case 1: v = row[i] - a; break;
          case 2: v = row[i] - b; break;
          case 3: v = row[i] - ((a + b) >> 1); break;
          default: {
            int p = a + b - c, pa = std::abs(p - a), pb = std::abs(p - b), pc = std::abs(p - c);
            v = row[i] - (pa <= pb && pa <= pc ? a : pb <= pc ? b : c);
          }
        }
        cand[i] = (uint8_t)v;
        sum += std::abs((int)(int8_t)cand[i]);
      }
      if (best < 0 || sum < best) {
        best = sum;
        best_t = t;
        dst[0] = (uint8_t)t;
        std::memcpy(dst + 1, cand.data(), stride);
      }
    }
    (void)best_t;
  }
  std::string out;
  if (!zlib_compress(reinterpret_cast<const uint8_t*>(filtered.data()), filtered.size(), out)) return {};
  return out;
}

QH predictor_parms(int w, int ch, int bpc) {
  QH p = QH::newDictionary();
  p.replaceKey("/Predictor", QH::newInteger(15));
  p.replaceKey("/Colors", QH::newInteger(ch));
  p.replaceKey("/BitsPerComponent", QH::newInteger(bpc));
  p.replaceKey("/Columns", QH::newInteger(w));
  return p;
}

// ------------------------------------------------------------ uso das imagens

struct Usage {
  double w_in = 0, h_in = 0;  // maior tamanho exibido (polegadas) ao longo dos eixos da imagem
  double page_cover = 0;      // maior fração da página coberta
  bool seen = false;
};

class ContentWalker : public QH::ParserCallbacks {
 public:
  ContentWalker(std::map<QPDFObjGen, Usage>& u, double page_area) : usage_(u), page_area_(page_area) {}

  void walk(QH contents, QH resources, const Matrix& base, int depth) {
    if (depth > 12) return;
    Frame f;
    f.resources = resources;
    f.ctm_stack.push_back(base);
    frames_.push_back(f);
    try {
      QH::parseContentStream(contents, this);
    } catch (std::exception&) {
      // conteúdo danificado: as imagens desta página usam a estimativa pela página
    }
    frames_.pop_back();
  }

  void handleObject(QH obj) override {
    Frame& f = frames_.back();
    if (!obj.isOperator()) {
      if (f.operands.size() < 16) f.operands.push_back(obj);
      return;
    }
    std::string op = obj.getOperatorValue();
    if (op == "q") {
      f.ctm_stack.push_back(f.ctm_stack.back());
    } else if (op == "Q") {
      if (f.ctm_stack.size() > 1) f.ctm_stack.pop_back();
    } else if (op == "cm" && f.operands.size() == 6) {
      Matrix m{num(f.operands[0]), num(f.operands[1]), num(f.operands[2]),
               num(f.operands[3]), num(f.operands[4]), num(f.operands[5])};
      f.ctm_stack.back() = m.then(f.ctm_stack.back());
    } else if (op == "Do" && f.operands.size() == 1 && f.operands[0].isName()) {
      draw(f, f.operands[0].getName());
    }
    f.operands.clear();
  }
  void handleEOF() override {}

 private:
  struct Frame {
    QH resources;
    std::vector<Matrix> ctm_stack;
    std::vector<QH> operands;
  };

  void draw(Frame& f, const std::string& name) {
    if (!f.resources.isDictionary()) return;
    QH xobjs = f.resources.getKey("/XObject");
    if (!xobjs.isDictionary()) return;
    QH x = xobjs.getKey(name);
    if (!x.isStream()) return;
    QH d = x.getDict();
    const Matrix& ctm = f.ctm_stack.back();
    if (name_is(d.getKey("/Subtype"), "/Image")) {
      double wi = std::hypot(ctm.a, ctm.b) / 72.0, hi = std::hypot(ctm.c, ctm.d) / 72.0;
      Usage& u = usage_[x.getObjGen()];
      u.seen = true;
      u.w_in = std::max(u.w_in, wi);
      u.h_in = std::max(u.h_in, hi);
      if (page_area_ > 0) u.page_cover = std::max(u.page_cover, wi * hi * 72.0 * 72.0 / page_area_);
    } else if (name_is(d.getKey("/Subtype"), "/Form")) {
      QPDFObjGen og = x.getObjGen();
      if (std::find(active_.begin(), active_.end(), og) != active_.end()) return;  // recursão
      Matrix m;
      QH mm = d.getKey("/Matrix");
      if (mm.isArray() && mm.getArrayNItems() == 6)
        m = {num(mm.getArrayItem(0)), num(mm.getArrayItem(1)), num(mm.getArrayItem(2)),
             num(mm.getArrayItem(3)), num(mm.getArrayItem(4)), num(mm.getArrayItem(5))};
      QH res = d.getKey("/Resources");
      active_.push_back(og);
      walk(x, res.isDictionary() ? res : f.resources, m.then(ctm), (int)active_.size());
      active_.pop_back();
    }
  }

  std::map<QPDFObjGen, Usage>& usage_;
  double page_area_;
  // deque: walk() aninhado (formulários) empilha quadros sem invalidar a
  // referência ao quadro atual usada em handleObject().
  std::deque<Frame> frames_;
  std::vector<QPDFObjGen> active_;
};

// ------------------------------------------------------------ decodificação de imagens

struct ColorInfo {
  int n = 0;            // componentes da imagem
  bool indexed = false;
  int base_n = 0;       // componentes da paleta
  std::string lookup;   // paleta (hival+1)*base_n bytes
  int hival = 0;
  bool keep_cs = false; // o espaço de cor original pode ser mantido (ex.: ICC) se os canais forem os mesmos
  QH cs;                // objeto do espaço de cor (para manter)
  QH base_cs;           // base da paleta (para manter em cinza/RGB)
  QH orig_cs;           // espaço de cor original
  bool cmyk = false;    // pixels CMYK mantidos como estão (sem converter para RGB)
  bool cmyk_inverted = false;  // ... com o /Decode invertido ainda por aplicar
  QH decode;            // /Decode a regravar junto (só CMYK de JPEG)
};

int components_of(QH cs, QH& keep) {
  keep = QH::newNull();
  if (cs.isName()) {
    std::string n = cs.getName();
    if (n == "/DeviceGray" || n == "/G" || n == "/CalGray") return 1;
    if (n == "/DeviceRGB" || n == "/RGB" || n == "/CalRGB") return 3;
    if (n == "/DeviceCMYK" || n == "/CMYK") return 4;
    return 0;
  }
  if (cs.isArray() && cs.getArrayNItems() >= 1) {
    QH k = cs.getArrayItem(0);
    if (name_is(k, "/ICCBased") && cs.getArrayNItems() >= 2 && cs.getArrayItem(1).isStream()) {
      int n = (int)num(cs.getArrayItem(1).getDict().getKey("/N"), 0);
      if (n == 1 || n == 3) keep = cs;
      return n == 1 || n == 3 || n == 4 ? n : 0;
    }
    if (name_is(k, "/CalGray")) return 1;
    if (name_is(k, "/CalRGB")) return 3;
  }
  return 0;
}

bool color_info(QH cs, ColorInfo& ci) {
  if (cs.isArray() && cs.getArrayNItems() == 4 && (name_is(cs.getArrayItem(0), "/Indexed") || name_is(cs.getArrayItem(0), "/I"))) {
    QH keep;
    ci.base_n = components_of(cs.getArrayItem(1), keep);
    if (!ci.base_n) return false;
    ci.base_cs = cs.getArrayItem(1);
    ci.hival = (int)num(cs.getArrayItem(2), -1);
    if (ci.hival < 0 || ci.hival > 255) return false;
    QH lk = cs.getArrayItem(3);
    if (lk.isString())
      ci.lookup = lk.getStringValue();
    else if (lk.isStream()) {
      try {
        auto b = lk.getStreamData(qpdf_dl_specialized);
        ci.lookup.assign(reinterpret_cast<char*>(b->getBuffer()), b->getSize());
      } catch (std::exception&) {
        return false;
      }
    } else
      return false;
    if (ci.lookup.size() < (size_t)(ci.hival + 1) * ci.base_n) return false;
    ci.indexed = true;
    ci.n = 1;
    return true;
  }
  QH keep;
  ci.n = components_of(cs, keep);
  ci.cs = keep;
  ci.orig_cs = cs;
  ci.keep_cs = !keep.isNull();
  return ci.n > 0;
}

// Expande amostras (1/2/4/8/16 bits) para 8 bits por componente.
bool unpack(const std::string& raw, int w, int h, int ch, int bpc, std::vector<uint8_t>& out) {
  size_t stride = ((size_t)w * ch * bpc + 7) / 8;
  if (raw.size() < stride * h) return false;
  out.resize((size_t)w * h * ch);
  const uint8_t* src = reinterpret_cast<const uint8_t*>(raw.data());
  for (int y = 0; y < h; ++y) {
    const uint8_t* row = src + stride * y;
    uint8_t* dst = &out[(size_t)y * w * ch];
    if (bpc == 8) {
      std::memcpy(dst, row, (size_t)w * ch);
    } else if (bpc == 16) {
      for (size_t i = 0; i < (size_t)w * ch; ++i) dst[i] = row[i * 2];
    } else {
      int per = 8 / bpc, mask = (1 << bpc) - 1;
      for (size_t i = 0; i < (size_t)w * ch; ++i) {
        int v = (row[i / per] >> ((per - 1 - i % per) * bpc)) & mask;
        dst[i] = (uint8_t)v;  // índice bruto (escala feita depois)
      }
    }
  }
  return true;
}

// ------------------------------------------------------------ motor

// ------------------------------------------------------------ fluxos de conteúdo

// Reescreve um fluxo de conteúdo de forma compacta, sem mudar o que ele desenha:
// números reais com no máximo 6 algarismos significativos (sem expoente; ".5" em
// vez de "0.500000"), um único separador entre tokens e sem comentários. A
// imagem embutida (ID ... EI) passa intacta, com o espaço que a precede.
class Tidy : public QH::TokenFilter {
 public:
  bool bad = false;
  void handleToken(QPDFTokenizer::Token const& t) override {
    using T = QPDFTokenizer;
    switch (t.getType()) {
      case T::tt_bad:
        bad = true;
        emit(t.getRawValue(), false, false);
        return;
      case T::tt_comment:
        return;
      case T::tt_space:
        if (after_id_) {  // espaço entre ID e os dados da imagem: obrigatório e exato
          write(t.getRawValue());
          pending_ = 0;
          last_regular_ = false;
          after_id_ = false;
        }
        return;
      case T::tt_inline_image:
        write(t.getRawValue());
        last_regular_ = true;  // termina em "EI"
        after_id_ = false;
        return;
      case T::tt_eof:
        write("\n");
        return;
      case T::tt_real:
        emit(short_real(t.getRawValue()), true, true);
        return;
      case T::tt_integer:
      case T::tt_bool:
      case T::tt_null:
        emit(t.getRawValue(), true, true);
        return;
      case T::tt_word:
        emit(t.getRawValue(), true, true);
        pending_ = '\n';
        if (t.getRawValue() == "ID") after_id_ = true;
        return;
      case T::tt_name:
        emit(t.getRawValue(), false, true);
        return;
      default:  // cadeias, [ ] << >> { }
        emit(t.getRawValue(), false, false);
        return;
    }
  }

 private:
  // starts_regular: o token começa com caractere comum (precisa de separador
  // depois de outro token que termina com caractere comum).
  void emit(const std::string& v, bool starts_regular, bool ends_regular) {
    if (last_regular_ && starts_regular) write(pending_ == '\n' ? "\n" : " ");
    write(v);
    last_regular_ = ends_regular;
    pending_ = ' ';
  }
  static std::string short_real(const std::string& raw) {
    char* end = nullptr;
    double v = std::strtod(raw.c_str(), &end);
    if (!end || *end || !std::isfinite(v)) return raw;
    char buf[64];
    std::snprintf(buf, sizeof buf, "%.6g", v);
    std::string s = buf;
    if (s.find_first_of("eEnN,") != std::string::npos) return raw;  // expoente/NaN/vírgula decimal  // expoente/NaN: não é sintaxe PDF
    if (s.find('.') != std::string::npos) {
      while (s.back() == '0') s.pop_back();
      if (s.back() == '.') s.pop_back();
    }
    if (s == "-0") s = "0";
    if (s.rfind("0.", 0) == 0) s.erase(0, 1);
    else if (s.rfind("-0.", 0) == 0) s.erase(1, 1);
    if (s.empty() || s == "-") s = "0";
    return s.size() <= raw.size() ? s : raw;
  }
  bool last_regular_ = false;
  bool after_id_ = false;
  char pending_ = ' ';
};

struct Engine {
  QPDF pdf;
  FlCompressOptions o{};
  FlCompressStats st{};
  FlCompressProgress cb = nullptr;
  void* user = nullptr;
  std::map<QPDFObjGen, Usage> usage;
  double max_page_w_in = 8.27, max_page_h_in = 11.69;
  std::set<QPDFObjGen> smask_of_image;

  void progress(float f, int stage, int a, int b) {
    if (cb) cb(user, std::clamp(f, 0.f, 1.f), stage, a, b);
  }

  // ---------- passo 1: fluxos duplicados
  void dedupe() {
    // agrupa por hash (dicionário + dados); confirma byte a byte antes de unir
    struct Cand {
      QH obj;
      std::string dict;
    };
    std::unordered_map<size_t, std::vector<Cand>> buckets;
    std::map<QPDFObjGen, QH> canon;
    auto raw_of = [](QH o) -> std::shared_ptr<Buffer> {
      try {
        return o.getRawStreamData();
      } catch (std::exception&) {
        return nullptr;
      }
    };
    for (QH& obj : pdf.getAllObjects()) {
      if (!obj.isStream()) continue;
      QH d = obj.getDict();
      if (name_is(d.getKey("/Type"), "/XRef") || name_is(d.getKey("/Type"), "/ObjStm")) continue;
      auto raw = raw_of(obj);
      if (!raw || raw->getSize() < 64) continue;
      QH dc = d.shallowCopy();
      dc.removeKey("/Length");
      std::string dict = dc.unparse();
      std::string_view data(reinterpret_cast<char*>(raw->getBuffer()), raw->getSize());
      size_t h = std::hash<std::string_view>{}(data) ^ (std::hash<std::string>{}(dict) * 1099511628211ULL);
      auto& v = buckets[h];
      bool merged = false;
      for (auto& c : v) {
        if (c.dict != dict) continue;
        auto other = raw_of(c.obj);
        if (other && other->getSize() == raw->getSize() &&
            std::memcmp(other->getBuffer(), raw->getBuffer(), raw->getSize()) == 0) {
          canon[obj.getObjGen()] = c.obj;
          merged = true;
          break;
        }
      }
      if (!merged) v.push_back({obj, dict});
    }
    if (canon.empty()) return;
    st.duplicates_removed += (int32_t)canon.size();
    std::function<void(QH)> fix = [&](QH h) {
      if (h.isArray()) {
        for (int i = 0; i < h.getArrayNItems(); ++i) {
          QH it = h.getArrayItem(i);
          if (it.isIndirect()) {
            auto c = canon.find(it.getObjGen());
            if (c != canon.end()) h.setArrayItem(i, c->second);
          } else if (it.isArray() || it.isDictionary())
            fix(it);
        }
      } else if (h.isDictionary()) {
        for (auto& k : h.getKeys()) {
          QH it = h.getKey(k);
          if (it.isIndirect()) {
            auto c = canon.find(it.getObjGen());
            if (c != canon.end()) h.replaceKey(k, c->second);
          } else if (it.isArray() || it.isDictionary())
            fix(it);
        }
      }
    };
    for (QH& obj : pdf.getAllObjects()) {
      if (obj.isStream())
        fix(obj.getDict());
      else
        fix(obj);
    }
    fix(pdf.getTrailer());
  }

  // ---------- passo 2: limpeza
  void strip() {
    QH root = pdf.getRoot();
    if (o.strip_metadata) {
      root.removeKey("/Metadata");
      root.removeKey("/PieceInfo");
    }
    if (o.strip_tags) {
      root.removeKey("/StructTreeRoot");
      root.removeKey("/MarkInfo");
    }
    for (auto& page : QPDFPageDocumentHelper(pdf).getAllPages()) {
      QH p = page.getObjectHandle();
      if (o.strip_metadata) {
        p.removeKey("/Thumb");
        p.removeKey("/PieceInfo");
        p.removeKey("/Metadata");
        p.removeKey("/LastModified");
      }
    }
    if (o.strip_metadata) {
      for (QH& obj : pdf.getAllObjects()) {
        if (!obj.isStream()) continue;
        QH d = obj.getDict();
        if (name_is(d.getKey("/Subtype"), "/Image") || name_is(d.getKey("/Subtype"), "/Form")) {
          d.removeKey("/Metadata");
          d.removeKey("/PieceInfo");
          d.removeKey("/Alternates");
          d.removeKey("/OPI");
        }
      }
    }
    try {
      QPDFPageDocumentHelper(pdf).removeUnreferencedResources();
    } catch (std::exception&) {
    }
  }

  // ---------- passo 3: tamanho real das imagens
  void analyze() {
    auto pages = QPDFPageDocumentHelper(pdf).getAllPages();
    double mw = 0, mh = 0;
    for (size_t i = 0; i < pages.size(); ++i) {
      progress(0.08f + 0.07f * i / std::max<size_t>(1, pages.size()), 1, (int)i + 1, (int)pages.size());
      auto& page = pages[i];
      double area = 0;
      try {
        auto box = page.getMediaBox(true).getArrayAsRectangle();
        double w = std::fabs(box.urx - box.llx), h = std::fabs(box.ury - box.lly);
        area = w * h;
        mw = std::max(mw, std::max(w, h) / 72.0);
        mh = std::max(mh, std::min(w, h) / 72.0);
      } catch (std::exception&) {
      }
      ContentWalker cw(usage, area);
      QH res = page.getAttribute("/Resources", false);
      QH contents = page.getObjectHandle().getKey("/Contents");
      if (contents.isStream() || contents.isArray()) cw.walk(contents, res, Matrix{}, 0);
    }
    if (mw > 0) {
      max_page_w_in = mw;
      max_page_h_in = mh;
    }
  }

  int target_dpi_for(const Usage& u, bool scan) const {
    int dpi = o.image_dpi;
    if (scan) dpi = std::max(dpi, 150);
    return dpi;
  }

  // Dimensões-alvo (nunca aumenta). Retorna false se não vale reduzir.
  bool target_size(int w, int h, const Usage* u, int dpi, int& nw, int& nh) const {
    nw = w;
    nh = h;
    if (dpi <= 0) return false;
    double tw, th;
    if (u && u->seen && u->w_in > 0.01 && u->h_in > 0.01) {
      tw = u->w_in * dpi;
      th = u->h_in * dpi;
    } else {
      // não sabemos onde aparece: pior caso, ocupa a página inteira
      double long_px = std::max(max_page_w_in, max_page_h_in) * dpi;
      double s = long_px / std::max(w, h);
      tw = w * s;
      th = h * s;
    }
    double s = std::max(tw / w, th / h);  // mantém a proporção, pelo lado mais exigente
    if (s >= 0.87) return false;          // ganho pequeno: não reamostra
    nw = std::max(8, (int)std::lround(w * s));
    nh = std::max(8, (int)std::lround(h * s));
    return nw < w && nh < h;
  }

  // ---------- passo 4: imagens
  void images() {
    std::vector<QH> list;
    for (QH& obj : pdf.getAllObjects()) {
      if (!obj.isStream()) continue;
      QH d = obj.getDict();
      if (!name_is(d.getKey("/Subtype"), "/Image")) continue;
      list.push_back(obj);
      QH sm = d.getKey("/SMask");
      if (sm.isStream()) smask_of_image.insert(sm.getObjGen());
    }
    st.images_total = (int32_t)list.size();
    for (size_t i = 0; i < list.size(); ++i) {
      progress(0.15f + 0.7f * i / std::max<size_t>(1, list.size()), 2, (int)i + 1, (int)list.size());
      QH img = list[i];
      if (smask_of_image.count(img.getObjGen())) continue;  // tratada junto com a imagem
      try {
        DBG("img %d: ", img.getObjectID());
        if (process_image(img)) st.images_changed++;
        DBG("\n");
      } catch (std::exception& x) {
        DBG(" exceção: %s\n", x.what());
        // imagem que o motor não entende: fica como está
      }
    }
  }

  // JPEG 2000: decodifica pela pdfium (a mesma do leitor), montando um PDF mínimo
  // em memória só com a imagem. O /Decode e o espaço de cor já vêm aplicados.
  bool read_jpx(QH img, ColorInfo& ci, Pixels& px) {
    QH d = img.getDict();
    if (num(d.getKey("/SMaskInData")) != 0) return false;  // alfa embutido no JPX
    std::string raw;
    {
      auto b = img.getRawStreamData();
      raw.assign(reinterpret_cast<char*>(b->getBuffer()), b->getSize());
    }
    std::string mem;
    try {
      QPDF tmp;
      tmp.emptyPDF();
      QH copy = tmp.copyForeignObject(img);
      copy.getDict().removeKey("/SMask");
      copy.getDict().removeKey("/Mask");
      QH xo = QH::newDictionary();
      xo.replaceKey("/I", copy);
      QH res = QH::newDictionary();
      res.replaceKey("/XObject", xo);
      QH page = QH::newDictionary();
      page.replaceKey("/Type", QH::newName("/Page"));
      page.replaceKey("/MediaBox", QH::newArray({QH::newInteger(0), QH::newInteger(0), QH::newInteger(100), QH::newInteger(100)}));
      page.replaceKey("/Resources", res);
      page.replaceKey("/Contents", tmp.newStream("q 100 0 0 100 0 0 cm /I Do Q"));
      QPDFPageDocumentHelper(tmp).addPage(QPDFPageObjectHelper(tmp.makeIndirectObject(page)), false);
      QPDFWriter w(tmp);
      w.setOutputMemory();
      w.setStreamDataMode(qpdf_s_preserve);
      w.write();
      auto b = w.getBufferSharedPointer();
      mem.assign(reinterpret_cast<char*>(b->getBuffer()), b->getSize());
    } catch (std::exception&) {
      return false;
    }
    std::vector<uint8_t> bytes(mem.begin(), mem.end());
    std::vector<fl::RawBitmap> out;
    if (!fl::pdfium_decode_images_mem(bytes, nullptr, 0, {raw}, out) || out.empty() || out[0].px.empty()) return false;
    auto& bm = out[0];
    px.w = bm.w;
    px.h = bm.h;
    px.ch = bm.ch;
    px.px = std::move(bm.px);
    ci = ColorInfo{};
    ci.n = px.ch;
    return true;
  }

  // Lê os pixels (8 bits/canal) de uma imagem. false = formato não suportado.
  bool read_pixels(QH img, ColorInfo& ci, Pixels& px, std::string& raw_jpeg, int& jpeg_q, bool& from_jpeg) {
    QH d = img.getDict();
    if (d.getKey("/ImageMask").isBool() && d.getKey("/ImageMask").getBoolValue()) return false;
    QH mask = d.getKey("/Mask");
    if (mask.isArray()) return false;  // máscara por cor exige valores exatos
    int w = (int)num(d.getKey("/Width")), h = (int)num(d.getKey("/Height"));
    int bpc = (int)num(d.getKey("/BitsPerComponent"), 8);
    if (w <= 0 || h <= 0 || (int64_t)w * h > 150LL * 1000 * 1000) return false;
    auto filters = filters_of(d);
    if (filters.size() == 1 && filters[0] == "/JPXDecode") return read_jpx(img, ci, px);
    if (!color_info(d.getKey("/ColorSpace"), ci)) return false;
    from_jpeg = false;
    jpeg_q = 0;
    bool invert = false;
    QH dec = d.getKey("/Decode");
    if (dec.isArray()) {
      // aceita só o padrão ou o inverso completo ([1 0 1 0 ...])
      bool all_inv = true, all_std = true;
      for (int k = 0; k < dec.getArrayNItems(); ++k) {
        double v = num(dec.getArrayItem(k));
        double s = (k % 2 == 0) ? 0 : (ci.indexed ? (1 << bpc) - 1 : 1);
        double inv = (k % 2 == 0) ? (ci.indexed ? (1 << bpc) - 1 : 1) : 0;
        if (v != s) all_std = false;
        if (v != inv) all_inv = false;
      }
      if (!all_std && !(all_inv && !ci.indexed)) return false;
      invert = all_inv && !all_std;
    }
    if (!filters.empty() && (filters.back() == "/DCTDecode" || filters.back() == "/DCT")) {
      if (d.getKey("/DecodeParms").isArray() || (filters.size() > 1 && d.getKey("/DecodeParms").isDictionary()))
        return false;  // preditor/parâmetros nos filtros anteriores: raro, não arrisca
      auto b = img.getRawStreamData();
      raw_jpeg.assign(reinterpret_cast<char*>(b->getBuffer()), b->getSize());
      for (size_t k = 0; k + 1 < filters.size(); ++k) {
        std::string next;
        if (!decode_simple(filters[k], raw_jpeg, next)) return false;
        raw_jpeg.swap(next);
      }
      bool adobe = false;
      if (!jpeg_decode(reinterpret_cast<const uint8_t*>(raw_jpeg.data()), raw_jpeg.size(), px, adobe, jpeg_q)) return false;
      if (ci.indexed || px.ch != ci.n) return false;
      from_jpeg = true;
      if (px.ch == 4) {
        // CMYK fica CMYK: a conversão para RGB de cada leitor (perfil de cor da
        // pdfium, do Acrobat...) não é a fórmula simples, e converter aqui mudaria
        // as cores. Os valores, o /Decode e o marcador Adobe seguem como no original.
        px.adobe = adobe;
        ci.cmyk = true;
        ci.cmyk_inverted = invert;
        if (invert) ci.decode = dec;
      } else if (invert) {
        for (auto& v : px.px) v = 255 - v;
      }
      return true;
    }
    if (filters.size() == 1 && filters[0] == "/JPXDecode") return read_jpx(img, ci, px);
    for (auto& f : filters)
      if (!lossless_filter(f)) return false;  // JBIG2, CCITT: já são compactos (1 bit)
    auto b = img.getStreamData(qpdf_dl_specialized);
    std::string raw(reinterpret_cast<char*>(b->getBuffer()), b->getSize());
    std::vector<uint8_t> samples;
    if (!unpack(raw, w, h, ci.n, bpc, samples)) return false;
    if (ci.indexed) {
      px.w = w;
      px.h = h;
      px.ch = ci.base_n == 1 ? 1 : 3;
      px.px.resize((size_t)w * h * px.ch);
      const uint8_t* lut = reinterpret_cast<const uint8_t*>(ci.lookup.data());
      for (size_t i = 0, n = (size_t)w * h; i < n; ++i) {
        int idx = std::min<int>(samples[i], ci.hival);
        const uint8_t* e = lut + idx * ci.base_n;
        if (ci.base_n == 1)
          px.px[i] = e[0];
        else if (ci.base_n == 3)
          std::memcpy(&px.px[i * 3], e, 3);
        else {
          int c = e[0], m = e[1], y = e[2], k = e[3];
          px.px[i * 3] = (uint8_t)((255 - c) * (255 - k) / 255);
          px.px[i * 3 + 1] = (uint8_t)((255 - m) * (255 - k) / 255);
          px.px[i * 3 + 2] = (uint8_t)((255 - y) * (255 - k) / 255);
        }
      }
      ci.keep_cs = false;
      return true;
    }
    if (bpc < 8) {
      if (bpc == 1 && ci.n == 1) return false;  // P&B já compacto
      int mx = (1 << bpc) - 1;
      for (auto& v : samples) v = (uint8_t)(v * 255 / mx);
    }
    px.w = w;
    px.h = h;
    px.ch = ci.n;
    px.px = std::move(samples);
    if (invert)
      for (auto& v : px.px) v = 255 - v;
    if (px.ch == 4) ci.cmyk = true;  // /Decode já aplicado acima
    return true;
  }

  // Grava os novos dados da imagem e ajusta o dicionário.
  void store(QH img, const std::string& data, QH filter, QH parms, int w, int h, int bpc, QH cs) {
    QH d = img.getDict();
    img.replaceStreamData(data, filter, parms);
    d.replaceKey("/Width", QH::newInteger(w));
    d.replaceKey("/Height", QH::newInteger(h));
    d.replaceKey("/BitsPerComponent", QH::newInteger(bpc));
    d.replaceKey("/ColorSpace", cs);
    d.removeKey("/Decode");
  }

  // Codificação sem perdas (paleta quando possível, senão cinza/RGB) com preditor PNG.
  bool encode_lossless(const Pixels& px, std::string& data, QH& parms, int& bpc, QH& cs, const ColorInfo& ci,
                       bool allow_full) {
    // paleta de até 256 cores?
    std::unordered_map<uint32_t, int> pal;
    std::vector<uint32_t> colors;
    size_t n = (size_t)px.w * px.h;
    std::vector<uint8_t> idx(n);
    for (size_t i = 0; i < n; ++i) {
      uint32_t c = px.ch == 1 ? px.px[i] : (px.px[i * 3] << 16) | (px.px[i * 3 + 1] << 8) | px.px[i * 3 + 2];
      auto it = pal.find(c);
      if (it == pal.end()) {
        if (colors.size() == 256) {
          colors.clear();
          break;
        }
        it = pal.emplace(c, (int)colors.size()).first;
        colors.push_back(c);
      }
      idx[i] = (uint8_t)it->second;
    }
    if (!colors.empty() && (px.ch == 3 || colors.size() <= 16)) {
      int b = colors.size() <= 2 ? 1 : colors.size() <= 4 ? 2 : colors.size() <= 16 ? 4 : 8;
      size_t stride = ((size_t)px.w * b + 7) / 8;
      std::vector<uint8_t> packed(stride * px.h, 0);
      for (int y = 0; y < px.h; ++y)
        for (int x = 0; x < px.w; ++x) {
          int v = idx[(size_t)y * px.w + x];
          size_t bit = (size_t)x * b;
          packed[y * stride + bit / 8] |= (uint8_t)(v << (8 - b - bit % 8));
        }
      data = png_predict_flate(packed.data(), px.w, px.h, 1, b);
      std::string lut;
      for (uint32_t c : colors) {
        if (px.ch == 1)
          lut.push_back((char)c);
        else {
          lut.push_back((char)(c >> 16));
          lut.push_back((char)(c >> 8));
          lut.push_back((char)c);
        }
      }
      cs = QH::newArray();
      cs.appendItem(QH::newName("/Indexed"));
      cs.appendItem(QH::newName(px.ch == 1 ? "/DeviceGray" : "/DeviceRGB"));
      cs.appendItem(QH::newInteger((int)colors.size() - 1));
      cs.appendItem(QH::newString(lut));
      parms = predictor_parms(px.w, 1, b);
      bpc = b;
      return !data.empty();
    }
    if (!allow_full) return false;
    data = png_predict_flate(px.px.data(), px.w, px.h, px.ch, 8);
    parms = predictor_parms(px.w, px.ch, 8);
    bpc = 8;
    cs = (ci.keep_cs && ci.n == px.ch) ? ci.cs : QH::newName(px.ch == 1 ? "/DeviceGray" : "/DeviceRGB");
    return !data.empty();
  }

  bool process_image(QH img) {
    QH d = img.getDict();
    size_t before = 0;
    {
      auto raw = img.getRawStreamData();
      before = raw->getSize();
    }
    if (before < 2048) {
      DBG("pequena (%zu B)", before);
      return false;  // ícones minúsculos: não compensa
    }
    ColorInfo ci;
    Pixels px;
    std::string raw_jpeg;
    int jpeg_q = 0;
    bool from_jpeg = false;
    if (!read_pixels(img, ci, px, raw_jpeg, jpeg_q, from_jpeg)) {
      DBG("formato não suportado (%s, filtros %zu) %zu B", d.getKey("/ColorSpace").unparse().substr(0, 40).c_str(),
          filters_of(d).size(), before);
      return false;
    }
    DBG("%dx%d ch%d %s q%d %zu B; ", px.w, px.h, px.ch, from_jpeg ? "jpeg" : "raw", jpeg_q, before);

    const Usage* u = nullptr;
    auto it = usage.find(img.getObjGen());
    if (it != usage.end()) u = &it->second;
    bool page_sized = u && u->seen ? u->page_cover >= 0.45 : (px.w * px.h > 2000000);
    if (u && u->seen) DBG("exibida %.2fx%.2f pol (%.0f%% da pág.); ", u->w_in, u->h_in, u->page_cover * 100);
    else DBG("uso desconhecido; ");
    const int w0 = px.w, h0 = px.h;

    if (px.ch == 4 && o.grayscale) {  // pedido cinza: a fórmula simples basta
      px = cmyk_to_rgb(px, ci.cmyk_inverted);
      ci.cmyk = false;
      ci.keep_cs = false;
    }
    // cor: cinza se a imagem já é cinza ou se pedido
    bool was_color = px.ch == 3;
    Pixels color_copy;
    if (px.ch == 3 && (o.grayscale || looks_gray(px))) {
      if (o.bitonal) color_copy = px;
      px = to_gray(px);
    }

    // ---- digitalização de texto → 1 bit CCITT G4
    if (o.bitonal && page_sized && px.ch != 4) {
      Pixels g = px.ch == 1 ? px : to_gray(px);
      if (looks_text_scan(g, px.ch == 3 ? &px : (color_copy.ch ? &color_copy : nullptr))) {
        int bdpi = std::max(150, o.bitonal_dpi > 0 ? o.bitonal_dpi : 300);
        int nw, nh;
        if (target_size(g.w, g.h, u, bdpi, nw, nh)) g = resample(g, nw, nh);
        int t = otsu(g);
        std::vector<uint8_t> bits(g.px.size());
        for (size_t k = 0; k < g.px.size(); ++k) bits[k] = g.px[k] < t ? 1 : 0;
        std::string g4 = ccitt_g4(bits, g.w, g.h);
        if (!g4.empty() && g4.size() < before) {
          QH parms = QH::newDictionary();
          parms.replaceKey("/K", QH::newInteger(-1));
          parms.replaceKey("/Columns", QH::newInteger(g.w));
          parms.replaceKey("/Rows", QH::newInteger(g.h));
          store(img, g4, QH::newName("/CCITTFaxDecode"), parms, g.w, g.h, 1, QH::newName("/DeviceGray"));
          shrink_smask(d, w0, h0, g.w, g.h);
          st.images_bitonal++;
          return true;
        }
      }
    }

    // ---- redução de resolução
    int nw, nh;
    bool resized = false;
    if (target_size(px.w, px.h, u, target_dpi_for(u ? *u : Usage{}, page_sized), nw, nh)) {
      px = resample(px, nw, nh);
      resized = true;
    }
    bool gray_now = px.ch == 1 && was_color;

    // ---- JPEG de origem já leve e sem mudanças: não recodifica (evita perda acumulada)
    if (from_jpeg && !resized && !gray_now && jpeg_q > 0 && jpeg_q <= o.jpeg_quality + 4) {
      DBG("JPEG já leve, mantido");
      return false;
    }

    // ---- escolhe a codificação
    std::string data, lossless;
    QH filter, parms, cs;
    int bpc = 8;
    QH lcs, lparms;
    int lbpc = 8;
    if (!from_jpeg && px.ch != 4) {
      // candidata sem perdas: paleta (gráficos, telas) ou, se pequena, cores completas
      bool small = (int64_t)px.w * px.h <= 1000000;
      if (!encode_lossless(px, lossless, lparms, lbpc, lcs, ci, small)) lossless.clear();
    }
    if (!jpeg_encode(px, o.jpeg_quality, data)) return false;
    filter = QH::newName("/DCTDecode");
    parms = QH::newNull();
    cs = (ci.keep_cs && ci.n == px.ch) ? ci.cs : QH::newName(px.ch == 1 ? "/DeviceGray" : "/DeviceRGB");
    if (px.ch == 4) cs = ci.orig_cs;
    bpc = 8;
    // sem perdas vence se não for muito maior: gráficos e capturas de tela ficam nítidos,
    // fotos (mesmo pontilhadas em 256 cores) vão para JPEG
    if (!lossless.empty() && lossless.size() <= data.size() * 3 / 2) {
      data = lossless;
      filter = QH::newName("/FlateDecode");
      parms = lparms;
      cs = lcs;
      bpc = lbpc;
    }
    DBG("%s %dx%d -> %zu B", filter.unparse().c_str(), px.w, px.h, data.size());
    if (data.empty() || data.size() >= before * 0.95) {
      DBG(" (sem ganho, mantida)");
      return false;
    }
    store(img, data, filter, parms, px.w, px.h, bpc, cs);
    if (px.ch == 4 && ci.decode.isArray()) d.replaceKey("/Decode", ci.decode);
    shrink_smask(d, w0, h0, px.w, px.h);
    return true;
  }

  // Reduz a máscara de transparência na mesma proporção da imagem.
  void shrink_smask(QH d, int w0, int h0, int w1, int h1) {
    QH sm = d.getKey("/SMask");
    if (!sm.isStream() || (w0 == w1 && h0 == h1)) return;
    try {
      QH sd = sm.getDict();
      int sw = (int)num(sd.getKey("/Width")), sh = (int)num(sd.getKey("/Height"));
      int bpc = (int)num(sd.getKey("/BitsPerComponent"), 8);
      if (sw <= 0 || sh <= 0 || bpc != 8) return;
      for (auto& f : filters_of(sd))
        if (!lossless_filter(f)) return;
      auto b = sm.getStreamData(qpdf_dl_specialized);
      if (b->getSize() < (size_t)sw * sh) return;
      Pixels m;
      m.w = sw;
      m.h = sh;
      m.ch = 1;
      m.px.assign(b->getBuffer(), b->getBuffer() + (size_t)sw * sh);
      int nw = std::max(1, (int)std::lround((double)sw * w1 / w0)), nh = std::max(1, (int)std::lround((double)sh * h1 / h0));
      if (nw >= sw || nh >= sh) return;
      m = resample(m, nw, nh);
      std::string data = png_predict_flate(m.px.data(), nw, nh, 1, 8);
      if (data.empty()) return;
      sm.replaceStreamData(data, QH::newName("/FlateDecode"), predictor_parms(nw, 1, 8));
      sd.replaceKey("/Width", QH::newInteger(nw));
      sd.replaceKey("/Height", QH::newInteger(nh));
      sd.removeKey("/Decode");
    } catch (std::exception&) {
    }
  }

  // ---------- imagens embutidas no conteúdo (BI/ID/EI) viram XObjects comuns,
  // assim passam pela mesma recodificação (e por dedupe, se repetidas)
  void inline_images() {
    for (auto& page : QPDFPageDocumentHelper(pdf).getAllPages()) {
      try {
        page.externalizeInlineImages(2048);
      } catch (std::exception&) {
      }
    }
  }

  // ---------- conteúdo das páginas, formulários, padrões e glifos Type3 compactado
  void tidy_contents() {
    std::set<QPDFObjGen> todo;
    for (auto& page : QPDFPageDocumentHelper(pdf).getAllPages()) {
      QH c = page.getObjectHandle().getKey("/Contents");
      if (c.isStream()) todo.insert(c.getObjGen());
      else if (c.isArray())
        for (int i = 0; i < c.getArrayNItems(); ++i)
          if (c.getArrayItem(i).isStream()) todo.insert(c.getArrayItem(i).getObjGen());
    }
    for (QH& obj : pdf.getAllObjects()) {
      if (obj.isStream()) {
        QH d = obj.getDict();
        if (name_is(d.getKey("/Subtype"), "/Form") || (num(d.getKey("/PatternType")) == 1))
          todo.insert(obj.getObjGen());
      } else if (obj.isDictionary() && name_is(obj.getKey("/Subtype"), "/Type3")) {
        QH procs = obj.getKey("/CharProcs");
        if (procs.isDictionary())
          for (auto& k : procs.getKeys())
            if (procs.getKey(k).isStream()) todo.insert(procs.getKey(k).getObjGen());
      }
    }
    for (auto& og : todo) {
      QH s = pdf.getObject(og);
      try {
        auto plain = s.getStreamData(qpdf_dl_generalized);
        std::string out;
        Tidy t;
        {
          Pl_String sink("tidy", nullptr, out);
          s.filterAsContents(&t, &sink);
        }
        if (t.bad || out.empty() || out.size() >= plain->getSize()) continue;
        s.replaceStreamData(out, QH::newNull(), QH::newNull());
      } catch (std::exception&) {
      }
    }
  }

  // ---------- passo 5: demais fluxos com Flate nível 9
  void recompress_streams() {
    for (QH& obj : pdf.getAllObjects()) {
      if (!obj.isStream()) continue;
      QH d = obj.getDict();
      if (name_is(d.getKey("/Subtype"), "/Image")) continue;
      if (name_is(d.getKey("/Type"), "/XRef") || name_is(d.getKey("/Type"), "/ObjStm")) continue;
      auto filters = filters_of(d);
      bool ok = true;
      for (auto& f : filters)
        if (!lossless_filter(f)) ok = false;
      if (!ok) continue;
      try {
        auto raw = obj.getRawStreamData();
        auto plain = obj.getStreamData(qpdf_dl_specialized);
        std::string z;
        if (!zlib_compress(plain->getBuffer(), plain->getSize(), z)) continue;
        if (z.size() + 8 < raw->getSize() || filters.empty())
          if (z.size() < raw->getSize()) obj.replaceStreamData(z, QH::newName("/FlateDecode"), QH::newNull());
      } catch (std::exception&) {
      }
    }
  }
};

void remove_path(const std::string& p) {
#ifdef _WIN32
  _wremove(fl::widen(p).c_str());
#else
  std::remove(p.c_str());
#endif
}
bool rename_path(const std::string& a, const std::string& b) {
#ifdef _WIN32
  return MoveFileExW(fl::widen(a).c_str(), fl::widen(b).c_str(), MOVEFILE_REPLACE_EXISTING) != 0;
#else
  return std::rename(a.c_str(), b.c_str()) == 0;
#endif
}

class WriterProgress : public QPDFWriter::ProgressReporter {
 public:
  explicit WriterProgress(Engine& e) : e_(e) {}
  void reportProgress(int pct) override { e_.progress(0.85f + 0.15f * pct / 100.f, 3, pct, 100); }

 private:
  Engine& e_;
};

}  // namespace

// Codificadores reaproveitados pelo Tarjar (codec.hpp).
namespace fl::codec {
bool deflate(const uint8_t* data, size_t n, std::string& out) { return zlib_compress(data, n, out); }
bool jpeg(const uint8_t* px, int w, int h, int ch, int quality, std::string& out) {
  Pixels p;
  p.w = w;
  p.h = h;
  p.ch = ch;
  p.px.assign(px, px + (size_t)w * h * ch);
  return jpeg_encode(p, quality, out);
}
std::string ccitt(const std::vector<uint8_t>& black, int w, int h) { return ccitt_g4(black, w, h); }
bool jpeg_decode(const uint8_t* data, size_t n, std::vector<uint8_t>& px, int& w, int& h, int& ch) {
  Pixels p;
  bool adobe = false;
  int q = 0;
  if (!::jpeg_decode(data, n, p, adobe, q)) return false;
  if (p.ch == 4 && adobe)
    for (auto& v : p.px) v = (uint8_t)(255 - v);
  w = p.w;
  h = p.h;
  ch = p.ch;
  px = std::move(p.px);
  return true;
}
}  // namespace fl::codec

extern "C" {

void fl_compress_defaults(int32_t level, FlCompressOptions* o) {
  if (!o) return;
  *o = FlCompressOptions{};
  o->dedupe = 1;
  o->strip_metadata = 1;
  switch (level) {
    case 0:  // leve
      o->image_dpi = 220;
      o->jpeg_quality = 85;
      break;
    case 2:  // alta
      o->image_dpi = 110;
      o->jpeg_quality = 60;
      break;
    case 3:  // extrema
      o->image_dpi = 85;
      o->jpeg_quality = 45;
      o->bitonal = 1;
      o->bitonal_dpi = 200;
      break;
    default:  // equilibrada
      o->image_dpi = 150;
      o->jpeg_quality = 72;
  }
  if (!o->bitonal_dpi) o->bitonal_dpi = 300;
}

int fl_pdf_compress(const char* in, const char* out, const char* password, const FlCompressOptions* opts,
                    FlCompressStats* stats, FlCompressProgress progress, void* user) {
  fl::clear_error();
  if (!in || !out || !opts) return 0;
  Engine e;
  e.o = *opts;
  e.cb = progress;
  e.user = user;
  e.st.in_bytes = (int64_t)fl::file_size(in);
  std::string tmp = std::string(out) + ".fipdf-tmp";
  try {
    e.progress(0.01f, 0, 0, 0);
    e.pdf.setSuppressWarnings(true);
    e.pdf.processFile(in, password && *password ? password : nullptr);
    fl::sanitize_page_tree(e.pdf);
    e.progress(0.05f, 0, 0, 0);
    Pl_Flate::setCompressionLevel(9);
    e.inline_images();
    if (e.o.dedupe) {
      e.dedupe();
      e.dedupe();  // 2ª passada: objetos que só diferiam por apontar para duplicatas
    }
    e.strip();
    e.analyze();
    e.images();
    fl::subset_pdf_fonts(e.pdf);
    e.tidy_contents();
    if (e.o.dedupe) e.dedupe();  // fontes/conteúdos que ficaram iguais depois de refeitos
    e.recompress_streams();
    e.progress(0.85f, 3, 0, 100);
    QPDFWriter w(e.pdf, tmp.c_str());
    w.setObjectStreamMode(qpdf_o_generate);
    w.setCompressStreams(true);
    w.setDecodeLevel(qpdf_dl_none);
    w.setRecompressFlate(false);
    w.registerProgressReporter(std::make_shared<WriterProgress>(e));
    w.write();
  } catch (QPDFExc& x) {
    remove_path(tmp);
    if (x.getErrorCode() == qpdf_e_password)
      fl::set_error("O PDF está protegido por senha");
    else
      fl::set_error(std::string("Não foi possível ler o PDF: ") + x.getMessageDetail());
    return 0;
  } catch (std::exception& x) {
    remove_path(tmp);
    fl::set_error(std::string("Falha ao comprimir: ") + x.what());
    return 0;
  }
  // nunca entrega um arquivo maior que o original
  int64_t produced = (int64_t)fl::file_size(tmp);
  std::vector<uint8_t> bytes;
  if (produced <= 0 || produced >= e.st.in_bytes) {
    remove_path(tmp);
    if (!fl::read_file(in, bytes) || !fl::write_file(out, bytes.data(), bytes.size())) {
      fl::set_error("Não foi possível gravar o arquivo");
      return 0;
    }
    e.st.out_bytes = e.st.in_bytes;
    e.st.kept_original = 1;
  } else {
    remove_path(out);
    if (!rename_path(tmp, out)) {
      if (!fl::read_file(tmp, bytes) || !fl::write_file(out, bytes.data(), bytes.size())) {
        remove_path(tmp);
        fl::set_error("Não foi possível gravar o arquivo");
        return 0;
      }
      remove_path(tmp);
    }
    e.st.out_bytes = produced;
  }
  if (stats) *stats = e.st;
  e.progress(1.f, 4, 0, 0);
  return 1;
}

}  // extern "C"
