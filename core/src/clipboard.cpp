// Área de transferência com vários formatos ao mesmo tempo (ferramenta Extrair).
//
// O mesmo conteúdo vai em todos os formatos de uma vez e cada programa pega o
// melhor que entende: texto, RTF (Word), HTML (navegador, Outlook, Excel),
// PNG com transparência e DIB (Paint, Office), EMF vetorial (Office,
// LibreOffice), SVG (Inkscape, Figma, Office 365) e arquivos (Explorador).
//
// A montagem dos bytes de cada formato (DIB, lista de arquivos, UTF-16) é
// portátil e testável fora do Windows via fl_clip_build; só a gravação na
// área de transferência é Win32.
#include <algorithm>
#include <cstring>
#include <string>
#include <vector>

#include "common.hpp"
#include "filume_core.h"
#include "image_internal.hpp"

namespace {

void put16(std::vector<uint8_t>& b, uint16_t v) { b.insert(b.end(), {(uint8_t)v, (uint8_t)(v >> 8)}); }
void put32(std::vector<uint8_t>& b, uint32_t v) {
  b.insert(b.end(), {(uint8_t)v, (uint8_t)(v >> 8), (uint8_t)(v >> 16), (uint8_t)(v >> 24)});
}

// UTF-8 -> UTF-16LE terminado em zero.
std::vector<uint8_t> utf16z(const std::string& s) {
  std::vector<uint8_t> out;
  size_t i = 0;
  while (i < s.size()) {
    uint32_t c = (unsigned char)s[i];
    int n = c < 0x80 ? 1 : (c >> 5) == 6 ? 2 : (c >> 4) == 14 ? 3 : (c >> 3) == 30 ? 4 : 1;
    if (n == 2) c &= 0x1F;
    if (n == 3) c &= 0x0F;
    if (n == 4) c &= 0x07;
    for (int k = 1; k < n; ++k) c = (c << 6) | (i + k < s.size() ? ((unsigned char)s[i + k] & 0x3F) : 0);
    i += n;
    if (c == '\n' && (out.size() < 2 || out[out.size() - 2] != '\r')) {
      put16(out, '\r');  // o Bloco de Notas antigo e alguns programas esperam CRLF
    }
    if (c >= 0x10000) {
      c -= 0x10000;
      put16(out, (uint16_t)(0xD800 + (c >> 10)));
      put16(out, (uint16_t)(0xDC00 + (c & 0x3FF)));
    } else {
      put16(out, (uint16_t)c);
    }
  }
  put16(out, 0);
  return out;
}

// CF_DIBV5: 32 bits com alfa (não pré-multiplicado), de baixo para cima.
std::vector<uint8_t> dibv5(const FlImage* img) {
  std::vector<uint8_t> b;
  uint32_t size = (uint32_t)img->w * img->h * 4;
  put32(b, 124);
  put32(b, (uint32_t)img->w);
  put32(b, (uint32_t)img->h);
  put16(b, 1);
  put16(b, 32);
  put32(b, 3);  // BI_BITFIELDS
  put32(b, size);
  put32(b, 3780), put32(b, 3780);  // 96 ppp
  put32(b, 0), put32(b, 0);
  put32(b, 0x00FF0000), put32(b, 0x0000FF00), put32(b, 0x000000FF), put32(b, 0xFF000000);
  put32(b, 0x73524742);  // LCS_sRGB
  b.insert(b.end(), 36 + 12, 0);  // endpoints + gamma
  put32(b, 4);  // LCS_GM_IMAGES
  put32(b, 0), put32(b, 0), put32(b, 0);
  for (int y = img->h - 1; y >= 0; --y)
    for (int x = 0; x < img->w; ++x) {
      const uint8_t* p = &img->px[((size_t)y * img->w + x) * 4];
      b.insert(b.end(), {p[2], p[1], p[0], p[3]});
    }
  return b;
}

// CF_DIB: 24 bits sobre fundo branco (programas que ignoram alfa não mostram preto).
std::vector<uint8_t> dib24(const FlImage* img) {
  std::vector<uint8_t> b;
  uint32_t stride = ((uint32_t)img->w * 3 + 3) & ~3u;
  put32(b, 40);
  put32(b, (uint32_t)img->w);
  put32(b, (uint32_t)img->h);
  put16(b, 1);
  put16(b, 24);
  put32(b, 0);  // BI_RGB
  put32(b, stride * img->h);
  put32(b, 3780), put32(b, 3780);
  put32(b, 0), put32(b, 0);
  for (int y = img->h - 1; y >= 0; --y) {
    size_t row = b.size();
    for (int x = 0; x < img->w; ++x) {
      const uint8_t* p = &img->px[((size_t)y * img->w + x) * 4];
      unsigned a = p[3];
      auto c = [&](uint8_t v) { return (uint8_t)((v * a + 255 * (255 - a) + 127) / 255); };
      b.insert(b.end(), {c(p[2]), c(p[1]), c(p[0])});
    }
    b.resize(row + stride, 0);
  }
  return b;
}

// CF_HDROP: DROPFILES + caminhos UTF-16, cada um terminado em zero, e um zero final.
std::vector<uint8_t> hdrop(const std::string& paths) {
  std::vector<uint8_t> b;
  put32(b, 20);  // pFiles
  put32(b, 0), put32(b, 0);  // pt
  put32(b, 0);  // fNC
  put32(b, 1);  // fWide
  size_t start = 0;
  while (start <= paths.size()) {
    size_t end = paths.find('\n', start);
    if (end == std::string::npos) end = paths.size();
    std::string p = paths.substr(start, end - start);
    if (!p.empty() && p.back() == '\r') p.pop_back();
    if (!p.empty()) {
      auto w = utf16z(p);
      b.insert(b.end(), w.begin(), w.end());
    }
    start = end + 1;
  }
  put16(b, 0);
  return b;
}

std::vector<uint8_t> build(const std::string& kind, const uint8_t* data, size_t len, bool& ok) {
  ok = true;
  std::string s(reinterpret_cast<const char*>(data), len);
  if (kind == "utf16") return utf16z(s);
  if (kind == "hdrop") return hdrop(s);
  if (kind == "dibv5" || kind == "dib") {
    FlImage* img = fl_image_load_memory(data, len);
    if (!img) {
      ok = false;
      return {};
    }
    auto r = kind == "dib" ? dib24(img) : dibv5(img);
    fl_image_free(img);
    return r;
  }
  ok = false;
  return {};
}

}  // namespace

