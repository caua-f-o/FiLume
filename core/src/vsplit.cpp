// Dividir vídeo (FiMotion) no quadro exato, sem recodificar o vídeo inteiro.
//
// Motor: FFmpeg (libavformat/libavcodec/libavutil/libswscale) carregado em
// tempo de execução de engines/ffmpeg, com x264/x265 embutidos.
//
// Corte exato ("inteligente") de uma parte [A, B):
//   - a parte começa num quadro qualquer A. Do A até o primeiro quadro-chave
//     K1 >= A os quadros são decodificados e recodificados (cabeça);
//   - de K1 em diante os pacotes são copiados como estão (sem perda), GOP a
//     GOP, enquanto o próximo quadro-chave ainda estiver antes de B;
//   - o último GOP (o que contém B) é recodificado do quadro-chave K2 até o
//     quadro anterior a B (cauda), porque com quadros B o último quadro antes
//     de B pode depender de um quadro depois de B.
//   Só as bordas (no máximo um GOP de cada lado) são recodificadas, então
//   o tempo não depende da duração da parte e vídeos longos e pesados são
//   divididos na velocidade do disco.
//
// Para que os trechos recodificados e os copiados formem um fluxo válido:
//   - H.264: o x264 grava SPS/PPS com outro id (sps-id); os dois conjuntos
//     vão no avcC (MP4/MOV/MKV) ou no próprio fluxo (TS). Nada é redefinido.
//   - HEVC: o x265 grava VPS/SPS/PPS no fluxo; no primeiro quadro-chave
//     copiado os parâmetros originais são repetidos (troca em quadro IRAP).
//   Os trechos recodificados não usam quadros B (DTS = PTS), então os DTS
//   ficam crescentes ao emendar com a parte copiada.
//
// Outros casos:
//   - todos os quadros são chave (MJPEG, ProRes, DNxHD...): cópia exata;
//   - outros codecs (VP9, MPEG-4, WMV...): a parte é recodificada inteira em
//     H.264 (exato, mas mais lento);
//   - modo "quadros-chave": só cópia; os cortes já vêm nos quadros-chave.
// Áudio e legendas são sempre copiados (pacotes que cruzam o corte entram e o
// MP4 recorta pela lista de edição). Metadados, capítulos, rotação e capa vão
// junto.
//
// Tempos na API: microssegundos desde o início do arquivo (como no player).
#include <algorithm>
#include <cmath>
#include <deque>
#include <functional>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <vector>

#include "common.hpp"
#include "filume_core.h"

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/avutil.h>
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <libavutil/pixdesc.h>
#include <libswscale/swscale.h>
}

#ifndef _WIN32
#include <dlfcn.h>
#include <unistd.h>
#endif

#pragma GCC diagnostic ignored "-Wdeprecated-declarations"

