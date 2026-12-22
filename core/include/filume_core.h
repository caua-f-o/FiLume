/*
 * FiLume Core — C ABI do núcleo em C++.
 *
 * Regras de memória (a camada Rust encapsula tudo em tipos RAII):
 *  - Todo handle opaco retornado pelas funções new, open ou load deve ser liberado pela
 *    função free ou close correspondente.
 *  - Strings retornadas como `char*` são alocadas pelo núcleo e devem ser
 *    liberadas com fl_free().
 *  - Todas as strings de entrada e saída são UTF-8.
 *  - Funções que retornam int usam 0 = sucesso, != 0 = erro. A mensagem do
 *    último erro da thread atual fica disponível em fl_last_error().
 */
#ifndef FILUME_CORE_H
#define FILUME_CORE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ------------------------------------------------------------------ geral */
const char* fl_version(void);
const char* fl_last_error(void);
void fl_free(void* p);

/* Diretório do executável e diretório de dados (portátil: <exe>/data). */
char* fl_exe_dir(void);
char* fl_data_dir(void);
char* fl_temp_dir(void);

/* --------------------------------------------------------- tipos de arquivo */
typedef enum FlKind {
  FL_KIND_UNKNOWN = 0,
  FL_KIND_PDF = 1,
  FL_KIND_IMAGE = 2,
  FL_KIND_VIDEO = 3,
  FL_KIND_AUDIO = 4,
  FL_KIND_DOCUMENT = 5,
  FL_KIND_SPREADSHEET = 6,
  FL_KIND_PRESENTATION = 7,
  FL_KIND_TEXT = 8,
  FL_KIND_ARCHIVE = 9,
  FL_KIND_EBOOK = 10,
  FL_KIND_COUNT = 11
} FlKind;

typedef enum FlDetect {
  FL_DETECT_NONE = 0,      /* nada reconhecido */
  FL_DETECT_EXTENSION = 1, /* só pela extensão */
  FL_DETECT_CONTENT = 2,   /* assinatura binária confirmada */
  FL_DETECT_MISMATCH = 3   /* conteúdo diverge da extensão (usa o conteúdo) */
} FlDetect;

typedef struct FlFileInfo {
  int32_t kind;        /* FlKind */
  int32_t detect;      /* FlDetect */
  uint64_t size;       /* bytes */
  int32_t exists;      /* 1 se o arquivo existe */
  int32_t is_dir;      /* 1 se é diretório */
  char format[48];     /* ex.: "PDF", "PNG", "MP4" */
  char label[96];      /* ex.: "Documento PDF" */
  char mime[64];
  char ext[16];        /* extensão em minúsculas, sem ponto */
} FlFileInfo;

int fl_detect_file(const char* path, FlFileInfo* out);
const char* fl_kind_name(int32_t kind); /* "PDF", "Imagens", ... */

/* ---------------------------------------------- registro do ecossistema */
typedef struct FlAppInfo {
  char id[32];          /* ex.: "filume.pdf" */
  char name[48];        /* ex.: "FiPDF" */
  char tagline[128];
  char exe[48];         /* ex.: "FiPDF.exe" */
  uint32_t kinds;       /* máscara de bits (1 << FlKind) que abre */
  uint32_t accent;      /* 0xRRGGBB */
  int32_t available;    /* 1 = instalado ao lado do FiLume */
  int32_t planned;      /* 1 = previsto no ecossistema (em breve) */
} FlAppInfo;

int fl_app_count(void);
int fl_app_get(int index, FlAppInfo* out);
/* Atalhos na pasta "FiLume" do menu Iniciar (usuário atual): on = 1 cria ou
 * atualiza (central + apps instalados) e devolve quantos; on = 0 remove. */
int fl_start_menu(int on);
/* 1 se os atalhos existem. */
int fl_start_menu_state(void);
/* Um atalho só: app_id NULL/"" = central. on=0 remove. 1 criado, 0 removido
   (ou app ausente), -1 erro. */
int fl_start_menu_link(const char* app_id, int on);
int fl_start_menu_link_state(const char* app_id);
int fl_app_find(const char* id, FlAppInfo* out);

/* Rota: escolhe o app principal para o tipo e, se houver, uma alternativa
 * disponível. Retorna 0 e preenche ids (string vazia = nenhum). */
typedef struct FlRoute {
  char primary[32];     /* app ideal para o tipo (pode estar "em breve") */
  char fallback[32];    /* app disponível alternativo (ex.: imagens -> PDF) */
  int32_t use_system;   /* 1 = nenhum app FiLume disponível, sugerir sistema */
} FlRoute;
int fl_route(const FlFileInfo* info, FlRoute* out);

/* Abre o app (executável ao lado do FiLume) com os arquivos. */
int fl_launch_app(const char* app_id, const char* const* paths, int32_t count);
int fl_shell_open(const char* path);   /* app padrão do sistema */
int fl_shell_print(const char* path);  /* verbo "print" do sistema */
int fl_shell_reveal(const char* path); /* mostrar na pasta */

/* ---------------------------------------------- configurações / recentes */
char* fl_setting_get(const char* key);            /* NULL se ausente */
int fl_setting_set(const char* key, const char* value);

typedef struct FlRecent {
  char path[1024];
  char app_id[32];
  int64_t when;  /* unix time */
  int32_t kind;
} FlRecent;
int fl_recent_add(const char* path, const char* app_id, int32_t kind);
int fl_recent_count(void);
int fl_recent_get(int index, FlRecent* out);
int fl_recent_clear(void);

/* ------------------------------------------------------------- imagens */
typedef struct FlImage FlImage; /* RGBA8, não pré-multiplicado */

FlImage* fl_image_load(const char* path);
FlImage* fl_image_load_memory(const uint8_t* data, size_t len);
/* Imagens com várias páginas (TIFF/GIF): nº de quadros e carga de um quadro. */
int32_t fl_image_frame_count(const char* path);
FlImage* fl_image_load_frame(const char* path, int32_t frame);
FlImage* fl_image_from_rgba(int32_t w, int32_t h, const uint8_t* rgba);
FlImage* fl_image_clone(const FlImage* img);
void fl_image_free(FlImage* img);
int32_t fl_image_width(const FlImage* img);
int32_t fl_image_height(const FlImage* img);
const uint8_t* fl_image_pixels(const FlImage* img); /* w*h*4 bytes */

/* Operações (retornam nova imagem; a original não é alterada). */
FlImage* fl_image_rotate(const FlImage* img, int32_t quarter_turns_cw);
FlImage* fl_image_flip(const FlImage* img, int32_t horizontal);
FlImage* fl_image_resize_fit(const FlImage* img, int32_t max_w, int32_t max_h);
FlImage* fl_image_crop(const FlImage* img, int32_t x, int32_t y, int32_t w, int32_t h);
/* brightness/contrast em [-100, 100] */
FlImage* fl_image_adjust(const FlImage* img, float brightness, float contrast);
FlImage* fl_image_grayscale(const FlImage* img);
FlImage* fl_image_threshold(const FlImage* img, int32_t threshold);
FlImage* fl_image_invert(const FlImage* img);
FlImage* fl_image_sharpen(const FlImage* img, float amount);

/* Giro por ângulo livre (graus, sentido horário); cantos preenchidos com `fill` (cinza). */
FlImage* fl_image_rotate_free(const FlImage* img, double degrees_cw, uint8_t fill);
/* Inclinação detectada das linhas de texto (graus, horário); 0 se não houver. */
double fl_image_skew_angle(const FlImage* img);
/* Endireita (deskew). `angle_out` (opcional) recebe o ângulo corrigido. */
FlImage* fl_image_deskew(const FlImage* img, double* angle_out);

typedef enum FlImageFormat { FL_FMT_PNG = 0, FL_FMT_JPEG = 1, FL_FMT_BMP = 2 } FlImageFormat;
int fl_image_save(const FlImage* img, const char* path, int32_t format, int32_t jpeg_quality);
/* Mesmo que fl_image_save, em memória (fl_free). */
uint8_t* fl_image_encode(const FlImage* img, int32_t format, int32_t jpeg_quality, size_t* len);

/* ----------------------------------------------------------------- PDF */
typedef struct FlPdf FlPdf;
typedef struct FlPdfWriter FlPdfWriter;

/* Carrega a pdfium (procura pdfium.dll ao lado do exe e no bundle NAPS2). */
int fl_pdf_init(void);
int fl_pdf_available(void);
char* fl_pdf_library_path(void);

FlPdf* fl_pdf_open(const char* path, const char* password);
/* Abre um PDF da memória (os bytes são copiados). */
FlPdf* fl_pdf_open_memory(const uint8_t* data, size_t len, const char* password);
/* Código de erro da pdfium da última abertura falha (4 = senha necessária). */
int32_t fl_pdf_last_error_code(void);
void fl_pdf_close(FlPdf* doc);
int32_t fl_pdf_page_count(const FlPdf* doc);
int fl_pdf_page_size(const FlPdf* doc, int32_t index, double* w_pt, double* h_pt);
/* Renderiza a página cabendo em max_w x max_h (preserva proporção). */
FlImage* fl_pdf_render(const FlPdf* doc, int32_t index, int32_t max_w, int32_t max_h);
FlImage* fl_pdf_render_dpi(const FlPdf* doc, int32_t index, double dpi);

/* Texto da página: caracteres na ordem de leitura, com caixa em coordenadas de
 * exibição normalizadas (0..1, origem no canto superior esquerdo). Caixa -1 =
 * caractere sem posição (quebra de linha). Libere com fl_free. */
