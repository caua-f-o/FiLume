// Motor de vídeo do FiMotion: libmpv carregado em tempo de execução (como o
// PDFium), com o renderizador de software da API de renderização do mpv.
//
// Cada FlVideo tem:
//   - um núcleo mpv (decodificação, áudio, sincronia, legendas);
//   - uma thread de eventos que mantém um retrato do estado (posição, duração,
//     pausa, volume...) lido pelo app sem chamar o mpv a cada quadro;
//   - uma thread de renderização que desenha o quadro atual no tamanho pedido
//     pela interface (o tamanho em pixels da área do vídeo na tela) num buffer
//     RGBA duplo. A interface copia o buffer da frente para uma textura.
//
// O áudio sai direto pelo mpv (WASAPI no Windows).
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <functional>
#include <clocale>
#include <condition_variable>
#include <mutex>
#include <thread>

#include "common.hpp"
#include "filume_core.h"

#include "mpv/client.h"
#include "mpv/render.h"

#ifndef _WIN32
#include <dlfcn.h>
#endif

namespace {

#define FL_MPV_FUNCS(X)              \
  X(mpv_client_api_version)          \
  X(mpv_create)                      \
  X(mpv_initialize)                  \
  X(mpv_terminate_destroy)           \
  X(mpv_set_option_string)           \
  X(mpv_command)                     \
  X(mpv_command_async)               \
  X(mpv_set_property)                \
  X(mpv_set_property_string)         \
  X(mpv_get_property)                \
  X(mpv_get_property_string)         \
  X(mpv_observe_property)            \
  X(mpv_wait_event)                  \
  X(mpv_wakeup)                      \
  X(mpv_error_string)                \
  X(mpv_free)                        \
  X(mpv_request_log_messages)        \
  X(mpv_render_context_create)       \
  X(mpv_render_context_set_update_callback) \
  X(mpv_render_context_update)       \
  X(mpv_render_context_render)       \
  X(mpv_render_context_free)

struct Api {
#define X(name) decltype(&::name) name = nullptr;
  FL_MPV_FUNCS(X)
#undef X
} M;

std::mutex g_load;
bool g_tried = false;
bool g_ready = false;
std::string g_path;
std::string g_why;

void* open_lib(const std::string& path) {
#ifdef _WIN32
  std::wstring w = fl::widen(path);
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
  if (const char* env = std::getenv("FILUME_MPV")) c.emplace_back(env);
#ifdef _WIN32
  c.push_back(fl::join(d, "engines\\mpv\\libmpv-2.dll"));
  c.push_back(fl::join(d, "libmpv-2.dll"));
  c.push_back(fl::join(d, "mpv-2.dll"));
#else
  c.push_back(fl::join(d, "engines/mpv/libmpv.so.2"));
  c.push_back(fl::join(d, "libmpv.so.2"));
  c.push_back("libmpv.so.2");  // biblioteca do sistema
  c.push_back("libmpv.so");
#endif
  return c;
}

#ifdef _WIN32
// O libmpv importa o carregador do Vulkan (vulkan-1.dll). O do sistema vem com
// o driver de vídeo; em PCs sem ele, usa a cópia em engines\mpv\vulkan (numa
// subpasta para não passar na frente do carregador do sistema).
void preload_vulkan(const std::string& mpv_path) {
  if (LoadLibraryExW(L"vulkan-1.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32)) return;
  size_t cut = mpv_path.find_last_of("\\/");
  if (cut == std::string::npos) return;
  std::string own = fl::join(mpv_path.substr(0, cut), "vulkan\\vulkan-1.dll");
  if (fl::file_exists(own)) open_lib(own);
}
#endif

bool load_library() {
  std::lock_guard<std::mutex> lk(g_load);
  if (g_tried) return g_ready;
  g_tried = true;
  g_why = "o motor de vídeo (libmpv) não foi encontrado";
  for (const auto& path : candidates()) {
    bool bare = path.find('/') == std::string::npos && path.find('\\') == std::string::npos;
    if (!bare && !fl::file_exists(path)) continue;
#ifdef _WIN32
    preload_vulkan(path);
#endif
    void* lib = open_lib(path);
    if (!lib) {
#ifdef _WIN32
      g_why = "não foi possível carregar " + path + " (erro " + std::to_string(GetLastError()) + ")";
#else
      if (!bare) g_why = std::string("não foi possível carregar ") + path + ": " + dlerror();
#endif
      continue;
    }
    bool ok = true;
#define X(name)                                                \
  M.name = reinterpret_cast<decltype(M.name)>(sym(lib, #name)); \
  if (!M.name) ok = false;
    FL_MPV_FUNCS(X)
#undef X
    if (!ok) {
      g_why = "a biblioteca " + path + " não é um libmpv compatível";
      continue;
    }
    // API 2.x (mpv 0.35 em diante)
    if ((M.mpv_client_api_version() >> 16) != 2) {
      g_why = "a versão do libmpv em " + path + " não é compatível";
      continue;
    }
    g_path = path;
    g_ready = true;
    return true;
  }
  return false;
}

enum Prop : uint64_t {
  P_TIME = 1,
  P_DURATION,
  P_PAUSE,
  P_EOF,
  P_IDLE,
  P_VOLUME,
  P_MUTE,
  P_SPEED,
  P_DW,
  P_DH,
  P_CACHE_WAIT,
  P_SEEKING,
  P_CACHE_TIME,
  P_VID,
  P_AID,
  P_TRACKS,
  P_CHAPTERS,
  P_PLAYLIST_POS,
};

}  // namespace

struct FlVideo {
  mpv_handle* h = nullptr;
  mpv_render_context* rc = nullptr;
  std::thread events;
  std::thread render;

  // pedido de renderização
  std::mutex m;
  std::condition_variable cv;
  bool quit = false;
  std::atomic<bool> ev_quit{false};
  bool update = false;  // o mpv avisou que há algo novo
  bool resized = false;
  int tw = 0, th = 0;

  // quadro pronto (buffer da frente)
  std::mutex fm;
  std::vector<uint8_t> front, back;
  int fw = 0, fh = 0;
  size_t fstride = 0;
  uint64_t serial = 0;

  // retrato do estado
  std::mutex sm;
  FlVideoState st{};

  std::atomic<FlVideoWake> wake{nullptr};
  std::atomic<void*> wake_ud{nullptr};

  void notify() {
    FlVideoWake f = wake.load();
    if (f) f(wake_ud.load());
  }
};

namespace {

void on_render_update(void* ud) {
  auto* v = static_cast<FlVideo*>(ud);
  {
    std::lock_guard<std::mutex> lk(v->m);
    v->update = true;
  }
  v->cv.notify_one();
}

void render_loop(FlVideo* v) {
  for (;;) {
    int w, h;
    bool force;
    {
      std::unique_lock<std::mutex> lk(v->m);
      v->cv.wait(lk, [v] { return v->quit || v->update || v->resized; });
      if (v->quit) return;
      v->update = false;
      force = v->resized;
      v->resized = false;
      w = v->tw;
      h = v->th;
    }
    uint64_t flags = M.mpv_render_context_update(v->rc);
    if (!(flags & MPV_RENDER_UPDATE_FRAME) && !force) continue;
    if (w <= 0 || h <= 0) continue;
    size_t stride = ((size_t)w * 4 + 63) & ~(size_t)63;
    // +64: o ponteiro é alinhado dentro do vetor
    if (v->back.size() < stride * h + 64) v->back.resize(stride * h + 64);
    uint8_t* base = v->back.data();
    uint8_t* px = base + ((64 - ((uintptr_t)base & 63)) & 63);
    int size[2] = {w, h};
    char fmt[] = "rgb0";
    mpv_render_param params[] = {
        {MPV_RENDER_PARAM_SW_SIZE, size},
        {MPV_RENDER_PARAM_SW_FORMAT, fmt},
        {MPV_RENDER_PARAM_SW_STRIDE, &stride},
        {MPV_RENDER_PARAM_SW_POINTER, px},
        {MPV_RENDER_PARAM_INVALID, nullptr},
    };
    if (M.mpv_render_context_render(v->rc, params) < 0) continue;
    // "rgb0": o quarto byte não é definido; a textura precisa de alfa opaco
    for (int y = 0; y < h; ++y) {
      uint8_t* row = px + stride * y;
      for (int x = 0; x < w; ++x) row[x * 4 + 3] = 255;
    }
    {
      // o deslocamento de alinhamento é recalculado na leitura a partir do ponteiro
      std::lock_guard<std::mutex> lk(v->fm);
      std::swap(v->front, v->back);
      v->fw = w;
      v->fh = h;
      v->fstride = stride;
      v->serial++;
    }
    v->notify();
  }
}

double node_double(mpv_event_property* p) {
  if (p->format == MPV_FORMAT_DOUBLE && p->data) return *(double*)p->data;
  return -1.0;
}
int node_flag(mpv_event_property* p) {
  if (p->format == MPV_FORMAT_FLAG && p->data) return *(int*)p->data;
  return 0;
}
int64_t node_int(mpv_event_property* p) {
  if (p->format == MPV_FORMAT_INT64 && p->data) return *(int64_t*)p->data;
  return 0;
}
std::string node_str(mpv_event_property* p) {
  if (p->format == MPV_FORMAT_STRING && p->data) return *(char**)p->data;
  return "";
}

void event_loop(FlVideo* v) {
  for (;;) {
    mpv_event* e = M.mpv_wait_event(v->h, -1);
    if (v->ev_quit.load() || e->event_id == MPV_EVENT_SHUTDOWN) break;
    if (e->event_id == MPV_EVENT_NONE) continue;
    bool changed = true;
    {
      std::lock_guard<std::mutex> lk(v->sm);
      FlVideoState& s = v->st;
      switch (e->event_id) {
        case MPV_EVENT_PROPERTY_CHANGE: {
          auto* p = (mpv_event_property*)e->data;
          switch (e->reply_userdata) {
            case P_TIME: s.pos = p->format == MPV_FORMAT_NONE ? 0 : node_double(p); break;
            case P_DURATION: s.duration = p->format == MPV_FORMAT_NONE ? 0 : node_double(p); break;
            case P_PAUSE: s.paused = node_flag(p); break;
            case P_EOF: s.eof = node_flag(p); break;
            case P_IDLE: s.idle = node_flag(p); break;
            case P_VOLUME: s.volume = node_double(p); break;
            case P_MUTE: s.mute = node_flag(p); break;
            case P_SPEED: s.speed = node_double(p); break;
            case P_DW: s.width = (int32_t)node_int(p); break;
            case P_DH: s.height = (int32_t)node_int(p); break;
            case P_CACHE_WAIT: s.buffering = node_flag(p); break;
            case P_SEEKING: s.seeking = node_flag(p); break;
            case P_CACHE_TIME: s.cache_end = p->format == MPV_FORMAT_NONE ? 0 : node_double(p); break;
            case P_VID: {
              std::string id = node_str(p);
              s.has_video = !id.empty() && id != "no";
              break;
            }
            case P_AID: {
              std::string id = node_str(p);
              s.has_audio = !id.empty() && id != "no";
              break;
            }
            case P_TRACKS:
            case P_CHAPTERS: s.tracks_serial++; break;
            case P_PLAYLIST_POS: s.playlist_pos = (int32_t)node_int(p); break;
            default: changed = false;
          }
          break;
        }
        case MPV_EVENT_FILE_LOADED:
          s.file_serial++;
          s.error[0] = 0;
          break;
        case MPV_EVENT_START_FILE:
          s.width = s.height = 0;
          s.pos = s.duration = 0;
          break;
        case MPV_EVENT_END_FILE: {
          auto* ef = (mpv_event_end_file*)e->data;
          s.end_serial++;
          s.end_reason = (int32_t)ef->reason;
          if (ef->reason == MPV_END_FILE_REASON_ERROR) {
            std::string msg = M.mpv_error_string(ef->error);
            if (ef->error == MPV_ERROR_UNKNOWN_FORMAT || ef->error == MPV_ERROR_LOADING_FAILED)
              msg = "o arquivo não pôde ser aberto (formato não reconhecido ou arquivo danificado)";
            else if (ef->error == MPV_ERROR_NOTHING_TO_PLAY)
              msg = "o arquivo não tem vídeo nem áudio que possam ser reproduzidos";
            fl::copy_str(s.error, sizeof s.error, msg);
          }
          break;
        }
        default: changed = false;
      }
    }
    if (changed) v->notify();
  }
}

bool set_opt(mpv_handle* h, const char* k, const char* val) { return M.mpv_set_option_string(h, k, val) >= 0; }

}  // namespace

extern "C" {

int fl_video_engine(char** path_out) {
  if (path_out) *path_out = nullptr;
  if (!load_library()) {
    fl::set_error(g_why);
    return -1;
  }
  if (path_out) *path_out = fl::dup_cstr(g_path);
  return 0;
}

FlVideo* fl_video_create(const char* options) {
  if (!load_library()) {
    fl::set_error(g_why);
    return nullptr;
  }
#ifndef _WIN32
  // o mpv exige ponto decimal "C" (GTK pode ter mudado o locale)
  std::setlocale(LC_NUMERIC, "C");
#endif
  mpv_handle* h = M.mpv_create();
  if (!h) {
    fl::set_error("não foi possível iniciar o motor de vídeo");
    return nullptr;
  }
  set_opt(h, "vo", "libmpv");
  set_opt(h, "config", "no");          // ignora mpv.conf do usuário
  set_opt(h, "input-default-bindings", "no");
  set_opt(h, "input-vo-keyboard", "no");
  set_opt(h, "osc", "no");
  // sem os scripts embutidos (console, estatísticas, menus): a interface é do FiMotion
  for (const char* k : {"load-scripts", "load-stats-overlay", "load-osd-console", "load-console", "load-auto-profiles",
                        "load-select", "load-commands", "load-positioning", "load-context-menu", "input-builtin-bindings"})
    set_opt(h, k, "no");
  set_opt(h, "osd-level", "0");
  set_opt(h, "keep-open", "yes");      // para no último quadro, sem fechar
  set_opt(h, "idle", "yes");
  set_opt(h, "hwdec", "auto-copy-safe");  // decodificação na GPU, com cópia para o renderizador
  set_opt(h, "sub-auto", "fuzzy");     // legenda .srt com o mesmo nome
  set_opt(h, "sub-font-size", "46");   // um pouco menor que o padrão (55), como nos players comuns
  set_opt(h, "sub-font", "Segoe UI");
  set_opt(h, "slang", "pt-BR,pt,por,en,eng");
  set_opt(h, "alang", "pt-BR,pt,por");
  set_opt(h, "volume-max", "150");
  set_opt(h, "sw-fast", "yes");        // escalonamento rápido no renderizador de software
  set_opt(h, "ytdl", "no");
  set_opt(h, "terminal", "no");
  set_opt(h, "audio-client-name", "FiMotion");
  // opções extras "chave=valor" separadas por quebra de linha
  if (options) {
    std::string all = options;
    size_t a = 0;
    while (a < all.size()) {
      size_t b = all.find('\n', a);
      if (b == std::string::npos) b = all.size();
      std::string line = all.substr(a, b - a);
      size_t eq = line.find('=');
      if (eq != std::string::npos) set_opt(h, line.substr(0, eq).c_str(), line.substr(eq + 1).c_str());
      a = b + 1;
    }
  }
  if (M.mpv_initialize(h) < 0) {
    M.mpv_terminate_destroy(h);
    fl::set_error("não foi possível iniciar o motor de vídeo");
    return nullptr;
  }
  auto* v = new FlVideo();
  v->h = h;
  char api[] = MPV_RENDER_API_TYPE_SW;
  mpv_render_param params[] = {
      {MPV_RENDER_PARAM_API_TYPE, api},
      {MPV_RENDER_PARAM_INVALID, nullptr},
  };
  if (M.mpv_render_context_create(&v->rc, h, params) < 0) {
    M.mpv_terminate_destroy(h);
    delete v;
    fl::set_error("o motor de vídeo não tem o renderizador de software");
    return nullptr;
  }
  v->st.volume = 100;
  v->st.speed = 1;
  v->st.paused = 0;
  v->st.idle = 1;
  v->st.playlist_pos = -1;
  struct {
    const char* name;
    mpv_format fmt;
    Prop id;
  } obs[] = {
      {"time-pos", MPV_FORMAT_DOUBLE, P_TIME},
      {"duration", MPV_FORMAT_DOUBLE, P_DURATION},
      {"pause", MPV_FORMAT_FLAG, P_PAUSE},
      {"eof-reached", MPV_FORMAT_FLAG, P_EOF},
      {"idle-active", MPV_FORMAT_FLAG, P_IDLE},
      {"volume", MPV_FORMAT_DOUBLE, P_VOLUME},
      {"mute", MPV_FORMAT_FLAG, P_MUTE},
      {"speed", MPV_FORMAT_DOUBLE, P_SPEED},
      {"dwidth", MPV_FORMAT_INT64, P_DW},
      {"dheight", MPV_FORMAT_INT64, P_DH},
      {"paused-for-cache", MPV_FORMAT_FLAG, P_CACHE_WAIT},
      {"seeking", MPV_FORMAT_FLAG, P_SEEKING},
      {"demuxer-cache-time", MPV_FORMAT_DOUBLE, P_CACHE_TIME},
      {"vid", MPV_FORMAT_STRING, P_VID},
      {"aid", MPV_FORMAT_STRING, P_AID},
      {"track-list/count", MPV_FORMAT_INT64, P_TRACKS},
      {"sid", MPV_FORMAT_STRING, P_TRACKS},
      {"chapter-list/count", MPV_FORMAT_INT64, P_CHAPTERS},
      {"playlist-pos", MPV_FORMAT_INT64, P_PLAYLIST_POS},
  };
  for (auto& o : obs) M.mpv_observe_property(h, o.id, o.name, o.fmt);
  M.mpv_render_context_set_update_callback(v->rc, on_render_update, v);
  v->render = std::thread(render_loop, v);
  v->events = std::thread(event_loop, v);
  return v;
}

void fl_video_destroy(FlVideo* v) {
  if (!v) return;
  {
    std::lock_guard<std::mutex> lk(v->m);
    v->quit = true;
  }
  v->cv.notify_one();
  if (v->render.joinable()) v->render.join();
  v->wake.store(nullptr);
  // o contexto de renderização precisa sair antes do núcleo
  // a thread de eventos sai antes: o núcleo não pode ser destruído enquanto
  // outra thread espera em mpv_wait_event
  v->ev_quit.store(true);
  M.mpv_wakeup(v->h);
  if (v->events.joinable()) v->events.join();
  M.mpv_render_context_set_update_callback(v->rc, nullptr, nullptr);
  M.mpv_render_context_free(v->rc);
  M.mpv_terminate_destroy(v->h);
  delete v;
}

void fl_video_set_wakeup(FlVideo* v, FlVideoWake cb, void* ud) {
  if (!v) return;
  v->wake_ud.store(ud);
  v->wake.store(cb);
}

int fl_video_command(FlVideo* v, const char* const* args) {
  if (!v || !args) return -1;
  int r = M.mpv_command(v->h, const_cast<const char**>(args));
  if (r < 0) {
    fl::set_error(M.mpv_error_string(r));
    return -1;
  }
  return 0;
}

int fl_video_set(FlVideo* v, const char* name, const char* value) {
  if (!v || !name || !value) return -1;
  int r = M.mpv_set_property_string(v->h, name, value);
  if (r < 0) {
    fl::set_error(std::string(name) + ": " + M.mpv_error_string(r));
    return -1;
  }
  return 0;
}

char* fl_video_get(FlVideo* v, const char* name) {
  if (!v || !name) return nullptr;
  char* s = M.mpv_get_property_string(v->h, name);
  if (!s) return nullptr;
  char* out = fl::dup_cstr(s);
  M.mpv_free(s);
  return out;
}

int fl_video_get_double(FlVideo* v, const char* name, double* out) {
  if (!v || !name || !out) return -1;
  return M.mpv_get_property(v->h, name, MPV_FORMAT_DOUBLE, out) < 0 ? -1 : 0;
}

void fl_video_state(FlVideo* v, FlVideoState* out) {
  if (!v || !out) return;
  std::lock_guard<std::mutex> lk(v->sm);
  *out = v->st;
}

void fl_video_set_target(FlVideo* v, int32_t w, int32_t h) {
  if (!v) return;
  {
    std::lock_guard<std::mutex> lk(v->m);
    if (w == v->tw && h == v->th) return;
    v->tw = w;
    v->th = h;
    v->resized = true;
  }
  v->cv.notify_one();
}

void fl_video_redraw(FlVideo* v) {
  if (!v) return;
  {
    std::lock_guard<std::mutex> lk(v->m);
    v->resized = true;
  }
  v->cv.notify_one();
}

uint64_t fl_video_frame(FlVideo* v, uint64_t have, uint8_t* dst, size_t cap, int32_t* w, int32_t* h) {
  if (!v) return 0;
  std::lock_guard<std::mutex> lk(v->fm);
  if (w) *w = v->fw;
  if (h) *h = v->fh;
  if (v->serial == have || !dst || v->fw <= 0) return v->serial;
  size_t row = (size_t)v->fw * 4;
  if (cap < row * v->fh) return have;  // o chamador relê o tamanho e tenta de novo
  const uint8_t* base = v->front.data();
  const uint8_t* px = base + ((64 - ((uintptr_t)base & 63)) & 63);
  for (int y = 0; y < v->fh; ++y) std::memcpy(dst + row * y, px + v->fstride * y, row);
  return v->serial;
}

}  // extern "C"

// ------------------------------------------------------------ áudio para a fala
// Decodifica a faixa de áudio de um arquivo em PCM 16 kHz mono (float), o
// formato do reconhecimento de fala. Usa um núcleo mpv à parte, sem vídeo e
// com a saída "pcm" (arquivo temporário), que roda sem esperar o relógio:
// um filme de 2 h sai em segundos a poucos minutos, conforme o formato.
namespace fl {

bool decode_audio_16k(const std::string& media, int aid, double start, double end, std::vector<float>& out,
                      const std::function<bool(double)>& progress, std::string& err) {
  if (!load_library()) {
    err = g_why;
    return false;
  }
#ifndef _WIN32
  std::setlocale(LC_NUMERIC, "C");
#endif
  std::string tmp = join(temp_dir(), "fl-audio-" + std::to_string((uintptr_t)&out) + "-" +
                                         std::to_string(std::chrono::steady_clock::now().time_since_epoch().count()) + ".pcm");
  mpv_handle* h = M.mpv_create();
  if (!h) {
    err = "não foi possível iniciar o motor de vídeo";
    return false;
  }
  auto opt = [&](const char* k, const std::string& v) { M.mpv_set_option_string(h, k, v.c_str()); };
  opt("config", "no");
  opt("terminal", "no");
  for (const char* k : {"load-scripts", "load-stats-overlay", "load-osd-console", "load-console", "load-auto-profiles",
                        "load-select", "load-commands", "load-positioning", "load-context-menu", "input-builtin-bindings",
                        "input-default-bindings", "ytdl", "osc"})
    opt(k, "no");
  opt("vid", "no");
  opt("sid", "no");
  opt("aid", aid > 0 ? std::to_string(aid) : "auto");
  opt("alang", "");
  opt("idle", "no");
  opt("keep-open", "no");
  opt("ao", "pcm");
  opt("ao-pcm-file", tmp);
  opt("ao-pcm-waveheader", "no");
  opt("audio-format", "s16");
  opt("audio-samplerate", "16000");
  opt("audio-channels", "mono");
  opt("audio-normalize-downmix", "yes");  // 5.1 → mono sem estourar
  opt("volume", "100");
  opt("replaygain", "no");
  if (start > 0) opt("start", std::to_string(start));
  if (end > start && end > 0) opt("end", std::to_string(end));
  if (M.mpv_initialize(h) < 0) {
    M.mpv_terminate_destroy(h);
    err = "não foi possível iniciar o motor de vídeo";
    return false;
  }
  const char* cmd[] = {"loadfile", media.c_str(), nullptr};
  M.mpv_command(h, cmd);
  bool ok = false, cancelled = false, had_audio = false;
  double dur = 0;
  int end_error = 0;
  for (;;) {
    mpv_event* e = M.mpv_wait_event(h, 0.2);
    if (e->event_id == MPV_EVENT_FILE_LOADED) {
      M.mpv_get_property(h, "duration", MPV_FORMAT_DOUBLE, &dur);
      int64_t a = 0;
      had_audio = M.mpv_get_property(h, "current-tracks/audio/id", MPV_FORMAT_INT64, &a) >= 0 && a > 0;
    } else if (e->event_id == MPV_EVENT_END_FILE) {
      auto* f = static_cast<mpv_event_end_file*>(e->data);
      ok = f->reason == MPV_END_FILE_REASON_EOF;
      end_error = f->error;
      break;
    } else if (e->event_id == MPV_EVENT_SHUTDOWN) {
      break;
    }
    double pos = 0;
    if (dur > 0 && M.mpv_get_property(h, "time-pos", MPV_FORMAT_DOUBLE, &pos) >= 0) {
      double a = start > 0 ? start : 0, b = (end > a ? std::min(end, dur) : dur);
      double f = b > a ? (pos - a) / (b - a) : 0;
      if (progress && !progress(std::clamp(f, 0.0, 1.0))) {
        const char* stop[] = {"stop", nullptr};
        M.mpv_command(h, stop);
        cancelled = true;
      }
    } else if (progress && !progress(0.0)) {
      const char* stop[] = {"stop", nullptr};
      M.mpv_command(h, stop);
      cancelled = true;
    }
  }
  M.mpv_terminate_destroy(h);  // fecha o arquivo pcm
  std::vector<uint8_t> raw;
  bool read = read_file(tmp, raw);
  std::remove(tmp.c_str());
  if (cancelled) {
    err = "cancelado";
    return false;
  }
  if (!ok) {
    err = end_error ? std::string("não foi possível ler o áudio: ") + M.mpv_error_string(end_error) : "não foi possível ler o áudio";
    return false;
  }
  if (!had_audio || !read || raw.size() < 3200) {
    err = "o arquivo não tem áudio";
    return false;
  }
  size_t n = raw.size() / 2;
  out.resize(n);
  const int16_t* s = reinterpret_cast<const int16_t*>(raw.data());
  for (size_t i = 0; i < n; ++i) out[i] = s[i] / 32768.0f;
  return true;
}

}  // namespace fl
