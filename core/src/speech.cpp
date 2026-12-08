// Reconhecimento de fala local (whisper.cpp, carregado em tempo de execução
// como o libmpv e o PDFium). Base da legenda automática do FiMotion e da futura
// ferramenta de transcrição.
//
// Passos de fl_speech_transcribe:
//   1. decodifica o áudio do arquivo em 16 kHz mono (libmpv, ver video.cpp);
//   2. detecta os trechos de fala (Silero VAD) e monta um áudio só com eles,
//      separados por 0,1 s de silêncio, guardando o mapa de tempo
//      "áudio montado → original". Assim o modelo não "inventa" texto em
//      silêncio/música e fica mais rápido; e, ao contrário do VAD embutido no
//      whisper.cpp (que só corrige os tempos dos segmentos), o mapa próprio
//      corrige também o tempo de cada palavra;
//   3. transcreve com busca em feixe, retorno de temperatura e tempos por token
//      alinhados por DTW (cabeças de atenção do modelo), que é o que dá tempo
//      preciso a cada palavra;
//   4. junta os tokens em palavras (texto, início, fim, confiança) e entrega
//      cada segmento assim que fica pronto.
#include <algorithm>
#include <atomic>
#include <cctype>
#include <cmath>
#include <cstring>
#include <functional>
#include <mutex>
#include <thread>

#include "common.hpp"
#include "filume_core.h"

#include "whisper.h"

#ifndef _WIN32
#include <dlfcn.h>
#endif

namespace fl {
bool decode_audio_16k(const std::string& media, int aid, double start, double end, std::vector<float>& out,
                      const std::function<bool(double)>& progress, std::string& err);
}