typedef struct FlTextChar {
  uint32_t codepoint;
  float x0, y0, x1, y1;
} FlTextChar;
FlTextChar* fl_pdf_page_text(const FlPdf* doc, int32_t index, int32_t* count);

/* Texto com atributos (comparação): tamanho em pt, cor 0xRRGGBBAA, peso e
 * índice da fonte em `fonts` (nomes separados por \n, sem prefixo de
 * subconjunto; -1 = desconhecida). Libere o vetor e `fonts` com fl_free. */
typedef struct FlRichChar {
  uint32_t codepoint;
  float x0, y0, x1, y1;
  float size;
  uint32_t color;
  int32_t weight;
  int32_t font;
} FlRichChar;
FlRichChar* fl_pdf_page_rich_text(const FlPdf* doc, int32_t index, int32_t* count, char** fonts);
/* Objetos não textuais da página: imagem (kind 1), degradê (2), vetor (3),
 * anotação (5); -1 = lista truncada. Caixa normalizada (exibição) e assinatura
 * do conteúdo que não muda quando o objeto só é deslocado. */
typedef struct FlObjBox {
  int32_t kind;
  float x0, y0, x1, y1;
  uint64_t hash;
} FlObjBox;
FlObjBox* fl_pdf_page_objects(const FlPdf* doc, int32_t index, int32_t* count);
/* Renderiza no tamanho exato, sem texto LCD (para comparar pixels). */
FlImage* fl_pdf_render_exact(const FlPdf* doc, int32_t index, int32_t w, int32_t h);

/* ---- Comparação ---- */
/* Impressão digital (hash do conteúdo e recursos) de cada página, via qpdf.
 * Devolve o total de páginas (-1 = erro; "senha" se pedir senha). */
int32_t fl_pdf_page_fingerprints(const char* path, const char* password, uint64_t* out, int32_t max);
/* Diferença de sequências: blocos iguais (iA, iB, len) em ordem; fl_free. */
int32_t* fl_diff_u64(const uint64_t* a, int32_t na, const uint64_t* b, int32_t nb, int32_t* nblocks);
typedef struct FlVisualDiffOptions {
  int32_t tolerance;  /* diferença máxima por canal considerada igual (0..255) */
  int32_t radius;     /* vizinhança tolerada (px) */
  int32_t max_shift;  /* deslocamento global procurado (px; 0 = não procura) */
  int32_t cell;       /* lado da célula de agrupamento (px) */
  int32_t merge_gap;  /* células vazias que ainda unem regiões */
  int32_t min_pixels; /* pixels diferentes mínimos por região */
  const float* ignore_a; int32_t ignore_a_count; /* retângulos x0,y0,x1,y1 normalizados */
  const float* ignore_b; int32_t ignore_b_count;
  int32_t blur;       /* suavização prévia (raio, px): digitalizações */
  int32_t init_dx, init_dy; /* deslocamento inicial de B em relação a A (px) */
} FlVisualDiffOptions;
typedef struct FlDiffRegion {
  float x0, y0, x1, y1; /* normalizados, coordenadas de A */
  int32_t pixels;
  float ink_a, ink_b, ink_both; /* fração da região com tinta em A, B, ambos */
  float delta, lum, chroma;     /* diferença média (máx. canal), de luminância e de croma */
  float structure;              /* correlação das bordas (1 = mesma forma) */
  int32_t move_dx, move_dy;     /* melhor deslocamento local do conteúdo */
  float move_match;             /* fração coincidente com esse deslocamento */
  int32_t cls;                  /* 1 = tinta nos dois lados, 2 = só em A, 3 = só em B */
} FlDiffRegion;
/* `shift` recebe (dx, dy) de B em relação a A. Libere com fl_free. */
FlDiffRegion* fl_image_diff(const FlImage* a, const FlImage* b, const FlVisualDiffOptions* o, int32_t* count, int32_t* shift);
/* Miniatura side×side em cinza (assinatura para alinhar páginas sem texto). */
int fl_image_signature(const FlImage* img, uint8_t* out, int32_t side);

FlPdfWriter* fl_pdf_writer_new(void);
void fl_pdf_writer_free(FlPdfWriter* w);
int fl_pdf_writer_add_page(FlPdfWriter* w, const FlPdf* src, int32_t index, int32_t quarter_turns_cw);
/* Várias páginas da mesma origem numa importação só (sem duplicar recursos compartilhados). */
int fl_pdf_writer_add_pages(FlPdfWriter* w, const FlPdf* src, const int32_t* index, int32_t n, const int32_t* quarter_turns_cw);
/* Reordena: order[k] = índice atual da página que vai para a posição k. */
int fl_pdf_writer_order(FlPdfWriter* w, const int32_t* order, int32_t n);
/* dpi define o tamanho físico da página; jpeg_quality 0 = sem perdas */
int fl_pdf_writer_add_image(FlPdfWriter* w, const FlImage* img, double dpi,
                            int32_t jpeg_quality, int32_t quarter_turns_cw);
/* JPEG já pronto, embutido como está (sem recodificar); width/height do JPEG. */
int fl_pdf_writer_add_jpeg(FlPdfWriter* w, const uint8_t* data, size_t len, int32_t width, int32_t height, double dpi);
int fl_pdf_writer_save(FlPdfWriter* w, const char* path);
int32_t fl_pdf_writer_page_count(const FlPdfWriter* w);

/* ------------------------------------------------- ponte com o NAPS2 */
char* fl_naps2_console_path(void); /* NULL se não encontrado */
typedef struct FlScanOptions {
  char driver[16];     /* wia | twain | escl */
  char device[256];    /* nome (pode ser parcial) */
  char source[16];     /* auto | glass | feeder | duplex */
  char bitdepth[16];   /* color | gray | bw */
  char pagesize[16];   /* a4 | letter | legal */
  int32_t dpi;
  int32_t count;       /* nº de digitalizações */
  int32_t deskew;      /* 1 = endireitar páginas (--deskew) */
} FlScanOptions;

/* Todas bloqueiam; chame em thread de fundo. `output` recebe o log (fl_free). */
int fl_naps2_list_devices(const char* driver, char** output);
int fl_naps2_scan(const FlScanOptions* opt, const char* out_pdf, char** output);
int fl_naps2_ocr(const char* in_pdf, const char* out_pdf, const char* lang, char** output);
int fl_naps2_install(const char* component, char** output);
int fl_naps2_email(const char* in_pdf, const char* attachment_name, char** output);
int fl_naps2_open_gui(void);

/* ------------------------------------- digitalização direta (sem NAPS2) */
/* Motor nativo: WIA (Windows) e um scanner de teste ("fake"). Cada página sai
   do scanner, é processada em paralelo (endireitar, comprimir) e gravada como
   um PDF de uma página em `out_dir`; os JPEG do scanner vão sem recompressão. */
typedef struct FlScanRequest {
  char driver[16];     /* wia | escl | fake */
  char device[512];    /* id ou nome (vazio = o primeiro) */
  char source[16];     /* auto | glass | feeder | duplex */
  char bitdepth[16];   /* color | gray | bw */
  char pagesize[16];   /* a3 | a4 | a5 | b5 | letter | legal | max */
  int32_t dpi;
  int32_t deskew;
  int32_t jpeg_quality; /* 0 = padrão (85) */
  char out_dir[1024];
} FlScanRequest;

typedef struct FlScanPage {
  int32_t index;       /* 0, 1, 2… na ordem do scanner */
  const char* pdf_path;
  int32_t width, height;
  double dpi;
  int32_t passthrough; /* 1 = JPEG do scanner copiado sem recompressão */
  double skew;         /* ângulo corrigido (graus) */
} FlScanPage;

/* page_start(user, index) ao começar cada página; progress(user, index, 0..1);
   page(user, página pronta), sempre na ordem e numa thread de fundo. */
typedef void (*FlScanPageStartFn)(void* user, int32_t index);
typedef void (*FlScanProgressFn)(void* user, int32_t index, float fraction);
typedef void (*FlScanPageFn)(void* user, const FlScanPage* page);
typedef struct FlScanCallbacks {
  void* user;
  FlScanPageStartFn page_start;
  FlScanProgressFn progress;
  FlScanPageFn page;
} FlScanCallbacks;

/* Erros de fl_scan_run (fl_last_error tem a mensagem em português). */
#define FL_SCAN_UNAVAILABLE   -100 /* motor/driver indisponível: use o NAPS2 */
#define FL_SCAN_NOT_FOUND     -101
#define FL_SCAN_FEEDER_EMPTY  -102
#define FL_SCAN_PAPER_JAM     -103
#define FL_SCAN_BUSY          -104
#define FL_SCAN_OFFLINE       -105
#define FL_SCAN_COVER_OPEN    -106
#define FL_SCAN_WARMING_UP    -107
#define FL_SCAN_COMMUNICATION -108
#define FL_SCAN_NO_FEEDER     -109
#define FL_SCAN_NO_DUPLEX     -110
#define FL_SCAN_FAILED        -111

/* Bloqueia até o fim. `cancel` (opcional): ponha 1 para parar. Retorna o nº de
   páginas (>= 0) ou um FL_SCAN_*. Páginas entregues antes de um erro valem. */
int fl_scan_run(const FlScanRequest* req, const FlScanCallbacks* cb, const volatile int32_t* cancel);
/* Dispositivos: linhas "id\tnome" (fl_free). NULL em erro. */
char* fl_scan_devices(const char* driver);