#ifdef _WIN32
#include <ole2.h>
#include <shlobj.h>

namespace {

HWND clip_window() {
  // a área de transferência precisa de uma janela dona (sem ela SetClipboardData falha)
  static HWND hwnd = nullptr;
  if (!hwnd) {
    WNDCLASSW wc{};
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = GetModuleHandleW(nullptr);
    wc.lpszClassName = L"FiLumeClipboardOwner";
    RegisterClassW(&wc);
    hwnd = CreateWindowExW(0, wc.lpszClassName, L"", 0, 0, 0, 0, 0, HWND_MESSAGE, nullptr, wc.hInstance, nullptr);
  }
  return hwnd;
}

// Um formato pronto para entregar: memória global ou metarquivo (EMF).
struct Medium {
  UINT cf;
  bool emf;
  HANDLE h;
};

HGLOBAL global(const void* data, size_t len) {
  HGLOBAL h = GlobalAlloc(GMEM_MOVEABLE, std::max<size_t>(len, 1));
  if (!h) return nullptr;
  void* p = GlobalLock(h);
  if (len) std::memcpy(p, data, len);
  GlobalUnlock(h);
  return h;
}

void push(std::vector<Medium>& out, UINT cf, const void* data, size_t len) {
  if (HGLOBAL h = global(data, len)) out.push_back({cf, false, h});
}

// Converte um item ("text", "rtf", "png"...) nos formatos do Windows.
void media_of(const FlClipItem& it, std::vector<Medium>& out) {
  if (!it.format || (!it.data && it.len)) return;
  std::string f = it.format;
  std::string s(reinterpret_cast<const char*>(it.data), it.len);
  if (f == "text") {
    auto w = utf16z(s);
    push(out, CF_UNICODETEXT, w.data(), w.size());
  } else if (f == "rtf") {
    std::string z = s + '\0';
    push(out, RegisterClipboardFormatW(L"Rich Text Format"), z.data(), z.size());
  } else if (f == "html") {  // já no formato CF_HTML (cabeçalho com deslocamentos)
    std::string z = s + '\0';
    push(out, RegisterClipboardFormatW(L"HTML Format"), z.data(), z.size());
  } else if (f == "png") {
    push(out, RegisterClipboardFormatW(L"PNG"), it.data, it.len);
    if (FlImage* img = fl_image_load_memory(it.data, it.len)) {
      auto v5 = dibv5(img);
      auto v3 = dib24(img);
      push(out, CF_DIBV5, v5.data(), v5.size());
      push(out, CF_DIB, v3.data(), v3.size());
      fl_image_free(img);
    }
  } else if (f == "emf") {
    if (HENHMETAFILE h = SetEnhMetaFileBits((UINT)it.len, it.data)) out.push_back({CF_ENHMETAFILE, true, h});
  } else if (f == "svg") {
    push(out, RegisterClipboardFormatW(L"image/svg+xml"), it.data, it.len);
  } else if (f == "files") {
    auto d = hdrop(s);
    push(out, CF_HDROP, d.data(), d.size());
    DWORD effect = 1;  // DROPEFFECT_COPY
    push(out, RegisterClipboardFormatW(L"Preferred DropEffect"), &effect, sizeof effect);
  } else {
    push(out, RegisterClipboardFormatW(fl::widen(f).c_str()), it.data, it.len);
  }
}

void release(const Medium& m) {
  if (m.emf) DeleteEnhMetaFile((HENHMETAFILE)m.h);
  else GlobalFree((HGLOBAL)m.h);
}

// Miniatura que acompanha o ponteiro durante o arraste (a partir do PNG).
HBITMAP drag_bitmap(const FlClipItem* items, int n, SIZE& size) {
  for (int i = 0; i < n; ++i) {
    if (!items[i].format || std::string(items[i].format) != "png") continue;
    FlImage* img = fl_image_load_memory(items[i].data, items[i].len);
    if (!img) return nullptr;
    double k = std::min(1.0, 220.0 / std::max(img->w, img->h));
    int w = std::max(1, (int)(img->w * k)), h = std::max(1, (int)(img->h * k));
    BITMAPINFO bi{};
    bi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h;  // de cima para baixo
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    void* bits = nullptr;
    HBITMAP bmp = CreateDIBSection(nullptr, &bi, DIB_RGB_COLORS, &bits, nullptr, 0);
    if (bmp && bits) {
      auto* dst = static_cast<uint8_t*>(bits);
      for (int y = 0; y < h; ++y)
        for (int x = 0; x < w; ++x) {
          int sx = std::min(img->w - 1, (int)(x / k)), sy = std::min(img->h - 1, (int)(y / k));
          const uint8_t* p = &img->px[((size_t)sy * img->w + sx) * 4];
          unsigned a = p[3] * 200 / 255;  // um pouco translúcida, como no Explorador
          uint8_t* q = &dst[((size_t)y * w + x) * 4];
          q[0] = (uint8_t)(p[2] * a / 255), q[1] = (uint8_t)(p[1] * a / 255), q[2] = (uint8_t)(p[0] * a / 255), q[3] = (uint8_t)a;
        }
      size = {w, h};
    }
    fl_image_free(img);
    return bmp;
  }
  return nullptr;
}

}  // namespace
#endif