namespace {

// ------------------------------------------------------------ carregamento
#define FL_LAVU(X)            \
  X(avutil_version)           \
  X(av_frame_alloc)           \
  X(av_frame_free)            \
  X(av_frame_unref)           \
  X(av_frame_get_buffer)      \
  X(av_frame_copy_props)      \
  X(av_rescale_q)             \
  X(av_rescale_q_rnd)         \
  X(av_dict_set)              \
  X(av_dict_copy)             \
  X(av_dict_get)              \
  X(av_dict_free)             \
  X(av_opt_set)               \
  X(av_strerror)              \
  X(av_malloc)                \
  X(av_mallocz)               \
  X(av_free)                  \
  X(av_realloc_array)         \
  X(av_log_set_level)         \
  X(av_pix_fmt_desc_get)
#define FL_LAVC(X)                    \
  X(avcodec_version)                  \
  X(avcodec_find_decoder)             \
  X(avcodec_find_encoder_by_name)     \
  X(avcodec_alloc_context3)           \
  X(avcodec_free_context)             \
  X(avcodec_parameters_to_context)    \
  X(avcodec_parameters_from_context)  \
  X(avcodec_parameters_copy)          \
  X(avcodec_open2)                    \
  X(avcodec_send_packet)              \
  X(avcodec_receive_frame)            \
  X(avcodec_send_frame)               \
  X(avcodec_receive_packet)           \
  X(avcodec_descriptor_get)           \
  X(av_packet_alloc)                  \
  X(av_packet_free)                   \
  X(av_packet_unref)                  \
  X(av_packet_ref)                    \
  X(av_packet_clone)                  \
  X(av_packet_rescale_ts)             \
  X(av_new_packet)                    \
  X(av_packet_copy_props)
#define FL_LAVF(X)                       \
  X(avformat_version)                    \
  X(avformat_open_input)                 \
  X(avformat_find_stream_info)           \
  X(avformat_close_input)                \
  X(av_read_frame)                       \
  X(av_seek_frame)                       \
  X(av_find_best_stream)                 \
  X(avformat_alloc_output_context2)      \
  X(avformat_new_stream)                 \
  X(avformat_write_header)               \
  X(av_interleaved_write_frame)          \
  X(av_write_trailer)                    \
  X(avformat_free_context)               \
  X(avio_open)                           \
  X(avio_closep)                         \
  X(avformat_query_codec)                \
  X(av_guess_format)                     \
  X(av_codec_get_id)                     \
  X(avformat_index_get_entries_count)    \
  X(avformat_index_get_entry)
#define FL_SWS(X)       \
  X(sws_getContext)     \
  X(sws_scale_frame)    \
  X(sws_freeContext)

struct Api {
#define X(name) decltype(&::name) name = nullptr;
  FL_LAVU(X) FL_LAVC(X) FL_LAVF(X) FL_SWS(X)
#undef X
} F;

std::mutex g_load;
bool g_ready = false;
std::string g_dir;
std::string g_why;

void* open_lib(const std::string& path) {
#ifdef _WIN32
  return (void*)LoadLibraryExW(fl::widen(path).c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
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

std::string lib_name(const char* base, int major) {
#ifdef _WIN32
  return std::string(base) + "-" + std::to_string(major) + ".dll";
#else
  return "lib" + std::string(base) + ".so." + std::to_string(major);
#endif
}

bool load() {
  std::lock_guard<std::mutex> lk(g_load);
  if (g_ready) return true;
  std::vector<std::string> dirs;
  if (const char* env = std::getenv("FILUME_FFMPEG")) dirs.emplace_back(env);
#ifdef _WIN32
  dirs.push_back(fl::join(fl::exe_dir(), "engines\\ffmpeg"));
#else
  dirs.push_back(fl::join(fl::exe_dir(), "engines/ffmpeg"));
#endif
  g_why = "o motor de edição de vídeo (FFmpeg) não está instalado";
  struct L {
    const char* base;
    int major;
  };
  const L libs[] = {{"avutil", LIBAVUTIL_VERSION_MAJOR},
                    {"swscale", LIBSWSCALE_VERSION_MAJOR},
                    {"avcodec", LIBAVCODEC_VERSION_MAJOR},
                    {"avformat", LIBAVFORMAT_VERSION_MAJOR}};
  for (const auto& d : dirs) {
    if (!fl::file_exists(fl::join(d, lib_name("avformat", LIBAVFORMAT_VERSION_MAJOR)))) continue;
    void* h[4] = {};
    bool ok = true;
    for (int i = 0; i < 4 && ok; i++) {
      std::string p = fl::join(d, lib_name(libs[i].base, libs[i].major));
      h[i] = open_lib(p);
      if (!h[i]) {
#ifdef _WIN32
        g_why = "não foi possível carregar " + p + " (erro " + std::to_string(GetLastError()) + ")";
#else
        g_why = "não foi possível carregar " + p + ": " + dlerror();
#endif
        ok = false;
      }
    }
    if (!ok) continue;
#define X(name)                                                       \
  if (!(F.name = reinterpret_cast<decltype(F.name)>(sym(h[0], #name)))) ok = false;
    FL_LAVU(X)
#undef X
#define X(name)                                                       \
  if (!(F.name = reinterpret_cast<decltype(F.name)>(sym(h[1], #name)))) ok = false;
    FL_SWS(X)
#undef X
#define X(name)                                                       \
  if (!(F.name = reinterpret_cast<decltype(F.name)>(sym(h[2], #name)))) ok = false;
    FL_LAVC(X)
#undef X
#define X(name)                                                       \
  if (!(F.name = reinterpret_cast<decltype(F.name)>(sym(h[3], #name)))) ok = false;
    FL_LAVF(X)
#undef X
    if (!ok) {
      g_why = "as bibliotecas em " + d + " não são da versão esperada do FFmpeg";
      continue;
    }
    if ((F.avformat_version() >> 16) != LIBAVFORMAT_VERSION_MAJOR || (F.avcodec_version() >> 16) != LIBAVCODEC_VERSION_MAJOR ||
        (F.avutil_version() >> 16) != LIBAVUTIL_VERSION_MAJOR) {
      g_why = "a versão do FFmpeg em " + d + " não é compatível";
      continue;
    }
    F.av_log_set_level(AV_LOG_ERROR);
    g_dir = d;
    g_ready = true;
    return true;
  }
  return false;
}

std::string av_err(int e) {
  char b[256] = {};
  F.av_strerror(e, b, sizeof b);
  return b;
}

const AVRational US = {1, 1000000};
constexpr int64_t END = INT64_MAX;
// Folga ao comparar o tempo de um quadro com um corte (arredondamentos de
// segundos em ponto flutuante para microssegundos).
constexpr int64_t TOL = 2;

// ------------------------------------------------------------ NAL
struct Nal {
  const uint8_t* p;
  size_t n;
};

std::vector<Nal> split_annexb(const uint8_t* d, size_t n) {
  std::vector<Nal> out;
  size_t i = 0, start = SIZE_MAX;
  while (i + 2 < n) {
    if (d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1) {
      if (start != SIZE_MAX) {
        size_t end = i;
        while (end > start && d[end - 1] == 0) end--;
        out.push_back({d + start, end - start});
      }
      i += 3;
      start = i;
    } else {
      i++;
    }
  }
  if (start != SIZE_MAX && start < n) out.push_back({d + start, n - start});
  return out;
}

std::vector<Nal> split_lp(const uint8_t* d, size_t n, int len) {
  std::vector<Nal> out;
  size_t i = 0;
  while (i + len <= n) {
    size_t s = 0;
    for (int k = 0; k < len; k++) s = (s << 8) | d[i + k];
    i += len;
    if (s > n - i) break;
    out.push_back({d + i, s});
    i += s;
  }
  return out;
}

bool is_annexb(const uint8_t* d, size_t n) {
  return n >= 4 && d[0] == 0 && d[1] == 0 && (d[2] == 1 || (d[2] == 0 && d[3] == 1));
}

int nal_type(bool hevc, const Nal& n) {
  if (!n.n) return -1;
  return hevc ? (n.p[0] >> 1) & 0x3f : n.p[0] & 0x1f;
}

// ue(v) depois de `skip` bytes de cabeçalho (sem bytes de prevenção de emulação)
int read_ue(const Nal& n, size_t skip) {
  std::vector<uint8_t> r;
  for (size_t i = 0; i < n.n && r.size() < 64; i++) {
    if (i >= 2 && n.p[i] == 3 && n.p[i - 1] == 0 && n.p[i - 2] == 0) continue;
    r.push_back(n.p[i]);
  }
  size_t bit = skip * 8;
  auto get = [&]() -> int {
    if (bit / 8 >= r.size()) return 0;
    int v = (r[bit / 8] >> (7 - bit % 8)) & 1;
    bit++;
    return v;
  };
  int zeros = 0;
  while (get() == 0 && zeros < 32) zeros++;
  uint32_t v = 0;
  for (int i = 0; i < zeros; i++) v = (v << 1) | get();
  return (int)((1u << zeros) - 1 + v);
}

// Parâmetros (avcC / hvcC ou Annex B) de um fluxo.
struct ParamSets {
  bool hevc = false;
  int lp = 0;                   // tamanho do prefixo de comprimento; 0 = Annex B
  std::vector<std::vector<uint8_t>> sps, pps, vps;
  std::vector<uint8_t> avcc_tail;  // bytes depois dos PPS no avcC (perfis altos)
};

ParamSets parse_extradata(bool hevc, const uint8_t* d, size_t n) {
  ParamSets ps;
  ps.hevc = hevc;
  if (!d || !n) return ps;
  auto add = [&](const uint8_t* p, size_t len) {
    Nal x{p, len};
    int t = nal_type(hevc, x);
    std::vector<uint8_t> v(p, p + len);
    if (hevc ? t == 33 : t == 7) ps.sps.push_back(v);
    else if (hevc ? t == 34 : t == 8) ps.pps.push_back(v);
    else if (hevc && t == 32) ps.vps.push_back(v);
  };
  if (is_annexb(d, n)) {
    for (auto& x : split_annexb(d, n)) add(x.p, x.n);
    return ps;
  }
  if (d[0] != 1) return ps;
  if (!hevc) {
    if (n < 7) return ps;
    ps.lp = (d[4] & 3) + 1;
    size_t i = 5;
    int ns = d[i++] & 0x1f;
    for (int k = 0; k < ns && i + 2 <= n; k++) {
      size_t l = (d[i] << 8) | d[i + 1];
      i += 2;
      if (i + l > n) return ps;
      add(d + i, l);
      i += l;
    }
    if (i >= n) return ps;
    int np = d[i++];
    for (int k = 0; k < np && i + 2 <= n; k++) {
      size_t l = (d[i] << 8) | d[i + 1];
      i += 2;
      if (i + l > n) return ps;
      add(d + i, l);
      i += l;
    }
    ps.avcc_tail.assign(d + std::min(i, n), d + n);
  } else {
    if (n < 23) return ps;
    ps.lp = (d[21] & 3) + 1;
    size_t i = 22;
    int arrays = d[i++];
    for (int a = 0; a < arrays && i + 3 <= n; a++) {
      i++;  // tipo
      int cnt = (d[i] << 8) | d[i + 1];
      i += 2;
      for (int k = 0; k < cnt && i + 2 <= n; k++) {
        size_t l = (d[i] << 8) | d[i + 1];
        i += 2;
        if (i + l > n) return ps;
        add(d + i, l);
        i += l;
      }
    }
  }
  return ps;
}

void put_nal(std::vector<uint8_t>& out, const uint8_t* p, size_t n, int lp) {
  if (lp == 0) {
    out.insert(out.end(), {0, 0, 0, 1});
  } else {
    for (int k = lp - 1; k >= 0; k--) out.push_back((uint8_t)(n >> (8 * k)));
  }
  out.insert(out.end(), p, p + n);
}

// Novo avcC com os SPS/PPS originais e os do x264.
std::vector<uint8_t> build_avcc(const uint8_t* orig, size_t n, const ParamSets& src, const ParamSets& enc) {
  std::vector<uint8_t> o(orig, orig + 5);
  auto sps = src.sps;
  sps.insert(sps.end(), enc.sps.begin(), enc.sps.end());
  auto pps = src.pps;
  pps.insert(pps.end(), enc.pps.begin(), enc.pps.end());
  o.push_back(0xe0 | (uint8_t)std::min<size_t>(sps.size(), 31));
  for (size_t k = 0; k < sps.size() && k < 31; k++) {
    o.push_back((uint8_t)(sps[k].size() >> 8));
    o.push_back((uint8_t)sps[k].size());
    o.insert(o.end(), sps[k].begin(), sps[k].end());
  }
  o.push_back((uint8_t)std::min<size_t>(pps.size(), 255));
  for (size_t k = 0; k < pps.size() && k < 255; k++) {
    o.push_back((uint8_t)(pps[k].size() >> 8));
    o.push_back((uint8_t)pps[k].size());
    o.insert(o.end(), pps[k].begin(), pps[k].end());
  }
  o.insert(o.end(), src.avcc_tail.begin(), src.avcc_tail.end());
  (void)n;
  return o;
}

// ------------------------------------------------------------ entrada
struct Input {
  AVFormatContext* f = nullptr;
  int vi = -1;           // vídeo principal (-1 = só áudio)
  int64_t start_us = 0;  // início do arquivo (o player conta a partir daqui)
  ~Input() {
    if (f) F.avformat_close_input(&f);
  }
  bool open(const std::string& path, std::string& err, bool info = true) {
    int r = F.avformat_open_input(&f, path.c_str(), nullptr, nullptr);
    if (r < 0) {
      err = "não foi possível abrir o vídeo (" + av_err(r) + ")";
      return false;
    }
    if (info && (r = F.avformat_find_stream_info(f, nullptr)) < 0) {
      err = "não foi possível ler o vídeo (" + av_err(r) + ")";
      return false;
    }
    start_us = f->start_time != AV_NOPTS_VALUE ? f->start_time : 0;
    vi = -1;
    for (unsigned i = 0; i < f->nb_streams; i++) {
      AVStream* s = f->streams[i];
      if (s->codecpar->codec_type != AVMEDIA_TYPE_VIDEO || (s->disposition & AV_DISPOSITION_ATTACHED_PIC)) continue;
      if (vi < 0 || (s->disposition & AV_DISPOSITION_DEFAULT && !(f->streams[vi]->disposition & AV_DISPOSITION_DEFAULT)))
        vi = (int)i;
    }
    if (vi >= 0) {
      int best = F.av_find_best_stream(f, AVMEDIA_TYPE_VIDEO, -1, -1, nullptr, 0);
      if (best >= 0 && !(f->streams[best]->disposition & AV_DISPOSITION_ATTACHED_PIC)) vi = best;
    }
    return true;
  }
  AVStream* vs() const { return vi >= 0 ? f->streams[vi] : nullptr; }
  // tempo (µs, contado do início do arquivo) de um pts no fluxo s
  int64_t t(int s, int64_t pts) const {
    if (pts == AV_NOPTS_VALUE) return AV_NOPTS_VALUE;
    return F.av_rescale_q(pts, f->streams[s]->time_base, US) - start_us;
  }
  int64_t duration_us() const {
    if (f->duration > 0) return f->duration;
    int64_t d = 0;
    for (unsigned i = 0; i < f->nb_streams; i++) {
      AVStream* s = f->streams[i];
      if (s->duration > 0) d = std::max(d, F.av_rescale_q(s->duration, s->time_base, US));
    }
    return d;
  }
  // posiciona antes de `us` (num quadro-chave do vídeo)
  void seek(int64_t us) {
    if (us <= 0) {
      // MPEG-TS/PS: a busca por tempo pode cair depois do 1º quadro-chave;
      // volta ao primeiro byte de dados
      std::string n = f->iformat->name;
      if ((n == "mpegts" || n == "mpeg" || n == "mpegvideo") && F.av_seek_frame(f, -1, 0, AVSEEK_FLAG_BYTE) >= 0) return;
      F.av_seek_frame(f, -1, f->start_time != AV_NOPTS_VALUE ? f->start_time : 0, AVSEEK_FLAG_BACKWARD);
      return;
    }
    if (vi >= 0) {
      int64_t ts = F.av_rescale_q(us + start_us, US, f->streams[vi]->time_base);
      if (F.av_seek_frame(f, vi, ts, AVSEEK_FLAG_BACKWARD) >= 0) return;
    }
    F.av_seek_frame(f, -1, us + start_us, AVSEEK_FLAG_BACKWARD);
  }
};

struct Pkt {
  AVPacket* p;
  Pkt() : p(F.av_packet_alloc()) {}
  ~Pkt() { F.av_packet_free(&p); }
};

using PacketPtr = std::unique_ptr<AVPacket, void (*)(AVPacket*)>;
PacketPtr clone(const AVPacket* p) {
  return PacketPtr(F.av_packet_clone(p), [](AVPacket* x) { F.av_packet_free(&x); });
}

// ------------------------------------------------------------ análise
enum Method { M_NOVIDEO = 0, M_SMART = 1, M_INTRA = 2, M_FULL = 3 };

bool smart_codec(AVCodecID id) { return id == AV_CODEC_ID_H264 || id == AV_CODEC_ID_HEVC; }

const AVCodec* encoder_for(AVCodecID id) {
  if (id == AV_CODEC_ID_HEVC) return F.avcodec_find_encoder_by_name("libx265");
  return F.avcodec_find_encoder_by_name("libx264");
}

bool intra_only(AVCodecID id) {
  const AVCodecDescriptor* d = F.avcodec_descriptor_get(id);
  if (d && (d->props & AV_CODEC_PROP_INTRA_ONLY)) return true;
  switch (id) {
    case AV_CODEC_ID_FFV1:
    case AV_CODEC_ID_HUFFYUV:
    case AV_CODEC_ID_FFVHUFF:
    case AV_CODEC_ID_UTVIDEO:
    case AV_CODEC_ID_CFHD:
      return true;
    default:
      return false;
  }
}

// Primeiros pacotes do vídeo têm pts? (AVI com quadros B não tem)
bool has_pts(const std::string& path, int vi) {
  Input in;
  std::string e;
  if (!in.open(path, e, false)) return false;
  Pkt k;
  int seen = 0;
  while (seen < 60 && F.av_read_frame(in.f, k.p) >= 0) {
    if (k.p->stream_index == vi) {
      seen++;
      if (k.p->pts == AV_NOPTS_VALUE) {
        F.av_packet_unref(k.p);
        return false;
      }
    }
    F.av_packet_unref(k.p);
  }
  return true;
}

std::string ext_lower(const std::string& path) { return fl::extension_of(path); }

bool mov_family(const AVInputFormat* f) { return f && std::string(f->name).find("mp4") != std::string::npos; }

int method_of(Input& in, const std::string& path) {
  AVStream* v = in.vs();
  if (!v) return M_NOVIDEO;
  AVCodecID id = v->codecpar->codec_id;
  if (intra_only(id)) return M_INTRA;
  if (smart_codec(id) && encoder_for(id) && has_pts(path, in.vi)) return M_SMART;
  return M_FULL;
}

// extensão das partes: a do original, ou mp4/mkv quando o vídeo é recodificado em H.264
std::string out_ext(Input& in, const std::string& path, int method, bool keyframes) {
  std::string ext = ext_lower(path);
  if (ext.empty() || !F.av_guess_format(nullptr, ("x." + ext).c_str(), nullptr)) ext = "mkv";
  if (method != M_FULL || keyframes) return ext;
  const AVOutputFormat* of = F.av_guess_format(nullptr, ("x." + ext).c_str(), nullptr);
  bool ok = of && F.avformat_query_codec(of, AV_CODEC_ID_H264, FF_COMPLIANCE_NORMAL) == 1 &&
            (ext == "mp4" || ext == "mov" || ext == "m4v" || ext == "mkv" || ext == "ts" || ext == "m2ts" || ext == "mts");
  if (ok) {
    for (unsigned i = 0; i < in.f->nb_streams; i++) {
      AVCodecParameters* c = in.f->streams[i]->codecpar;
      if ((int)i == in.vi || c->codec_type == AVMEDIA_TYPE_DATA || c->codec_type == AVMEDIA_TYPE_ATTACHMENT) continue;
      if (F.avformat_query_codec(of, c->codec_id, FF_COMPLIANCE_NORMAL) == 0) ok = false;
    }
  }
  if (ok) return ext;
  return mov_family(in.f->iformat) ? "mp4" : "mkv";
}

// ------------------------------------------------------------ vigia
// Segundo leitor só do vídeo, um pouco à frente do principal: diz onde está o
// próximo quadro-chave e se ele tem quadros "anteriores" (GOP aberto: quadros
// exibidos antes dele que só são decodificados depois dele).
struct Key {
  int64_t pts = 0;
  bool leading = false;
  bool known = false;
};

struct Scout {
  Input in;
  int vi = -1;
  std::deque<Key> keys;
  bool eof = false;
  Pkt k;
  bool open(const std::string& path, int64_t from_us, std::string& err) {
    if (!in.open(path, err, false)) return false;
    vi = in.vi;
    if (vi < 0) return false;
    for (unsigned i = 0; i < in.f->nb_streams; i++)
      if ((int)i != vi) in.f->streams[i]->discard = AVDISCARD_ALL;
    in.seek(from_us);
    return true;
  }
  void read_one() {
    if (eof) return;
    if (F.av_read_frame(in.f, k.p) < 0) {
      eof = true;
      for (auto& x : keys) x.known = true;
      return;
    }
    if (k.p->stream_index == vi && k.p->pts != AV_NOPTS_VALUE && !(k.p->flags & AV_PKT_FLAG_DISCARD)) {
      if (k.p->flags & AV_PKT_FLAG_KEY) {
        if (!keys.empty()) keys.back().known = true;
        if (keys.empty() || k.p->pts > keys.back().pts) keys.push_back({k.p->pts, false, false});
      } else if (!keys.empty() && !keys.back().known) {
        if (k.p->pts < keys.back().pts) keys.back().leading = true;
        else keys.back().known = true;
      }
    }
    F.av_packet_unref(k.p);
  }
  // próximo quadro-chave com pts > x
  std::optional<Key> next_after(int64_t x) {
    for (;;) {
      while (!keys.empty() && keys.front().pts <= x) keys.pop_front();
      if (!keys.empty() && keys.front().known) return keys.front();
      if (eof) return keys.empty() ? std::nullopt : std::optional<Key>(keys.front());
      read_one();
    }
  }
};

// ------------------------------------------------------------ recodificação
bool fmt_supported(const AVCodec* c, AVPixelFormat f) {
  if (!c->pix_fmts) return true;
  for (const AVPixelFormat* p = c->pix_fmts; *p != AV_PIX_FMT_NONE; p++)
    if (*p == f) return true;
  return false;
}

AVPixelFormat fallback_fmt(const AVCodec* c, AVPixelFormat src) {
  const AVPixFmtDescriptor* d = F.av_pix_fmt_desc_get(src);
  bool deep = d && d->comp[0].depth > 8;
  AVPixelFormat want = deep ? AV_PIX_FMT_YUV420P10LE : AV_PIX_FMT_YUV420P;
  if (fmt_supported(c, want)) return want;
  return AV_PIX_FMT_YUV420P;
}

struct EncSpec {
  bool smart = true;      // trecho de borda (sem quadros B) ou parte inteira
  bool global_header = false;
  int sps_id = 0;         // x264
};

// Decodifica pacotes e recodifica os quadros com pts em [lo, hi).
struct Recoder {
  AVStream* st = nullptr;
  AVCodecContext* dec = nullptr;
  AVCodecContext* enc = nullptr;
  SwsContext* sws = nullptr;
  AVFrame* fr = nullptr;
  AVFrame* conv = nullptr;
  AVPacket* out = nullptr;
  int64_t lo = AV_NOPTS_VALUE, hi = END;  // no tempo do fluxo
  int frames = 0;
  std::string err;
  std::function<bool(AVPacket*)> sink;   // recebe cada pacote codificado
  std::vector<std::pair<int64_t, int64_t>> durations;  // pts -> duração do quadro original

  ~Recoder() { close(); }
  void close() {
    if (dec) F.avcodec_free_context(&dec);
    if (enc) F.avcodec_free_context(&enc);
    if (sws) F.sws_freeContext(sws), sws = nullptr;
    if (fr) F.av_frame_free(&fr);
    if (conv) F.av_frame_free(&conv);
    if (out) F.av_packet_free(&out);
  }

  bool open_decoder(AVStream* s) {
    st = s;
    const AVCodec* c = F.avcodec_find_decoder(s->codecpar->codec_id);
    if (!c) return (err = "não há decodificador para este vídeo"), false;
    dec = F.avcodec_alloc_context3(c);
    F.avcodec_parameters_to_context(dec, s->codecpar);
    dec->pkt_timebase = s->time_base;
    dec->thread_count = 0;
    int r = F.avcodec_open2(dec, c, nullptr);
    if (r < 0) return (err = "não foi possível decodificar o vídeo (" + av_err(r) + ")"), false;
    fr = F.av_frame_alloc();
    out = F.av_packet_alloc();
    return true;
  }

  // Abre o codificador (precisa do formato de saída do decodificador).
  bool open_encoder(const AVCodec* codec, const EncSpec& sp, AVPixelFormat src_fmt) {
    enc = F.avcodec_alloc_context3(codec);
    AVCodecParameters* p = st->codecpar;
    enc->width = p->width;
    enc->height = p->height;
    enc->sample_aspect_ratio = p->sample_aspect_ratio.num ? p->sample_aspect_ratio : st->sample_aspect_ratio;
    enc->pix_fmt = fmt_supported(codec, src_fmt) ? src_fmt : fallback_fmt(codec, src_fmt);
    enc->color_range = p->color_range;
    enc->color_primaries = p->color_primaries;
    enc->color_trc = p->color_trc;
    enc->colorspace = p->color_space;
    enc->chroma_sample_location = p->chroma_location;
    enc->field_order = AV_FIELD_PROGRESSIVE;
    enc->time_base = st->time_base;
    AVRational fr_ = st->avg_frame_rate.num ? st->avg_frame_rate : st->r_frame_rate;
    if (fr_.num && fr_.den) enc->framerate = fr_;
    enc->thread_count = 0;
    if (sp.global_header) enc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    bool big = (int64_t)p->width * p->height > 1920LL * 1088;
    std::string name = codec->name;
    if (sp.smart) {
      enc->max_b_frames = 0;
      enc->gop_size = 100000;
    }
    if (name == "libx264") {
      F.av_opt_set(enc->priv_data, "preset", big ? "fast" : "medium", 0);
      F.av_opt_set(enc->priv_data, "crf", sp.smart ? "16" : "18", 0);
      std::string xp = "log-level=error";
      if (sp.smart) xp += ":sps-id=" + std::to_string(sp.sps_id) + ":bframes=0";
      F.av_opt_set(enc->priv_data, "x264-params", xp.c_str(), 0);
    } else if (name == "libx265") {
      F.av_opt_set(enc->priv_data, "preset", big ? "faster" : "fast", 0);
      F.av_opt_set(enc->priv_data, "crf", "18", 0);
      std::string xp = "log-level=error:info=0";
      if (sp.smart) xp += ":bframes=0:repeat-headers=1";
      F.av_opt_set(enc->priv_data, "x265-params", xp.c_str(), 0);
    }
    int r = F.avcodec_open2(enc, codec, nullptr);
    if (r < 0) return (err = "não foi possível iniciar o codificador " + name + " (" + av_err(r) + ")"), false;
    return true;
  }

  bool encode(AVFrame* f) {
    int r = F.avcodec_send_frame(enc, f);
    if (r < 0 && r != AVERROR_EOF) return (err = "falha ao codificar (" + av_err(r) + ")"), false;
    for (;;) {
      r = F.avcodec_receive_packet(enc, out);
      if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) return true;
      if (r < 0) return (err = "falha ao codificar (" + av_err(r) + ")"), false;
      if (out->duration <= 0) {
        for (auto& d : durations)
          if (d.first == out->pts) out->duration = d.second;
      }
      bool ok = sink(out);
      F.av_packet_unref(out);
      if (!ok) return false;
    }
  }

  int64_t seen_pts = AV_NOPTS_VALUE, seen_step = 0;  // último quadro decodificado e o passo

  bool take(AVFrame* f) {
    int64_t pts = f->pts != AV_NOPTS_VALUE ? f->pts : f->best_effort_timestamp;
    // quadro sem tempo (fim de AVI com quadros B empacotados): vem logo depois do anterior
    if (pts == AV_NOPTS_VALUE && seen_pts != AV_NOPTS_VALUE)
      pts = seen_pts + (f->duration > 0 ? f->duration : std::max<int64_t>(seen_step, 1));
    if (pts == AV_NOPTS_VALUE) return true;
    if (seen_pts != AV_NOPTS_VALUE && pts > seen_pts) seen_step = pts - seen_pts;
    seen_pts = pts;
    if (pts < lo || pts >= hi) return true;
    f->pts = pts;
    durations.push_back({pts, f->duration});
    if (durations.size() > 512) durations.erase(durations.begin(), durations.begin() + 256);
    f->pict_type = AV_PICTURE_TYPE_NONE;
    AVFrame* src = f;
    if (f->format != enc->pix_fmt || f->width != enc->width || f->height != enc->height) {
      if (!sws)
        sws = F.sws_getContext(f->width, f->height, (AVPixelFormat)f->format, enc->width, enc->height, enc->pix_fmt,
                               SWS_BICUBIC, nullptr, nullptr, nullptr);
      if (!conv) conv = F.av_frame_alloc();
      F.av_frame_unref(conv);
      conv->format = enc->pix_fmt;
      conv->width = enc->width;
      conv->height = enc->height;
      if (!sws || F.av_frame_get_buffer(conv, 0) < 0 || F.sws_scale_frame(sws, conv, f) < 0)
        return (err = "falha ao converter o formato dos quadros"), false;
      F.av_frame_copy_props(conv, f);
      src = conv;
    }
    frames++;
    return encode(src);
  }

  bool drain() {
    for (;;) {
      int r = F.avcodec_receive_frame(dec, fr);
      if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) return true;
      if (r < 0) return true;  // quadro danificado: segue
      bool ok = take(fr);
      F.av_frame_unref(fr);
      if (!ok) return false;
    }
  }

  bool push(const AVPacket* p) {
    int r = F.avcodec_send_packet(dec, p);
    if (r == AVERROR(EAGAIN)) {
      if (!drain()) return false;
      r = F.avcodec_send_packet(dec, p);
    }
    return drain();
  }

  bool finish() {
    F.avcodec_send_packet(dec, nullptr);
    if (!drain()) return false;
    return encode(nullptr);
  }
};


// ------------------------------------------------------------ uma parte
struct OutStream {
  int out = -1;
  int64_t last_dts = AV_NOPTS_VALUE;  // no tempo do fluxo de entrada
  bool done = false;
  bool audio = false;
};

struct PartResult {
  int64_t bytes = 0;
  int copied = 0, encoded = 0;
};

class Cutter {
 public:
  Cutter(const std::string& in_path, bool keyframes, int64_t A, int64_t B, const std::string& out_path, const std::string& tmp,
         std::function<bool(double)> progress)
      : in_path(in_path), keyframes(keyframes), A(A), B(B), out_path(out_path), tmp(tmp), progress(std::move(progress)) {}
  ~Cutter() {
    frag.reset();
    if (oc) {
      if (oc->pb) F.avio_closep(&oc->pb);
      F.avformat_free_context(oc);
    }
  }

  // 0 ok · 1 cancelado · -1 erro (err)
  int run(PartResult& res) {
    if (!in.open(in_path, err)) return -1;
    method = method_of(in, in_path);
    if (keyframes && (method == M_SMART || method == M_FULL)) method = M_KEYS;
    if (!setup()) return -1;
    int r = loop();
    if (r != 0) return r;
    if (in.vi >= 0 && !wrote_video) return (err = "nenhum quadro de vídeo neste trecho"), -1;
    if ((r = F.av_write_trailer(oc)) < 0) return (err = "falha ao gravar o arquivo (" + av_err(r) + ")"), -1;
    F.avio_closep(&oc->pb);
    res.bytes = (int64_t)fl::file_size(tmp);
    res.copied = copied;
    res.encoded = encoded;
    return 0;
  }
  std::string err;

 private:
  static constexpr int M_KEYS = 10;  // cópia a partir dos quadros-chave
  std::string in_path;
  bool keyframes;
  int64_t A, B;  // µs
  std::string out_path, tmp;
  std::function<bool(double)> progress;
  Input in;
  AVFormatContext* oc = nullptr;
  std::vector<OutStream> map;
  int method = M_SMART;
  ParamSets src_ps;
  bool hevc = false;
  int lp = 0;       // prefixo de comprimento do vídeo de saída (0 = Annex B)
  int sps_id = 0;
  const AVCodec* codec = nullptr;
  AVPixelFormat dec_fmt = AV_PIX_FMT_NONE;
  bool wrote_video = false;
  int copied = 0, encoded = 0;

  // ---- estado do vídeo
  enum St { PRE, LEAD, COPY, COPY_TO_END, COPY_UNTIL_KEY, COPY_KEYS, FRAG, DONE };
  St st = PRE, after_lead = COPY;
  int64_t lo = 0, hi = END;         // limites exatos no tempo do fluxo de vídeo: [lo, hi)
  std::vector<PacketPtr> gop;       // desde o último quadro-chave
  std::vector<PacketPtr> lead;      // para decodificar a cabeça
  int64_t k1 = 0, D = 0, maxcopy = AV_NOPTS_VALUE, stop_key = AV_NOPTS_VALUE;
  bool head_needed = false, reorder = true, frag_to_idr = false;
  std::unique_ptr<Recoder> frag;    // trecho recodificado em fluxo (cauda ou parte inteira)
  int64_t frag_stop = AV_NOPTS_VALUE;  // 1º quadro-chave >= B visto durante o trecho
  std::unique_ptr<Scout> scout;
  std::optional<Key> last_nk;

  bool in_A(int64_t pts) const { return pts >= lo; }
  bool in_B(int64_t pts) const { return pts < hi; }

  bool setup() {
    int r = F.avformat_alloc_output_context2(&oc, nullptr, nullptr, out_path.c_str());
    if (r < 0 || !oc) return (err = "formato de saída não suportado"), false;
    map.assign(in.f->nb_streams, {});
    F.av_dict_copy(&oc->metadata, in.f->metadata, 0);
    AVStream* vs = in.vs();
    if (vs) {
      hevc = vs->codecpar->codec_id == AV_CODEC_ID_HEVC;
      lo = F.av_rescale_q_rnd(A - TOL + in.start_us, US, vs->time_base, (AVRounding)(AV_ROUND_UP | AV_ROUND_PASS_MINMAX));
      hi = B == END ? END : F.av_rescale_q_rnd(B - TOL + in.start_us, US, vs->time_base, (AVRounding)(AV_ROUND_UP | AV_ROUND_PASS_MINMAX));
      if (method == M_SMART || method == M_FULL) {
        codec = encoder_for(method == M_FULL ? AV_CODEC_ID_H264 : vs->codecpar->codec_id);
        if (!codec) return (err = "o codificador de vídeo não está disponível"), false;
        dec_fmt = (AVPixelFormat)vs->codecpar->format;
        if (dec_fmt == AV_PIX_FMT_NONE) dec_fmt = AV_PIX_FMT_YUV420P;
      }
    } else {
      st = DONE;
    }
    bool mkv = std::string(oc->oformat->name).find("matroska") != std::string::npos;
    for (unsigned i = 0; i < in.f->nb_streams; i++) {
      AVStream* is = in.f->streams[i];
      AVCodecParameters* ip = is->codecpar;
      bool main = (int)i == in.vi;
      bool cover = ip->codec_type == AVMEDIA_TYPE_VIDEO && (is->disposition & AV_DISPOSITION_ATTACHED_PIC);
      bool keep = main || cover || ip->codec_type == AVMEDIA_TYPE_AUDIO || ip->codec_type == AVMEDIA_TYPE_SUBTITLE ||
                  (ip->codec_type == AVMEDIA_TYPE_ATTACHMENT && mkv);
      if (!keep) continue;
      if (!main && ip->codec_type != AVMEDIA_TYPE_ATTACHMENT &&
          F.avformat_query_codec(oc->oformat, ip->codec_id, FF_COMPLIANCE_NORMAL) == 0)
        continue;
      AVStream* os = F.avformat_new_stream(oc, nullptr);
      if (!os) return (err = "sem memória"), false;
      map[i].out = os->index;
      map[i].audio = ip->codec_type == AVMEDIA_TYPE_AUDIO;
      if (ip->codec_type == AVMEDIA_TYPE_ATTACHMENT || cover) map[i].done = true;
      os->time_base = is->time_base;
      os->disposition = is->disposition;
      os->sample_aspect_ratio = is->sample_aspect_ratio;
      os->avg_frame_rate = is->avg_frame_rate;
      os->r_frame_rate = is->r_frame_rate;
      F.av_dict_copy(&os->metadata, is->metadata, 0);
      F.avcodec_parameters_copy(os->codecpar, ip);
      uint32_t tag = ip->codec_tag;
      os->codecpar->codec_tag = 0;
      if (tag && oc->oformat->codec_tag && F.av_codec_get_id(oc->oformat->codec_tag, tag) == ip->codec_id)
        os->codecpar->codec_tag = tag;
    }
    if (vs && map[in.vi].out >= 0) {
      AVStream* os = oc->streams[map[in.vi].out];
      if (method == M_SMART) {
        src_ps = parse_extradata(hevc, vs->codecpar->extradata, vs->codecpar->extradata_size);
        lp = src_ps.lp;
        if (!hevc) {
          // id livre para o SPS/PPS do x264
          std::vector<int> used;
          for (auto& x : src_ps.sps) used.push_back(read_ue({x.data(), x.size()}, 4));
          for (auto& x : src_ps.pps) used.push_back(read_ue({x.data(), x.size()}, 1));
          sps_id = 1;
          while (sps_id < 31 && std::find(used.begin(), used.end(), sps_id) != used.end()) sps_id++;
          if (lp) {
            // SPS/PPS do x264 (abrindo um codificador igual ao dos trechos) entram no avcC
            Recoder probe;
            probe.st = vs;
            if (!probe.open_encoder(codec, EncSpec{true, true, sps_id}, dec_fmt)) return (err = probe.err), false;
            ParamSets enc_ps = parse_extradata(false, probe.enc->extradata, probe.enc->extradata_size);
            if (enc_ps.sps.empty() || enc_ps.pps.empty()) return (err = "o x264 não gerou os parâmetros do vídeo"), false;
            auto avcc = build_avcc(vs->codecpar->extradata, vs->codecpar->extradata_size, src_ps, enc_ps);
            F.av_free(os->codecpar->extradata);
            os->codecpar->extradata = (uint8_t*)F.av_mallocz(avcc.size() + AV_INPUT_BUFFER_PADDING_SIZE);
            memcpy(os->codecpar->extradata, avcc.data(), avcc.size());
            os->codecpar->extradata_size = (int)avcc.size();
          }
        }
      } else if (method == M_FULL) {
        Recoder probe;
        probe.st = vs;
        if (!probe.open_encoder(codec, EncSpec{false, (oc->oformat->flags & AVFMT_GLOBALHEADER) != 0, 0}, dec_fmt))
          return (err = probe.err), false;
        AVRational tb = os->time_base;
        F.avcodec_parameters_from_context(os->codecpar, probe.enc);
        os->codecpar->codec_tag = 0;
        os->time_base = tb;
      }
    }
    // capítulos dentro da parte
    for (unsigned c = 0; c < in.f->nb_chapters; c++) {
      AVChapter* ch = in.f->chapters[c];
      int64_t s = F.av_rescale_q(ch->start, ch->time_base, US) - in.start_us;
      int64_t e = F.av_rescale_q(ch->end, ch->time_base, US) - in.start_us;
      if (e <= A || (B != END && s >= B)) continue;
      auto** arr = (AVChapter**)F.av_realloc_array(oc->chapters, oc->nb_chapters + 1, sizeof(AVChapter*));
      if (!arr) return (err = "sem memória"), false;
      oc->chapters = arr;
      AVChapter* n = (AVChapter*)F.av_mallocz(sizeof(AVChapter));
      n->id = ch->id;
      n->time_base = US;
      n->start = std::max<int64_t>(0, s - A);
      n->end = (B == END ? e : std::min(e, B)) - A;
      F.av_dict_copy(&n->metadata, ch->metadata, 0);
      oc->chapters[oc->nb_chapters++] = n;
    }
    if (!(oc->oformat->flags & AVFMT_NOFILE)) {
      r = F.avio_open(&oc->pb, tmp.c_str(), AVIO_FLAG_WRITE);
      if (r < 0) return (err = "não foi possível criar " + fl::file_name_of(out_path) + " (" + av_err(r) + ")"), false;
    }
    r = F.avformat_write_header(oc, nullptr);
    if (r < 0) return (err = "não foi possível iniciar o arquivo de saída (" + av_err(r) + ")"), false;
    for (unsigned i = 0; i < in.f->nb_streams; i++) {
      AVStream* is = in.f->streams[i];
      if (map[i].out >= 0 && (is->disposition & AV_DISPOSITION_ATTACHED_PIC) && is->attached_pic.size > 0) {
        AVPacket* c = F.av_packet_clone(&is->attached_pic);
        c->stream_index = map[i].out;
        c->pts = c->dts = 0;
        F.av_interleaved_write_frame(oc, c);
        F.av_packet_free(&c);
      }
    }
    return true;
  }

  // grava um pacote do fluxo de entrada s (tempos no fluxo de entrada)
  bool write(int s, AVPacket* p) {
    OutStream& m = map[s];
    AVStream* is = in.f->streams[s];
    AVStream* os = oc->streams[m.out];
    int64_t off = F.av_rescale_q(A + in.start_us, US, is->time_base);
    if (p->dts == AV_NOPTS_VALUE) p->dts = p->pts;
    if (p->dts != AV_NOPTS_VALUE) {
      if (m.last_dts != AV_NOPTS_VALUE && p->dts <= m.last_dts) p->dts = m.last_dts + 1;
      if (p->pts != AV_NOPTS_VALUE && p->pts < p->dts) p->pts = p->dts;
      m.last_dts = p->dts;
    }
    if (p->pts != AV_NOPTS_VALUE) p->pts -= off;
    if (p->dts != AV_NOPTS_VALUE) p->dts -= off;
    p->stream_index = m.out;
    p->pos = -1;
    F.av_packet_rescale_ts(p, is->time_base, os->time_base);
    int r = F.av_interleaved_write_frame(oc, p);
    if (r < 0) return (err = "falha ao gravar o arquivo (" + av_err(r) + ")"), false;
    return true;
  }

  bool has_sps(const AVPacket* p) const {
    auto nals = lp ? split_lp(p->data, p->size, lp) : split_annexb(p->data, p->size);
    for (auto& n : nals)
      if (nal_type(hevc, n) == (hevc ? 33 : 7)) return true;
    return false;
  }

  // H.264: quadro IDR (o decodificador zera as referências)
  bool is_idr(const AVPacket* p) const {
    auto nals = lp ? split_lp(p->data, p->size, lp) : split_annexb(p->data, p->size);
    for (auto& n : nals)
      if (nal_type(false, n) == 5) return true;
    return false;
  }

  bool write_copy(const AVPacket* src, bool first_key) {
    PacketPtr p = clone(src);
    if (first_key && method == M_SMART && (hevc || lp == 0) && !has_sps(p.get())) {
      // os parâmetros originais de volta antes do primeiro quadro-chave copiado
      std::vector<uint8_t> buf;
      for (auto& v : src_ps.vps) put_nal(buf, v.data(), v.size(), lp);
      for (auto& v : src_ps.sps) put_nal(buf, v.data(), v.size(), lp);
      for (auto& v : src_ps.pps) put_nal(buf, v.data(), v.size(), lp);
      if (!buf.empty()) {
        buf.insert(buf.end(), p->data, p->data + p->size);
        PacketPtr n(F.av_packet_alloc(), [](AVPacket* x) { F.av_packet_free(&x); });
        F.av_new_packet(n.get(), (int)buf.size());
        memcpy(n->data, buf.data(), buf.size());
        F.av_packet_copy_props(n.get(), p.get());
        p = std::move(n);
      }
    }
    if (p->pts != AV_NOPTS_VALUE) maxcopy = maxcopy == AV_NOPTS_VALUE ? p->pts : std::max(maxcopy, p->pts);
    copied++;
    wrote_video = true;
    return write(in.vi, p.get());
  }

  bool write_encoded(AVPacket* e, bool own_dts) {
    PacketPtr p(F.av_packet_alloc(), [](AVPacket* x) { F.av_packet_free(&x); });
    if (method == M_SMART && lp) {
      std::vector<uint8_t> buf;
      auto nals = is_annexb(e->data, e->size) ? split_annexb(e->data, e->size) : split_lp(e->data, e->size, 4);
      for (auto& n : nals) put_nal(buf, n.p, n.n, lp);
      F.av_new_packet(p.get(), (int)buf.size());
      memcpy(p->data, buf.data(), buf.size());
      F.av_packet_copy_props(p.get(), e);
    } else {
      F.av_packet_ref(p.get(), e);
    }
    if (!own_dts) p->dts = p->pts - D;  // trecho sem quadros B
    encoded++;
    wrote_video = true;
    return write(in.vi, p.get());
  }

  std::unique_ptr<Recoder> recoder(int64_t from, int64_t to, bool own_dts) {
    auto r = std::make_unique<Recoder>();
    if (!r->open_decoder(in.vs())) return (err = r->err), nullptr;
    bool gh = method == M_SMART ? (lp != 0 && !hevc) : (oc->oformat->flags & AVFMT_GLOBALHEADER) != 0;
    if (!r->open_encoder(codec, EncSpec{method == M_SMART, gh, sps_id}, dec_fmt)) return (err = r->err), nullptr;
    r->lo = from;
    r->hi = to;
    r->sink = [this, own_dts](AVPacket* e) { return write_encoded(e, own_dts); };
    return r;
  }

  bool start_frag(std::vector<PacketPtr>& feed, int64_t from, bool own_dts) {
    frag = recoder(from, hi, own_dts);
    if (!frag) return false;
    for (auto& p : feed)
      if (!frag->push(p.get())) return (err = frag->err), false;
    feed.clear();
    frag_stop = AV_NOPTS_VALUE;
    st = FRAG;
    return true;
  }

  bool end_frag() {
    if (!frag) return true;
    bool ok = frag->finish();
    if (!ok) err = frag->err;
    frag.reset();
    st = DONE;
    return ok;
  }

  // cabeça: decodifica `lead` e grava os quadros [lo, k1)
  bool do_head() {
    if (head_needed) {
      auto r = recoder(lo, k1, false);
      if (!r) return false;
      for (auto& p : lead)
        if (!r->push(p.get())) return (err = r->err), false;
      if (!r->finish()) return (err = r->err), false;
    }
    lead.clear();
    return true;
  }

  std::optional<Key> next_key(int64_t pts) {
    if (!scout) return std::nullopt;
    return scout->next_after(pts);
  }

  // é o último quadro-chave antes de B? (o seguinte já está em B ou depois)
  bool last_before_B(const std::optional<Key>& nk) const { return !nk || !in_B(nk->pts); }

  int64_t hi_exact_key(int64_t pts) const {
    // quadro-chave no próprio corte: nenhum quadro entre ele e B
    return pts >= hi && in.t(in.vi, pts) <= B + TOL ? pts : INT64_MIN;
  }

  // ---- um pacote de vídeo, em ordem de decodificação
  bool video(PacketPtr p) {
    // recodificando tudo, pacotes só com dts (AVI) também servem: o
    // decodificador acha o tempo de cada quadro
    int64_t cts = p->pts != AV_NOPTS_VALUE ? p->pts : (method == M_FULL ? p->dts : AV_NOPTS_VALUE);
    if (cts == AV_NOPTS_VALUE) return true;
    bool key = (p->flags & AV_PKT_FLAG_KEY) != 0;
    if (st == PRE && method == M_FULL) {
      if (key && !in_A(cts)) gop.clear();
      if (gop.empty() && !key) return true;
      gop.push_back(std::move(p));
      return start_frag(gop, lo, true);
    }
    if (st == FRAG && method == M_FULL) {
      if (frag_stop != AV_NOPTS_VALUE && cts > frag_stop) return end_frag();
      if (key && !in_B(cts) && frag_stop == AV_NOPTS_VALUE) frag_stop = cts;
      if (!frag->push(p.get())) return (err = frag->err), false;
      return true;
    }
    switch (st) {
      case PRE:
        if (method == M_INTRA) {
          if (!in_B(p->pts)) return st = DONE, true;
          return in_A(p->pts) ? write_copy(p.get(), false) : true;
        }
        if (method == M_KEYS) {
          if (key && in_A(p->pts)) {
            if (!in_B(p->pts)) return st = DONE, true;
            k1 = p->pts;
            st = COPY_KEYS;
            return write_copy(p.get(), false);
          }
          return true;
        }
        // o GOP anterior ao 1º quadro-chave dentro da parte alimenta a cabeça
        if (key && !in_A(p->pts)) gop.clear();
        if (gop.empty() && !key) return true;
        // corte inteligente
        if (key && in_A(p->pts) && !hevc && !gop.empty() && in.t(in.vi, p->pts) > A + TOL && !is_idr(p.get())) {
          // H.264 com GOP aberto: depois dos quadros recodificados a cópia só
          // pode começar num IDR (sem ele, as referências antigas continuam
          // valendo no decodificador). Recodifica em fluxo até o próximo IDR.
          const AVPacket* k0 = gop.front().get();
          D = k0->dts != AV_NOPTS_VALUE ? k0->pts - k0->dts : 0;
          gop.push_back(std::move(p));
          if (!start_frag(gop, lo, false)) return false;
          frag_to_idr = true;
          return true;
        }
        if (key && in_A(p->pts)) {
          if (!in_B(p->pts)) {
            // nenhum quadro-chave dentro da parte: recodifica a parte toda
            int64_t kp = p->pts;
            gop.push_back(std::move(p));
            D = 0;
            if (!start_frag(gop, lo, false)) return false;
            frag_stop = kp;
            return true;
          }
          k1 = p->pts;
          D = p->dts != AV_NOPTS_VALUE ? p->pts - p->dts : 0;
          reorder = in.vs()->codecpar->video_delay > 0 || D > 0;
          head_needed = !gop.empty() && in.t(in.vi, k1) > A + TOL;
          last_nk = next_key(k1);
          after_lead = COPY;
          if (B != END && last_before_B(last_nk)) {
            if (!reorder) {
              after_lead = COPY_TO_END;
            } else if (last_nk && hi_exact_key(last_nk->pts) == last_nk->pts && !last_nk->leading) {
              after_lead = COPY_UNTIL_KEY;
              stop_key = last_nk->pts;
            } else {
              // único quadro-chave da parte e o fim precisa ser recodificado: parte toda
              gop.push_back(std::move(p));
              D = 0;
              return start_frag(gop, lo, false);
            }
          }
          lead = std::move(gop);
          gop.clear();
          lead.push_back(clone(p.get()));
          gop.push_back(std::move(p));
          st = LEAD;
          return true;
        }
        gop.push_back(std::move(p));
        return true;

      case LEAD:
        if (!key && p->pts < k1) {  // quadro exibido antes de K1 (GOP aberto): só para a cabeça
          if (head_needed) lead.push_back(std::move(p));
          return true;
        }
        if (!do_head()) return false;
        if (!write_copy(gop.back().get(), true)) return false;
        st = after_lead;
        return video(std::move(p));

      case COPY:
        if (key) {
          if (B == END) {
            gop.clear();
            if (!write_copy(p.get(), false)) return false;
            gop.push_back(std::move(p));
            return true;
          }
          if (!in_B(p->pts)) return st = DONE, true;
          bool kn_leading = !(last_nk && last_nk->pts == p->pts) || last_nk->leading;
          std::optional<Key> nk = next_key(p->pts);
          if (!last_before_B(nk)) {
            last_nk = nk;
            gop.clear();
            if (!write_copy(p.get(), false)) return false;
            gop.push_back(std::move(p));
            return true;
          }
          last_nk = nk;
          if (!reorder) {
            st = COPY_TO_END;
            return write_copy(p.get(), false);
          }
          if (nk && hi_exact_key(nk->pts) == nk->pts && !nk->leading) {
            st = COPY_UNTIL_KEY;
            stop_key = nk->pts;
            return write_copy(p.get(), false);
          }
          // cauda: recodifica de Kn (com o GOP anterior, se Kn tem quadros anteriores) até B
          std::vector<PacketPtr> feed;
          if (kn_leading) feed = std::move(gop);
          gop.clear();
          feed.push_back(std::move(p));
          int64_t from = maxcopy == AV_NOPTS_VALUE ? lo : maxcopy + 1;
          return start_frag(feed, from, false);
        }
        if (!in_A(p->pts)) return true;  // quadro anterior a K1 que chegou atrasado
        if (!write_copy(p.get(), false)) return false;
        if (reorder) gop.push_back(std::move(p));
        return true;

      case COPY_TO_END:
        if (!in_B(p->pts)) return st = DONE, true;
        return write_copy(p.get(), false);

      case COPY_UNTIL_KEY:
        if (key && p->pts >= stop_key) return st = DONE, true;
        return write_copy(p.get(), false);

      case COPY_KEYS:
        if (key && !in_B(p->pts)) return st = DONE, true;
        if (p->pts < k1) return true;
        return write_copy(p.get(), false);

      case FRAG: {
        if (frag_to_idr && key && in_B(p->pts) && is_idr(p.get())) {
          // chegou o IDR: termina a cabeça antes dele e segue copiando
          frag->hi = p->pts;
          bool ok = frag->finish();
          if (!ok) err = frag->err;
          frag.reset();
          if (!ok) return false;
          frag_to_idr = false;
          gop.clear();
          st = PRE;
          return video(std::move(p));
        }
        if (frag_stop != AV_NOPTS_VALUE && p->pts > frag_stop) return end_frag();
        if (key && !in_B(p->pts) && frag_stop == AV_NOPTS_VALUE) {
          frag_stop = p->pts;
          if (!reorder) return end_frag();
        }
        if (!frag->push(p.get())) return (err = frag->err), false;
        return true;
      }
      case DONE:
        return true;
    }
    return true;
  }

  // fim do arquivo: fecha o que estiver aberto
  bool video_eof() {
    switch (st) {
      case PRE:
        if (method == M_SMART && !gop.empty()) {
          D = 0;
          if (!start_frag(gop, lo, false)) return false;
          return end_frag();
        }
        return true;
      case LEAD:
        if (!do_head()) return false;
        if (!write_copy(gop.back().get(), true)) return false;
        st = DONE;
        return true;
      case FRAG:
        return end_frag();
      default:
        st = DONE;
        return true;
    }
  }

  bool other(PacketPtr p) {
    int s = p->stream_index;
    OutStream& m = map[s];
    AVStream* is = in.f->streams[s];
    int64_t ts = p->pts != AV_NOPTS_VALUE ? p->pts : p->dts;
    if (ts == AV_NOPTS_VALUE) return true;
    int64_t t0 = in.t(s, ts);
    int64_t dur = p->duration > 0 ? F.av_rescale_q(p->duration, is->time_base, US) : 0;
    if (B != END && t0 >= B) {
      if (m.audio) m.done = true;
      return true;
    }
    if (is->codecpar->codec_type == AVMEDIA_TYPE_SUBTITLE) {
      if (dur > 0 ? t0 + dur <= A : t0 < A) return true;
      if (t0 < A) {  // legenda que já estava na tela: começa no corte
        int64_t a = F.av_rescale_q(A + in.start_us, US, is->time_base);
        p->duration -= a - ts;
        p->pts = p->dts = a;
      }
      if (B != END && dur > 0 && t0 + dur > B) p->duration = F.av_rescale_q(B + in.start_us, US, is->time_base) - p->pts;
      return write(s, p.get());
    }
    // áudio: pacotes que cruzam o corte entram onde há lista de edição (MP4/MOV
    // recortam o excesso); nos outros contêineres um tempo negativo deslocaria
    // a parte toda, então o áudio começa no primeiro pacote depois do corte
    bool trims = (oc->oformat->flags & AVFMT_TS_NEGATIVE) != 0;
    if (trims ? (dur > 0 ? t0 + dur <= A : t0 < A) : t0 < A - TOL) return true;
    return write(s, p.get());
  }

  int loop() {
    const int vi = in.vi;
    Pkt k;
    std::deque<PacketPtr> pending;
    // posição: num quadro-chave anterior a A (volta mais se a busca cair depois de A)
    if (vi >= 0 && A > 0) {
      for (int64_t back : {3000000LL, 15000000LL, 60000000LL, -1LL}) {
        pending.clear();
        int64_t target = back < 0 ? 0 : std::max<int64_t>(0, A - back);
        in.seek(target);
        bool ok = false;
        for (int n = 0; n < 50000; n++) {
          if (F.av_read_frame(in.f, k.p) < 0) break;
          PacketPtr c = clone(k.p);
          F.av_packet_unref(k.p);
          bool key = c->stream_index == vi && (c->flags & AV_PKT_FLAG_KEY) && c->pts != AV_NOPTS_VALUE;
          int64_t pts = c->pts;
          pending.push_back(std::move(c));
          if (key) {
            ok = pts <= lo || target == 0;
            break;
          }
        }
        if (ok || target == 0) break;
      }
    } else {
      in.seek(std::max<int64_t>(0, A - 1000000));
    }
    if (method == M_SMART) {
      scout = std::make_unique<Scout>();
      std::string e;
      if (!scout->open(in_path, std::max<int64_t>(0, A - 3000000), e)) scout.reset();
    }
    int64_t span = (B == END ? std::max<int64_t>(in.duration_us() - A, 1) : B - A);
    int n = 0;
    bool any_audio = false;
    for (auto& m : map)
      if (m.out >= 0 && m.audio) any_audio = true;
    for (;;) {
      PacketPtr p(nullptr, [](AVPacket* x) { F.av_packet_free(&x); });
      if (!pending.empty()) {
        p = std::move(pending.front());
        pending.pop_front();
      } else {
        int r = F.av_read_frame(in.f, k.p);
        if (r < 0) break;
        p = clone(k.p);
        F.av_packet_unref(k.p);
      }
      int s = p->stream_index;
      if (s < 0 || s >= (int)map.size()) continue;
      if (s == vi) {
        int64_t pts = p->pts;
        if (!video(std::move(p))) return -1;
        if (++n % 32 == 0 && pts != AV_NOPTS_VALUE && progress) {
          double f = (double)(in.t(vi, pts) - A) / span;
          if (!progress(std::clamp(f, 0.0, 1.0))) return 1;
        }
      } else if (map[s].out >= 0 && !map[s].done) {
        int64_t ts = p->pts;
        if (!other(std::move(p))) return -1;
        if (vi < 0 && ++n % 64 == 0 && ts != AV_NOPTS_VALUE && progress) {
          double f = (double)(in.t(s, ts) - A) / span;
          if (!progress(std::clamp(f, 0.0, 1.0))) return 1;
        }
      }
      if (st == DONE) {
        bool all = true;
        for (auto& m : map)
          if (m.out >= 0 && m.audio && !m.done) all = false;
        if (all && (any_audio || vi >= 0)) break;
      }
    }
    if (!video_eof()) return -1;
    return 0;
  }
};

std::string tmp_path_for(const std::string& path) { return path + ".fltmp"; }

bool replace_file(const std::string& from, const std::string& to) {
#ifdef _WIN32
  return MoveFileExW(fl::widen(from).c_str(), fl::widen(to).c_str(), MOVEFILE_REPLACE_EXISTING) != 0;
#else
  return std::rename(from.c_str(), to.c_str()) == 0;
#endif
}

void remove_file(const std::string& p) {
#ifdef _WIN32
  DeleteFileW(fl::widen(p).c_str());
#else
  std::remove(p.c_str());
#endif
}

}  // namespace

// ------------------------------------------------------------ API C
extern "C" {

int fl_vsplit_engine(char** where) {
  if (where) *where = nullptr;
  if (!load()) {
    fl::set_error(g_why);
    return -1;
  }
  if (!F.avcodec_find_encoder_by_name("libx264")) {
    fl::set_error("o motor de vídeo não tem o codificador H.264");
    return -1;
  }
  if (where) *where = fl::dup_cstr(g_dir);
  return 0;
}

int fl_vsplit_probe(const char* path, FlVSplitInfo* info) {
  if (!load()) return fl::set_error(g_why), -1;
  *info = FlVSplitInfo{};
  Input in;
  std::string err;
  if (!in.open(path, err)) return fl::set_error(err), -1;
  info->duration_us = in.duration_us();
  info->bytes = (int64_t)fl::file_size(path);
  fl::copy_str(info->container, sizeof info->container, in.f->iformat->name);
  for (unsigned i = 0; i < in.f->nb_streams; i++) {
    auto t = in.f->streams[i]->codecpar->codec_type;
    if (t == AVMEDIA_TYPE_AUDIO) info->audio_tracks++;
    if (t == AVMEDIA_TYPE_SUBTITLE) info->subtitle_tracks++;
  }
  info->chapters = (int32_t)in.f->nb_chapters;
  info->method = method_of(in, path);
  if (AVStream* v = in.vs()) {
    info->has_video = 1;
    info->width = v->codecpar->width;
    info->height = v->codecpar->height;
    AVRational r = v->avg_frame_rate.num ? v->avg_frame_rate : v->r_frame_rate;
    info->fps = r.den ? av_q2d(r) : 0;
    info->reorder = v->codecpar->video_delay > 0;
    const AVCodecDescriptor* d = F.avcodec_descriptor_get(v->codecpar->codec_id);
    fl::copy_str(info->vcodec, sizeof info->vcodec, d ? d->name : "?");
    // intervalo entre quadros-chave: dos primeiros quadros-chave
    Input s;
    if (s.open(path, err, false)) {
      for (unsigned i = 0; i < s.f->nb_streams; i++)
        if ((int)i != s.vi) s.f->streams[i]->discard = AVDISCARD_ALL;
      Pkt k;
      std::vector<int64_t> keys;
      int n = 0;
      while (keys.size() < 6 && n++ < 3000 && F.av_read_frame(s.f, k.p) >= 0) {
        if (k.p->stream_index == s.vi && (k.p->flags & AV_PKT_FLAG_KEY) && k.p->pts != AV_NOPTS_VALUE)
          keys.push_back(s.t(s.vi, k.p->pts));
        F.av_packet_unref(k.p);
      }
      if (keys.size() >= 2) info->key_interval = (keys.back() - keys.front()) / 1e6 / (keys.size() - 1);
    }
  }
  fl::copy_str(info->ext_exact, sizeof info->ext_exact, out_ext(in, path, info->method, false));
  fl::copy_str(info->ext_fast, sizeof info->ext_fast, out_ext(in, path, info->method, true));
  return 0;
}

char* fl_vsplit_chapters(const char* path) {
  if (!load()) return fl::set_error(g_why), nullptr;
  Input in;
  std::string err;
  if (!in.open(path, err, false)) return fl::set_error(err), nullptr;
  std::string out;
  for (unsigned c = 0; c < in.f->nb_chapters; c++) {
    AVChapter* ch = in.f->chapters[c];
    int64_t s = F.av_rescale_q(ch->start, ch->time_base, US) - in.start_us;
    int64_t e = F.av_rescale_q(ch->end, ch->time_base, US) - in.start_us;
    std::string title;
    if (AVDictionaryEntry* t = F.av_dict_get(ch->metadata, "title", nullptr, 0)) title = t->value;
    for (char& ch2 : title)
      if (ch2 == '\t' || ch2 == '\n' || ch2 == '\r') ch2 = ' ';
    out += std::to_string(s) + "\t" + std::to_string(e) + "\t" + title + "\n";
  }
  return fl::dup_cstr(out);
}

int fl_vsplit_snap(const char* path, const int64_t* times, int32_t n, int64_t* out) {
  if (!load()) return fl::set_error(g_why), -1;
  Input in;
  std::string err;
  if (!in.open(path, err)) return fl::set_error(err), -1;
  if (in.vi < 0) {
    for (int i = 0; i < n; i++) out[i] = times[i];
    return 0;
  }
  for (unsigned i = 0; i < in.f->nb_streams; i++)
    if ((int)i != in.vi) in.f->streams[i]->discard = AVDISCARD_ALL;
  Pkt k;
  for (int i = 0; i < n; i++) {
    int64_t c = times[i];
    int64_t before = INT64_MIN, after = INT64_MIN;
    for (int64_t back : {2000000LL, 20000000LL, -1LL}) {
      in.seek(back < 0 ? 0 : std::max<int64_t>(0, c - back));
      before = after = INT64_MIN;
      int guard = 0;
      while (guard++ < 200000 && F.av_read_frame(in.f, k.p) >= 0) {
        bool key = k.p->stream_index == in.vi && (k.p->flags & AV_PKT_FLAG_KEY) && k.p->pts != AV_NOPTS_VALUE;
        int64_t t = key ? in.t(in.vi, k.p->pts) : 0;
        F.av_packet_unref(k.p);
        if (!key) continue;
        if (t <= c + TOL) before = t;
        else {
          after = t;
          break;
        }
      }
      if (before != INT64_MIN || back < 0) break;
    }
    if (before == INT64_MIN) out[i] = after == INT64_MIN ? c : after;
    else if (after == INT64_MIN) out[i] = before;
    else out[i] = (c - before <= after - c) ? before : after;
    if (out[i] < 0) out[i] = 0;
  }
  return 0;
}

int fl_vsplit_frame_at(const char* path, int64_t t, int64_t* out) {
  *out = t;
  if (!load()) return fl::set_error(g_why), -1;
  Input in;
  std::string err;
  if (!in.open(path, err)) return fl::set_error(err), -1;
  if (in.vi < 0) return 0;
  for (unsigned i = 0; i < in.f->nb_streams; i++)
    if ((int)i != in.vi) in.f->streams[i]->discard = AVDISCARD_ALL;
  // o quadro na tela no instante t é o de maior pts <= t (com 1 ms de folga
  // para o arredondamento do player). Em ordem de decodificação, quando o dts
  // passa de t nenhum pacote seguinte pode ter pts menor.
  const int64_t slack = 1000;
  Pkt k;
  for (int64_t back : {0LL, 3000000LL, 30000000LL, -1LL}) {
    in.seek(back < 0 ? 0 : std::max<int64_t>(0, t - back));
    int64_t best = INT64_MIN;
    bool first = true, early = false;
    int guard = 0;
    while (guard++ < 500000 && F.av_read_frame(in.f, k.p) >= 0) {
      if (k.p->stream_index != in.vi || k.p->pts == AV_NOPTS_VALUE) {
        F.av_packet_unref(k.p);
        continue;
      }
      int64_t pt = in.t(in.vi, k.p->pts);
      int64_t dt = k.p->dts != AV_NOPTS_VALUE ? in.t(in.vi, k.p->dts) : pt;
      bool key = (k.p->flags & AV_PKT_FLAG_KEY) != 0;
      F.av_packet_unref(k.p);
      if (first) {
        first = false;
        // a busca caiu depois de t ou fora de um quadro-chave: volta mais
        if ((pt > t + slack || !key) && back >= 0) {
          early = true;
          break;
        }
      }
      if (pt <= t + slack && pt > best) best = pt;
      if (dt > t + slack) break;
    }
    if (early) continue;
    if (best != INT64_MIN) *out = std::max<int64_t>(0, best);
    return 0;
  }
  return 0;
}

int fl_vsplit_profile(const char* path, int64_t** pairs, int32_t* count, FlVSplitProgress progress, void* user) {
  *pairs = nullptr;
  *count = 0;
  if (!load()) return fl::set_error(g_why), -1;
  Input in;
  std::string err;
  if (!in.open(path, err)) return fl::set_error(err), -1;
  int64_t size = (int64_t)fl::file_size(path);
  std::vector<int64_t> v;
  int idx = in.vi >= 0 ? in.vi : 0;
  if (in.f->nb_streams == 0) return fl::set_error("arquivo sem faixas"), -1;
  AVStream* st = in.f->streams[idx];
  // índice do contêiner (MP4/MOV, MKV com Cues, AVI): sem ler o arquivo todo
  F.av_seek_frame(in.f, idx, st->duration > 0 ? st->duration : INT64_MAX / 4, AVSEEK_FLAG_BACKWARD);
  int ne = F.avformat_index_get_entries_count(st);
  int keys = 0;
  for (int i = 0; i < ne; i++) {
    const AVIndexEntry* e = F.avformat_index_get_entry(st, i);
    if (!(e->flags & AVINDEX_KEYFRAME) || e->pos < 0) continue;
    v.push_back(in.t(idx, e->timestamp));
    v.push_back(e->pos);
    keys++;
  }
  if (keys < 2) {
    v.clear();
    F.av_seek_frame(in.f, -1, in.f->start_time != AV_NOPTS_VALUE ? in.f->start_time : 0, AVSEEK_FLAG_BACKWARD);
    Pkt k;
    int n = 0;
    while (F.av_read_frame(in.f, k.p) >= 0) {
      bool mark = k.p->stream_index == idx && (in.vi < 0 || (k.p->flags & AV_PKT_FLAG_KEY)) && k.p->pts != AV_NOPTS_VALUE && k.p->pos >= 0;
      if (mark) {
        v.push_back(in.t(idx, k.p->pts));
        v.push_back(k.p->pos);
      }
      int64_t pos = k.p->pos;
      F.av_packet_unref(k.p);
      if (progress && ++n % 256 == 0 && size > 0 && pos >= 0 && !progress(user, 0, (double)pos / size)) return 1;
    }
  }
  v.push_back(in.duration_us());
  v.push_back(size);
  *count = (int32_t)(v.size() / 2);
  *pairs = (int64_t*)std::malloc(v.size() * sizeof(int64_t));
  memcpy(*pairs, v.data(), v.size() * sizeof(int64_t));
  return 0;
}

int fl_vsplit_run(const char* in, const char* out_dir, const FlVSplitPart* parts, int32_t n, const FlVSplitOptions* o,
                  FlVSplitProgress progress, FlVSplitDone done, void* user) {
  if (!load()) return fl::set_error(g_why), -1;
  if (n <= 0) return fl::set_error("nenhuma parte"), -1;
  std::string dir = out_dir;
  if (!fl::is_directory(dir) && !fl::make_dirs(dir)) return fl::set_error("não foi possível criar a pasta " + dir), -1;
  std::vector<std::string> outs;
  for (int i = 0; i < n; i++) {
    std::string p = fl::join(dir, parts[i].name);
    if (!o->overwrite && fl::file_exists(p)) return fl::set_error("já existe um arquivo com o nome " + std::string(parts[i].name)), -2;
    if (fl::lower(p) == fl::lower(in)) return fl::set_error("o nome de uma parte é o do próprio vídeo"), -1;
    outs.push_back(p);
  }
  int64_t dur = 0;
  {
    Input i0;
    std::string e;
    if (!i0.open(in, e)) return fl::set_error(e), -1;
    dur = i0.duration_us();
  }
  std::vector<int64_t> len(n);
  int64_t total = 0;
  for (int i = 0; i < n; i++) {
    int64_t e = parts[i].end_us < 0 ? std::max(dur, parts[i].start_us + 1) : parts[i].end_us;
    len[i] = std::max<int64_t>(1, e - parts[i].start_us);
    total += len[i];
  }
  int64_t before = 0;
  for (int i = 0; i < n; i++) {
    std::string tmp = tmp_path_for(outs[i]);
    remove_file(tmp);
    int64_t B = parts[i].end_us < 0 ? END : parts[i].end_us;
    auto cb = [&](double f) {
      if (!progress) return true;
      return progress(user, i, (before + f * len[i]) / (double)total) != 0;
    };
    PartResult res;
    int r;
    std::string err;
    {
      Cutter c(in, o->keyframes != 0, parts[i].start_us, B, outs[i], tmp, cb);
      r = c.run(res);
      err = c.err;
    }
    if (r != 0) {
      remove_file(tmp);
      if (r == 1) return 1;
      fl::set_error("parte " + std::to_string(i + 1) + ": " + err);
      return -1;
    }
    if (!replace_file(tmp, outs[i])) {
      remove_file(tmp);
      return fl::set_error("não foi possível salvar " + std::string(parts[i].name)), -1;
    }
    before += len[i];
    if (done) {
      FlVSplitResult rr{};
      rr.bytes = res.bytes;
      rr.frames_copied = res.copied;
      rr.frames_encoded = res.encoded;
      done(user, i, &rr);
    }
    if (progress && !progress(user, i, before / (double)total)) return 1;
  }
  return 0;
}

}  // extern "C"