/* --------------------------------- scanners de rede (eSCL/AirScan) pelo IP */
/* `info` = "modelo\nhost:porta/caminho\nrecursos" (fl_free). Bloqueia. */
int fl_escl_probe(const char* host, char** info);
/* source: glass|feeder|duplex; color: color|gray|bw; pagesize: a4|letter|legal|a5.
   `files` = caminhos das páginas recebidas, um por linha (fl_free). Bloqueia. */
int fl_escl_scan(const char* host, const char* source, const char* color, int32_t dpi,
                 const char* pagesize, const char* out_dir, char** files);

/* ------------------------------------------------------------------ impressão */
typedef struct FlPrintSettings {
  int32_t copies;    /* >= 1 */
  int32_t collate;   /* 1 = agrupar cópias */
  int32_t duplex;    /* 0 um lado, 1 borda longa, 2 borda curta */
  int32_t color;     /* 1 colorido, 0 monocromático */
  int32_t landscape; /* orientação da folha */
  int32_t paper;     /* 0 A4, 1 Carta, 2 Ofício (Legal), 3 A5 */
  int32_t dpi;       /* resolução das folhas enviadas */
} FlPrintSettings;

typedef struct FlPrinterCaps {
  int32_t color, duplex, collate, max_copies;
  int32_t papers; /* bit0 A4, bit1 Carta, bit2 Ofício, bit3 A5 */
  int32_t offline;
  char port[128];
  char driver[128];
} FlPrinterCaps;

typedef struct FlPrintJob FlPrintJob;
typedef struct FlRaster FlRaster;

/* Compõe uma folha w×h (branca) com n imagens. rects: 8 inteiros por imagem —
   destino x,y,w,h e recorte x,y,w,h (px da folha). gray=1 converte para cinza. */
FlImage* fl_image_compose(int32_t w, int32_t h, int32_t n, const FlImage* const* imgs, const int32_t* rects,
                          int32_t gray);

/* Impressoras instaladas (Windows): "nome\tpadrão(0|1)" por linha (fl_free). */
char* fl_printers_list(void);
int fl_printer_caps(const char* printer, FlPrinterCaps* caps);
/* Abre as preferências do driver. 1 = OK (out recebe o DEVMODE, fl_free), 0 = cancelado, -1 = erro. */
int fl_print_properties(const char* printer, const uint8_t* in, size_t in_len, uint8_t** out, size_t* out_len);
FlPrintJob* fl_print_begin(const char* printer, const char* doc_name, const FlPrintSettings* s,
                           const uint8_t* devmode, size_t devmode_len);
/* Uma folha (imagem já composta no tamanho do papel). */
int fl_print_page(FlPrintJob* job, const FlImage* sheet);
int fl_print_end(FlPrintJob* job, int32_t abort);

/* IPP (impressoras de rede pelo IP). info = "nome\nhost:porta/caminho\nformatos\ncor(0|1)\n
   frente-e-verso(0|1)\npapéis\nestado" (fl_free). Bloqueia. */
int fl_ipp_probe(const char* host, char** info);
/* Envia um documento já pronto no formato `format` (MIME). info = id do trabalho. Bloqueia. */
int fl_ipp_print(const char* target, const char* doc_name, const char* format, const FlPrintSettings* s,
                 const uint8_t* data, size_t len, char** info);
/* PWG Raster (formato obrigatório do IPP Everywhere). */
FlRaster* fl_raster_new(void);
int fl_raster_add(FlRaster* r, const FlImage* img, int32_t dpi, int32_t color, int32_t duplex);
int fl_raster_take(FlRaster* r, uint8_t** data, size_t* len); /* copia (fl_free); não libera r */
void fl_raster_free(FlRaster* r);

/* ----------------------------------------- compressão de PDF (qpdf + libjpeg) */
typedef struct FlCompressOptions {
  int32_t image_dpi;      /* resolução máxima efetiva das imagens (0 = não reduzir) */
  int32_t jpeg_quality;   /* 5..100 */
  int32_t grayscale;      /* converte imagens coloridas para tons de cinza */
  int32_t bitonal;        /* texto digitalizado vira preto e branco (CCITT G4) */
  int32_t bitonal_dpi;    /* resolução das páginas em preto e branco */
  int32_t strip_metadata; /* remove XMP, miniaturas, PieceInfo e imagens alternativas */
  int32_t strip_tags;     /* remove a estrutura de acessibilidade (tags) */
  int32_t dedupe;         /* une fontes, imagens e perfis repetidos */
} FlCompressOptions;

typedef struct FlCompressStats {
  int64_t in_bytes;
  int64_t out_bytes;
  int32_t images_total;
  int32_t images_changed;
  int32_t images_bitonal;
  int32_t duplicates_removed;
  int32_t kept_original; /* 1 = nada a ganhar; o arquivo original foi mantido */
} FlCompressStats;

/* stage: 0 abrindo · 1 analisando páginas (a/b) · 2 imagens (a/b) · 3 gravando (a %) · 4 pronto */
typedef void (*FlCompressProgress)(void* user, float fraction, int32_t stage, int32_t a, int32_t b);

/* level: 0 leve · 1 equilibrada · 2 alta · 3 extrema */
void fl_compress_defaults(int32_t level, FlCompressOptions* out);
/* Comprime `in` em `out` (caminhos UTF-8). Nunca produz arquivo maior que o original. */
int fl_pdf_compress(const char* in, const char* out, const char* password, const FlCompressOptions* opts,
                    FlCompressStats* stats, FlCompressProgress progress, void* user);

/* ----------------------------------------- mesclar PDFs (qpdf) */
typedef struct FlMergeInput {
  const char* path;      /* UTF-8 */
  const char* password;  /* NULL se não houver */
  const int32_t* pages;  /* índices (base 0) na ordem desejada; NULL = todas */
  int32_t page_count;
  const char* title;     /* marcador do arquivo (NULL = nome do arquivo) */
} FlMergeInput;

typedef struct FlMergeOptions {
  int32_t bookmark_per_file; /* um marcador por arquivo */
  int32_t keep_bookmarks;    /* mantém os marcadores de cada arquivo */
  int32_t keep_forms;        /* mantém campos de formulário (renomeia se colidirem) */
  int32_t blank_after_odd;   /* página em branco após arquivos com nº ímpar de páginas */
} FlMergeOptions;

typedef struct FlMergeStats {
  int64_t out_bytes;
  int32_t files;
  int32_t pages;
  int32_t blank_pages;
  int32_t bookmarks;
  int32_t fields;
} FlMergeStats;

/* stage (mesmo callback da compressão): 0 abrindo arquivo a/b · 2 página a/b · 3 gravando a % · 4 pronto */
int fl_pdf_merge(const FlMergeInput* inputs, int32_t n, const char* out, const FlMergeOptions* opts,
                 FlMergeStats* stats, FlCompressProgress progress, void* user);

/* ----------------------------------------- dividir PDF (qpdf, mesmas regras do PDFsam/Sejda) */
enum {
  FL_SPLIT_EVERY_PAGE = 0, /* após cada página */
  FL_SPLIT_EVEN = 1,       /* após as páginas pares */
  FL_SPLIT_ODD = 2,        /* após as páginas ímpares */
  FL_SPLIT_AFTER = 3,      /* após as páginas listadas (base 1) */
  FL_SPLIT_EVERY_N = 4,    /* a cada N páginas */
  FL_SPLIT_BOOKMARKS = 5,  /* antes de cada marcador do nível escolhido */
  FL_SPLIT_SIZE = 6        /* partes de até N bytes */
};

typedef struct FlSplitOptions {
  int32_t mode;
  const int32_t* after; /* FL_SPLIT_AFTER: páginas (base 1) */
  int32_t after_count;
  int32_t every;          /* FL_SPLIT_EVERY_N */
  int32_t level;          /* FL_SPLIT_BOOKMARKS: 1 = nível superior */
  const char* regex;      /* FL_SPLIT_BOOKMARKS: título deve casar por inteiro (NULL/"" = qualquer) */
  int64_t max_bytes;      /* FL_SPLIT_SIZE */
  const char* name_pattern; /* prefixo/modelo de nome (variáveis [CURRENTPAGE] etc.) */
  int32_t compression;    /* 0 comprimir · 1 neutro (mantém) · 2 descomprimir */
  int32_t pdf_version;    /* 0 = igual ao original; 14 = 1.4 … 17 = 1.7, 20 = 2.0 */
  int32_t discard_bookmarks;
  int32_t keep_forms;
  int32_t overwrite;      /* 0: falha se algum arquivo de destino já existir */
  int32_t dry_run;        /* 1: só planeja (nomes e páginas), não grava nada */
} FlSplitOptions;

typedef struct FlSplitStats {
  int64_t out_bytes;
  int32_t files;
  int32_t pages;      /* total de páginas do original */
  int32_t bookmarks;  /* marcadores mantidos (soma das partes) */
  int32_t fields;     /* campos de formulário mantidos (soma das partes) */
} FlSplitStats;

/* Chamado para cada parte, na ordem: nome do arquivo (UTF-8, sem pasta), páginas
 * (base 1, inclusivas) e tamanho em bytes (0 no dry_run). */
typedef void (*FlSplitPart)(void* user, const char* name, int32_t first, int32_t last, int64_t bytes);

/* Divide `in` em arquivos dentro de `out_dir`.
 * stage: 0 abrindo · 1 planejando · 2 parte a/b · 3 gravando · 4 pronto */
int fl_pdf_split(const char* in, const char* password, const char* out_dir, const FlSplitOptions* opts,
                 FlSplitStats* stats, FlCompressProgress progress, FlSplitPart part, void* user);

