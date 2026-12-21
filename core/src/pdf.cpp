// Motor PDF: carrega a pdfium dinamicamente (a mesma DLL distribuída com o NAPS2)
// e oferece abertura, renderização e montagem de documentos.
#include <algorithm>
#include <cmath>
#include <cstring>
#include <functional>
#include <map>
#include <mutex>

#include "common.hpp"
#include "pdfium_bridge.hpp"
#include "filume_core.h"
#include "fpdf_annot.h"
#include "fpdf_edit.h"
#include "fpdf_formfill.h"
#include "fpdf_ppo.h"
#include "fpdf_save.h"
#include "fpdf_text.h"
#include "fpdf_transformpage.h"
#include "scene.hpp"
#include "fpdfview.h"
#include "image_internal.hpp"

#ifndef _WIN32
#include <dlfcn.h>
#endif

namespace {

// A pdfium não é thread-safe: todo acesso passa por este mutex global.
std::recursive_mutex g_pdf;
bool g_ready = false;
bool g_tried = false;
std::string g_lib_path;
thread_local int32_t g_last_code = 0;

#define FL_PDFIUM_FUNCS(X)    \
  X(FPDF_InitLibraryWithConfig) \
  X(FPDF_GetLastError)        \
  X(FPDF_LoadMemDocument64)   \
  X(FPDF_CloseDocument)       \
  X(FPDF_GetPageCount)        \
  X(FPDF_LoadPage)            \
  X(FPDF_ClosePage)           \
  X(FPDF_GetPageWidthF)       \
  X(FPDF_GetPageHeightF)      \
  X(FPDFBitmap_CreateEx)      \
  X(FPDFBitmap_Create)        \
  X(FPDFBitmap_FillRect)      \
  X(FPDFBitmap_GetBuffer)     \
  X(FPDFBitmap_GetStride)     \
  X(FPDFBitmap_Destroy)       \
  X(FPDF_RenderPageBitmap)    \
  X(FPDF_CreateNewDocument)   \
  X(FPDF_ImportPagesByIndex)  \
  X(FPDFPage_Delete)          \
  X(FPDF_MovePages)           \
  X(FPDFPage_GetRotation)     \
  X(FPDFPage_SetRotation)     \
  X(FPDFPage_New)             \
  X(FPDFPageObj_NewImageObj)  \
  X(FPDFPageObj_Destroy)      \
  X(FPDFImageObj_LoadJpegFileInline) \
  X(FPDFImageObj_SetBitmap)   \
  X(FPDFImageObj_SetMatrix)   \
  X(FPDFPage_InsertObject)    \
  X(FPDFPage_GenerateContent) \
  X(FPDF_SaveAsCopy)          \
  X(FPDF_PageToDevice)

// Extração de texto: opcional (sem ela o resto do motor continua funcionando).
#define FL_PDFIUM_TEXT_FUNCS(X) \
  X(FPDFText_LoadPage)        \
  X(FPDFText_ClosePage)       \
  X(FPDFText_CountChars)      \
  X(FPDFText_GetUnicode)      \
  X(FPDFText_GetCharBox)

// Objetos da página (Tarjar: conversão de coordenadas e imagens JBIG2/JPX/CCITT): opcional.
#define FL_PDFIUM_OBJ_FUNCS(X)    \
  X(FPDF_DeviceToPage)            \
  X(FPDFPage_CountObjects)        \
  X(FPDFPage_GetObject)           \
  X(FPDFPageObj_GetType)          \
  X(FPDFFormObj_CountObjects)     \
  X(FPDFFormObj_GetObject)        \
  X(FPDFImageObj_GetImageDataRaw) \
  X(FPDFImageObj_GetImageDataDecoded) \
  X(FPDFImageObj_GetBitmap)       \
  X(FPDFBitmap_GetFormat)         \
  X(FPDFBitmap_GetWidth)          \
  X(FPDFBitmap_GetHeight)

// Desenho de campos de formulário preenchidos: opcional.
// Atributos do texto e caixas dos objetos (comparação de documentos).
#define FL_PDFIUM_RICH_FUNCS(X)   \
  X(FPDFText_GetFontSize)         \
  X(FPDFText_GetFillColor)        \
  X(FPDFText_GetFontInfo)         \
  X(FPDFText_GetFontWeight)       \
  X(FPDFPageObj_GetBounds)        \
  X(FPDFPageObj_GetMatrix)        \
  X(FPDFText_GetMatrix)

// Assinatura dos objetos (comparação: página igual sem renderizar, objetos movidos).
#define FL_PDFIUM_SIG_FUNCS(X)          \
  X(FPDFPath_CountSegments)             \
  X(FPDFPath_GetPathSegment)            \
  X(FPDFPathSegment_GetPoint)           \
  X(FPDFPathSegment_GetType)            \
  X(FPDFPathSegment_GetClose)           \
  X(FPDFPath_GetDrawMode)               \
  X(FPDFPageObj_GetFillColor)           \
  X(FPDFPageObj_GetStrokeColor)         \
  X(FPDFPageObj_GetStrokeWidth)         \
  X(FPDFImageObj_GetImagePixelSize)     \
  X(FPDFPage_GetAnnotCount)             \
  X(FPDFPage_GetAnnot)                  \
  X(FPDFPage_CloseAnnot)                \
  X(FPDFAnnot_GetSubtype)               \
  X(FPDFAnnot_GetRect)

// Ferramenta Extrair: caminhos com recorte e estilo, texto por objeto, imagens com máscara.
#define FL_PDFIUM_EXTRACT_FUNCS(X)      \
  X(FPDFPageObj_GetClipPath)            \
  X(FPDFClipPath_CountPaths)            \
  X(FPDFClipPath_CountPathSegments)     \
  X(FPDFClipPath_GetPathSegment)        \
  X(FPDFPageObj_GetDashCount)           \
  X(FPDFPageObj_GetDashArray)           \
  X(FPDFPageObj_GetDashPhase)           \
  X(FPDFPageObj_GetLineCap)             \
  X(FPDFPageObj_GetLineJoin)            \
  X(FPDFPageObj_HasTransparency)        \
  X(FPDFText_GetTextObject)             \
  X(FPDFText_GetCharOrigin)             \
  X(FPDFText_GetCharAngle)              \
  X(FPDFText_GetLooseCharBox)           \
  X(FPDFTextObj_GetTextRenderMode)      \
  X(FPDFTextObj_GetFont)                \
  X(FPDFFont_GetFamilyName)             \
  X(FPDFFont_GetBaseFontName)           \
  X(FPDFFont_GetFlags)                  \
  X(FPDFFont_GetWeight)                 \
  X(FPDFImageObj_GetRenderedBitmap)     \
  X(FPDFImageObj_GetImageFilterCount)   \
  X(FPDFImageObj_GetImageFilter)        \
  X(FPDFImageObj_GetImageMetadata)      \
  X(FPDFPage_RemoveObject)              \
  X(FPDFPage_SetMediaBox)               \
  X(FPDFPage_SetCropBox)

#define FL_PDFIUM_FORM_FUNCS(X)       \
  X(FPDFDOC_InitFormFillEnvironment) \
  X(FPDFDOC_ExitFormFillEnvironment) \
  X(FORM_OnAfterLoadPage)            \
  X(FORM_OnBeforeClosePage)          \
  X(FPDF_FFLDraw)                   \
  X(FPDF_GetFormType)

struct Api {
#define X(name) decltype(&::name) name = nullptr;
  FL_PDFIUM_FUNCS(X)
  FL_PDFIUM_TEXT_FUNCS(X)
  FL_PDFIUM_FORM_FUNCS(X)
  FL_PDFIUM_OBJ_FUNCS(X)
  FL_PDFIUM_RICH_FUNCS(X)
  FL_PDFIUM_SIG_FUNCS(X)
  FL_PDFIUM_EXTRACT_FUNCS(X)
#undef X
} P;
bool g_ext = false;
bool g_sig = false;
bool g_obj = false;
bool g_rich = false;
bool g_text = false;
bool g_form = false;

void* open_lib(const std::string& path) {
#ifdef _WIN32
  std::wstring w = fl::widen(path);
  // Permite que dependências sejam resolvidas na pasta da própria DLL.
  return (void*)LoadLibraryExW(w.c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
#else
  return dlopen(path.c_str(), RTLD_NOW | RTLD_LOCAL);
#endif
}

void* sym(void* lib, const char* name) {
#ifdef _WIN32
  return (void*)GetProcAddress((HMODULE)lib, name);
#else
  return dlsym(lib, name);
#endif
}

std::vector<std::string> candidates() {
  std::string d = fl::exe_dir();
  std::vector<std::string> c;
  if (const char* env = std::getenv("FILUME_PDFIUM")) c.emplace_back(env);
#ifdef _WIN32
  c.push_back(fl::join(d, "pdfium.dll"));
  c.push_back(fl::join(d, "engines\\naps2\\App\\lib\\_win64\\pdfium.dll"));
  c.push_back(fl::join(d, "naps2\\App\\lib\\_win64\\pdfium.dll"));
  c.push_back(fl::join(d, "lib\\pdfium.dll"));
  for (const char* pf : {"ProgramFiles", "ProgramW6432"})
    if (const char* base = std::getenv(pf)) c.push_back(fl::join(base, "NAPS2\\lib\\_win64\\pdfium.dll"));
#else
  c.push_back(fl::join(d, "libpdfium.so"));
  c.push_back(fl::join(d, "lib/libpdfium.so"));
#endif
  return c;
}

bool load_library() {
  if (g_tried) return g_ready;
  g_tried = true;
  for (const auto& path : candidates()) {
    if (!fl::file_exists(path)) continue;
    void* lib = open_lib(path);
    if (!lib) continue;
    bool ok = true;
#define X(name)                                                \
  P.name = reinterpret_cast<decltype(P.name)>(sym(lib, #name)); \
  if (!P.name) ok = false;
    FL_PDFIUM_FUNCS(X)
#undef X
    if (!ok) continue;
    g_text = true;
#define X(name)                                                \
  P.name = reinterpret_cast<decltype(P.name)>(sym(lib, #name)); \
  if (!P.name) g_text = false;
    FL_PDFIUM_TEXT_FUNCS(X)
#undef X
    g_form = true;
#define X(name)                                                \
  P.name = reinterpret_cast<decltype(P.name)>(sym(lib, #name)); \
  if (!P.name) g_form = false;
    FL_PDFIUM_FORM_FUNCS(X)
#undef X
    g_obj = true;
#define X(name)                                                \
  P.name = reinterpret_cast<decltype(P.name)>(sym(lib, #name)); \
  if (!P.name) g_obj = false;
    FL_PDFIUM_OBJ_FUNCS(X)
#undef X
    g_rich = g_obj;
#define X(name)                                                \
  P.name = reinterpret_cast<decltype(P.name)>(sym(lib, #name)); \
  if (!P.name) g_rich = false;
    FL_PDFIUM_RICH_FUNCS(X)
#undef X
    g_sig = g_rich;
#define X(name)                                                \
  P.name = reinterpret_cast<decltype(P.name)>(sym(lib, #name)); \
  if (!P.name) g_sig = false;
    FL_PDFIUM_SIG_FUNCS(X)
#undef X
    g_ext = g_sig && g_text;
#define X(name)                                                \
  P.name = reinterpret_cast<decltype(P.name)>(sym(lib, #name)); \
  if (!P.name) g_ext = false;
    FL_PDFIUM_EXTRACT_FUNCS(X)
#undef X
    FPDF_LIBRARY_CONFIG cfg{};
    cfg.version = 2;
    P.FPDF_InitLibraryWithConfig(&cfg);
    g_lib_path = path;
    g_ready = true;
    return true;
  }
  fl::set_error(
      "Biblioteca pdfium não encontrada. Coloque pdfium.dll ao lado do FiLume ou mantenha a pasta "
      "engines\\naps2 do pacote.");
  return false;
}

const char* pdfium_error_text(unsigned long code) {
  switch (code) {
    case FPDF_ERR_FILE: return "arquivo não encontrado ou ilegível";
    case FPDF_ERR_FORMAT: return "o arquivo não é um PDF válido ou está corrompido";
    case FPDF_ERR_PASSWORD: return "o PDF é protegido por senha";
    case FPDF_ERR_SECURITY: return "esquema de segurança não suportado";
    case FPDF_ERR_PAGE: return "página não encontrada ou com erro";
    default: return "erro desconhecido";
  }
}

// RAII para páginas da pdfium.
struct Page {
  FPDF_PAGE p;
  explicit Page(FPDF_PAGE page) : p(page) {}
  ~Page() {
    if (p) P.FPDF_ClosePage(p);
  }
};

struct MemReader {
  const std::vector<uint8_t>* data;
  static int get_block(void* param, unsigned long pos, unsigned char* buf, unsigned long size) {
    auto* self = static_cast<MemReader*>(param);
    if (pos + size > self->data->size()) return 0;
    std::memcpy(buf, self->data->data() + pos, size);
    return 1;
  }
};

struct MemWriter : FPDF_FILEWRITE {
  std::vector<uint8_t> out;
  MemWriter() {
    version = 1;
    WriteBlock = &MemWriter::write;
  }
  static int write(FPDF_FILEWRITE* self, const void* data, unsigned long size) {
    auto* w = static_cast<MemWriter*>(self);
    auto* b = static_cast<const uint8_t*>(data);
    w->out.insert(w->out.end(), b, b + size);
    return 1;
  }
};

}  // namespace

struct FlPdf {
  FPDF_DOCUMENT doc = nullptr;
  FPDF_FORMHANDLE form = nullptr;  // campos de formulário (só desenho)
  FPDF_FORMFILLINFO form_info{};
  std::vector<uint8_t> data;  // precisa viver enquanto o documento estiver aberto
  std::string password;
  // cópia com os campos do formulário preparados para a cópia de páginas
  mutable FPDF_DOCUMENT tagged = nullptr;
  mutable std::vector<uint8_t> tagged_data;
  mutable bool tag_tried = false;
};

struct FlPdfWriter {
  FPDF_DOCUMENT doc = nullptr;
  bool forms = false;  // copiou páginas com campos: refazer o formulário ao salvar
};

extern "C" {

int fl_pdf_init(void) {
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  return load_library() ? 0 : -1;
}

int fl_pdf_available(void) {
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  return g_ready ? 1 : 0;
}

char* fl_pdf_library_path(void) {
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  return g_ready ? fl::dup_cstr(g_lib_path) : nullptr;
}

int32_t fl_pdf_last_error_code(void) { return g_last_code; }

FlPdf* fl_pdf_open(const char* path, const char* password) {
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  g_last_code = 0;
  if (!load_library() || !path) return nullptr;
  auto* d = new FlPdf;
  if (!fl::read_file(path, d->data)) {
    g_last_code = FPDF_ERR_FILE;
    delete d;
    return nullptr;
  }
  if (password) d->password = password;
  d->doc = P.FPDF_LoadMemDocument64(d->data.data(), d->data.size(), password && *password ? password : nullptr);
  if (!d->doc) {
    g_last_code = (int32_t)P.FPDF_GetLastError();
    fl::set_error(std::string("Não foi possível abrir ") + fl::file_name_of(path) + ": " +
                  pdfium_error_text((unsigned long)g_last_code));
    delete d;
    return nullptr;
  }
  if (g_form) {
    d->form_info.version = 1;
    d->form = P.FPDFDOC_InitFormFillEnvironment(d->doc, &d->form_info);
  }
  return d;
}

FlPdf* fl_pdf_open_memory(const uint8_t* data, size_t len, const char* password) {
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  g_last_code = 0;
  if (!load_library() || !data) return nullptr;
  auto* d = new FlPdf;
  d->data.assign(data, data + len);
  if (password) d->password = password;
  d->doc = P.FPDF_LoadMemDocument64(d->data.data(), d->data.size(), password && *password ? password : nullptr);
  if (!d->doc) {
    g_last_code = (int32_t)P.FPDF_GetLastError();
    fl::set_error(std::string("Não foi possível abrir o PDF: ") + pdfium_error_text((unsigned long)g_last_code));
    delete d;
    return nullptr;
  }
  if (g_form) {
    d->form_info.version = 1;
    d->form = P.FPDFDOC_InitFormFillEnvironment(d->doc, &d->form_info);
  }
  return d;
}

void fl_pdf_close(FlPdf* d) {
  if (!d) return;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (d->form) P.FPDFDOC_ExitFormFillEnvironment(d->form);
  if (d->doc) P.FPDF_CloseDocument(d->doc);
  if (d->tagged) P.FPDF_CloseDocument(d->tagged);
  delete d;
}

int32_t fl_pdf_page_count(const FlPdf* d) {
  if (!d) return 0;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  return P.FPDF_GetPageCount(d->doc);
}

int32_t fl_pdf_form_type(const FlPdf* d) {
  if (!d || !g_form) return 0;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  return P.FPDF_GetFormType(d->doc);
}

int fl_pdf_page_size(const FlPdf* d, int32_t index, double* w, double* h) {
  if (!d) return -1;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  Page page(P.FPDF_LoadPage(d->doc, index));
  if (!page.p) return -2;
  if (w) *w = P.FPDF_GetPageWidthF(page.p);
  if (h) *h = P.FPDF_GetPageHeightF(page.p);
  return 0;
}

static FlImage* render_px(const FlPdf* d, int32_t index, int pw, int ph, FPDF_PAGE page, int flags = FPDF_ANNOT | FPDF_LCD_TEXT) {
  FlImage* img = fl::new_image(pw, ph);
  if (!img) return nullptr;
  FPDF_BITMAP bmp = P.FPDFBitmap_CreateEx(pw, ph, FPDFBitmap_BGRA, nullptr, 0);
  if (!bmp) {
    fl_image_free(img);
    fl::set_error("Memória insuficiente para renderizar a página");
    return nullptr;
  }
  P.FPDFBitmap_FillRect(bmp, 0, 0, pw, ph, 0xFFFFFFFF);
  P.FPDF_RenderPageBitmap(bmp, page, 0, 0, pw, ph, 0, flags);
  if (d && d->form) {
    P.FORM_OnAfterLoadPage(page, d->form);
    P.FPDF_FFLDraw(d->form, bmp, page, 0, 0, pw, ph, 0, flags);
    P.FORM_OnBeforeClosePage(page, d->form);
  }
  const uint8_t* src = static_cast<const uint8_t*>(P.FPDFBitmap_GetBuffer(bmp));
  int stride = P.FPDFBitmap_GetStride(bmp);
  for (int y = 0; y < ph; ++y) {
    const uint8_t* s = src + (size_t)y * stride;
    uint8_t* o = &img->px[(size_t)y * pw * 4];
    for (int x = 0; x < pw; ++x) {
      o[x * 4 + 0] = s[x * 4 + 2];
      o[x * 4 + 1] = s[x * 4 + 1];
      o[x * 4 + 2] = s[x * 4 + 0];
      o[x * 4 + 3] = 255;
    }
  }
  P.FPDFBitmap_Destroy(bmp);
  (void)index;
  return img;
}

FlImage* fl_pdf_render(const FlPdf* d, int32_t index, int32_t max_w, int32_t max_h) {
  if (!d || max_w <= 0 || max_h <= 0) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  Page page(P.FPDF_LoadPage(d->doc, index));
  if (!page.p) {
    fl::set_error("Página inválida");
    return nullptr;
  }
  double w = P.FPDF_GetPageWidthF(page.p), h = P.FPDF_GetPageHeightF(page.p);
  double s = std::min(max_w / w, max_h / h);
  int pw = std::max(1, (int)std::lround(w * s)), ph = std::max(1, (int)std::lround(h * s));
  return render_px(d, index, pw, ph, page.p);
}

FlImage* fl_pdf_render_dpi(const FlPdf* d, int32_t index, double dpi) {
  if (!d || dpi <= 0) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  Page page(P.FPDF_LoadPage(d->doc, index));
  if (!page.p) {
    fl::set_error("Página inválida");
    return nullptr;
  }
  double w = P.FPDF_GetPageWidthF(page.p), h = P.FPDF_GetPageHeightF(page.p);
  int pw = std::max(1, (int)std::lround(w / 72.0 * dpi)), ph = std::max(1, (int)std::lround(h / 72.0 * dpi));
  return render_px(d, index, pw, ph, page.p);
}

FlImage* fl_pdf_render_exact(const FlPdf* d, int32_t index, int32_t w, int32_t h) {
  if (!d || w <= 0 || h <= 0) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  Page page(P.FPDF_LoadPage(d->doc, index));
  if (!page.p) {
    fl::set_error("Página inválida");
    return nullptr;
  }
  // sem LCD: o anti-serrilhado colorido varia com a posição e geraria ruído
  return render_px(d, index, w, h, page.p, FPDF_ANNOT);
}

FlPdfWriter* fl_pdf_writer_new(void) {
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (!load_library()) return nullptr;
  auto* w = new FlPdfWriter;
  w->doc = P.FPDF_CreateNewDocument();
  if (!w->doc) {
    delete w;
    fl::set_error("Falha ao criar documento PDF");
    return nullptr;
  }
  return w;
}

void fl_pdf_writer_free(FlPdfWriter* w) {
  if (!w) return;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (w->doc) P.FPDF_CloseDocument(w->doc);
  delete w;
}

int32_t fl_pdf_writer_page_count(const FlPdfWriter* w) {
  if (!w) return 0;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  return P.FPDF_GetPageCount(w->doc);
}

// De onde copiar as páginas: a PDFium não leva o /Parent dos campos.
static FPDF_DOCUMENT import_source(FlPdfWriter* w, const FlPdf* src) {
  if (!g_form || P.FPDF_GetFormType(src->doc) == 0) return src->doc;
  if (!src->tag_tried) {
    src->tag_tried = true;
    if (fl::pdf_tag_fields(src->data, src->password, src->tagged_data)) {
      src->tagged = P.FPDF_LoadMemDocument64(src->tagged_data.data(), src->tagged_data.size(), nullptr);
      if (src->tagged && P.FPDF_GetPageCount(src->tagged) != P.FPDF_GetPageCount(src->doc)) {
        P.FPDF_CloseDocument(src->tagged);
        src->tagged = nullptr;
      }
    }
  }
  w->forms = true;
  return src->tagged ? src->tagged : src->doc;
}

static void rotate_last(FlPdfWriter* w, int idx, int32_t q) {
  q = ((q % 4) + 4) % 4;
  if (q == 0) return;
  Page page(P.FPDF_LoadPage(w->doc, idx));
  if (page.p) P.FPDFPage_SetRotation(page.p, (P.FPDFPage_GetRotation(page.p) + q) % 4);
}

int fl_pdf_writer_add_page(FlPdfWriter* w, const FlPdf* src, int32_t index, int32_t q) {
  if (!w || !src) return -1;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  int at = P.FPDF_GetPageCount(w->doc);
  FPDF_DOCUMENT from = import_source(w, src);
  int idx = index;
  if (!P.FPDF_ImportPagesByIndex(w->doc, from, &idx, 1, at)) {
    fl::set_error("Falha ao copiar página do PDF de origem");
    return -2;
  }
  rotate_last(w, at, q);
  return 0;
}

// Copia várias páginas de uma origem numa chamada só: objetos compartilhados
// entre elas (dicionário de recursos, imagens, fontes) são copiados uma vez.
// Importar página por página duplicaria esses objetos a cada chamada.
int fl_pdf_writer_add_pages(FlPdfWriter* w, const FlPdf* src, const int32_t* index, int32_t n, const int32_t* q) {
  if (!w || !src || !index || n <= 0) return -1;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  int at = P.FPDF_GetPageCount(w->doc);
  FPDF_DOCUMENT from = import_source(w, src);
  std::vector<int> idx(index, index + n);
  if (!P.FPDF_ImportPagesByIndex(w->doc, from, idx.data(), (unsigned long)n, at)) {
    // Uma página danificada derruba o lote inteiro: desfaz o que entrou e copia
    // uma a uma, para dizer qual página falhou.
    for (int k = P.FPDF_GetPageCount(w->doc) - 1; k >= at; --k) P.FPDFPage_Delete(w->doc, k);
    for (int k = 0; k < n; ++k) {
      int one = idx[k];
      if (!P.FPDF_ImportPagesByIndex(w->doc, from, &one, 1, at + k)) {
        for (int j = P.FPDF_GetPageCount(w->doc) - 1; j >= at; --j) P.FPDFPage_Delete(w->doc, j);
        fl::set_error("A página " + std::to_string(idx[k] + 1) +
                      " do PDF de origem está danificada e não pôde ser copiada. Exclua-a da bandeja e salve de novo.");
        return -2;
      }
    }
  }
  if (q)
    for (int k = 0; k < n; ++k) rotate_last(w, at + k, q[k]);
  return 0;
}

// Reordena todas as páginas: order[k] = índice atual da página que deve ficar na posição k.
int fl_pdf_writer_order(FlPdfWriter* w, const int32_t* order, int32_t n) {
  if (!w || !order) return -1;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (n != P.FPDF_GetPageCount(w->doc)) return -1;
  bool identity = true;
  for (int k = 0; k < n; ++k) identity &= order[k] == k;
  if (identity) return 0;
  std::vector<int> o(order, order + n);
  if (!P.FPDF_MovePages(w->doc, o.data(), (unsigned long)n, 0)) {
    fl::set_error("Falha ao ordenar as páginas");
    return -2;
  }
  return 0;
}

int fl_pdf_writer_add_image(FlPdfWriter* w, const FlImage* img, double dpi, int32_t jpeg_quality, int32_t q) {
  if (!w || !img) return -1;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (dpi <= 0) dpi = 200;
  double wpt = img->w / dpi * 72.0, hpt = img->h / dpi * 72.0;
  int at = P.FPDF_GetPageCount(w->doc);
  FPDF_PAGE page = P.FPDFPage_New(w->doc, at, wpt, hpt);
  if (!page) {
    fl::set_error("Falha ao criar página");
    return -2;
  }
  FPDF_PAGEOBJECT obj = P.FPDFPageObj_NewImageObj(w->doc);
  bool ok = false;
  if (jpeg_quality > 0) {
    std::vector<uint8_t> jpg;
    if (fl::encode_jpeg(img, jpeg_quality, jpg)) {
      MemReader reader{&jpg};
      FPDF_FILEACCESS fa{};
      fa.m_FileLen = (unsigned long)jpg.size();
      fa.m_GetBlock = &MemReader::get_block;
      fa.m_Param = &reader;
      ok = P.FPDFImageObj_LoadJpegFileInline(&page, 1, obj, &fa);
    }
  } else {
    FPDF_BITMAP bmp = P.FPDFBitmap_Create(img->w, img->h, 0);
    if (bmp) {
      uint8_t* dst = static_cast<uint8_t*>(P.FPDFBitmap_GetBuffer(bmp));
      int stride = P.FPDFBitmap_GetStride(bmp);
      for (int y = 0; y < img->h; ++y)
        for (int x = 0; x < img->w; ++x) {
          const uint8_t* s = &img->px[((size_t)y * img->w + x) * 4];
          uint8_t* o = dst + (size_t)y * stride + x * 4;
          float a = s[3] / 255.f;
          o[0] = (uint8_t)(s[2] * a + 255 * (1 - a));
          o[1] = (uint8_t)(s[1] * a + 255 * (1 - a));
          o[2] = (uint8_t)(s[0] * a + 255 * (1 - a));
          o[3] = 255;
        }
      ok = P.FPDFImageObj_SetBitmap(&page, 1, obj, bmp);
      P.FPDFBitmap_Destroy(bmp);
    }
  }
  if (ok) {
    P.FPDFImageObj_SetMatrix(obj, wpt, 0, 0, hpt, 0, 0);
    P.FPDFPage_InsertObject(page, obj);  // a página passa a ser dona do objeto
    ok = P.FPDFPage_GenerateContent(page);
  } else {
    P.FPDFPageObj_Destroy(obj);
    fl::set_error("Falha ao incorporar imagem no PDF");
  }
  P.FPDF_ClosePage(page);
  if (ok) rotate_last(w, at, q);
  return ok ? 0 : -3;
}

int fl_pdf_writer_add_jpeg(FlPdfWriter* w, const uint8_t* data, size_t len, int32_t width, int32_t height, double dpi) {
  if (!w || !data || len < 4 || width <= 0 || height <= 0) return -1;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (dpi <= 0) dpi = 200;
  double wpt = width / dpi * 72.0, hpt = height / dpi * 72.0;
  int at = P.FPDF_GetPageCount(w->doc);
  FPDF_PAGE page = P.FPDFPage_New(w->doc, at, wpt, hpt);
  if (!page) {
    fl::set_error("Falha ao criar página");
    return -2;
  }
  FPDF_PAGEOBJECT obj = P.FPDFPageObj_NewImageObj(w->doc);
  std::vector<uint8_t> jpg(data, data + len);
  MemReader reader{&jpg};
  FPDF_FILEACCESS fa{};
  fa.m_FileLen = (unsigned long)jpg.size();
  fa.m_GetBlock = &MemReader::get_block;
  fa.m_Param = &reader;
  bool ok = P.FPDFImageObj_LoadJpegFileInline(&page, 1, obj, &fa);
  if (ok) {
    P.FPDFImageObj_SetMatrix(obj, wpt, 0, 0, hpt, 0, 0);
    P.FPDFPage_InsertObject(page, obj);
    ok = P.FPDFPage_GenerateContent(page);
  } else {
    P.FPDFPageObj_Destroy(obj);
    fl::set_error("Falha ao incorporar a foto no PDF");
  }
  P.FPDF_ClosePage(page);
  return ok ? 0 : -3;
}

int fl_pdf_writer_save(FlPdfWriter* w, const char* path) {
  if (!w || !path) return -1;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  MemWriter mw;
  if (!P.FPDF_SaveAsCopy(w->doc, &mw, FPDF_NO_INCREMENTAL)) {
    fl::set_error("A pdfium falhou ao gerar o arquivo");
    return -2;
  }
  if (!fl::write_file(path, mw.out.data(), mw.out.size())) return -3;
  if (w->forms) fl_pdf_fix_forms(path);
  return 0;
}

FlTextChar* fl_pdf_page_text(const FlPdf* d, int32_t index, int32_t* count) {
  if (count) *count = 0;
  if (!d) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (!g_text) {
    fl::set_error("Esta versão da pdfium não oferece extração de texto");
    return nullptr;
  }
  Page page(P.FPDF_LoadPage(d->doc, index));
  if (!page.p) {
    fl::set_error("Página não encontrada");
    return nullptr;
  }
  FPDF_TEXTPAGE tp = P.FPDFText_LoadPage(page.p);
  if (!tp) return nullptr;
  int n = P.FPDFText_CountChars(tp);
  double w = P.FPDF_GetPageWidthF(page.p), h = P.FPDF_GetPageHeightF(page.p);
  // Coordenadas de exibição normalizadas (0..1, y para baixo), já com a rotação
  // própria da página aplicada — via FPDF_PageToDevice numa grade fina.
  const int sx = std::max(1, (int)std::lround(w * 16)), sy = std::max(1, (int)std::lround(h * 16));
  auto* out = static_cast<FlTextChar*>(std::malloc(sizeof(FlTextChar) * (size_t)std::max(n, 1)));
  int k = 0;
  for (int i = 0; i < n; ++i) {
    unsigned int cp = P.FPDFText_GetUnicode(tp, i);
    if (cp == 0 || cp == 0xFFFE || cp == 0xFFFF) continue;
    double l = 0, r = 0, b = 0, t = 0;
    FlTextChar c{};
    c.codepoint = cp;
    if (P.FPDFText_GetCharBox(tp, i, &l, &r, &b, &t) && (r > l || t > b)) {
      double xs[2] = {l, r}, ys[2] = {b, t};
      double x0 = 1e9, y0 = 1e9, x1 = -1e9, y1 = -1e9;
      for (double x : xs)
        for (double y : ys) {
          int dx = 0, dy = 0;
          P.FPDF_PageToDevice(page.p, 0, 0, sx, sy, 0, x, y, &dx, &dy);
          x0 = std::min(x0, (double)dx); x1 = std::max(x1, (double)dx);
          y0 = std::min(y0, (double)dy); y1 = std::max(y1, (double)dy);
        }
      c.x0 = (float)(x0 / sx); c.x1 = (float)(x1 / sx);
      c.y0 = (float)(y0 / sy); c.y1 = (float)(y1 / sy);
    } else {
      c.x0 = c.x1 = c.y0 = c.y1 = -1.f;  // sem caixa (quebra de linha gerada etc.)
    }
    out[k++] = c;
  }
  P.FPDFText_ClosePage(tp);
  if (count) *count = k;
  return out;
}

// Converte uma caixa da página (pontos) em coordenadas de exibição normalizadas.
static void norm_box(FPDF_PAGE page, int sx, int sy, double l, double b, double r, double t, float* o) {
  double xs[2] = {l, r}, ys[2] = {b, t};
  double x0 = 1e9, y0 = 1e9, x1 = -1e9, y1 = -1e9;
  for (double x : xs)
    for (double y : ys) {
      int dx = 0, dy = 0;
      P.FPDF_PageToDevice(page, 0, 0, sx, sy, 0, x, y, &dx, &dy);
      x0 = std::min(x0, (double)dx);
      x1 = std::max(x1, (double)dx);
      y0 = std::min(y0, (double)dy);
      y1 = std::max(y1, (double)dy);
    }
  o[0] = (float)(x0 / sx);
  o[1] = (float)(y0 / sy);
  o[2] = (float)(x1 / sx);
  o[3] = (float)(y1 / sy);
}

FlRichChar* fl_pdf_page_rich_text(const FlPdf* d, int32_t index, int32_t* count, char** fonts) {
  if (count) *count = 0;
  if (fonts) *fonts = nullptr;
  if (!d) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (!g_text) {
    fl::set_error("Esta versão da pdfium não oferece extração de texto");
    return nullptr;
  }
  Page page(P.FPDF_LoadPage(d->doc, index));
  if (!page.p) {
    fl::set_error("Página não encontrada");
    return nullptr;
  }
  FPDF_TEXTPAGE tp = P.FPDFText_LoadPage(page.p);
  if (!tp) return nullptr;
  int n = P.FPDFText_CountChars(tp);
  double w = P.FPDF_GetPageWidthF(page.p), h = P.FPDF_GetPageHeightF(page.p);
  const int sx = std::max(1, (int)std::lround(w * 16)), sy = std::max(1, (int)std::lround(h * 16));
  auto* out = static_cast<FlRichChar*>(std::malloc(sizeof(FlRichChar) * (size_t)std::max(n, 1)));
  std::vector<std::string> names;
  std::map<std::string, int> name_idx;
  std::vector<char> buf(256);
  int k = 0;
  for (int i = 0; i < n; ++i) {
    unsigned int cp = P.FPDFText_GetUnicode(tp, i);
    if (cp == 0 || cp == 0xFFFE || cp == 0xFFFF) continue;
    FlRichChar c{};
    c.codepoint = cp;
    double l = 0, r = 0, b = 0, t = 0;
    if (P.FPDFText_GetCharBox(tp, i, &l, &r, &b, &t) && (r > l || t > b)) {
      norm_box(page.p, sx, sy, l, b, r, t, &c.x0);
    } else {
      c.x0 = c.x1 = c.y0 = c.y1 = -1.f;
    }
    c.font = -1;
    if (g_rich) {
      c.size = (float)P.FPDFText_GetFontSize(tp, i);
      FS_MATRIX cm{1, 0, 0, 1, 0, 0};  // tamanho efetivo = tamanho × escala da matriz do caractere
      if (P.FPDFText_GetMatrix(tp, i, &cm)) {
        double det = std::fabs((double)cm.a * cm.d - (double)cm.b * cm.c);
        if (det > 1e-6) c.size = (float)(c.size * std::sqrt(det));
      }
      unsigned int R = 0, G = 0, B = 0, A = 255;
      if (P.FPDFText_GetFillColor(tp, i, &R, &G, &B, &A)) c.color = (R << 24) | (G << 16) | (B << 8) | A;
      c.weight = P.FPDFText_GetFontWeight(tp, i);
      int flags = 0;
      unsigned long len = P.FPDFText_GetFontInfo(tp, i, buf.data(), (unsigned long)buf.size(), &flags);
      if (len > buf.size()) {
        buf.resize(len);
        len = P.FPDFText_GetFontInfo(tp, i, buf.data(), (unsigned long)buf.size(), &flags);
      }
      if (len > 0) {
        std::string nm(buf.data(), strnlen(buf.data(), len));
        auto plus = nm.find('+');
        if (plus == 6) nm = nm.substr(7);  // prefixo de subconjunto (ABCDEF+)
        auto it = name_idx.find(nm);
        if (it == name_idx.end()) {
          it = name_idx.emplace(nm, (int)names.size()).first;
          names.push_back(nm);
        }
        c.font = it->second;
      }
    }
    out[k++] = c;
  }
  P.FPDFText_ClosePage(tp);
  if (fonts) {
    std::string all;
    for (auto& nm : names) all += nm + "\n";
    *fonts = static_cast<char*>(std::malloc(all.size() + 1));
    std::memcpy(*fonts, all.c_str(), all.size() + 1);
  }
  if (count) *count = k;
  return out;
}

static inline uint64_t sig_mix(uint64_t h, uint64_t v) {
  h ^= v + 0x9e3779b97f4a7c15ULL + (h << 6) + (h >> 2);
  h *= 0xff51afd7ed558ccdULL;
  return h ^ (h >> 33);
}
static inline uint64_t sig_q(double v, double step) { return (uint64_t)(int64_t)std::llround(v / step); }
static uint64_t sig_bytes(const unsigned char* p, size_t n) {
  uint64_t h = 0xcbf29ce484222325ULL ^ n;
  size_t i = 0;
  for (; i + 8 <= n; i += 8) {
    uint64_t w;
    std::memcpy(&w, p + i, 8);
    h = sig_mix(h, w);
  }
  uint64_t t = 0;
  for (size_t k = 0; i < n; ++i, ++k) t |= (uint64_t)p[i] << (8 * k);
  return sig_mix(h, t);
}

static const size_t kMaxObjects = 20000;

// Objetos não textuais da página (imagens, degradês, vetores; formulários
// abertos recursivamente), com caixa normalizada e uma assinatura que não muda
// quando o objeto só é deslocado.
static void collect_objects(FPDF_PAGE page, int sx, int sy, FPDF_PAGEOBJECT form, const FS_MATRIX* parent,
                            std::vector<FlObjBox>& out, int depth) {
  int n = form ? P.FPDFFormObj_CountObjects(form) : P.FPDFPage_CountObjects(page);
  for (int i = 0; i < n; ++i) {
    if (out.size() >= kMaxObjects) return;
    FPDF_PAGEOBJECT o = form ? P.FPDFFormObj_GetObject(form, i) : P.FPDFPage_GetObject(page, i);
    if (!o) continue;
    int type = P.FPDFPageObj_GetType(o);
    if (type == FPDF_PAGEOBJ_FORM && depth < 8) {
      FS_MATRIX m{1, 0, 0, 1, 0, 0};
      P.FPDFPageObj_GetMatrix(o, &m);
      if (parent) {
        FS_MATRIX r{m.a * parent->a + m.b * parent->c, m.a * parent->b + m.b * parent->d,
                    m.c * parent->a + m.d * parent->c, m.c * parent->b + m.d * parent->d,
                    m.e * parent->a + m.f * parent->c + parent->e, m.e * parent->b + m.f * parent->d + parent->f};
        m = r;
      }
      collect_objects(page, sx, sy, o, &m, out, depth + 1);
      continue;
    }
    if (type != FPDF_PAGEOBJ_IMAGE && type != FPDF_PAGEOBJ_SHADING && type != FPDF_PAGEOBJ_PATH) continue;
    float l = 0, b = 0, r = 0, t = 0;
    if (!P.FPDFPageObj_GetBounds(o, &l, &b, &r, &t)) continue;
    double xs[2] = {l, r}, ys[2] = {b, t};
    double L = 1e18, B = 1e18, Rr = -1e18, T = -1e18;
    for (double x : xs)
      for (double y : ys) {
        double X = x, Y = y;
        if (parent) {
          X = parent->a * x + parent->c * y + parent->e;
          Y = parent->b * x + parent->d * y + parent->f;
        }
        L = std::min(L, X), Rr = std::max(Rr, X), B = std::min(B, Y), T = std::max(T, Y);
      }
    FlObjBox box{};
    box.kind = type == FPDF_PAGEOBJ_IMAGE ? 1 : type == FPDF_PAGEOBJ_SHADING ? 2 : 3;
    norm_box(page, sx, sy, L, B, Rr, T, &box.x0);
    // assinatura
    uint64_t h = sig_mix(0x0b1ec7, (uint64_t)box.kind);
    h = sig_mix(h, sig_q(Rr - L, 0.05));
    h = sig_mix(h, sig_q(T - B, 0.05));
    if (g_sig) {
      unsigned R = 0, G = 0, Bc = 0, A = 0;
      if (type == FPDF_PAGEOBJ_PATH) {
        int fill = 0;
        FPDF_BOOL stroke = 0;
        P.FPDFPath_GetDrawMode(o, &fill, &stroke);
        h = sig_mix(h, (uint64_t)fill * 2 + (stroke ? 1 : 0));
        if (fill && P.FPDFPageObj_GetFillColor(o, &R, &G, &Bc, &A)) h = sig_mix(h, (R << 24) | (G << 16) | (Bc << 8) | A);
        if (stroke) {
          if (P.FPDFPageObj_GetStrokeColor(o, &R, &G, &Bc, &A)) h = sig_mix(h, (R << 24) | (G << 16) | (Bc << 8) | A);
          float w = 0;
          if (P.FPDFPageObj_GetStrokeWidth(o, &w)) h = sig_mix(h, sig_q(w, 0.01));
        }
        int ns = P.FPDFPath_CountSegments(o);
        h = sig_mix(h, (uint64_t)ns);
        float x0 = 0, y0 = 0;
        for (int k = 0; k < ns && k < 4096; ++k) {
          FPDF_PATHSEGMENT sg = P.FPDFPath_GetPathSegment(o, k);
          float x = 0, y = 0;
          if (!sg || !P.FPDFPathSegment_GetPoint(sg, &x, &y)) continue;
          if (k == 0) x0 = x, y0 = y;  // relativo ao primeiro ponto: invariante a deslocamento
          h = sig_mix(h, (uint64_t)P.FPDFPathSegment_GetType(sg) * 2 + (P.FPDFPathSegment_GetClose(sg) ? 1 : 0));
          h = sig_mix(h, sig_q(x - x0, 0.05));
          h = sig_mix(h, sig_q(y - y0, 0.05));
        }
      } else if (type == FPDF_PAGEOBJ_IMAGE) {
        unsigned long len = P.FPDFImageObj_GetImageDataRaw(o, nullptr, 0);
        if (len > 0 && len < (512ul << 20)) {
          std::vector<unsigned char> buf(len);
          P.FPDFImageObj_GetImageDataRaw(o, buf.data(), len);
          h = sig_mix(h, sig_bytes(buf.data(), buf.size()));
        }
        unsigned int pw = 0, ph = 0;
        if (P.FPDFImageObj_GetImagePixelSize(o, &pw, &ph)) h = sig_mix(h, ((uint64_t)pw << 32) | ph);
      }
    }
    box.hash = h;
    out.push_back(box);
  }
}

static void collect_annots(FPDF_PAGE page, int sx, int sy, std::vector<FlObjBox>& out) {
  if (!g_sig) return;
  int n = P.FPDFPage_GetAnnotCount(page);
  for (int i = 0; i < n && out.size() < kMaxObjects; ++i) {
    FPDF_ANNOTATION a = P.FPDFPage_GetAnnot(page, i);
    if (!a) continue;
    FS_RECTF rc{};
    FlObjBox box{};
    box.kind = 5;
    int st = P.FPDFAnnot_GetSubtype(a);
    if (st != FPDF_ANNOT_LINK && st != FPDF_ANNOT_POPUP && P.FPDFAnnot_GetRect(a, &rc)) {
      norm_box(page, sx, sy, std::min(rc.left, rc.right), std::min(rc.bottom, rc.top), std::max(rc.left, rc.right),
               std::max(rc.bottom, rc.top), &box.x0);
      box.hash = sig_mix(0xa77, (uint64_t)st);
      box.hash = sig_mix(box.hash, sig_q(std::fabs(rc.right - rc.left), 0.05));
      box.hash = sig_mix(box.hash, sig_q(std::fabs(rc.top - rc.bottom), 0.05));
      out.push_back(box);
    }
    P.FPDFPage_CloseAnnot(a);
  }
}

FlObjBox* fl_pdf_page_objects(const FlPdf* d, int32_t index, int32_t* count) {
  if (count) *count = 0;
  if (!d) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (!g_rich) {
    fl::set_error("Esta versão da pdfium não lista os objetos da página");
    return nullptr;
  }
  Page page(P.FPDF_LoadPage(d->doc, index));
  if (!page.p) {
    fl::set_error("Página não encontrada");
    return nullptr;
  }
  double w = P.FPDF_GetPageWidthF(page.p), h = P.FPDF_GetPageHeightF(page.p);
  const int sx = std::max(1, (int)std::lround(w * 16)), sy = std::max(1, (int)std::lround(h * 16));
  std::vector<FlObjBox> v;
  collect_objects(page.p, sx, sy, nullptr, nullptr, v, 0);
  collect_annots(page.p, sx, sy, v);
  if (v.size() >= kMaxObjects) {
    FlObjBox more{};
    more.kind = -1;  // lista incompleta
    v.push_back(more);
  }
  auto* out = static_cast<FlObjBox*>(std::malloc(sizeof(FlObjBox) * std::max<size_t>(v.size(), 1)));
  if (!v.empty()) std::memcpy(out, v.data(), sizeof(FlObjBox) * v.size());
  if (count) *count = (int32_t)v.size();
  return out;
}

int fl_pdf_display_to_page(const FlPdf* d, int32_t index, float nx, float ny, double* x, double* y) {
  if (!d) return 0;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (!g_obj) {
    fl::set_error("Esta versão da pdfium não converte coordenadas");
    return 0;
  }
  Page page(P.FPDF_LoadPage(d->doc, index));
  if (!page.p) {
    fl::set_error("Página não encontrada");
    return 0;
  }
  double w = P.FPDF_GetPageWidthF(page.p), h = P.FPDF_GetPageHeightF(page.p);
  // mesma grade de fl_pdf_page_text (16 px por ponto)
  const int sx = std::max(1, (int)std::lround(w * 16)), sy = std::max(1, (int)std::lround(h * 16));
  double px = 0, py = 0;
  if (!P.FPDF_DeviceToPage(page.p, 0, 0, sx, sy, 0, (int)std::lround(nx * sx), (int)std::lround(ny * sy), &px, &py)) return 0;
  if (x) *x = px;
  if (y) *y = py;
  return 1;
}

// ------------------------------------------------------------------ Extrair
//
// Cena de um trecho da página: percorre os objetos em ordem de desenho
// (formulários abertos recursivamente) e converte tudo para coordenadas de
// exibição em pontos (y para baixo, rotação da página aplicada).

struct XMat {
  double a = 1, b = 0, c = 0, d = 1, e = 0, f = 0;
};
// aplica m e depois p
static XMat xmul(const XMat& m, const XMat& p) {
  return {m.a * p.a + m.b * p.c, m.a * p.b + m.b * p.d, m.c * p.a + m.d * p.c,
          m.c * p.b + m.d * p.d, m.e * p.a + m.f * p.c + p.e, m.e * p.b + m.f * p.d + p.f};
}
static void xap(const XMat& m, double x, double y, double& X, double& Y) {
  X = m.a * x + m.c * y + m.e;
  Y = m.b * x + m.d * y + m.f;
}
static XMat obj_matrix(FPDF_PAGEOBJECT o) {
  FS_MATRIX m{1, 0, 0, 1, 0, 0};
  P.FPDFPageObj_GetMatrix(o, &m);
  return {m.a, m.b, m.c, m.d, m.e, m.f};
}

// Página (pontos, y para cima) -> exibição (pontos, y para baixo, girada).
static XMat display_matrix(FPDF_PAGE page, double W, double H) {
  const int K = 256;
  int sx = std::max(1, (int)std::lround(W * K)), sy = std::max(1, (int)std::lround(H * K));
  int ox = 0, oy = 0, xx = 0, xy = 0, yx = 0, yy = 0;
  P.FPDF_PageToDevice(page, 0, 0, sx, sy, 0, 0, 0, &ox, &oy);
  P.FPDF_PageToDevice(page, 0, 0, sx, sy, 0, 1000, 0, &xx, &xy);
  P.FPDF_PageToDevice(page, 0, 0, sx, sy, 0, 0, 1000, &yx, &yy);
  auto snap = [](double v) { return std::fabs(v) < 0.5 ? 0.0 : v > 0 ? 1.0 : -1.0; };
  XMat m;
  m.a = snap((xx - ox) / (1000.0 * K));
  m.b = snap((xy - oy) / (1000.0 * K));
  m.c = snap((yx - ox) / (1000.0 * K));
  m.d = snap((yy - oy) / (1000.0 * K));
  m.e = ox / (double)K;
  m.f = oy / (double)K;
  return m;
}

static void walk_objects(FPDF_PAGE page, FPDF_PAGEOBJECT form, const XMat& F, int depth,
                         const std::function<void(FPDF_PAGEOBJECT, int, const XMat&)>& fn) {
  int n = form ? P.FPDFFormObj_CountObjects(form) : P.FPDFPage_CountObjects(page);
  for (int i = 0; i < n; ++i) {
    FPDF_PAGEOBJECT o = form ? P.FPDFFormObj_GetObject(form, i) : P.FPDFPage_GetObject(page, i);
    if (!o) continue;
    int type = P.FPDFPageObj_GetType(o);
    if (type == FPDF_PAGEOBJ_FORM) {
      if (depth < 12) walk_objects(page, o, xmul(obj_matrix(o), F), depth + 1, fn);
      continue;
    }
    fn(o, type, F);
  }
}

// Caixa do objeto em exibição.
static bool obj_box(FPDF_PAGEOBJECT o, const XMat& T, double* box) {
  float l = 0, b = 0, r = 0, t = 0;
  if (!P.FPDFPageObj_GetBounds(o, &l, &b, &r, &t)) return false;
  box[0] = box[1] = 1e18;
  box[2] = box[3] = -1e18;
  double xs[2] = {l, r}, ys[2] = {b, t};
  for (double x : xs)
    for (double y : ys) {
      double X, Y;
      xap(T, x, y, X, Y);
      box[0] = std::min(box[0], X), box[2] = std::max(box[2], X);
      box[1] = std::min(box[1], Y), box[3] = std::max(box[3], Y);
    }
  return true;
}

// Pixels da imagem na resolução própria, com máscara e decodificação aplicadas
// (linha 0 em cima). A matriz é trocada só durante a rasterização: assim a
// pdfium gera uma imagem do tamanho em pixels, não do tamanho em pontos.
static bool image_rgba(FPDF_DOCUMENT doc, FPDF_PAGE page, FPDF_PAGEOBJECT o, int& w, int& h,
                       std::vector<uint8_t>& rgba) {
  unsigned int pw = 0, ph = 0;
  if (!P.FPDFImageObj_GetImagePixelSize(o, &pw, &ph) || pw == 0 || ph == 0) return false;
  double scale = 1;
  const double kMax = 60e6;  // pixels
  if ((double)pw * ph > kMax) scale = std::sqrt(kMax / ((double)pw * ph));
  int tw = std::max(1, (int)std::lround(pw * scale)), th = std::max(1, (int)std::lround(ph * scale));
  FS_MATRIX orig{1, 0, 0, 1, 0, 0};
  if (!P.FPDFPageObj_GetMatrix(o, &orig)) return false;
  P.FPDFImageObj_SetMatrix(o, tw, 0, 0, th, 0, 0);
  FPDF_BITMAP bmp = P.FPDFImageObj_GetRenderedBitmap(doc, page, o);
  P.FPDFImageObj_SetMatrix(o, orig.a, orig.b, orig.c, orig.d, orig.e, orig.f);
  if (!bmp) return false;
  w = P.FPDFBitmap_GetWidth(bmp);
  h = P.FPDFBitmap_GetHeight(bmp);
  int st = P.FPDFBitmap_GetStride(bmp), fmt = P.FPDFBitmap_GetFormat(bmp);
  auto* buf = static_cast<const uint8_t*>(P.FPDFBitmap_GetBuffer(bmp));
  int bpp = fmt == FPDFBitmap_Gray ? 1 : fmt == FPDFBitmap_BGR ? 3 : 4;
  rgba.resize((size_t)w * h * 4);
  for (int y = 0; y < h; ++y)
    for (int x = 0; x < w; ++x) {
      const uint8_t* s = buf + (size_t)y * st + (size_t)x * bpp;
      uint8_t* d = &rgba[((size_t)y * w + x) * 4];
      if (bpp == 1) {
        d[0] = d[1] = d[2] = s[0], d[3] = 255;
      } else {
        d[0] = s[2], d[1] = s[1], d[2] = s[0];
        d[3] = fmt == FPDFBitmap_BGRA ? s[3] : 255;
      }
    }
  P.FPDFBitmap_Destroy(bmp);
  return w > 0 && h > 0;
}

static std::string font_name(FPDF_FONT font, bool family) {
  if (!font) return "";
  char buf[256] = {0};
  size_t n = family ? P.FPDFFont_GetFamilyName(font, buf, sizeof buf) : P.FPDFFont_GetBaseFontName(font, buf, sizeof buf);
  if (n == 0 || n > sizeof buf) return "";
  return std::string(buf, strnlen(buf, sizeof buf));
}

static std::vector<fl::SceneSeg> read_segments(int n, const std::function<FPDF_PATHSEGMENT(int)>& seg, const XMat& T) {
  std::vector<fl::SceneSeg> out;
  std::vector<double> bz;
  for (int k = 0; k < n; ++k) {
    FPDF_PATHSEGMENT sg = seg(k);
    float x = 0, y = 0;
    if (!sg || !P.FPDFPathSegment_GetPoint(sg, &x, &y)) continue;
    double X, Y;
    xap(T, x, y, X, Y);
    int type = P.FPDFPathSegment_GetType(sg);
    if (type == FPDF_SEGMENT_BEZIERTO) {
      bz.push_back(X), bz.push_back(Y);
      if (bz.size() == 6) {
        fl::SceneSeg c{'C', {bz[0], bz[1], bz[2], bz[3], bz[4], bz[5]}};
        out.push_back(c);
        bz.clear();
      }
    } else {
      bz.clear();
      out.push_back(fl::SceneSeg{type == FPDF_SEGMENT_MOVETO ? 'M' : 'L', {X, Y, 0, 0, 0, 0}});
    }
    if (P.FPDFPathSegment_GetClose(sg) && bz.empty()) out.push_back(fl::SceneSeg{'Z', {0, 0, 0, 0, 0, 0}});
  }
  if (!out.empty() && out[0].op != 'M') out.insert(out.begin(), fl::SceneSeg{'M', {out[0].p[0], out[0].p[1], 0, 0, 0, 0}});
  return out;
}

// Retângulo alinhado que contém a caixa: recorte sem efeito, pode ser omitido.
static bool rect_covers(const std::vector<fl::SceneSeg>& segs, const double* box) {
  double x0 = 1e18, y0 = 1e18, x1 = -1e18, y1 = -1e18;
  int pts = 0;
  for (const auto& s : segs) {
    if (s.op == 'C') return false;
    if (s.op == 'Z') continue;
    x0 = std::min(x0, s.p[0]), x1 = std::max(x1, s.p[0]);
    y0 = std::min(y0, s.p[1]), y1 = std::max(y1, s.p[1]);
    ++pts;
  }
  if (pts < 4 || pts > 6) return false;
  for (const auto& s : segs) {
    if (s.op == 'Z') continue;
    bool on_x = std::fabs(s.p[0] - x0) < 0.01 || std::fabs(s.p[0] - x1) < 0.01;
    bool on_y = std::fabs(s.p[1] - y0) < 0.01 || std::fabs(s.p[1] - y1) < 0.01;
    if (!on_x || !on_y) return false;
  }
  return x0 <= box[0] + 0.01 && y0 <= box[1] + 0.01 && x1 >= box[2] - 0.01 && y1 >= box[3] - 0.01;
}

// Parte visível do objeto na exibição: caixa ∩ caixa de cada caminho de
// recorte ∩ página. Invisível: tudo -1e9.
static void visible_box(FPDF_PAGEOBJECT o, const XMat& F, const XMat& D, double W, double H, const double* box,
                        double* vis) {
  std::copy(box, box + 4, vis);
  FPDF_CLIPPATH cp = P.FPDFPageObj_GetClipPath(o);
  XMat T = xmul(F, D);
  int np = cp ? P.FPDFClipPath_CountPaths(cp) : 0;
  for (int k = 0; k < np; ++k) {
    int ns = P.FPDFClipPath_CountPathSegments(cp, k);
    double b[4] = {1e18, 1e18, -1e18, -1e18};
    for (int j = 0; j < ns; ++j) {
      FPDF_PATHSEGMENT sg = P.FPDFClipPath_GetPathSegment(cp, k, j);
      float x = 0, y = 0;
      if (!sg || !P.FPDFPathSegment_GetPoint(sg, &x, &y)) continue;
      double X, Y;
      xap(T, x, y, X, Y);
      b[0] = std::min(b[0], X), b[1] = std::min(b[1], Y), b[2] = std::max(b[2], X), b[3] = std::max(b[3], Y);
    }
    if (b[0] > b[2]) continue;
    vis[0] = std::max(vis[0], b[0]), vis[1] = std::max(vis[1], b[1]);
    vis[2] = std::min(vis[2], b[2]), vis[3] = std::min(vis[3], b[3]);
  }
  vis[0] = std::max(vis[0], 0.0), vis[1] = std::max(vis[1], 0.0);
  vis[2] = std::min(vis[2], W), vis[3] = std::min(vis[3], H);
  if (vis[0] > vis[2] || vis[1] > vis[3]) vis[0] = vis[2] = vis[1] = vis[3] = -1e9;
}

// Critério de seleção comum à cena e ao PDF do elemento.
static bool region_selects(const double* vis, double rx0, double ry0, double rx1, double ry1, int32_t flags) {
  if (vis[0] < -1e8) return false;
  if (flags & FL_SCENE_AREA) return vis[2] >= rx0 && vis[0] <= rx1 && vis[3] >= ry0 && vis[1] <= ry1;
  const double tol = 1.5;
  return vis[0] >= rx0 - tol && vis[2] <= rx1 + tol && vis[1] >= ry0 - tol && vis[3] <= ry1 + tol;
}

static bool type_wanted(int type, int32_t flags) {
  return (type == FPDF_PAGEOBJ_PATH && (flags & FL_SCENE_PATHS)) || (type == FPDF_PAGEOBJ_SHADING && (flags & FL_SCENE_PATHS)) ||
         (type == FPDF_PAGEOBJ_TEXT && (flags & FL_SCENE_TEXT)) || (type == FPDF_PAGEOBJ_IMAGE && (flags & FL_SCENE_IMAGES));
}

struct FlScene {
  fl::Scene s;
};

static void add_note(fl::Scene& s, const std::string& n) {
  if (s.notes.find(n) == std::string::npos) s.notes += n + "\n";
}

FlScene* fl_pdf_scene(const FlPdf* d, int32_t index, float nx0, float ny0, float nx1, float ny1, int32_t flags) {
  if (!d) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (!g_ext) {
    fl::set_error("Esta versão da pdfium não permite extrair desenhos");
    return nullptr;
  }
  Page page(P.FPDF_LoadPage(d->doc, index));
  if (!page.p) {
    fl::set_error("Página não encontrada");
    return nullptr;
  }
  auto* out = new FlScene;
  fl::Scene& sc = out->s;
  double W = P.FPDF_GetPageWidthF(page.p), H = P.FPDF_GetPageHeightF(page.p);
  sc.page_w = W, sc.page_h = H;
  sc.rx0 = std::min(nx0, nx1) * W, sc.rx1 = std::max(nx0, nx1) * W;
  sc.ry0 = std::min(ny0, ny1) * H, sc.ry1 = std::max(ny0, ny1) * H;
  sc.clip_region = (flags & FL_SCENE_AREA) != 0;
  const XMat D = display_matrix(page.p, W, H);



  // caracteres de cada objeto de texto
  FPDF_TEXTPAGE tp = (flags & FL_SCENE_TEXT) ? P.FPDFText_LoadPage(page.p) : nullptr;
  std::map<FPDF_PAGEOBJECT, std::vector<int>> chars;
  if (tp) {
    int n = P.FPDFText_CountChars(tp);
    FPDF_PAGEOBJECT last = nullptr;
    for (int i = 0; i < n; ++i) {
      FPDF_PAGEOBJECT o = P.FPDFText_GetTextObject(tp, i);
      unsigned cp = P.FPDFText_GetUnicode(tp, i);
      if (!o) {  // gerado pela pdfium (espaço entre palavras): fica com o objeto anterior
        if (cp == ' ' && last) chars[last].push_back(i);
        continue;
      }
      chars[o].push_back(i);
      last = o;
    }
  }

  std::map<std::string, int> clip_ids;
  auto attach_clip = [&](FPDF_PAGEOBJECT o, const XMat& F, fl::SceneItem& it) {
    FPDF_CLIPPATH cp = P.FPDFPageObj_GetClipPath(o);
    if (!cp) return;
    XMat T = xmul(F, D);
    std::vector<std::vector<fl::SceneSeg>> paths;
    int np = P.FPDFClipPath_CountPaths(cp);
    for (int k = 0; k < np; ++k) {
      int ns = P.FPDFClipPath_CountPathSegments(cp, k);
      if (ns <= 0) continue;
      auto segs = read_segments(ns, [&](int j) { return P.FPDFClipPath_GetPathSegment(cp, k, j); }, T);
      if (segs.empty() || rect_covers(segs, it.box)) continue;
      paths.push_back(std::move(segs));
    }
    if (paths.empty()) return;
    std::string key;
    for (auto& p : paths) {
      for (auto& sg : p) {
        key += sg.op;
        for (double v : sg.p) key += std::to_string((long long)std::llround(v * 100)) + ",";
      }
      key += ";";
    }
    auto it2 = clip_ids.find(key);
    if (it2 == clip_ids.end()) {
      it2 = clip_ids.emplace(key, (int)sc.clips.size()).first;
      sc.clips.push_back(std::move(paths));
    }
    it.clip = it2->second;
  };

  walk_objects(page.p, nullptr, XMat{}, 0, [&](FPDF_PAGEOBJECT o, int type, const XMat& F) {
    XMat FD = xmul(F, D);
    fl::SceneItem it;
    double vis[4];
    if (!obj_box(o, FD, it.box)) return;
    visible_box(o, F, D, W, H, it.box, vis);
    if (!region_selects(vis, sc.rx0, sc.ry0, sc.rx1, sc.ry1, flags)) return;
    if (type == FPDF_PAGEOBJ_PATH && (flags & FL_SCENE_PATHS)) {
      int fill = 0;
      FPDF_BOOL stroke = 0;
      if (!P.FPDFPath_GetDrawMode(o, &fill, &stroke) || (!fill && !stroke)) return;
      XMat T = xmul(obj_matrix(o), FD);
      it.kind = 0;
      it.segs = read_segments(P.FPDFPath_CountSegments(o), [&](int k) { return P.FPDFPath_GetPathSegment(o, k); }, T);
      if (it.segs.empty()) return;
      unsigned R = 0, G = 0, B = 0, A = 255;
      it.fill = fill == FPDF_FILLMODE_ALTERNATE ? 1 : fill ? 2 : 0;
      if (it.fill && P.FPDFPageObj_GetFillColor(o, &R, &G, &B, &A)) it.fill_rgba = (R << 24) | (G << 16) | (B << 8) | A;
      it.stroke = stroke != 0;
      if (it.stroke) {
        if (P.FPDFPageObj_GetStrokeColor(o, &R, &G, &B, &A)) it.stroke_rgba = (R << 24) | (G << 16) | (B << 8) | A;
        double sc_lin = std::sqrt(std::fabs(T.a * T.d - T.b * T.c));
        float wv = 1;
        if (P.FPDFPageObj_GetStrokeWidth(o, &wv)) it.width = wv * sc_lin;
        int nd = P.FPDFPageObj_GetDashCount(o);
        if (nd > 0 && nd < 64) {
          std::vector<float> da((size_t)nd);
          if (P.FPDFPageObj_GetDashArray(o, da.data(), da.size())) {
            bool any = false;
            for (float v : da) any |= v > 0;
            if (any)
              for (float v : da) it.dash.push_back(v * sc_lin);
            float ph = 0;
            if (any && P.FPDFPageObj_GetDashPhase(o, &ph)) it.dash_phase = ph * sc_lin;
          }
        }
        int cap = P.FPDFPageObj_GetLineCap(o), join = P.FPDFPageObj_GetLineJoin(o);
        it.cap = cap >= 0 && cap <= 2 ? cap : 0;
        it.join = join >= 0 && join <= 2 ? join : 0;
      }
      if (P.FPDFPageObj_HasTransparency(o) && (!it.fill || (it.fill_rgba & 255) == 255) &&
          (!it.stroke || (it.stroke_rgba & 255) == 255)) {
        ++sc.unsupported;
        add_note(sc, "transparência (máscara ou modo de mesclagem)");
      }
      attach_clip(o, F, it);
      sc.items.push_back(std::move(it));
    } else if (type == FPDF_PAGEOBJ_TEXT && (flags & FL_SCENE_TEXT)) {
      auto f = chars.find(o);
      if (f == chars.end()) return;
      it.kind = 1;
      int first = -1;
      for (int i : f->second) {
        unsigned cp = P.FPDFText_GetUnicode(tp, i);
        if (cp == 0 || cp == '\r' || cp == '\n' || cp == 0xFFFE || cp == 0xFFFF) continue;
        double x = 0, y = 0, X, Y;
        if (!P.FPDFText_GetCharOrigin(tp, i, &x, &y)) continue;
        xap(D, x, y, X, Y);  // a página de texto já está em coordenadas da página
        if (first < 0) first = i;
        it.text.push_back((char32_t)cp);
        it.cx.push_back(X);
        it.cy.push_back(Y);
        double cwid = 0;
        FS_RECTF lb{};
        if (P.FPDFText_GetLooseCharBox(tp, i, &lb)) {  // caixa do avanço (não só da tinta)
          double l = lb.left, r = lb.right, bt = lb.bottom, tp2 = lb.top;
          double ax, ay, bx, by;
          xap(D, l, bt, ax, ay);
          xap(D, r, tp2, bx, by);
          cwid = std::max(std::fabs(bx - ax), 0.0);
          // em texto girado de 90° a largura está no outro eixo
          if (std::fabs(D.b) > 0.5) cwid = std::fabs(by - ay);
        }
        it.cw.push_back(cwid);
      }
      if (first < 0) return;
      it.size = P.FPDFText_GetFontSize(tp, first);
      FS_MATRIX cm{1, 0, 0, 1, 0, 0};
      if (P.FPDFText_GetMatrix(tp, first, &cm)) {
        double det = std::fabs((double)cm.a * cm.d - (double)cm.b * cm.c);
        if (det > 1e-9) it.size *= std::sqrt(det);
      }
      float ang = P.FPDFText_GetCharAngle(tp, first);
      if (ang >= 0) {
        double dx = std::cos(ang), dy = std::sin(ang);
        it.angle = std::atan2(D.b * dx + D.d * dy, D.a * dx + D.c * dy) * 180.0 / 3.14159265358979323846;
        if (std::fabs(it.angle) < 0.05) it.angle = 0;
      }
      unsigned R = 0, G = 0, B = 0, A = 255;
      if (P.FPDFText_GetFillColor(tp, first, &R, &G, &B, &A)) it.color = (R << 24) | (G << 16) | (B << 8) | A;
      int mode = P.FPDFTextObj_GetTextRenderMode(o);
      it.invisible = mode == FPDF_TEXTRENDERMODE_INVISIBLE;
      FPDF_FONT font = P.FPDFTextObj_GetFont(o);
      std::string base = font_name(font, false), fam = font_name(font, true);
      it.family = fam.empty() ? base : fam;
      std::string lb;
      for (char c : base) lb += (char)std::tolower((unsigned char)c);
      int fflags = font ? P.FPDFFont_GetFlags(font) : 0, weight = font ? P.FPDFFont_GetWeight(font) : 400;
      it.bold = weight >= 600 || (fflags & (1 << 18)) || lb.find("bold") != std::string::npos ||
                lb.find("black") != std::string::npos || lb.find("heavy") != std::string::npos;
      it.italic = (fflags & (1 << 6)) || lb.find("italic") != std::string::npos || lb.find("oblique") != std::string::npos;
      attach_clip(o, F, it);
      sc.items.push_back(std::move(it));
    } else if (type == FPDF_PAGEOBJ_IMAGE && (flags & FL_SCENE_IMAGES)) {
      it.kind = 2;
      if (!image_rgba(d->doc, page.p, o, it.iw, it.ih, it.rgba)) {
        ++sc.unsupported;
        add_note(sc, "imagem que não pôde ser lida");
        return;
      }
      XMat T = xmul(obj_matrix(o), FD);
      // (s, t) com t para baixo -> quadrado unitário (s, 1 - t) -> exibição
      it.m[0] = T.a, it.m[1] = T.b, it.m[2] = -T.c, it.m[3] = -T.d;
      it.m[4] = T.c + T.e, it.m[5] = T.d + T.f;
      attach_clip(o, F, it);
      sc.items.push_back(std::move(it));
    } else if (type == FPDF_PAGEOBJ_SHADING && (flags & FL_SCENE_PATHS)) {
      ++sc.unsupported;
      add_note(sc, "degradê");
    }
  });
  if (tp) P.FPDFText_ClosePage(tp);
  return out;
}

void fl_scene_free(FlScene* s) { delete s; }

int32_t fl_scene_count(const FlScene* s, int32_t kind) {
  if (!s) return 0;
  int32_t n = 0;
  for (const auto& it : s->s.items)
    if (kind < 0 || it.kind == kind) ++n;
  return n;
}

char* fl_scene_notes(const FlScene* s, int32_t* unsupported) {
  if (unsupported) *unsupported = s ? s->s.unsupported : 0;
  return s ? fl::dup_cstr(s->s.notes) : nullptr;
}

static uint8_t* dup_bytes(const void* p, size_t n, size_t* len) {
  if (len) *len = n;
  auto* o = static_cast<uint8_t*>(std::malloc(std::max<size_t>(n, 1)));
  if (o && n) std::memcpy(o, p, n);
  return o;
}

uint8_t* fl_scene_svg(const FlScene* s, size_t* len) {
  if (len) *len = 0;
  if (!s) return nullptr;
  std::string svg = fl::scene_svg(s->s);
  return dup_bytes(svg.data(), svg.size(), len);
}

uint8_t* fl_scene_emf(const FlScene* s, size_t* len) {
  if (len) *len = 0;
  if (!s) return nullptr;
  std::vector<uint8_t> emf = fl::scene_emf(s->s);
  return dup_bytes(emf.data(), emf.size(), len);
}

char* fl_scene_text(const FlScene* s) { return s ? fl::dup_cstr(fl::scene_text(s->s)) : nullptr; }

// PDF só com o trecho: a página copiada, cortada no trecho, sem os objetos que
// a seleção não alcança (desenho continua vetorial e o texto, texto).
static bool any_selected(FPDF_PAGEOBJECT o, int type, const XMat& F, const XMat& D, double W, double H, const double* r,
                         int32_t flags, int depth) {
  if (type == FPDF_PAGEOBJ_FORM) {
    if (depth > 12) return false;
    XMat G = xmul(obj_matrix(o), F);
    int n = P.FPDFFormObj_CountObjects(o);
    for (int i = 0; i < n; ++i) {
      FPDF_PAGEOBJECT c = P.FPDFFormObj_GetObject(o, i);
      if (c && any_selected(c, P.FPDFPageObj_GetType(c), G, D, W, H, r, flags, depth + 1)) return true;
    }
    return false;
  }
  if (!type_wanted(type, flags)) return false;
  double box[4], vis[4];
  if (!obj_box(o, xmul(F, D), box)) return false;
  visible_box(o, F, D, W, H, box, vis);
  return region_selects(vis, r[0], r[1], r[2], r[3], flags);
}

static int count_objects(FPDF_PAGE page) {
  int n = 0;
  walk_objects(page, nullptr, XMat{}, 0, [&](FPDF_PAGEOBJECT, int, const XMat&) { ++n; });
  return n;
}

// Gera o PDF do trecho; com `remove`, tira os objetos não selecionados.
// Devolve também quantos objetos a página deveria ter (para conferência).
static uint8_t* extract_pdf_once(const FlPdf* d, int32_t index, const float* nr, int32_t flags, bool remove,
                                 size_t* len, int* expected) {
  FPDF_DOCUMENT nd = P.FPDF_CreateNewDocument();
  if (!nd) return nullptr;
  int idx = index;
  uint8_t* out = nullptr;
  if (P.FPDF_ImportPagesByIndex(nd, d->doc, &idx, 1, 0)) {
    Page page(P.FPDF_LoadPage(nd, 0));
    if (page.p) {
      double W = P.FPDF_GetPageWidthF(page.p), H = P.FPDF_GetPageHeightF(page.p);
      const XMat D = display_matrix(page.p, W, H);
      double r[4] = {std::min(nr[0], nr[2]) * W, std::min(nr[1], nr[3]) * H, std::max(nr[0], nr[2]) * W,
                     std::max(nr[1], nr[3]) * H};
      bool changed = false;
      for (int i = remove ? P.FPDFPage_CountObjects(page.p) - 1 : -1; i >= 0; --i) {
        FPDF_PAGEOBJECT o = P.FPDFPage_GetObject(page.p, i);
        if (!o || any_selected(o, P.FPDFPageObj_GetType(o), XMat{}, D, W, H, r, flags, 0)) continue;
        if (P.FPDFPage_RemoveObject(page.p, o)) {
          P.FPDFPageObj_Destroy(o);
          changed = true;
        }
      }
      if (changed) P.FPDFPage_GenerateContent(page.p);
      *expected = count_objects(page.p);
      // trecho (exibição) -> caixa na página (inversa de D, que só gira/espelha)
      double det = D.a * D.d - D.b * D.c;
      auto inv = [&](double X, double Y, double& x, double& y) {
        X -= D.e, Y -= D.f;
        x = (D.d * X - D.c * Y) / det;
        y = (-D.b * X + D.a * Y) / det;
      };
      double x0, y0, x1, y1;
      inv(r[0], r[1], x0, y0);
      inv(r[2], r[3], x1, y1);
      float L = (float)std::min(x0, x1), B = (float)std::min(y0, y1), R = (float)std::max(x0, x1), T = (float)std::max(y0, y1);
      P.FPDFPage_SetMediaBox(page.p, L, B, R, T);
      P.FPDFPage_SetCropBox(page.p, L, B, R, T);
    }
    MemWriter mw;
    if (P.FPDF_SaveAsCopy(nd, &mw, FPDF_NO_INCREMENTAL)) out = dup_bytes(mw.out.data(), mw.out.size(), len);
  }
  P.FPDF_CloseDocument(nd);
  return out;
}

uint8_t* fl_pdf_extract_pdf(const FlPdf* d, int32_t index, float nx0, float ny0, float nx1, float ny1, int32_t flags,
                            size_t* len) {
  if (len) *len = 0;
  if (!d) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (!g_ext) {
    fl::set_error("Esta versão da pdfium não permite extrair desenhos");
    return nullptr;
  }
  const float nr[4] = {nx0, ny0, nx1, ny1};
  size_t n = 0;
  int expected = 0;
  uint8_t* out = extract_pdf_once(d, index, nr, flags, true, &n, &expected);
  // Conferência: reabre e conta os objetos. A pdfium não regrava imagens
  // embutidas no conteúdo (inline) ao refazer a página; se algo sumiu, o
  // trecho vai com a página inteira por baixo, só cortada.
  bool ok = false;
  if (out) {
    FPDF_DOCUMENT chk = P.FPDF_LoadMemDocument64(out, n, nullptr);
    if (chk) {
      {
        Page cp(P.FPDF_LoadPage(chk, 0));
        ok = cp.p && count_objects(cp.p) >= expected;
      }
      P.FPDF_CloseDocument(chk);
    }
  }
  if (!ok) {
    std::free(out);
    out = extract_pdf_once(d, index, nr, flags, false, &n, &expected);
  }
  if (!out) {
    fl::set_error("Não foi possível gerar o PDF do trecho");
    return nullptr;
  }
  if (len) *len = n;
  return out;
}

// Imagens da página, na mesma ordem de fl_pdf_image_data.
FlPdfImageInfo* fl_pdf_page_images(const FlPdf* d, int32_t index, int32_t* count) {
  if (count) *count = 0;
  if (!d) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (!g_ext) {
    fl::set_error("Esta versão da pdfium não permite extrair imagens");
    return nullptr;
  }
  Page page(P.FPDF_LoadPage(d->doc, index));
  if (!page.p) {
    fl::set_error("Página não encontrada");
    return nullptr;
  }
  double W = P.FPDF_GetPageWidthF(page.p), H = P.FPDF_GetPageHeightF(page.p);
  const XMat D = display_matrix(page.p, W, H);
  std::vector<FlPdfImageInfo> v;
  walk_objects(page.p, nullptr, XMat{}, 0, [&](FPDF_PAGEOBJECT o, int type, const XMat& F) {
    if (type != FPDF_PAGEOBJ_IMAGE) return;
    FlPdfImageInfo info{};
    info.index = (int32_t)v.size();
    double b[4];
    if (obj_box(o, xmul(F, D), b)) {
      info.x0 = (float)(b[0] / W), info.y0 = (float)(b[1] / H);
      info.x1 = (float)(b[2] / W), info.y1 = (float)(b[3] / H);
    }
    unsigned pw = 0, ph = 0;
    P.FPDFImageObj_GetImagePixelSize(o, &pw, &ph);
    info.pixel_w = (int32_t)pw, info.pixel_h = (int32_t)ph;
    unsigned long n = P.FPDFImageObj_GetImageDataRaw(o, nullptr, 0);
    if (n > 0 && n < (512ul << 20)) {
      std::vector<unsigned char> raw(n);
      P.FPDFImageObj_GetImageDataRaw(o, raw.data(), n);
      info.hash = sig_mix(sig_bytes(raw.data(), raw.size()), ((uint64_t)pw << 32) | ph);
    }
    info.jpeg = 0;
    // JPEG: DCTDecode por último; antes dele só filtros sem perdas (ReportLab e
    // outros gravam [/ASCII85Decode /DCTDecode] ou [/FlateDecode /DCTDecode])
    int nf = P.FPDFImageObj_GetImageFilterCount(o);
    bool dct = nf >= 1;
    for (int k = 0; dct && k < nf; ++k) {
      char f[32] = {0};
      unsigned long fl = P.FPDFImageObj_GetImageFilter(o, k, f, sizeof f);
      std::string name = fl > 0 && fl <= sizeof f ? f : "";
      dct = k == nf - 1 ? name == "DCTDecode"
                        : (name == "FlateDecode" || name == "ASCII85Decode" || name == "ASCIIHexDecode" || name == "LZWDecode" || name == "RunLengthDecode");
    }
    if (dct) {
      FPDF_IMAGEOBJ_METADATA md{};
      P.FPDFImageObj_GetImageMetadata(o, page.p, &md);
      if (md.colorspace != FPDF_COLORSPACE_DEVICECMYK &&
          md.bits_per_pixel != 32 && !P.FPDFPageObj_HasTransparency(o)) {
        // HasTransparency não enxerga a máscara (SMask/Mask) da imagem: o JPEG
        // original perderia a transparência. Confere nos pixels.
        int w = 0, h = 0;
        std::vector<uint8_t> px;
        bool opaque = image_rgba(d->doc, page.p, o, w, h, px);
        for (size_t i = 3; opaque && i < px.size(); i += 4) opaque = px[i] == 255;
        info.jpeg = opaque ? 1 : 0;
      }
    }
    v.push_back(info);
  });
  auto* out = static_cast<FlPdfImageInfo*>(std::malloc(sizeof(FlPdfImageInfo) * std::max<size_t>(v.size(), 1)));
  if (!v.empty()) std::memcpy(out, v.data(), sizeof(FlPdfImageInfo) * v.size());
  if (count) *count = (int32_t)v.size();
  return out;
}

static FPDF_PAGEOBJECT nth_image(FPDF_PAGE page, int32_t want) {
  FPDF_PAGEOBJECT found = nullptr;
  int k = 0;
  walk_objects(page, nullptr, XMat{}, 0, [&](FPDF_PAGEOBJECT o, int type, const XMat&) {
    if (type == FPDF_PAGEOBJ_IMAGE && k++ == want && !found) found = o;
  });
  return found;
}

uint8_t* fl_pdf_image_data(const FlPdf* d, int32_t index, int32_t image, int32_t* is_jpeg, size_t* len) {
  if (len) *len = 0;
  if (is_jpeg) *is_jpeg = 0;
  if (!d) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  int32_t n = 0;
  FlPdfImageInfo* infos = fl_pdf_page_images(d, index, &n);
  if (!infos) return nullptr;
  bool jpeg = image >= 0 && image < n && infos[image].jpeg;
  std::free(infos);
  if (image < 0 || image >= n) {
    fl::set_error("Imagem não encontrada");
    return nullptr;
  }
  Page page(P.FPDF_LoadPage(d->doc, index));
  FPDF_PAGEOBJECT o = page.p ? nth_image(page.p, image) : nullptr;
  if (!o) {
    fl::set_error("Imagem não encontrada");
    return nullptr;
  }
  if (jpeg) {  // bytes originais, sem recompressão
    // só DCTDecode: os bytes crus; com filtros antes, os "decodificados" (a
    // pdfium tira os filtros sem perdas e deixa o JPEG como está)
    for (int pass = 0; pass < 2; ++pass) {
      auto get = pass == 0 ? P.FPDFImageObj_GetImageDataRaw : P.FPDFImageObj_GetImageDataDecoded;
      unsigned long rn = get(o, nullptr, 0);
      std::vector<uint8_t> raw(rn);
      if (rn) get(o, raw.data(), rn);
      if (rn > 4 && raw[0] == 0xFF && raw[1] == 0xD8) {
        if (is_jpeg) *is_jpeg = 1;
        return dup_bytes(raw.data(), raw.size(), len);
      }
    }
  }
  int w = 0, h = 0;
  std::vector<uint8_t> rgba, png;
  if (!image_rgba(d->doc, page.p, o, w, h, rgba) || !fl::png_encode(w, h, rgba.data(), png)) {
    fl::set_error("Não foi possível ler a imagem");
    return nullptr;
  }
  return dup_bytes(png.data(), png.size(), len);
}

FlImage* fl_pdf_image_pixels(const FlPdf* d, int32_t index, int32_t image) {
  if (!d) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (!g_ext) {
    fl::set_error("Esta versão da pdfium não permite extrair imagens");
    return nullptr;
  }
  Page page(P.FPDF_LoadPage(d->doc, index));
  FPDF_PAGEOBJECT o = page.p ? nth_image(page.p, image) : nullptr;
  int w = 0, h = 0;
  std::vector<uint8_t> rgba;
  if (!o || !image_rgba(d->doc, page.p, o, w, h, rgba)) {
    fl::set_error("Não foi possível ler a imagem");
    return nullptr;
  }
  FlImage* img = fl::new_image(w, h);
  if (img) img->px = std::move(rgba);
  return img;
}

// Trecho da página renderizado (x0..y1 normalizados na exibição).
FlImage* fl_pdf_render_region(const FlPdf* d, int32_t index, float x0, float y0, float x1, float y1, double dpi,
                              int32_t flags) {
  if (!d || dpi <= 0) return nullptr;
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  Page page(P.FPDF_LoadPage(d->doc, index));
  if (!page.p) {
    fl::set_error("Página não encontrada");
    return nullptr;
  }
  double W = P.FPDF_GetPageWidthF(page.p), H = P.FPDF_GetPageHeightF(page.p), k = dpi / 72.0;
  int fw = std::max(1, (int)std::lround(W * k)), fh = std::max(1, (int)std::lround(H * k));
  int px0 = (int)std::floor(std::min(x0, x1) * fw), py0 = (int)std::floor(std::min(y0, y1) * fh);
  int px1 = (int)std::ceil(std::max(x0, x1) * fw), py1 = (int)std::ceil(std::max(y0, y1) * fh);
  int rw = px1 - px0, rh = py1 - py0;
  if (rw <= 0 || rh <= 0 || (double)rw * rh > 400e6) {
    fl::set_error("Trecho inválido ou grande demais");
    return nullptr;
  }
  FlImage* img = fl::new_image(rw, rh);
  FPDF_BITMAP bmp = img ? P.FPDFBitmap_CreateEx(rw, rh, FPDFBitmap_BGRA, nullptr, 0) : nullptr;
  if (!bmp) {
    if (img) fl_image_free(img);
    fl::set_error("Memória insuficiente para renderizar o trecho");
    return nullptr;
  }
  bool transparent = (flags & FL_REGION_TRANSPARENT) != 0;
  P.FPDFBitmap_FillRect(bmp, 0, 0, rw, rh, transparent ? 0x00000000 : 0xFFFFFFFF);
  int rflags = (flags & FL_REGION_NO_ANNOTS) ? 0 : FPDF_ANNOT;
  P.FPDF_RenderPageBitmap(bmp, page.p, -px0, -py0, fw, fh, 0, rflags);
  if (d->form && !(flags & FL_REGION_NO_ANNOTS)) {
    P.FORM_OnAfterLoadPage(page.p, d->form);
    P.FPDF_FFLDraw(d->form, bmp, page.p, -px0, -py0, fw, fh, 0, rflags);
    P.FORM_OnBeforeClosePage(page.p, d->form);
  }
  const uint8_t* src = static_cast<const uint8_t*>(P.FPDFBitmap_GetBuffer(bmp));
  int stride = P.FPDFBitmap_GetStride(bmp);
  for (int y = 0; y < rh; ++y) {
    const uint8_t* s = src + (size_t)y * stride;
    uint8_t* o = &img->px[(size_t)y * rw * 4];
    for (int x = 0; x < rw; ++x) {
      unsigned a = transparent ? s[x * 4 + 3] : 255;
      // a pdfium entrega BGRA pré-multiplicado em fundo transparente
      auto un = [&](unsigned c) { return (uint8_t)(a ? std::min(255u, (c * 255 + a / 2) / a) : 0); };
      o[x * 4 + 0] = transparent ? un(s[x * 4 + 2]) : s[x * 4 + 2];
      o[x * 4 + 1] = transparent ? un(s[x * 4 + 1]) : s[x * 4 + 1];
      o[x * 4 + 2] = transparent ? un(s[x * 4 + 0]) : s[x * 4 + 0];
      o[x * 4 + 3] = (uint8_t)a;
    }
  }
  P.FPDFBitmap_Destroy(bmp);
  return img;
}

}  // extern "C"

namespace fl {

// Decodifica, com a pdfium, as imagens da página cujo fluxo bruto (ainda
// codificado) é igual a algum de `raws` — usado para JBIG2, JPX e CCITT.
bool pdfium_decode_images(const std::string& path, const char* password, int page_index,
                          const std::vector<std::string>& raws, std::vector<RawBitmap>& out) {
  out.assign(raws.size(), RawBitmap{});
  std::vector<uint8_t> data;
  if (!read_file(path, data)) return false;
  return pdfium_decode_images_mem(data, password, page_index, raws, out);
}

bool pdfium_decode_images_mem(const std::vector<uint8_t>& data, const char* password, int page_index,
                              const std::vector<std::string>& raws, std::vector<RawBitmap>& out) {
  out.assign(raws.size(), RawBitmap{});
  std::lock_guard<std::recursive_mutex> lock(g_pdf);
  if (!load_library() || !g_obj) return false;
  FPDF_DOCUMENT doc = P.FPDF_LoadMemDocument64(data.data(), data.size(), password && *password ? password : nullptr);
  if (!doc) return false;
  {
    Page page(P.FPDF_LoadPage(doc, page_index));
    if (page.p) {
      std::vector<FPDF_PAGEOBJECT> stack;
      for (int i = P.FPDFPage_CountObjects(page.p) - 1; i >= 0; --i) stack.push_back(P.FPDFPage_GetObject(page.p, i));
      while (!stack.empty()) {
        FPDF_PAGEOBJECT o = stack.back();
        stack.pop_back();
        int t = P.FPDFPageObj_GetType(o);
        if (t == FPDF_PAGEOBJ_FORM) {
          for (int i = P.FPDFFormObj_CountObjects(o) - 1; i >= 0; --i) stack.push_back(P.FPDFFormObj_GetObject(o, i));
          continue;
        }
        if (t != FPDF_PAGEOBJ_IMAGE) continue;
        unsigned long n = P.FPDFImageObj_GetImageDataRaw(o, nullptr, 0);
        std::string raw(n, '\0');
        if (n) P.FPDFImageObj_GetImageDataRaw(o, &raw[0], n);
        for (size_t k = 0; k < raws.size(); ++k) {
          if (!out[k].px.empty() || raws[k] != raw) continue;
          FPDF_BITMAP bmp = P.FPDFImageObj_GetBitmap(o);
          if (!bmp) continue;
          int w = P.FPDFBitmap_GetWidth(bmp), h = P.FPDFBitmap_GetHeight(bmp), st = P.FPDFBitmap_GetStride(bmp);
          int fmt = P.FPDFBitmap_GetFormat(bmp);
          auto* buf = static_cast<const uint8_t*>(P.FPDFBitmap_GetBuffer(bmp));
          RawBitmap& r = out[k];
          r.w = w;
          r.h = h;
          r.ch = fmt == FPDFBitmap_Gray ? 1 : 3;
          r.px.resize((size_t)w * h * r.ch);
          int bpp = fmt == FPDFBitmap_Gray ? 1 : fmt == FPDFBitmap_BGR ? 3 : 4;
          for (int y = 0; y < h; ++y)
            for (int x = 0; x < w; ++x) {
              const uint8_t* s = buf + (size_t)y * st + (size_t)x * bpp;
              uint8_t* d = &r.px[((size_t)y * w + x) * r.ch];
              if (r.ch == 1) {
                d[0] = s[0];
              } else {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
              }
            }
          P.FPDFBitmap_Destroy(bmp);
        }
      }
    }
  }
  P.FPDF_CloseDocument(doc);
  return true;
}

}  // namespace fl