extern "C" {

uint8_t* fl_clip_build(const char* kind, const uint8_t* data, size_t len, size_t* out_len) {
  if (out_len) *out_len = 0;
  if (!kind || (!data && len)) return nullptr;
  bool ok = false;
  auto v = build(kind, data, len, ok);
  if (!ok) {
    fl::set_error(std::string("Formato desconhecido ou dados inválidos: ") + kind);
    return nullptr;
  }
  auto* out = static_cast<uint8_t*>(std::malloc(std::max<size_t>(v.size(), 1)));
  if (out && !v.empty()) std::memcpy(out, v.data(), v.size());
  if (out_len) *out_len = v.size();
  return out;
}

int fl_clipboard_set(const FlClipItem* items, int32_t n) {
  if (!items || n <= 0) return -1;
#ifdef _WIN32
  HWND owner = clip_window();
  bool open = false;
  for (int tries = 0; tries < 20 && !(open = OpenClipboard(owner)); ++tries) Sleep(25);  // outro programa pode estar com ela
  if (!open) {
    fl::set_error("A área de transferência está em uso por outro programa. Tente de novo.");
    return -2;
  }
  EmptyClipboard();
  std::vector<Medium> media;
  for (int i = 0; i < n; ++i) media_of(items[i], media);
  int put = 0;
  for (auto& m : media) {
    if (SetClipboardData(m.cf, m.h)) ++put;  // a área de transferência passa a ser dona
    else release(m);
  }
  CloseClipboard();
  if (put == 0) {
    fl::set_error("Nada pôde ser copiado para a área de transferência.");
    return -3;
  }
  return put;
#else
  fl::set_error("A área de transferência com vários formatos só existe no Windows.");
  return -12;
#endif
}

int fl_drag_start(const FlClipItem* items, int32_t n) {
  if (!items || n <= 0) return -1;
#ifdef _WIN32
  HRESULT init = OleInitialize(nullptr);  // o winit já inicia; aqui só confere
  if (FAILED(init) && init != RPC_E_CHANGED_MODE) {
    fl::set_error("Não foi possível iniciar o arrastar (OLE).");
    return -4;
  }
  IDataObject* obj = nullptr;
  if (FAILED(SHCreateDataObject(nullptr, 0, nullptr, nullptr, IID_IDataObject, (void**)&obj)) || !obj) {
    if (SUCCEEDED(init)) OleUninitialize();
    fl::set_error("Não foi possível preparar o arrastar.");
    return -5;
  }
  std::vector<Medium> media;
  for (int i = 0; i < n; ++i) media_of(items[i], media);
  int put = 0;
  for (auto& m : media) {
    FORMATETC fe{(CLIPFORMAT)m.cf, nullptr, DVASPECT_CONTENT, -1, (DWORD)(m.emf ? TYMED_ENHMF : TYMED_HGLOBAL)};
    STGMEDIUM sm{};
    sm.tymed = fe.tymed;
    if (m.emf) sm.hEnhMetaFile = (HENHMETAFILE)m.h;
    else sm.hGlobal = (HGLOBAL)m.h;
    if (SUCCEEDED(obj->SetData(&fe, &sm, TRUE))) ++put;  // o objeto passa a ser dono
    else release(m);
  }
  SIZE sz{};
  if (HBITMAP bmp = drag_bitmap(items, n, sz)) {
    IDragSourceHelper* helper = nullptr;
    if (SUCCEEDED(CoCreateInstance(CLSID_DragDropHelper, nullptr, CLSCTX_INPROC_SERVER, IID_IDragSourceHelper, (void**)&helper)) && helper) {
      SHDRAGIMAGE di{};
      di.sizeDragImage = sz;
      di.ptOffset = {sz.cx / 2, sz.cy / 2};
      di.hbmpDragImage = bmp;
      di.crColorKey = CLR_NONE;
      if (FAILED(helper->InitializeFromBitmap(&di, obj))) DeleteObject(bmp);  // se der certo, o ajudante é dono
      helper->Release();
    } else {
      DeleteObject(bmp);
    }
  }
  int result = 0;
  if (put > 0) {
    DWORD effect = DROPEFFECT_NONE;
    HRESULT hr = SHDoDragDrop(GetActiveWindow(), obj, nullptr, DROPEFFECT_COPY, &effect);
    result = hr == DRAGDROP_S_DROP ? 1 : 0;
  } else {
    fl::set_error("Nada para arrastar.");
    result = -3;
  }
  obj->Release();
  if (SUCCEEDED(init)) OleUninitialize();
  return result;
#else
  fl::set_error("Arrastar para outros programas só existe no Windows.");
  return -12;
#endif
}

}  // extern "C"