/* Quantos marcadores com destino há em cada nível (counts[0] = nível 1).
 * Retorna o nº de níveis (pode ser > max), ou -1 em erro. */
int32_t fl_pdf_bookmark_levels(const char* in, const char* password, int32_t* counts, int32_t max);

/* Gera um nome de arquivo pelas regras do Sejda (para pré-visualização na interface).
 * Retorna o comprimento (sem o NUL); escreve no máximo cap-1 bytes. */
int32_t fl_split_name(const char* pattern, const char* original_name, int32_t page, int32_t file_number,
                      const char* bookmark, int32_t total_files, char* out, int32_t cap);

/* ----------------------------------------- proteger PDF (qpdf) */
enum { FL_CRYPT_AES256 = 0, FL_CRYPT_AES128 = 1, FL_CRYPT_RC4_128 = 2, FL_CRYPT_OTHER = 3 };
enum { FL_PRINT_NONE = 0, FL_PRINT_LOW = 1, FL_PRINT_HIGH = 2 };

typedef struct FlPermissions {
  int32_t print;          /* FL_PRINT_* */
  int32_t copy;           /* copiar texto e imagens */
  int32_t modify;         /* editar o conteúdo */
  int32_t annotate;       /* comentários (anotações) e campos */
  int32_t fill_forms;     /* preencher formulários */
  int32_t assemble;       /* inserir, girar, excluir páginas */
  int32_t accessibility;  /* leitores de tela */
} FlPermissions;

typedef struct FlProtectOptions {
  const char* user_password;  /* senha para abrir (UTF-8); NULL/"" = abre sem senha */
  const char* owner_password; /* senha de permissões; NULL/"" = igual à senha para abrir */
  int32_t algorithm;          /* FL_CRYPT_AES256 | FL_CRYPT_AES128 | FL_CRYPT_RC4_128 */
  FlPermissions perms;
  int32_t encrypt_metadata;
} FlProtectOptions;

typedef struct FlSecurityInfo {
  int32_t encrypted;
  int32_t revision;          /* R do dicionário /Encrypt */
  int32_t algorithm;         /* FL_CRYPT_* */
  int32_t key_bits;
  int32_t needs_password;    /* pede senha para abrir */
  int32_t owner;             /* aberto com a senha de permissões (ou sem restrições) */
  int32_t restricted;        /* alguma permissão negada */
  FlPermissions perms;
  int32_t encrypt_metadata;
  int32_t pages;
} FlSecurityInfo;

/* Estado de segurança. Retorna 1; 0 em erro (fl_last_error; senha errada/ausente
 * gera a mensagem "senha"). */
int fl_pdf_security_info(const char* in, const char* password, FlSecurityInfo* out);
/* Grava `out` criptografado. Se `in` já for protegido com restrições, `password`
 * precisa ser a senha de permissões. stage: 0 abrindo · 3 gravando (a %) · 4 pronto */
int fl_pdf_protect(const char* in, const char* password, const char* out, const FlProtectOptions* opts,
                   FlCompressProgress progress, void* user);
/* Grava `out` sem criptografia (exige a senha de permissões se houver restrições). */
int fl_pdf_unprotect(const char* in, const char* password, const char* out, FlCompressProgress progress, void* user);
/* Bytes aleatórios criptograficamente seguros. */
void fl_random_bytes(uint8_t* out, int32_t n);

/* ----------------------------------------------------------------- tarjar */
/* Área em coordenadas do PDF (pontos, espaço do usuário da página, sem /Rotate). */
typedef struct FlRedactRect {
  int32_t page; /* índice 0.. */
  float x0, y0, x1, y1;
} FlRedactRect;

enum { FL_REDACT_SOLID = 0, FL_REDACT_HATCH = 1, FL_REDACT_CROSS = 2 };

typedef struct FlRedactOptions {
  const FlRedactRect* rects;
  int32_t rect_count;
  uint32_t fill_rgb; /* 0xRRGGBB */
  uint32_t ink_rgb;  /* linhas, contorno e rótulo */
  int32_t pattern;   /* FL_REDACT_* */
  int32_t border;
  const char* label; /* UTF-8; NULL/"" = sem rótulo */
  const char* const* terms; /* substituídos por ███ em marcadores, metadados e comentários */
  int32_t term_count;
  int32_t remove_vectors;   /* remove desenhos que só tocam a área */
  int32_t remove_metadata;
  int32_t remove_attachments;
  int32_t remove_javascript;
  int32_t remove_annotations;
  int32_t remove_forms;
  int32_t remove_bookmarks;
  int32_t remove_structure;
} FlRedactOptions;

typedef struct FlRedactStats {
  int32_t pages, rects, glyphs, text_ops, images_edited, images_removed, paths_removed, annots_removed,
      fields_removed, items_scrubbed;
} FlRedactStats;

/* Remove o conteúdo sob as áreas e desenha as tarjas. stage: 2 páginas (a/b) ·
 * 3 gravando · 4 pronto. Saída sem criptografia e sem revisões anteriores. */
int fl_pdf_redact(const char* in, const char* password, const char* out, const FlRedactOptions* opts,
                  FlRedactStats* stats, FlCompressProgress progress, void* user);
/* Coordenadas normalizadas (0..1) da página exibida (com /Rotate) -> pontos do PDF. */
int fl_pdf_display_to_page(const FlPdf* doc, int32_t index, float nx, float ny, double* x, double* y);

/* ---- Extrair: elementos da página para copiar/salvar ----
 * Trecho em coordenadas de exibição normalizadas (0..1, y para baixo).
 * Sem FL_SCENE_AREA entram os objetos contidos no trecho (com folga de 1,5 pt);
 * com FL_SCENE_AREA entram os que tocam o trecho, recortados na borda. */
#define FL_SCENE_PATHS 1
#define FL_SCENE_IMAGES 2
#define FL_SCENE_TEXT 4
#define FL_SCENE_AREA 8
typedef struct FlScene FlScene;
FlScene* fl_pdf_scene(const FlPdf* doc, int32_t index, float x0, float y0, float x1, float y1, int32_t flags);
void fl_scene_free(FlScene* s);
int32_t fl_scene_count(const FlScene* s, int32_t kind); /* kind: -1 todos, 0 caminhos, 1 textos, 2 imagens */
/* Motivos (uma linha cada) quando a cena não reproduz a página exatamente; liberar com fl_free. */
char* fl_scene_notes(const FlScene* s, int32_t* unsupported);
uint8_t* fl_scene_svg(const FlScene* s, size_t* len); /* liberar com fl_free */
uint8_t* fl_scene_emf(const FlScene* s, size_t* len);
char* fl_scene_text(const FlScene* s);
/* PDF só com o trecho (mesmos critérios de fl_pdf_scene), vetorial. Liberar com fl_free. */
uint8_t* fl_pdf_extract_pdf(const FlPdf* doc, int32_t index, float x0, float y0, float x1, float y1, int32_t flags,
                            size_t* len);

typedef struct FlPdfImageInfo {
  float x0, y0, x1, y1; /* exibição normalizada */
  int32_t pixel_w, pixel_h;
  int32_t index;        /* ordem de desenho na página */
  int32_t jpeg;         /* 1: os bytes originais são um JPEG que pode ser salvo como está */
  uint64_t hash;        /* igual para a mesma imagem repetida */
} FlPdfImageInfo;
FlPdfImageInfo* fl_pdf_page_images(const FlPdf* doc, int32_t index, int32_t* count);
/* Arquivo pronto para salvar: JPEG original (is_jpeg = 1) ou PNG com transparência. */
uint8_t* fl_pdf_image_data(const FlPdf* doc, int32_t index, int32_t image, int32_t* is_jpeg, size_t* len);
/* Pixels na resolução própria da imagem, com máscara aplicada. */
FlImage* fl_pdf_image_pixels(const FlPdf* doc, int32_t index, int32_t image);
#define FL_REGION_NO_ANNOTS 1
#define FL_REGION_TRANSPARENT 2
FlImage* fl_pdf_render_region(const FlPdf* doc, int32_t index, float x0, float y0, float x1, float y1, double dpi,
                              int32_t flags);

/* ------------------------------------- área de transferência com vários formatos */
/* format: "text" (UTF-8), "rtf", "html" (já em CF_HTML), "png" (também vira DIBV5 e
 * DIB sobre branco), "emf" (CF_ENHMETAFILE), "svg" (image/svg+xml), "files"
 * (caminhos UTF-8, um por linha: CF_HDROP para colar no Explorador) ou o nome de
 * um formato registrado qualquer (bytes como estão). */
typedef struct FlClipItem {
  const char* format;
  const uint8_t* data;
  size_t len;
} FlClipItem;
/* Esvazia e grava todos de uma vez. Retorna quantos entraram (>0); -12 fora do Windows. */
int fl_clipboard_set(const FlClipItem* items, int32_t n);
/* Arrasta os formatos para outro programa (Windows, OLE). Bloqueia até
 * soltar. 1 = solto num programa, 0 = cancelado, <0 = erro. */
int fl_drag_start(const FlClipItem* items, int32_t n);
/* Bytes que seriam gravados (para testes): kind "utf16", "hdrop", "dibv5", "dib". fl_free. */
uint8_t* fl_clip_build(const char* kind, const uint8_t* data, size_t len, size_t* out_len);