namespace {

#define FL_WHISPER_FUNCS(X)                  \
  X(whisper_version)                         \
  X(whisper_context_default_params)          \
  X(whisper_init_from_file_with_params)      \
  X(whisper_free)                            \
  X(whisper_full_default_params)             \
  X(whisper_full)                            \
  X(whisper_full_n_segments)                 \
  X(whisper_full_lang_id)                    \
  X(whisper_full_get_segment_t0)             \
  X(whisper_full_get_segment_t1)             \
  X(whisper_full_get_segment_text)           \
  X(whisper_full_get_segment_no_speech_prob) \
  X(whisper_full_n_tokens)                   \
  X(whisper_full_get_token_text)             \
  X(whisper_full_get_token_data)             \
  X(whisper_token_eot)                       \
  X(whisper_lang_str)                        \
  X(whisper_lang_id)                         \
  X(whisper_is_multilingual)                 \
  X(whisper_log_set)                         \
  X(whisper_vad_default_params)              \
  X(whisper_vad_default_context_params)      \
  X(whisper_vad_init_from_file_with_params)  \
  X(whisper_vad_segments_from_samples)       \
  X(whisper_vad_segments_n_segments)         \
  X(whisper_vad_segments_get_segment_t0)     \
  X(whisper_vad_segments_get_segment_t1)     \
  X(whisper_vad_free_segments)               \
  X(whisper_vad_free)

struct Api {
#define X(name) decltype(&::name) name = nullptr;
  FL_WHISPER_FUNCS(X)
#undef X
} W;

std::mutex g_load;
bool g_tried = false, g_ready = false;
std::string g_dir, g_why;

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

#ifdef _WIN32
const char* kWhisper = "whisper.dll";
const char* kGgml = "ggml.dll";
#else
const char* kWhisper = "libwhisper.so";
const char* kGgml = "libggml.so";
#endif

std::vector<std::string> dirs() {
  std::vector<std::string> d;
  if (const char* env = std::getenv("FILUME_WHISPER")) d.emplace_back(env);
  d.push_back(fl::join(fl::join(fl::exe_dir(), "engines"), "whisper"));
  d.push_back(fl::exe_dir());
  return d;
}

void quiet_log(enum ggml_log_level, const char* text, void*) {
  if (std::getenv("FILUME_SPEECH_LOG")) fputs(text, stderr);
}

bool load_library() {
  std::lock_guard<std::mutex> lk(g_load);
  // só o sucesso fica guardado: o motor pode ser instalado com o app aberto
  if (g_ready) return true;
  g_tried = true;
  g_why = "o motor de reconhecimento de fala (whisper) não foi encontrado";
  for (const auto& dir : dirs()) {
    std::string wpath = fl::join(dir, kWhisper), gpath = fl::join(dir, kGgml);
    if (!fl::file_exists(wpath) || !fl::file_exists(gpath)) continue;
    void* ggml = open_lib(gpath);
    void* lib = ggml ? open_lib(wpath) : nullptr;
    if (!lib) {
#ifdef _WIN32
      g_why = "não foi possível carregar " + wpath + " (erro " + std::to_string(GetLastError()) + ")";
#else
      g_why = std::string("não foi possível carregar ") + wpath + ": " + dlerror();
#endif
      continue;
    }
    bool ok = true;
#define X(name)                                                \
  W.name = reinterpret_cast<decltype(W.name)>(sym(lib, #name)); \
  if (!W.name) ok = false;
    FL_WHISPER_FUNCS(X)
#undef X
    using LoadAll = void (*)(const char*);
    auto load_all = reinterpret_cast<LoadAll>(sym(ggml, "ggml_backend_load_all_from_path"));
    if (!ok || !load_all) {
      g_why = "a biblioteca " + wpath + " não é compatível";
      continue;
    }
    W.whisper_log_set(quiet_log, nullptr);
    // backends de CPU (uma DLL por geração de processador; o ggml escolhe a melhor)
    load_all(dir.c_str());
    g_dir = dir;
    g_ready = true;
    return true;
  }
  return false;
}

// Mapa "áudio montado → original", em segundos: blocos de fala contínuos.
struct Block {
  double proc, orig, len;
};

double map_time(const std::vector<Block>& map, double t) {
  if (map.empty()) return t;
  for (size_t i = 0; i < map.size(); ++i) {
    const Block& b = map[i];
    if (t < b.proc) {
      // no silêncio inserido entre o bloco anterior e este: proporcional
      if (i == 0) return b.orig - (b.proc - t);
      const Block& a = map[i - 1];
      double gp0 = a.proc + a.len, gp1 = b.proc, go0 = a.orig + a.len, go1 = b.orig;
      double f = gp1 > gp0 ? (t - gp0) / (gp1 - gp0) : 0;
      return go0 + f * (go1 - go0);
    }
    if (t <= b.proc + b.len) return b.orig + (t - b.proc);
  }
  const Block& z = map.back();
  return z.orig + z.len + (t - z.proc - z.len);
}

// Índice do bloco (trecho de fala) em que cai um tempo do áudio montado.
int block_of(const std::vector<Block>& map, double t) {
  for (size_t i = 0; i < map.size(); ++i)
    if (t < map[i].proc + map[i].len + 0.05) return (int)i;
  return map.empty() ? -1 : (int)map.size() - 1;
}

struct Job {
  const FlSpeechOptions* o = nullptr;
  FlSpeechProgress progress = nullptr;
  FlSpeechSegmentCb on_segment = nullptr;
  void* user = nullptr;
  std::vector<Block> map;
  double total = 0;  // duração do áudio original (s)
  whisper_token eot = 0;
  bool dtw = false;
  std::atomic<bool> cancel{false};
  int last_pct = -1;
  int emitted = 0;  // segmentos já entregues
  std::vector<float> env;  // energia (RMS) do áudio processado, em quadros de 10 ms

  bool report(int stage, double f) {
    if (cancel) return false;
    if (progress && !progress(user, stage, f)) cancel = true;
    return !cancel;
  }
};

bool is_cjk_like(const std::string& lang) {
  return lang == "zh" || lang == "ja" || lang == "th" || lang == "lo" || lang == "my" || lang == "km" || lang == "yue";
}

// Junta os tokens do segmento em palavras e entrega o segmento.
// Refino pelo som: perto de pausas, ajusta início/fim da palavra para onde a
// energia do áudio realmente sobe/cai. Só age quando há silêncio de verdade
// na janela (contraste claro); com música ou ruído contínuo, fica o tempo do
// modelo.
struct Edge {
  const std::vector<float>& env;
  float level(double t0, double t1, bool peak) const {
    int a = std::max(0, (int)(t0 * 100)), b = std::min((int)env.size(), (int)(t1 * 100) + 1);
    if (a >= b) return 0.f;
    float v = peak ? 0.f : 1e9f;
    for (int i = a; i < b; ++i) v = peak ? std::max(v, env[i]) : std::min(v, env[i]);
    return v;
  }
  // primeiro quadro com som em [t0, t1]; -1 se não houver contraste
  double onset(double t0, double t1, double ref_end) const {
    float pk = level(t0, ref_end, true), fl = level(t0, t1, false);
    if (pk <= 0 || fl > pk * 0.12f) return -1;
    float th = std::max(fl * 3.f, pk * 0.1f);
    int a = std::max(0, (int)(t0 * 100)), b = std::min((int)env.size(), (int)(t1 * 100) + 1);
    for (int i = a; i < b; ++i)
      if (env[i] > th) return std::max(0.0, i / 100.0 - 0.02);
    return -1;
  }
  // último quadro com som em [t0, t1]; -1 se não houver contraste
  double offset(double t0, double t1, double ref_start) const {
    float pk = level(ref_start, t1, true), fl = level(t0, t1, false);
    if (pk <= 0 || fl > pk * 0.12f) return -1;
    float th = std::max(fl * 3.f, pk * 0.1f);
    int a = std::max(0, (int)(t0 * 100)), b = std::min((int)env.size(), (int)(t1 * 100) + 1);
    for (int i = b - 1; i >= a; --i)
      if (env[i] > th) return (i + 1) / 100.0 + 0.03;
    return -1;
  }
};

void emit_segments(whisper_context* ctx, int first, int last, Job& job, const std::string& lang) {
  const bool no_spaces = is_cjk_like(lang);
  for (int s = first; s < last; ++s) {
    double seg_t0 = W.whisper_full_get_segment_t0(ctx, s) / 100.0;
    double seg_t1 = W.whisper_full_get_segment_t1(ctx, s) / 100.0;
    struct Tok {
      std::string text;
      double t0, t1, dtw;
      float p;
    };
    std::vector<Tok> toks;
    int n = W.whisper_full_n_tokens(ctx, s);
    for (int k = 0; k < n; ++k) {
      whisper_token_data d = W.whisper_full_get_token_data(ctx, s, k);
      if (d.id >= job.eot) continue;  // especiais e marcas de tempo
      const char* tx = W.whisper_full_get_token_text(ctx, s, k);
      if (!tx || !*tx) continue;
      toks.push_back({tx, d.t0 / 100.0, d.t1 / 100.0, job.dtw && d.t_dtw >= 0 ? d.t_dtw / 100.0 : -1.0, d.p});
    }
    // palavras: começa uma nova a cada token iniciado por espaço (ou a cada
    // token, em escritas sem espaço); pontuação fica com a palavra anterior
    struct Word {
      std::string text;
      double start = -1, end = -1;
      double psum = 0;
      int n = 0;
    };
    std::vector<Word> words;
    for (const Tok& t : toks) {
      bool starts = words.empty() || t.text[0] == ' ' || (no_spaces && !std::ispunct((unsigned char)t.text[0]));
      if (starts) {
        words.push_back({});
        double st = t.dtw >= 0 ? t.dtw : t.t0;
        words.back().start = st;
      }
      Word& w = words.back();
      w.text += t.text;
      w.end = std::max(w.end, t.t1);
      w.psum += t.p;
      w.n++;
    }
    // remove palavras vazias (só espaço)
    words.erase(std::remove_if(words.begin(), words.end(),
                               [](const Word& w) { return w.text.find_first_not_of(' ') == std::string::npos; }),
                words.end());
    if (words.empty()) continue;
    // tempos: início pelo DTW (ou pelo token); fim = início da próxima palavra,
    // sem atravessar pausas longas nem sair do segmento
    for (size_t i = 0; i < words.size(); ++i) {
      Word& w = words[i];
      w.start = std::clamp(w.start, seg_t0, seg_t1);
      if (i > 0 && w.start < words[i - 1].start) w.start = words[i - 1].start;
    }
    for (size_t i = 0; i < words.size(); ++i) {
      Word& w = words[i];
      double next = i + 1 < words.size() ? words[i + 1].start : seg_t1;
      // duração estimada pela fala (≈ 14 caracteres/s), usada só se houver pausa
      size_t chars = 0;
      for (unsigned char c : w.text)
        if ((c & 0xC0) != 0x80 && c != ' ') chars++;
      double est = std::clamp(chars / 14.0 + 0.12, 0.18, 1.6);
      double e = next;
      if (e - w.start > est + 0.6) e = w.start + est;  // pausa depois da palavra
      // o fim nunca passa do fim do trecho de fala (o silêncio inserido não conta)
      int b = block_of(job.map, w.start);
      if (b >= 0) e = std::min(e, job.map[b].proc + job.map[b].len);
      w.end = std::max(e, w.start + 0.05);
    }
    if (!job.env.empty()) {
      Edge ed{job.env};
      for (size_t i = 0; i < words.size(); ++i) {
        Word& w = words[i];
        bool after_pause = i == 0 ? true : w.start - words[i - 1].end > 0.12;
        bool before_pause = i + 1 == words.size() || words[i + 1].start - w.end > 0.12;
        double lo = i > 0 ? words[i - 1].end : w.start - 0.4;
        if (after_pause) {
          double t = ed.onset(std::max(lo, w.start - 0.4), w.start + 0.3, std::min(w.end, w.start + 0.6));
          if (t >= 0 && t < w.end - 0.05) w.start = t;
        }
        if (before_pause) {
          double hi = i + 1 < words.size() ? words[i + 1].start : w.end + 0.25;
          int b = block_of(job.map, w.start);
          if (b >= 0) hi = std::min(hi, job.map[b].proc + job.map[b].len);
          double t = ed.offset(std::max(w.start + 0.05, w.end - 0.8), hi, std::max(w.start, w.end - 0.6));
          if (t >= 0 && t > w.start + 0.05) w.end = std::min(t, hi);
        }
      }
    }
    // para o tempo original
    std::vector<std::string> texts;
    std::vector<FlSpeechWord> out;
    texts.reserve(words.size());
    out.reserve(words.size());
    std::string seg_text;
    double psum = 0;
    int pn = 0;
    for (const Word& w : words) {
      texts.push_back(w.text);
      seg_text += w.text;
      psum += w.psum;
      pn += w.n;
    }
    for (size_t i = 0; i < words.size(); ++i) {
      FlSpeechWord fw{};
      fw.text = texts[i].c_str();
      fw.start = map_time(job.map, words[i].start);
      fw.end = map_time(job.map, words[i].end);
      if (fw.end < fw.start) fw.end = fw.start + 0.05;
      fw.prob = words[i].n ? (float)(words[i].psum / words[i].n) : 0.f;
      out.push_back(fw);
    }
    FlSpeechSegment sg{};
    std::string trimmed = seg_text;
    trimmed.erase(0, trimmed.find_first_not_of(' '));
    sg.text = trimmed.c_str();
    sg.start = out.front().start;
    sg.end = std::max(out.back().end, sg.start);
    sg.prob = pn ? (float)(psum / pn) : 0.f;
    sg.no_speech_prob = W.whisper_full_get_segment_no_speech_prob(ctx, s);
    sg.n_words = (int32_t)out.size();
    sg.words = out.data();
    if (job.on_segment) job.on_segment(job.user, &sg);
  }
}

// Entrega os segmentos ainda não entregues. Não usamos o n_new do whisper:
// com DTW ele chama o callback antes de calcular os tempos por token e, depois,
// com índices errados (1.8.3). Por isso, com DTW, os segmentos de uma janela
// são entregues quando a próxima janela começa (o DTW dela já terminou) e no fim.
void flush_segments(whisper_context* ctx, Job& job) {
  int n = W.whisper_full_n_segments(ctx);
  if (n <= job.emitted) return;
  const char* l = W.whisper_lang_str(W.whisper_full_lang_id(ctx));
  emit_segments(ctx, job.emitted, n, job, l ? l : "");
  job.emitted = n;
}

void on_new_segment(whisper_context* ctx, whisper_state*, int, void* ud) {
  Job& job = *static_cast<Job*>(ud);
  if (!job.dtw) flush_segments(ctx, job);
}

void on_progress(whisper_context*, whisper_state*, int pct, void* ud) {
  Job& job = *static_cast<Job*>(ud);
  if (pct == job.last_pct) return;
  job.last_pct = pct;
  job.report(FL_SPEECH_TRANSCRIBE, pct / 100.0);
}

bool on_abort(void* ud) { return static_cast<Job*>(ud)->cancel.load(); }
bool on_encoder_begin(whisper_context* ctx, whisper_state*, void* ud) {
  Job& job = *static_cast<Job*>(ud);
  if (job.cancel) return false;
  flush_segments(ctx, job);
  return true;
}

int default_threads() {
  unsigned hc = std::thread::hardware_concurrency();
  if (hc == 0) return 4;
  // deixa núcleo livre para o player e a interface (as threads do ggml
  // esperam girando: disputar o processador as deixa muito lentas); além de 8
  // o ganho é pequeno
  unsigned n = hc >= 6 ? hc - 2 : (hc > 1 ? hc - 1 : 1);
  return (int)std::clamp(n, 1u, 8u);
}

}  // namespace

extern "C" {

int fl_speech_available(void) { return load_library() ? 1 : 0; }

char* fl_speech_engine(void) {
  if (!load_library()) {
    fl::set_error(g_why);
    return nullptr;
  }
  return fl::dup_cstr(g_dir + " (whisper.cpp " + W.whisper_version() + ")");
}

int fl_speech_transcribe(const char* media, const FlSpeechOptions* o, FlSpeechProgress progress,
                         FlSpeechSegmentCb on_segment, void* user, FlSpeechResult* result) {
  if (!media || !o || !o->model_path) {
    fl::set_error("parâmetros inválidos");
    return -1;
  }
  if (!load_library()) {
    fl::set_error(g_why);
    return -2;
  }
  if (result) std::memset(result, 0, sizeof(*result));
  Job job;
  job.o = o;
  job.progress = progress;
  job.on_segment = on_segment;
  job.user = user;

  // 1. áudio
  if (!job.report(FL_SPEECH_DECODE, 0)) return 1;
  std::vector<float> pcm;
  std::string err;
  bool dec = fl::decode_audio_16k(media, o->audio_track, o->start, o->end, pcm,
                                  [&](double f) { return job.report(FL_SPEECH_DECODE, f); }, err);
  if (job.cancel) return 1;
  if (!dec) {
    fl::set_error(err);
    return -3;
  }
  const double sr = WHISPER_SAMPLE_RATE;
  job.total = pcm.size() / sr;
  const double base = o->start > 0 ? o->start : 0;

  // 2. trechos de fala
  std::vector<float> speech;
  if (o->vad_model_path && *o->vad_model_path && fl::file_exists(o->vad_model_path)) {
    if (!job.report(FL_SPEECH_DETECT, 0)) return 1;
    whisper_vad_context_params vcp = W.whisper_vad_default_context_params();
    // o Silero é minúsculo e roda em ~1000 passos curtos por minuto: com uma
    // thread só é mais rápido (sem criar e sincronizar threads a cada passo)
    vcp.n_threads = 1;
    vcp.use_gpu = false;
    whisper_vad_context* vctx = W.whisper_vad_init_from_file_with_params(o->vad_model_path, vcp);
    if (vctx) {
      whisper_vad_params vp = W.whisper_vad_default_params();
      vp.threshold = 0.45f;               // um pouco mais sensível que o padrão (0,5): não perde falas baixas
      vp.min_speech_duration_ms = 200;
      vp.min_silence_duration_ms = 500;   // pausas curtas não quebram a frase
      vp.max_speech_duration_s = 28.0f;   // cabe numa janela de 30 s do modelo
      vp.speech_pad_ms = 240;             // margem: não corta o começo/fim das palavras
      vp.samples_overlap = 0.0f;
      // em blocos de 2 minutos: dá progresso e permite cancelar no meio
      const size_t chunk = (size_t)(120 * sr);
      std::vector<std::pair<double, double>> sp;
      for (size_t off = 0; off < pcm.size(); off += chunk) {
        size_t len = std::min(chunk, pcm.size() - off);
        if (len < (size_t)(0.3 * sr)) break;
        whisper_vad_segments* segs = W.whisper_vad_segments_from_samples(vctx, vp, pcm.data() + off, (int)len);
        int ns = segs ? W.whisper_vad_segments_n_segments(segs) : 0;
        // une trechos sobrepostos (o pad pode encostar um no outro) e os
        // cortados na divisa entre blocos
        for (int i = 0; i < ns; ++i) {
          double a = off / sr + W.whisper_vad_segments_get_segment_t0(segs, i) / 100.0;
          double b = off / sr + W.whisper_vad_segments_get_segment_t1(segs, i) / 100.0;
          a = std::max(0.0, a);
          b = std::min({job.total, b, (off + len) / sr});
          if (b <= a) continue;
          if (!sp.empty() && a <= sp.back().second + 0.05) sp.back().second = std::max(sp.back().second, b);
          else sp.push_back({a, b});
        }
        if (segs) W.whisper_vad_free_segments(segs);
        if (!job.report(FL_SPEECH_DETECT, (double)(off + len) / pcm.size())) {
          W.whisper_vad_free(vctx);
          return 1;
        }
      }
      W.whisper_vad_free(vctx);
      if (sp.empty()) {
        if (result) {
          result->duration = job.total;
          fl::copy_str(result->language, sizeof(result->language), "");
        }
        job.report(FL_SPEECH_TRANSCRIBE, 1.0);
        return 0;  // sem fala
      }
      const size_t gap = (size_t)(0.1 * sr);
      double proc = 0;
      for (size_t i = 0; i < sp.size(); ++i) {
        size_t a = (size_t)(sp[i].first * sr), b = std::min(pcm.size(), (size_t)(sp[i].second * sr));
        if (i > 0) {
          speech.insert(speech.end(), gap, 0.f);
          proc += 0.1;
        }
        job.map.push_back({proc, base + a / sr, (b - a) / sr});
        speech.insert(speech.end(), pcm.begin() + a, pcm.begin() + b);
        proc += (b - a) / sr;
      }
      job.report(FL_SPEECH_DETECT, 1.0);
    }
  }
  if (job.map.empty()) {
    speech.swap(pcm);
    job.map.push_back({0, base, speech.size() / sr});
  }
  std::vector<float>().swap(pcm);
  if (job.cancel) return 1;

  // 3. modelo
  if (!job.report(FL_SPEECH_LOAD, 0)) return 1;
  whisper_context_params cp = W.whisper_context_default_params();
  cp.use_gpu = o->use_gpu != 0;
  job.dtw = o->alignment_heads > 0;
  if (job.dtw) {
    cp.dtw_token_timestamps = true;
    cp.dtw_aheads_preset = (whisper_alignment_heads_preset)o->alignment_heads;
    cp.flash_attn = false;  // o DTW lê a atenção cruzada, que a atenção "flash" não guarda
  }
  whisper_context* ctx = W.whisper_init_from_file_with_params(o->model_path, cp);
  if (!ctx) {
    fl::set_error("não foi possível abrir o modelo de fala (arquivo ausente ou danificado)");
    return -4;
  }
  job.eot = W.whisper_token_eot(ctx);
  if (!job.report(FL_SPEECH_LOAD, 1.0)) {
    W.whisper_free(ctx);
    return 1;
  }

  // 4. transcrição
  bool beam = o->beam_size > 1;
  whisper_full_params fp = W.whisper_full_default_params(beam ? WHISPER_SAMPLING_BEAM_SEARCH : WHISPER_SAMPLING_GREEDY);
  fp.n_threads = o->threads > 0 ? o->threads : default_threads();
  if (beam) fp.beam_search.beam_size = o->beam_size;
  fp.greedy.best_of = 5;
  fp.translate = o->translate != 0;
  fp.no_context = false;        // usa o texto anterior como contexto: nomes e pontuação consistentes
  fp.token_timestamps = true;
  fp.max_len = 0;
  fp.split_on_word = false;
  fp.print_progress = fp.print_realtime = fp.print_special = fp.print_timestamps = false;
  fp.suppress_blank = true;
  fp.suppress_nst = true;       // sem "[música]", "(risos)"... inventados
  fp.temperature = 0.0f;
  fp.temperature_inc = 0.2f;    // se a decodificação sair repetitiva/incerta, tenta de novo com mais variação
  fp.entropy_thold = 2.4f;
  fp.logprob_thold = -1.0f;
  fp.no_speech_thold = 0.6f;
  std::string lang = o->language && *o->language ? o->language : "auto";
  if (lang != "auto" && W.whisper_lang_id(lang.c_str()) < 0) lang = "auto";
  if (!W.whisper_is_multilingual(ctx)) lang = "en";
  fp.language = lang.c_str();
  fp.detect_language = false;
  if (o->initial_prompt && *o->initial_prompt) fp.initial_prompt = o->initial_prompt;
  fp.vad = false;  // o VAD já foi feito acima, com o mapa de tempo próprio
  fp.new_segment_callback = on_new_segment;
  fp.new_segment_callback_user_data = &job;
  fp.progress_callback = on_progress;
  fp.progress_callback_user_data = &job;
  fp.abort_callback = on_abort;
  fp.abort_callback_user_data = &job;
  fp.encoder_begin_callback = on_encoder_begin;
  fp.encoder_begin_callback_user_data = &job;

  // envelope de energia para o refino das bordas das palavras
  job.env.resize(speech.size() / 160);
  for (size_t f = 0; f < job.env.size(); ++f) {
    double acc = 0;
    for (size_t k = 0; k < 160; ++k) acc += (double)speech[f * 160 + k] * speech[f * 160 + k];
    job.env[f] = (float)std::sqrt(acc / 160);
  }
  job.report(FL_SPEECH_TRANSCRIBE, 0);
  int r = W.whisper_full(ctx, fp, speech.data(), (int)speech.size());
  if (r == 0 && !job.cancel) flush_segments(ctx, job);
  if (result) {
    result->duration = job.total;
    const char* l = W.whisper_lang_str(W.whisper_full_lang_id(ctx));
    fl::copy_str(result->language, sizeof(result->language), l ? l : "");
  }
  W.whisper_free(ctx);
  if (job.cancel) return 1;
  if (r != 0) {
    fl::set_error("o reconhecimento de fala falhou (código " + std::to_string(r) + ")");
    return -5;
  }
  job.report(FL_SPEECH_TRANSCRIBE, 1.0);
  return 0;
}

}  // extern "C"