/* ----------------------------------------- janela sem barra de título (Windows) */
int32_t fl_win_build(void); /* build do Windows (0 em outros sistemas) */
/* Instala o tratamento de bordas/Snap Layouts numa janela sem decoração. */
int fl_win_chrome_attach(void* hwnd);
/* kind: 0 sólido, 1 Mica, 2 Mica alternativo, 3 Acrílico. Retorna 1 se aplicado. */
int fl_win_chrome_backdrop(void* hwnd, int32_t kind, int32_t dark);
/* Retângulo do botão maximizar (px do cliente) para os Snap Layouts; w=0 desativa. */
void fl_win_chrome_set_maxbutton(void* hwnd, int32_t x, int32_t y, int32_t w, int32_t h);
/* bit0 mouse sobre maximizar, bit1 pressionado, bit2 maximizada. */
int32_t fl_win_chrome_state(void* hwnd);
/* 0 minimizar, 1 maximizar/restaurar, 2 fechar. */
void fl_win_chrome_command(void* hwnd, int32_t cmd);
/* Cor de destaque do Windows: 0x01RRGGBB, ou 0 se indisponível. */
uint32_t fl_win_accent_color(void);

/* Associação de arquivos (Windows, usuário atual). ext = ".pdf".
 * icon_id = recurso de ícone do executável para os arquivos desse formato
 * (se não existir, usa o recurso 2 e depois o ícone do app). */
int fl_assoc_register(const char* ext, const char* progid, const char* app_name, const char* exe_path,
                      const char* type_name, const char* description, int icon_id);
int fl_assoc_unregister(const char* ext, const char* progid, const char* app_name, const char* exe_path);
/* bit0 registrado · bit1 é o app padrão · bit2 o registro aponta para exe_path
 * · bit3 o ícone do tipo gravado é o atual · bit4 o padrão foi escolhido pelo
 * "Abrir com > Procurar" (Applications\exe: o Explorador mostra o ícone do app)
 * · bit5 a miniatura está trocada pelo ícone do formato */
int fl_assoc_state(const char* ext, const char* progid, const char* exe_path, int icon_id);
/* Miniaturas no Explorador para `ext` (e o ProgID do app): show_frame = 0 troca
 * a miniatura do quadro pelo ícone do formato; 1 desfaz. Devolve 1 se mudou. */
int fl_assoc_thumbnails(const char* ext, const char* progid, int show_frame);
/* Abre Configurações > Aplicativos padrão (na página do app, se suportado). */
int fl_assoc_open_settings(const char* app_name);
/* Item no menu de contexto do Explorador (HKCU, sem administrador) para as
 * extensões em `exts` (".mp4;.jpg;..."). on = 0 remove. */
int fl_shell_verb_set(const char* exts, const char* verb, const char* label, const char* exe_path, int on);
/* 0 ausente · 1 aponta para outro executável · 2 aponta para exe_path */
int fl_shell_verb_state(const char* ext, const char* verb, const char* exe_path);

/* ------------------------------------------------------------ editor de texto
 * Sessão de edição (qpdf). Textos em TSV, um registro por linha; campos de
 * texto escapam \t, \n e \\. Coordenadas normalizadas 0..1 da página como é
 * exibida (CropBox + /Rotate), y para baixo.
 *   fl_edit_blocks: "P larg alt rot assinado formularios erro",
 *     "B id u0 v0 u1 v1 editável motivo alinh entrelinha recuo nosso",
 *     "R família negrito itálico sublinhado tamanho RRGGBB fonte texto".
 *   fl_edit_apply: spec = "A alinh entrelinha recuo" + linhas "R ..." (fonte = "-"
 *     para nenhuma). Devolve "K caixa", "C i linha caixa" por caractere,
 *     "L i de até caixa", "D caixa alterada", "W aviso"; `pdf` recebe a página
 *     (PDF de 1 página) com o resultado. commit=0 só simula. */
typedef struct FlEdit FlEdit;
FlEdit* fl_edit_open(const char* path, const char* password);
void fl_edit_close(FlEdit* e);
int32_t fl_edit_page_count(FlEdit* e);
char* fl_edit_blocks(FlEdit* e, int32_t page);
char* fl_edit_apply(FlEdit* e, int32_t page, int32_t block, const char* spec, int32_t commit, uint8_t** pdf,
                    size_t* pdf_len);
/* Desfaz/refaz a última edição; devolve a página alterada ou -1. */
/* Preenche um campo de formulário (anotação `annot` da página); caixa de seleção: "1"/"0". 1 = ok. */
int32_t fl_edit_set_field(FlEdit* e, int32_t page, int32_t annot, const char* value);
int32_t fl_edit_undo(FlEdit* e);
int32_t fl_edit_redo(FlEdit* e);
/* Passos para desfazer (retorno) e refazer (`redo`). */
int32_t fl_edit_history(FlEdit* e, int32_t* redo);
uint8_t* fl_edit_page_pdf(FlEdit* e, int32_t page, size_t* len);
int32_t fl_edit_save(FlEdit* e, const char* path);
/* Famílias de fontes embutíveis instaladas, uma por linha. */
char* fl_edit_font_families(void);

/* ------------------------------------------------- objetos (imagens, desenhos, formas)
 * fl_edit_objects: uma linha por objeto, na ordem de desenho (o último fica por cima):
 *   "O id tipo u0 v0 u1 v1 (caixa visível, normalizada)
 *    qx0 qy0 qx1 qy1 qx2 qy2 qx3 qy3 (cantos da moldura: sup.esq, sup.dir, inf.dir, inf.esq)
 *    cx cy larg alt giro espelhado (moldura em pontos da tela, y para baixo; giro em graus, horário)
 *    alfa cl cb cr ct (recorte, frações) modo brilho contraste borda cor_borda
 *    preench contorno espessura tracejado forma px_larg px_alt nosso motivo"
 *   tipo: imagem, desenho, grupo, forma. Cores RRGGBB ou "-".
 * fl_edit_object: spec com uma instrução por linha (campos separados por tab):
 *   "F cx cy larg alt giro espelhado" · "C cl cb cr ct" · "A alfa" · "M normal|cinza|sepia|pb" ·
 *   "L brilho contraste" (-1..1) · "B larg RRGGBB" (larg 0 tira a borda) · "P RRGGBB|-|=" ·
 *   "S RRGGBB|-|=" ("=" volta à cor original) · "W espessura" · "D 0|1" (tracejado) ·
 *   "Z frente|tras" · "X" (excluir) · "I caminho" (trocar a imagem) · "0" (redefinir).
 *   Devolve o novo id do objeto, -1 se excluído, -2 em erro (fl_last_error).
 * fl_edit_insert: "image\tcaminho\tcx\tcy\tlarg\talt" · "shape\ttipo\tcx\tcy\tlarg\talt"
 *   (rect, rrect, ellipse, line, arrow, triangle) · "text\tcx\tcy\tlarg". Medidas em pontos da
 *   tela (0 = padrão). Devolve o id do objeto (ou, para "text", o índice do parágrafo). */
char* fl_edit_objects(FlEdit* e, int32_t page);
int32_t fl_edit_object(FlEdit* e, int32_t page, int32_t id, const char* spec);
/* Áreas da página mudadas por refazer parágrafos por dentro (caixa de texto,
 * disposição do texto), em linhas "D\tx0\ty0\tx1\ty1" (frações da página). */
char* fl_edit_take_dirty(FlEdit* e, int32_t page);
/* Fluxo entre páginas (fase 4.3): com a chave ligada, o texto que passa do fim
 * do corpo vai para o topo da página seguinte (em cascata; página nova se
 * preciso). fl_edit_flow_available: 1 se o documento tem estrutura de
 * documento (corpo de uma coluna, sem formulário). fl_edit_take_flow: eventos
 * desde a última chamada, um por linha: "P\tpág" (página mudou; ver
 * fl_edit_take_dirty), "N\tpág" (página criada nessa posição), "X\tpág"
 * (página removida), "W\taviso". */
int32_t fl_edit_set_flow(FlEdit* e, int32_t on);
int32_t fl_edit_flow_available(FlEdit* e);
char* fl_edit_take_flow(FlEdit* e);
int32_t fl_edit_insert(FlEdit* e, int32_t page, const char* spec);
/* Copia o objeto para dest_page, deslocado (dx, dy) pontos da tela. Devolve o id da cópia. */
int32_t fl_edit_object_copy(FlEdit* e, int32_t page, int32_t id, int32_t dest_page, double dx, double dy);

/* ------------------------------------------------- preencher e destacar (edit_annot.inl)
 * Sessão sobre um PDF: campos de formulário e anotações.
 * fl_annot_info, uma linha por item (tabs; textos com \\t \\n \\\\):
 *   "D assinado xfa só_xfa cálculos formulário_refeito"
 *   "C pág" (página que muda de aparência sem as marcas do FiPDF)
 *   "M pág marca" (marca do FiPDF já existente no arquivo; sai da página e volta em fl_annot_save)
 *   "F id pág u0 v0 u1 v1 tipo nome rótulo valor opções(\\x1f; gravado\\x1emostrado) ligado só_leitura flags máx tam"
 *   "N id pág u0 v0 u1 v1 subtipo texto" (anotação de outro programa, que pode ser excluída)
 * marca: "tipo cor espessura alfa preench|- fonte texto pontos" — ver struct Mark.
 * fl_annot_set_field: devolve "C pág" das páginas mudadas; NULL em erro.
 * fl_annot_hide: exclui (1) ou devolve (0) uma anotação; retorna a página ou -1.
 * fl_annot_save: marks = linhas "pág marca"; flatten = grava tudo como desenho da
 *   página. warn recebe os caracteres sem fonte. A sessão continua utilizável. */
typedef struct FlAnnot FlAnnot;
FlAnnot* fl_annot_open(const char* path, const char* password);
void fl_annot_close(FlAnnot* a);
char* fl_annot_info(FlAnnot* a);
char* fl_annot_set_field(FlAnnot* a, int32_t id, const char* value);
int32_t fl_annot_hide(FlAnnot* a, int32_t id, int32_t hidden);
uint8_t* fl_annot_page_pdf(FlAnnot* a, int32_t page, const char* marks, size_t* len);
int32_t fl_annot_save(FlAnnot* a, const char* path, const char* marks, int32_t flatten, char** warn);
char* fl_annot_font(const char* font);
/* Páginas copiadas entre PDFs perdem o /AcroForm: refaz (1), nada a fazer (0) ou erro (-1). */
int32_t fl_pdf_fix_forms(const char* path);
/* Tipo de formulário do PDF aberto: 0 nenhum, 1 AcroForm, 2-3 XFA. */
int32_t fl_pdf_form_type(const FlPdf* doc);

/* ---------------------------------------------------------------- vídeo (FiPlay)
 * Motor libmpv carregado em tempo de execução (engines/mpv/libmpv-2.dll).
 * fl_video_engine: 0 se o motor está disponível (caminho em *path, fl_free).
 * fl_video_create: opções extras "chave=valor" por linha (pode ser NULL).
 * O estado é um retrato mantido por uma thread de eventos; o quadro é
 * desenhado por outra thread no tamanho dado por fl_video_set_target.
 * fl_video_frame: copia o quadro RGBA (linhas de w*4 bytes) se for mais novo
 * que `have`; devolve o número do quadro atual. Com dst NULL só informa w/h.
 * A função de aviso é chamada (de outras threads) quando há quadro ou estado novo. */
typedef struct FlVideo FlVideo;
typedef void (*FlVideoWake)(void* ud);
typedef struct FlVideoState {
  double pos, duration, volume, speed, cache_end;
  int32_t paused, eof, idle, mute, seeking, buffering;
  int32_t width, height; /* tamanho de exibição (já com a proporção) */
  int32_t has_video, has_audio, playlist_pos;
  uint32_t file_serial;   /* +1 a cada arquivo carregado */
  uint32_t end_serial;    /* +1 a cada arquivo encerrado */
  int32_t end_reason;     /* 0 fim, 2 parado, 4 erro (mpv_end_file_reason) */
  uint32_t tracks_serial; /* +1 quando faixas, legendas ou capítulos mudam */
  char error[256];
} FlVideoState;
int fl_video_engine(char** path);
FlVideo* fl_video_create(const char* options);
void fl_video_destroy(FlVideo* v);
void fl_video_set_wakeup(FlVideo* v, FlVideoWake cb, void* ud);
int fl_video_command(FlVideo* v, const char* const* args); /* terminado em NULL */
int fl_video_set(FlVideo* v, const char* name, const char* value);
char* fl_video_get(FlVideo* v, const char* name);
int fl_video_get_double(FlVideo* v, const char* name, double* out);
void fl_video_state(FlVideo* v, FlVideoState* out);
void fl_video_set_target(FlVideo* v, int32_t w, int32_t h);
void fl_video_redraw(FlVideo* v);
uint64_t fl_video_frame(FlVideo* v, uint64_t have, uint8_t* dst, size_t cap, int32_t* w, int32_t* h);

/* ------------------------------------------------------------ fala → texto
 * Reconhecimento de fala local (whisper.cpp em engines/whisper, carregado só
 * quando usado). Lê o áudio de qualquer arquivo que o libmpv abra. */
typedef struct FlSpeechOptions {
  const char* model_path;      /* modelo ggml do whisper */
  const char* vad_model_path;  /* Silero VAD (ggml); NULL = sem detecção de fala */
  const char* language;        /* "auto", "pt", "en"... */
  const char* initial_prompt;  /* texto de contexto (estilo/pontuação/nomes); pode ser NULL */
  int32_t translate;           /* 1 = traduz para inglês */
  int32_t threads;             /* 0 = automático */
  int32_t beam_size;           /* <= 1: gulosa (best-of 5); 5: busca em feixe (mais precisa) */
  int32_t alignment_heads;     /* whisper_alignment_heads_preset do modelo (DTW); 0 = sem DTW */
  int32_t audio_track;         /* id da faixa de áudio no mpv; 0 = a padrão */
  int32_t use_gpu;
  double start, end;           /* trecho em segundos (0, 0 = o arquivo todo) */
} FlSpeechOptions;

typedef struct FlSpeechWord {
  const char* text;            /* UTF-8, com o espaço inicial (se houver) */
  double start, end;           /* segundos no arquivo original */
  float prob;                  /* confiança média dos tokens (0..1) */
} FlSpeechWord;

typedef struct FlSpeechSegment {
  const char* text;
  double start, end;
  float prob;
  float no_speech_prob;
  int32_t n_words;
  const FlSpeechWord* words;   /* válidos só durante o callback */
} FlSpeechSegment;

typedef struct FlSpeechResult {
  double duration;             /* duração do áudio lido (s) */
  char language[16];           /* idioma usado/detectado */
} FlSpeechResult;

enum { FL_SPEECH_DECODE = 0, FL_SPEECH_DETECT = 1, FL_SPEECH_LOAD = 2, FL_SPEECH_TRANSCRIBE = 3 };
/* Retorne 0 para cancelar. */
typedef int32_t (*FlSpeechProgress)(void* user, int32_t stage, double fraction);
typedef void (*FlSpeechSegmentCb)(void* user, const FlSpeechSegment* seg);

int fl_speech_available(void);
/* Pasta e versão do motor (fl_free), ou NULL com fl_last_error. */
char* fl_speech_engine(void);
/* 0 ok · 1 cancelado · < 0 erro (fl_last_error). Bloqueia: chame numa thread. */
int fl_speech_transcribe(const char* media, const FlSpeechOptions* opts, FlSpeechProgress progress,
                         FlSpeechSegmentCb on_segment, void* user, FlSpeechResult* result);

/* ------------------------------------------------------------ download
 * HTTPS com retomada (arquivo .part) e conferência SHA-256 (hex; NULL = não
 * confere). total = 0 quando desconhecido. Retorne 0 para cancelar.
 * 0 ok · 1 cancelado · < 0 erro (fl_last_error; -5 = soma não confere). */
typedef int32_t (*FlDownloadProgress)(void* user, uint64_t done, uint64_t total);
/* SHA-256 (hex, fl_free) de um arquivo, ou NULL. */
char* fl_sha256_file(const char* path);
int fl_download(const char* url, const char* dest, const char* sha256, FlDownloadProgress progress, void* user);


/* ------------------------------------------------------------ dividir vídeo
 * FFmpeg (engines/ffmpeg, com x264/x265) carregado só quando usado.
 * Tempos em microssegundos contados do início do arquivo (o tempo do player).
 * Corte exato: só os quadros nas bordas de cada corte são recodificados (até
 * um GOP de cada lado); o resto é copiado sem perda. */
enum {
  FL_VSPLIT_AUDIO = 0, /* sem vídeo: corta áudio/legendas (precisão de um pacote de áudio) */
  FL_VSPLIT_SMART = 1, /* H.264/HEVC: recodifica só as bordas */
  FL_VSPLIT_INTRA = 2, /* todos os quadros são chave: cópia exata */
  FL_VSPLIT_FULL = 3   /* outros codecs: a parte é recodificada inteira (H.264) */
};
typedef struct FlVSplitInfo {
  int64_t duration_us;
  int64_t bytes;
  int32_t has_video, width, height;
  double fps;
  int32_t method;        /* FL_VSPLIT_* (corte exato) */
  int32_t reorder;       /* tem quadros B */
  double key_interval;   /* segundos entre quadros-chave (do início do vídeo); 0 = desconhecido */
  char vcodec[32];
  char container[48];
  char ext_exact[8];     /* extensão das partes no corte exato */
  char ext_fast[8];      /* … no corte nos quadros-chave */
  int32_t audio_tracks, subtitle_tracks, chapters;
} FlVSplitInfo;

typedef struct FlVSplitPart {
  int64_t start_us, end_us; /* end_us < 0: até o fim */
  const char* name;         /* nome do arquivo (UTF-8, com extensão) */
} FlVSplitPart;

typedef struct FlVSplitOptions {
  int32_t keyframes; /* 1: só cópia, cortes já nos quadros-chave (fl_vsplit_snap) */
  int32_t overwrite;
} FlVSplitOptions;

typedef struct FlVSplitResult {
  int64_t bytes;
  int32_t frames_copied, frames_encoded;
} FlVSplitResult;

/* Retorne 0 para cancelar. fraction: do trabalho todo. */
typedef int32_t (*FlVSplitProgress)(void* user, int32_t part, double fraction);
typedef void (*FlVSplitDone)(void* user, int32_t part, const FlVSplitResult* r);

/* 0 se o motor está disponível (*where = pasta, fl_free). */
int fl_vsplit_engine(char** where);
int fl_vsplit_probe(const char* path, FlVSplitInfo* info);
/* "início\tfim\ttítulo\n" por capítulo (µs); fl_free. */
char* fl_vsplit_chapters(const char* path);
/* Quadro-chave mais próximo de cada tempo. */
int fl_vsplit_snap(const char* path, const int64_t* times, int32_t n, int64_t* out);
/* Início (µs) do quadro exibido no instante t: o de maior tempo <= t. */
int fl_vsplit_frame_at(const char* path, int64_t t_us, int64_t* out_us);
/* Pares (tempo µs, posição em bytes) nos quadros-chave + (duração, tamanho) no fim; fl_free.
 * Usa o índice do contêiner quando há; senão lê o arquivo (progresso, 0 = cancelar). */
int fl_vsplit_profile(const char* path, int64_t** pairs, int32_t* count, FlVSplitProgress progress, void* user);
/* 0 ok · 1 cancelado · -2 arquivo já existe · < 0 erro (fl_last_error). Bloqueia. */
int fl_vsplit_run(const char* in, const char* out_dir, const FlVSplitPart* parts, int32_t n, const FlVSplitOptions* opts,
                  FlVSplitProgress progress, FlVSplitDone done, void* user);

/* ------------------------------------------------------------------
 * Comprimir vídeo (FiPlay): recodifica em H.264 ou H.265 (x264/x265),
 * por qualidade (CRF) ou para um tamanho (2 passagens), com redução de
 * resolução e de quadros por segundo opcionais. Mesmo motor do Dividir.
 * ------------------------------------------------------------------ */
typedef struct FlVCompressOptions {
  int32_t codec;        /* 0 H.264 · 1 H.265 */
  int32_t mode;         /* 0 qualidade (crf) · 1 tamanho final (target_bytes, 2 passagens) */
  int32_t crf;          /* modo 0: 0..51 (menor = melhor) */
  int64_t target_bytes; /* modo 1 */
  int32_t max_height;   /* 0 = mantém; limite do lado menor (720 = "720p", deitado ou em pé) */
  int32_t max_fps;      /* 0 = mantém; ex.: 30 (quadros a mais são descartados) */
  int32_t speed;        /* 0 rápida · 1 normal · 2 lenta (arquivo um pouco menor) */
  int32_t audio_kbps;   /* 0 manter (copia se couber; senão AAC) · > 0 AAC (estéreo) · < 0 sem áudio */
  int32_t overwrite;
  int32_t level;        /* modo 0: nível da interface (0 Alta … 3 Mínima) ou -1. Com nível, a taxa
                           de bits tem teto (pela resolução e pelo vídeo original), Compacta e
                           Mínima reduzem ruído e áudio "manter" acima de 128/96 kbps vira AAC */
} FlVCompressOptions;

typedef struct FlVCompressResult {
  int64_t bytes, in_bytes;
  int32_t width, height;   /* do vídeo gravado */
  int32_t audio_copied;    /* faixas de áudio copiadas sem recodificar */
  int32_t audio_encoded;
} FlVCompressResult;

/* 0 se o motor tem o que o Comprimir precisa (x264, x265, AAC). */
int fl_vcompress_engine(void);
/* Extensão recomendada para a saída ("mp4" ou "mkv", quando há legendas que o MP4 não guarda). */
int fl_vcompress_ext(const char* path, char* out, int32_t cap);
/* Tamanho estimado (bytes), codificando trechos curtos do vídeo. Progresso: part = 0. */
int fl_vcompress_estimate(const char* path, const FlVCompressOptions* opts, int64_t* bytes, FlVSplitProgress progress,
                          void* user);
/* 0 ok · 1 cancelado · -2 arquivo já existe · < 0 erro. Bloqueia. Progresso: part = passagem (0 ou 1). */
int fl_vcompress_run(const char* in, const char* out, const FlVCompressOptions* opts, FlVSplitProgress progress, void* user,
                     FlVCompressResult* res);


/* ------------------------------------------------------------------
 * Editor de vídeo (FiMotion): leitura de quadros e áudio em qualquer
 * instante, gravação de quadros RGBA + PCM e saída de som da prévia.
 * Usa o mesmo motor (FFmpeg) do Dividir e do Comprimir.
 * ------------------------------------------------------------------ */
typedef struct FlVMediaInfo {
  int64_t duration_us;
  int32_t width, height; /* tamanho de exibição (proporção e rotação aplicadas) */
  int32_t rotation;      /* 0, 90, 180, 270 (horário) */
  double fps;
  int32_t has_video, has_audio;
  int32_t codec; /* 0 outro, 1 H.264, 2 H.265, 3 AV1, 4 VP9, 5 ProRes */
} FlVMediaInfo;

typedef struct FlVReader FlVReader;
typedef struct FlAReader FlAReader;
typedef struct FlVWriter FlVWriter;
typedef struct FlAOut FlAOut;

FlVReader* fl_vreader_open(const char* path, FlVMediaInfo* info);
/* Quadro exibido no instante t (µs), reduzido para caber em max_w × max_h
 * (nunca ampliado), RGBA. rgba NULL: só informa w/h. hq: escala bicúbica. */
int fl_vreader_frame(FlVReader* r, int64_t t_us, int32_t max_w, int32_t max_h, int32_t hq, uint8_t* rgba, int32_t cap, int32_t* w,
                     int32_t* h, int64_t* pts_us);
void fl_vreader_close(FlVReader* r);

FlAReader* fl_areader_open(const char* path, int64_t* duration_us);
/* PCM float estéreo intercalado, 48 kHz, a partir de start_us. Devolve os
 * quadros lidos (o resto do buffer fica em silêncio). */
int32_t fl_areader_read(FlAReader* a, int64_t start_us, float* out, int32_t frames);
void fl_areader_close(FlAReader* a);

typedef struct FlVChapter {
  int64_t start_us, end_us;
  const char* title;       /* UTF-8 */
} FlVChapter;

typedef struct FlVWriterOptions {
  int32_t width, height;   /* 0: só áudio */
  int32_t fps_num, fps_den;
  int32_t codec;           /* 0 H.264 · 1 H.265 */
  int32_t crf;
  int32_t speed;           /* 0 rápida · 1 normal · 2 lenta */
  int32_t audio_kbps;      /* 0: sem áudio */
  const FlVChapter* chapters;  /* capítulos (MP4/MKV/MOV); pode ser NULL */
  int32_t chapter_count;
  int32_t max_kbps;        /* > 0: teto da taxa de vídeo (VBV) junto com o CRF */
  int32_t denoise;         /* > 0: redução de granulado do x264/x265 (ex.: 200) */
} FlVWriterOptions;

/* Formato pela extensão: mp4, mkv, mov ou m4a. Grava num temporário. */
FlVWriter* fl_vwriter_open(const char* path, const FlVWriterOptions* opts);
int fl_vwriter_video(FlVWriter* w, const uint8_t* rgba);
int fl_vwriter_audio(FlVWriter* w, const float* pcm, int32_t frames);
/* Conclui e põe o arquivo no lugar. */
int fl_vwriter_finish(FlVWriter* w);
/* Libera (sem finish, descarta o temporário). */
void fl_vwriter_close(FlVWriter* w);

/* Preenche `frames` quadros estéreo float (48 kHz); devolve quantos preencheu. */
typedef int32_t (*FlAudioPull)(void* user, float* out, int32_t frames);
FlAOut* fl_aout_open(FlAudioPull pull, void* user);
int64_t fl_aout_played(FlAOut* o);  /* quadros já ouvidos */
int64_t fl_aout_pulled(FlAOut* o);  /* quadros já pedidos */
int fl_aout_device(FlAOut* o);      /* 1: placa de som · 0: só relógio */
void fl_aout_close(FlAOut* o);

/* ------------------------------------------------------------ converter mídia (FiTo)
 * Converte áudio e vídeo para o formato do nome de saída (.mp4, .mkv, .mov,
 * .avi, .mp3, .m4a, .ogg, .opus, .flac, .wav, .aiff, .wma...). O que o
 * contêiner novo aceita e não precisa mudar é copiado sem perda (troca de
 * contêiner); o resto é recodificado. Usa o motor de edição de vídeo
 * (engines/ffmpeg) e só lê/grava arquivos locais. */
enum {
  FL_AC_AUTO = 0, /* o padrão do contêiner */
  FL_AC_AAC = 1,
  FL_AC_MP3 = 2,
  FL_AC_OPUS = 3,
  FL_AC_VORBIS = 4,
  FL_AC_FLAC = 5,
  FL_AC_ALAC = 6,
  FL_AC_PCM = 7, /* WAV (little-endian) ou AIFF (big-endian), pelo contêiner */
  FL_AC_WMA = 8,
};

typedef struct FlMConvertOptions {
  int32_t video;         /* -1 tira o vídeo · 0 automático (copia se der) · 1 H.264 · 2 H.265 */
  int32_t quality;       /* 0 Alta (sem teto) · 1 Equilibrada · 2 Menor */
  int32_t max_height;    /* lado menor máximo do vídeo (0 = manter) */
  int32_t audio;         /* -1 tira o áudio · FL_AC_* */
  int32_t audio_kbps;    /* estéreo; 0 = pela qualidade */
  int32_t sample_rate;   /* 0 = manter (o mais próximo aceito) */
  int32_t channels;      /* 0 manter · 1 mono · 2 estéreo */
  int32_t strip_metadata;/* 1: não copia etiquetas (título, artista, GPS...) nem capa */
  int32_t all_audio;     /* 1: todas as faixas de áudio · 0: só a principal */
} FlMConvertOptions;

typedef struct FlMConvertResult {
  int32_t video_copied, video_encoded;
  int32_t audio_copied, audio_encoded;
  int32_t subs_copied, subs_dropped;
  int64_t duration_us;
  int64_t bytes;
} FlMConvertResult;

typedef struct FlMProbe {
  int32_t has_video, has_audio;
  int32_t width, height;     /* já com a rotação */
  double fps;
  int64_t duration_us;
  int32_t audio_tracks, subtitle_tracks;
  int32_t channels, sample_rate;
  int64_t video_bps, audio_bps;
  char container[32];        /* nome do formato do FFmpeg */
  char video_codec[32];
  char audio_codec[32];
} FlMProbe;

/* 0 se o motor converte áudio e vídeo; senão -1 (fl_last_error). */
int fl_mconvert_engine(void);
/* 1 se o motor tem o codificador (FL_AC_*). */
int fl_mconvert_has_audio(int32_t codec);
int fl_mconvert_probe(const char* path, FlMProbe* out);
/* 0 ok · 1 cancelado · < 0 erro (fl_last_error). Bloqueia. Grava num
 * temporário ao lado e só troca pelo nome final no fim; nunca sobrescreve
 * a entrada. progress(part = 0, fração). */
int fl_mconvert_run(const char* in, const char* out, const FlMConvertOptions* opts, FlVSplitProgress progress,
                    void* user, FlMConvertResult* res);

/* ------------------------------------------------------------ isolamento (FiTo)
 * Cada conversão roda num processo trabalhador. O app cria a pasta de
 * trabalho (marcada como de integridade baixa no Windows), inicia o
 * trabalhador e o prende num Job Object (memória, um só processo, morre com
 * o app). O trabalhador, antes de abrir o arquivo, baixa a própria
 * integridade, proíbe criar processos e limita memória/CPU. */
/* Prende o processo `pid` num Job. Devolve o Job (fechar com
 * fl_sandbox_job_close, que encerra o processo se ainda estiver vivo) ou NULL. */
void* fl_sandbox_job(uint32_t pid, int64_t memory_mb, int32_t max_processes);
void fl_sandbox_job_close(void* job);
/* Marca a pasta (e o que for criado dentro) como gravável pelo trabalhador. */
int fl_sandbox_prepare_dir(const char* dir);
/* Chamado pelo próprio trabalhador. Devolve uma máscara do que ficou ativo:
 * 1 integridade baixa · 2 sem processos filhos · 4 limite de memória · 8 limite de CPU.
 * allow_children: o trabalhador pode iniciar o motor de Office (o número de
 * processos fica limitado pelo Job). */
int32_t fl_sandbox_enter(int64_t memory_mb, int32_t cpu_seconds, int32_t allow_children);

/* ------------------------------------------------------------ ampliar imagem (IA)
 * Super-resolução local (Motor de IA em engines/ai, carregado só quando usado;
 * placa de vídeo via Vulkan, ou CPU). A imagem é processada em blocos com
 * margem (sem emendas visíveis); a escala final pode ser qualquer uma entre 1×
 * (só melhora) e a escala do modelo, reduzida com Lanczos a partir dela. */
typedef struct FlUpscaleOptions {
  const char* param;     /* modelo ncnn (.param) */
  const char* bin;       /* pesos (.bin) */
  const char* bin2;      /* opcional: outro conjunto de pesos, mesma estrutura (fp32) */
  float mix;             /* peso de bin2 na mistura (0..1) */
  int32_t model_scale;   /* escala nativa do modelo (4) */
  int32_t gpu;           /* -1 = automático · -2 = só CPU · >= 0 = placa */
  int32_t tile;          /* lado do bloco na entrada (0 = automático) */
  int32_t threads;       /* CPU (0 = automático) */
  int32_t out_w, out_h;  /* tamanho final: entre a entrada e entrada × model_scale */
} FlUpscaleOptions;

typedef struct FlUpscaleInfo {
  char device[128];      /* onde rodou ("CPU (8 núcleos)" ou o nome da placa) */
  int32_t gpu;           /* placa usada (-1 = CPU) */
  int32_t tile;          /* bloco usado no fim (diminui se faltar memória) */
  int32_t tiles;         /* blocos processados */
} FlUpscaleInfo;

/* fraction 0..1. Retorne 0 para cancelar. */
typedef int32_t (*FlUpscaleProgress)(void* user, double fraction);

int fl_upscale_available(void);
/* Pasta do motor (fl_free) ou NULL com fl_last_error. */
char* fl_upscale_engine(void);
/* Placas: uma por linha "índice\ttipo\tmemória MB\tnome" (tipo: 0 dedicada,
 * 1 integrada, 2 virtual, 3 por software). fl_free. NULL = motor ausente. */
char* fl_upscale_devices(void);
/* rgba: w×h×4 (não pré-multiplicado). out: out_w×out_h×4.
 * 0 ok · 1 cancelado · < 0 erro (fl_last_error). Bloqueia: chame numa thread. */
int fl_upscale_rgba(const uint8_t* rgba, int32_t w, int32_t h, const FlUpscaleOptions* opts, uint8_t* out,
                    FlUpscaleProgress progress, void* user, FlUpscaleInfo* info);
/* Libera o modelo guardado entre chamadas (memória da placa). */
void fl_upscale_release(void);

/* ------------------------------------------------------------ restaurar rostos (IA)
 * Detecta os rostos (RetinaFace), alinha cada um ao gabarito 512×512,
 * restaura com GFPGAN v1.4 no Motor de IA e cola de volta com borda suave.
 * Módulo opcional engine-faces (engines/ai/faces). */
typedef struct FlFacesOptions {
  const char* det_param; /* detector (.param/.bin) */
  const char* det_bin;
  const char* res_param; /* restaurador (.param/.bin) */
  const char* res_bin;
  float strength;        /* 0..1: mistura com o rosto original */
  int32_t gpu;           /* -1 = automático · -2 = só CPU · >= 0 = placa */
  int32_t threads;       /* CPU (0 = automático) */
} FlFacesOptions;

typedef struct FlFacesInfo {
  int32_t faces;         /* rostos encontrados */
  int32_t restored;      /* rostos restaurados */
  char device[128];
} FlFacesInfo;

int fl_faces_available(void);
/* Restaura no lugar (rgba w×h×4). 0 ok · 1 cancelado · < 0 erro
 * (fl_last_error; -3 = motor ausente). Bloqueia: chame numa thread. */
int fl_faces_restore(uint8_t* rgba, int32_t w, int32_t h, const FlFacesOptions* opts, FlUpscaleProgress progress,
                     void* user, FlFacesInfo* info);
void fl_faces_release(void);

/* ------------------------------------------------------------ remover fundo (IA)
 * Recorte do assunto principal (BiRefNet no Motor de IA, engines/ai). A
 * máscara sai do modelo em 1024×1024 e é refinada na resolução da foto com um
 * filtro guiado pelas cores (cabelo, pelos, bordas finas). */
typedef struct FlMatteOptions {
  const char* param;     /* modelo ncnn (.param) */
  const char* bin;       /* pesos (.bin) */
  int32_t gpu;           /* -1 = automático · -2 = só CPU · >= 0 = placa */
  int32_t threads;       /* CPU (0 = automático) */
} FlMatteOptions;

/* 1 se o Motor de IA instalado roda o recorte. */
int fl_matte_available(void);
/* alpha: w×h (0 = fundo, 255 = assunto). device: onde rodou (opcional).
 * 0 ok · < 0 erro (fl_last_error; -3 = motor ausente). Bloqueia. */
int fl_matte_predict(const uint8_t* rgba, int32_t w, int32_t h, const FlMatteOptions* opts, uint8_t* alpha,
                     char* device, int32_t device_len);
/* Refina a borda da máscara (filtro guiado) no retângulo x,y,rw,rh. radius em
 * pixels da foto; strength 0..1 (quanto a borda pode mudar). sel: opcional,
 * rw×rh, 0..255 — onde aplicar (traço do pincel); NULL = retângulo todo. */
int fl_matte_refine(const uint8_t* rgba, int32_t w, int32_t h, uint8_t* alpha, int32_t x, int32_t y, int32_t rw,
                    int32_t rh, int32_t radius, float strength, const uint8_t* sel);
/* Cores do assunto sem o reflexo do fundo nas bordas semitransparentes
 * (blur fusion). out: w×h×4 com o alfa da máscara. */
int fl_matte_foreground(const uint8_t* rgba, int32_t w, int32_t h, const uint8_t* alpha, uint8_t* out);
void fl_matte_release(void);

/* ------------------------------------------------------------ cores de código
 * Analisadores da Lexilla sobre uma cópia do texto em UTF-8. Uma linha por
 * quebra (LF, CR ou CRLF). Uso por uma thread de cada vez. */
typedef struct FlLex FlLex;
/* NULL se o analisador não existe. */
FlLex* fl_lex_new(const char* lexer);
void fl_lex_free(FlLex* x);
void fl_lex_set(FlLex* x, const char* key, const char* value);
void fl_lex_words(FlLex* x, int32_t list, const char* words);
/* Troca del bytes a partir de at. 0 ok · < 0 sem memória. */
int fl_lex_edit(FlLex* x, size_t at, size_t del, const char* ins, size_t n);
/* Analisa até o byte until, gastando no máximo cerca de budget bytes. Devolve
 * até onde os estilos valem. */
size_t fl_lex_run(FlLex* x, size_t until, size_t budget);
/* Um estilo por byte e um nível de dobra (SC_FOLDLEVEL*) por linha; valem até
 * a próxima edição. */
const uint8_t* fl_lex_styles(const FlLex* x, size_t* n);
const int32_t* fl_lex_levels(const FlLex* x, size_t* n);

#ifdef __cplusplus
}
#endif
#endif
