// Converter áudio e vídeo (FiConverter).
//
// O formato de saída vem do nome do arquivo (.mp4, .mkv, .mp3, .flac...).
// Cada faixa é tratada separadamente:
//   - vídeo: copiado quando o contêiner novo aceita o codec e nada precisa
//     mudar (troca de contêiner: instantânea e sem perda); senão recodificado
//     em H.264/H.265 com qualidade constante (CRF) e, fora da qualidade Alta,
//     um teto de taxa de bits (como na exportação do FiMotion);
//   - áudio: copiado quando já está no codec do destino (e não ficaria
//     menor recodificando); senão recodificado no codec do contêiner (MP3,
//     AAC, Opus, Vorbis, FLAC, ALAC, PCM, WMA). O swresample converte taxa,
//     formato das amostras e canais;
//   - legendas, capítulos, etiquetas e capa vão junto quando o destino aceita.
// A gravação é num temporário ao lado do destino, trocado pelo nome final só
// no fim. Só o protocolo "file" existe no motor (sem rede).
#include <algorithm>
#include <cmath>
#include <cstring>
#include <functional>
#include <memory>
#include <string>
#include <vector>

#include "common.hpp"
#include "ffapi.hpp"
#include "filume_core.h"

#pragma GCC diagnostic ignored "-Wdeprecated-declarations"

using namespace flff;

namespace {

const AVRational US = {1, 1000000};

struct In {
  AVFormatContext* f = nullptr;
  int vi = -1, ai = -1;
  int64_t start_us = 0;
  ~In() {
    if (f) F.avformat_close_input(&f);
  }
  bool open(const std::string& path, std::string& err) {
    int r = F.avformat_open_input(&f, path.c_str(), nullptr, nullptr);
    if (r < 0) return (err = (r == AVERROR_INVALIDDATA ? std::string("o arquivo está danificado, incompleto ou não é áudio nem vídeo") : "não foi possível abrir o arquivo (" + av_err(r) + ")")), false;
    if ((r = F.avformat_find_stream_info(f, nullptr)) < 0) return (err = "não foi possível ler o arquivo (" + av_err(r) + ")"), false;
    start_us = f->start_time != AV_NOPTS_VALUE ? f->start_time : 0;
    int best = F.av_find_best_stream(f, AVMEDIA_TYPE_VIDEO, -1, -1, nullptr, 0);
    if (best >= 0 && !(f->streams[best]->disposition & AV_DISPOSITION_ATTACHED_PIC)) vi = best;
    if (vi < 0)
      for (unsigned i = 0; i < f->nb_streams; i++) {
        AVStream* s = f->streams[i];
        if (s->codecpar->codec_type == AVMEDIA_TYPE_VIDEO && !(s->disposition & AV_DISPOSITION_ATTACHED_PIC)) {
          vi = (int)i;
          break;
        }
      }
    ai = F.av_find_best_stream(f, AVMEDIA_TYPE_AUDIO, -1, -1, nullptr, 0);
    if (ai < 0) ai = -1;
    return true;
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
};

struct Pkt {
  AVPacket* p;
  Pkt() : p(F.av_packet_alloc()) {}
  ~Pkt() { F.av_packet_free(&p); }
};

std::string mux_name(const AVOutputFormat* of) { return of && of->name ? of->name : ""; }
bool is_mp4ish(const std::string& m) { return m == "mp4" || m == "mov" || m == "ipod" || m == "3gp"; }
bool accepts(const AVOutputFormat* of, AVCodecID id) { return F.avformat_query_codec(of, id, FF_COMPLIANCE_NORMAL) == 1; }

bool lossless_audio(AVCodecID id) {
  switch (id) {
    case AV_CODEC_ID_FLAC: case AV_CODEC_ID_ALAC: case AV_CODEC_ID_WAVPACK: case AV_CODEC_ID_APE: case AV_CODEC_ID_TTA:
    case AV_CODEC_ID_TRUEHD: case AV_CODEC_ID_MLP:
      return true;
    default:
      return id >= AV_CODEC_ID_PCM_S16LE && id < AV_CODEC_ID_ADPCM_IMA_QT;
  }
}

// codec de áudio padrão do contêiner
int default_audio(const std::string& m) {
  if (m == "mp3" || m == "avi") return FL_AC_MP3;
  if (m == "ogg" || m == "oga") return FL_AC_VORBIS;
  if (m == "opus" || m == "webm") return FL_AC_OPUS;
  if (m == "flac") return FL_AC_FLAC;
  if (m == "wav" || m == "w64" || m == "aiff") return FL_AC_PCM;
  if (m == "asf") return FL_AC_WMA;
  return FL_AC_AAC;  // mp4, mov, ipod (m4a), adts, mpegts, matroska
}

AVCodecID codec_id_of(int ac, bool big_endian, bool deep) {
  switch (ac) {
    case FL_AC_AAC: return AV_CODEC_ID_AAC;
    case FL_AC_MP3: return AV_CODEC_ID_MP3;
    case FL_AC_OPUS: return AV_CODEC_ID_OPUS;
    case FL_AC_VORBIS: return AV_CODEC_ID_VORBIS;
    case FL_AC_FLAC: return AV_CODEC_ID_FLAC;
    case FL_AC_ALAC: return AV_CODEC_ID_ALAC;
    case FL_AC_WMA: return AV_CODEC_ID_WMAV2;
    case FL_AC_PCM:
      if (big_endian) return deep ? AV_CODEC_ID_PCM_S24BE : AV_CODEC_ID_PCM_S16BE;
      return deep ? AV_CODEC_ID_PCM_S24LE : AV_CODEC_ID_PCM_S16LE;
    default: return AV_CODEC_ID_NONE;
  }
}

const char* encoder_name(int ac, bool big_endian, bool deep) {
  switch (ac) {
    case FL_AC_AAC: return "aac";
    case FL_AC_MP3: return "libmp3lame";
    case FL_AC_OPUS: return "libopus";
    case FL_AC_VORBIS: return "libvorbis";
    case FL_AC_FLAC: return "flac";
    case FL_AC_ALAC: return "alac";
    case FL_AC_WMA: return "wmav2";
    case FL_AC_PCM:
      if (big_endian) return deep ? "pcm_s24be" : "pcm_s16be";
      return deep ? "pcm_s24le" : "pcm_s16le";
    default: return nullptr;
  }
}

const char* audio_label(int ac) {
  switch (ac) {
    case FL_AC_AAC: return "AAC";
    case FL_AC_MP3: return "MP3";
    case FL_AC_OPUS: return "Opus";
    case FL_AC_VORBIS: return "Vorbis";
    case FL_AC_FLAC: return "FLAC";
    case FL_AC_ALAC: return "ALAC";
    case FL_AC_WMA: return "WMA";
    case FL_AC_PCM: return "PCM";
    default: return "?";
  }
}

// kbps (estéreo) por codec e qualidade (Alta, Equilibrada, Menor)
int default_kbps(int ac, int quality) {
  static const int t[][3] = {
      {0, 0, 0},        // auto
      {256, 192, 128},  // AAC
      {320, 192, 128},  // MP3
      {192, 128, 96},   // Opus
      {256, 160, 112},  // Vorbis
      {0, 0, 0},        // FLAC
      {0, 0, 0},        // ALAC
      {0, 0, 0},        // PCM
      {256, 192, 128},  // WMA
  };
  if (ac < 0 || ac > FL_AC_WMA) return 192;
  return t[ac][std::clamp(quality, 0, 2)];
}

// a amostra de origem tem mais de 16 bits (vai para 24 bits nos formatos sem perda)
bool deep_audio(const AVCodecParameters* p) {
  if (p->bits_per_raw_sample > 16) return true;
  switch (p->format) {
    case AV_SAMPLE_FMT_S32: case AV_SAMPLE_FMT_S32P: case AV_SAMPLE_FMT_FLT: case AV_SAMPLE_FMT_FLTP: case AV_SAMPLE_FMT_DBL:
    case AV_SAMPLE_FMT_DBLP:
      // decodificadores com perda (AAC, MP3...) também entregam float: 16 bits bastam
      return lossless_audio(p->codec_id);
    default:
      return false;
  }
}

// ------------------------------------------------------------ vídeo
int even(double v) { return std::max(2, (int)std::lround(v / 2.0) * 2); }

void out_dims(const AVStream* s, int max_side, int& w, int& h) {
  w = s->codecpar->width;
  h = s->codecpar->height;
  int shorter = std::min(w, h);
  if (max_side <= 0 || shorter <= 0 || shorter <= max_side) {
    w = even(w), h = even(h);
    return;
  }
  double k = (double)max_side / shorter;
  w = even(w * k);
  h = even(h * k);
}

bool needs_resize(const AVStream* s, int max_side) {
  int shorter = std::min(s->codecpar->width, s->codecpar->height);
  return max_side > 0 && shorter > max_side;
}

double src_fps(const AVStream* s) {
  AVRational r = s->avg_frame_rate.num ? s->avg_frame_rate : s->r_frame_rate;
  return r.num && r.den ? av_q2d(r) : 0;
}

bool fmt_supported(const AVCodec* c, AVPixelFormat f) {
  if (!c->pix_fmts) return true;
  for (const AVPixelFormat* p = c->pix_fmts; *p != AV_PIX_FMT_NONE; p++)
    if (*p == f) return true;
  return false;
}

// O vídeo pode ir como está para este contêiner?
bool video_copyable(const AVOutputFormat* of, AVCodecID id) {
  if (!accepts(of, id)) return false;
  std::string m = mux_name(of);
  if (m == "matroska") return true;
  if (is_mp4ish(m))
    return id == AV_CODEC_ID_H264 || id == AV_CODEC_ID_HEVC || id == AV_CODEC_ID_AV1 || id == AV_CODEC_ID_MPEG4 ||
           (m == "mov" && id == AV_CODEC_ID_PRORES);
  if (m == "avi") return id == AV_CODEC_ID_H264 || id == AV_CODEC_ID_MPEG4 || id == AV_CODEC_ID_MJPEG;
  if (m == "mpegts") return id == AV_CODEC_ID_H264 || id == AV_CODEC_ID_HEVC || id == AV_CODEC_ID_MPEG2VIDEO;
  if (m == "webm") return id == AV_CODEC_ID_VP8 || id == AV_CODEC_ID_VP9 || id == AV_CODEC_ID_AV1;
  return true;
}

struct VideoEnc {
  AVStream* st = nullptr;
  AVCodecContext* dec = nullptr;
  AVCodecContext* enc = nullptr;
  SwsContext* sws = nullptr;
  int sws_w = 0, sws_h = 0, sws_f = -1;
  AVFrame* fr = nullptr;
  AVFrame* conv = nullptr;
  AVPacket* out = nullptr;
  int64_t offset = 0;
  int64_t seen_pts = AV_NOPTS_VALUE, seen_step = 0;
  int64_t last_us = 0;
  int64_t first_pkt = AV_NOPTS_VALUE, shift = 0;
  bool no_pts = false, shift_known = false;
  int frames = 0;
  std::string err;
  std::function<bool(AVPacket*)> sink;

  ~VideoEnc() {
    if (dec) F.avcodec_free_context(&dec);
    if (enc) F.avcodec_free_context(&enc);
    if (sws) F.sws_freeContext(sws);
    if (fr) F.av_frame_free(&fr);
    if (conv) F.av_frame_free(&conv);
    if (out) F.av_packet_free(&out);
  }

  bool open(AVStream* s, bool hevc, const FlMConvertOptions& o, bool global_header) {
    st = s;
    const AVCodec* dc = F.avcodec_find_decoder(s->codecpar->codec_id);
    if (!dc) return (err = "não há decodificador para este vídeo"), false;
    dec = F.avcodec_alloc_context3(dc);
    F.avcodec_parameters_to_context(dec, s->codecpar);
    dec->pkt_timebase = s->time_base;
    dec->thread_count = 0;
    int r = F.avcodec_open2(dec, dc, nullptr);
    if (r < 0) return (err = "não foi possível decodificar o vídeo (" + av_err(r) + ")"), false;
    fr = F.av_frame_alloc();
    out = F.av_packet_alloc();
    const AVCodec* codec = F.avcodec_find_encoder_by_name(hevc ? "libx265" : "libx264");
    if (!codec) return (err = std::string("o codificador ") + (hevc ? "H.265" : "H.264") + " não está disponível"), false;
    enc = F.avcodec_alloc_context3(codec);
    AVCodecParameters* p = s->codecpar;
    out_dims(s, o.max_height, enc->width, enc->height);
    enc->sample_aspect_ratio = p->sample_aspect_ratio.num ? p->sample_aspect_ratio : s->sample_aspect_ratio;
    const AVPixFmtDescriptor* d = F.av_pix_fmt_desc_get((AVPixelFormat)p->format);
    bool deep = d && d->comp[0].depth > 8;
    enc->pix_fmt = hevc && deep && fmt_supported(codec, AV_PIX_FMT_YUV420P10LE) ? AV_PIX_FMT_YUV420P10LE : AV_PIX_FMT_YUV420P;
    enc->color_range = p->color_range == AVCOL_RANGE_JPEG ? AVCOL_RANGE_JPEG : AVCOL_RANGE_MPEG;
    enc->color_primaries = p->color_primaries;
    enc->color_trc = p->color_trc;
    enc->colorspace = p->color_space;
    enc->chroma_sample_location = p->chroma_location;
    enc->field_order = AV_FIELD_PROGRESSIVE;
    enc->time_base = s->time_base;
    AVRational fr_ = s->avg_frame_rate.num ? s->avg_frame_rate : s->r_frame_rate;
    if (fr_.num && fr_.den) enc->framerate = fr_;
    enc->thread_count = 0;
    if (global_header) enc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    int q = std::clamp(o.quality, 0, 2);
    static const int crf264[] = {18, 22, 27}, crf265[] = {22, 26, 31};
    std::string crf = std::to_string(hevc ? crf265[q] : crf264[q]);
    // teto como no FiMotion: Alta sem teto; Equilibrada 8 Mbps e Menor 4,5 Mbps em 1080p30
    int64_t cap = 0;
    int nr = q == 2 ? 200 : 0;
    if (q > 0) {
      double fps = enc->framerate.num ? av_q2d(enc->framerate) : 30.0;
      double px = (double)enc->width * enc->height * std::clamp(fps, 1.0, 120.0);
      double k = std::pow(px / (1920.0 * 1080.0 * 30.0), 0.75);
      cap = (int64_t)std::max(300000.0, (q == 1 ? 8.0e6 : 4.5e6) * k * (hevc ? 0.65 : 1.0));
    }
    if (!hevc) {
      F.av_opt_set(enc->priv_data, "preset", "medium", 0);
      F.av_opt_set(enc->priv_data, "crf", crf.c_str(), 0);
      if (cap > 0) {
        enc->rc_max_rate = cap;
        enc->rc_buffer_size = (int)std::min<int64_t>(cap * 2, INT32_MAX);
      }
      if (nr > 0) F.av_opt_set_int(enc->priv_data, "nr", nr, 0);
      F.av_opt_set(enc->priv_data, "x264-params", "log-level=error", 0);
    } else {
      F.av_opt_set(enc->priv_data, "preset", "fast", 0);
      F.av_opt_set(enc->priv_data, "crf", crf.c_str(), 0);
      std::string xp = "log-level=error:info=0";
      if (cap > 0) {
        int kbps = (int)std::max<int64_t>(cap / 1000, 1);
        xp += ":vbv-maxrate=" + std::to_string(kbps) + ":vbv-bufsize=" + std::to_string(kbps * 2);
      }
      if (nr > 0) xp += ":nr-inter=" + std::to_string(nr) + ":nr-intra=" + std::to_string(nr / 2);
      F.av_opt_set(enc->priv_data, "x265-params", xp.c_str(), 0);
    }
    r = F.avcodec_open2(enc, codec, nullptr);
    if (r < 0) return (err = std::string("não foi possível iniciar o codificador ") + codec->name + " (" + av_err(r) + ")"), false;
    return true;
  }

  bool encode(AVFrame* f) {
    int r = F.avcodec_send_frame(enc, f);
    if (r < 0 && r != AVERROR_EOF) return (err = "falha ao codificar (" + av_err(r) + ")"), false;
    for (;;) {
      r = F.avcodec_receive_packet(enc, out);
      if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) return true;
      if (r < 0) return (err = "falha ao codificar (" + av_err(r) + ")"), false;
      bool ok = sink(out);
      F.av_packet_unref(out);
      if (!ok) return false;
    }
  }

  bool take(AVFrame* f) {
    int64_t pts = f->best_effort_timestamp != AV_NOPTS_VALUE ? f->best_effort_timestamp : f->pts;
    if (pts == AV_NOPTS_VALUE && seen_pts != AV_NOPTS_VALUE)
      pts = seen_pts + (f->duration > 0 ? f->duration : std::max<int64_t>(seen_step, 1));
    if (pts == AV_NOPTS_VALUE) return true;
    if (seen_pts != AV_NOPTS_VALUE) {
      if (pts <= seen_pts) return true;
      seen_step = pts - seen_pts;
    }
    seen_pts = pts;
    if (!shift_known) {
      shift_known = true;
      if (no_pts && first_pkt != AV_NOPTS_VALUE && pts > first_pkt) shift = pts - first_pkt;
    }
    pts -= shift;
    last_us = F.av_rescale_q(pts - offset, st->time_base, US);
    f->pts = pts - offset;
    f->pict_type = AV_PICTURE_TYPE_NONE;
    AVFrame* src = f;
    if (f->format != enc->pix_fmt || f->width != enc->width || f->height != enc->height) {
      if (!sws || sws_w != f->width || sws_h != f->height || sws_f != f->format) {
        if (sws) F.sws_freeContext(sws);
        sws = F.sws_getContext(f->width, f->height, (AVPixelFormat)f->format, enc->width, enc->height, enc->pix_fmt, SWS_BICUBIC,
                               nullptr, nullptr, nullptr);
        sws_w = f->width, sws_h = f->height, sws_f = f->format;
      }
      if (!conv) conv = F.av_frame_alloc();
      F.av_frame_unref(conv);
      conv->format = enc->pix_fmt;
      conv->width = enc->width;
      conv->height = enc->height;
      if (!sws || F.av_frame_get_buffer(conv, 0) < 0 || F.sws_scale_frame(sws, conv, f) < 0)
        return (err = "falha ao converter os quadros"), false;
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

  bool push(const AVPacket* pk) {
    if (first_pkt == AV_NOPTS_VALUE) {
      no_pts = pk->pts == AV_NOPTS_VALUE;
      first_pkt = no_pts ? pk->dts : pk->pts;
    }
    int r = F.avcodec_send_packet(dec, pk);
    if (r == AVERROR(EAGAIN)) {
      if (!drain()) return false;
      F.avcodec_send_packet(dec, pk);
    }
    return drain();
  }

  bool finish() {
    F.avcodec_send_packet(dec, nullptr);
    if (!drain()) return false;
    return encode(nullptr);
  }
};

// ------------------------------------------------------------ áudio
struct AudioEnc {
  AVStream* st = nullptr;
  AVCodecContext* dec = nullptr;
  AVCodecContext* enc = nullptr;
  SwrContext* swr = nullptr;
  AVAudioFifo* fifo = nullptr;
  AVFrame* fr = nullptr;
  AVFrame* ef = nullptr;
  AVFrame* tmp = nullptr;
  AVPacket* out = nullptr;
  int64_t offset = 0;
  int64_t next_pts = AV_NOPTS_VALUE;
  int64_t last_us = 0;
  std::string err;
  std::function<bool(AVPacket*)> sink;

  ~AudioEnc() {
    if (dec) F.avcodec_free_context(&dec);
    if (enc) F.avcodec_free_context(&enc);
    if (swr) F.swr_free(&swr);
    if (fifo) F.av_audio_fifo_free(fifo);
    if (fr) F.av_frame_free(&fr);
    if (ef) F.av_frame_free(&ef);
    if (tmp) F.av_frame_free(&tmp);
    if (out) F.av_packet_free(&out);
  }

  static AVSampleFormat pick_fmt(const AVCodec* c, bool want_int, bool deep) {
    if (!c->sample_fmts) return AV_SAMPLE_FMT_FLTP;
    auto has = [&](AVSampleFormat f) {
      for (const AVSampleFormat* p = c->sample_fmts; *p != AV_SAMPLE_FMT_NONE; p++)
        if (*p == f) return true;
      return false;
    };
    std::vector<AVSampleFormat> order;
    if (want_int && deep) order = {AV_SAMPLE_FMT_S32, AV_SAMPLE_FMT_S32P, AV_SAMPLE_FMT_S16, AV_SAMPLE_FMT_S16P};
    else if (want_int) order = {AV_SAMPLE_FMT_S16, AV_SAMPLE_FMT_S16P, AV_SAMPLE_FMT_S32, AV_SAMPLE_FMT_S32P};
    else order = {AV_SAMPLE_FMT_FLTP, AV_SAMPLE_FMT_FLT, AV_SAMPLE_FMT_S16P, AV_SAMPLE_FMT_S16, AV_SAMPLE_FMT_S32P, AV_SAMPLE_FMT_S32};
    for (AVSampleFormat f : order)
      if (has(f)) return f;
    return c->sample_fmts[0];
  }

  static int pick_rate(const AVCodec* c, int want) {
    if (!c->supported_samplerates) return want;
    int best = 0, top = 0;
    for (const int* p = c->supported_samplerates; *p; p++) {
      if (*p == want) return want;
      top = std::max(top, *p);
      if (*p > want && (best == 0 || *p < best)) best = *p;
    }
    return best ? best : top;
  }

  bool open(AVStream* s, int ac, bool big_endian, const FlMConvertOptions& o, bool global_header) {
    st = s;
    const AVCodec* dc = F.avcodec_find_decoder(s->codecpar->codec_id);
    if (!dc) return (err = "não há decodificador para o áudio"), false;
    dec = F.avcodec_alloc_context3(dc);
    F.avcodec_parameters_to_context(dec, s->codecpar);
    dec->pkt_timebase = s->time_base;
    int r = F.avcodec_open2(dec, dc, nullptr);
    if (r < 0) return (err = "não foi possível decodificar o áudio (" + av_err(r) + ")"), false;
    bool deep = deep_audio(s->codecpar);
    const char* name = encoder_name(ac, big_endian, deep);
    const AVCodec* c = name ? F.avcodec_find_encoder_by_name(name) : nullptr;
    if (!c) return (err = std::string("o codificador ") + audio_label(ac) + " não está disponível; atualize o motor de edição de vídeo"), false;
    enc = F.avcodec_alloc_context3(c);
    int ch = dec->ch_layout.nb_channels > 0 ? dec->ch_layout.nb_channels : 2;
    int och = o.channels == 1 ? 1 : o.channels == 2 ? 2 : ch;
    int maxch = (ac == FL_AC_MP3 || ac == FL_AC_WMA) ? 2 : (ac == FL_AC_FLAC || ac == FL_AC_PCM || ac == FL_AC_ALAC) ? 8 : 6;
    if (och > maxch || (maxch == 6 && och > 2 && och != 6)) och = 2;
    F.av_channel_layout_default(&enc->ch_layout, och);
    int rate = o.sample_rate > 0 ? o.sample_rate : (dec->sample_rate > 0 ? dec->sample_rate : 48000);
    if (ac == FL_AC_MP3 || ac == FL_AC_WMA) rate = std::min(rate, 48000);
    enc->sample_rate = pick_rate(c, rate);
    bool lossless = ac == FL_AC_FLAC || ac == FL_AC_ALAC || ac == FL_AC_PCM;
    enc->sample_fmt = pick_fmt(c, lossless, deep);
    if (lossless && deep && (enc->sample_fmt == AV_SAMPLE_FMT_S32 || enc->sample_fmt == AV_SAMPLE_FMT_S32P))
      enc->bits_per_raw_sample = 24;
    enc->time_base = AVRational{1, enc->sample_rate};
    if (!lossless) {
      int kbps = o.audio_kbps > 0 ? o.audio_kbps : default_kbps(ac, o.quality);
      int64_t br = (int64_t)kbps * 1000 * std::max(och, 1) / 2;
      if (och == 1) br = std::max<int64_t>(br, 48000);
      if (ac == FL_AC_MP3) br = std::min<int64_t>(br, 320000);
      enc->bit_rate = br;
    }
    if (ac == FL_AC_FLAC) enc->compression_level = 8;
    if (global_header) enc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    if ((r = F.avcodec_open2(enc, c, nullptr)) < 0)
      return (err = std::string("não foi possível iniciar o ") + audio_label(ac) + " (" + av_err(r) + ")"), false;
    fifo = F.av_audio_fifo_alloc(enc->sample_fmt, och, 8192);
    fr = F.av_frame_alloc();
    ef = F.av_frame_alloc();
    tmp = F.av_frame_alloc();
    out = F.av_packet_alloc();
    if (!fifo || !fr || !ef || !tmp || !out) return (err = "sem memória"), false;
    return true;
  }

  int frame_size() const {
    if (enc->frame_size > 0 && !(enc->codec->capabilities & AV_CODEC_CAP_VARIABLE_FRAME_SIZE)) return enc->frame_size;
    return enc->frame_size > 0 ? enc->frame_size : 4096;
  }

  bool make_swr(const AVFrame* f) {
    AVChannelLayout in_l{};
    if (f->ch_layout.nb_channels > 0 && f->ch_layout.order != AV_CHANNEL_ORDER_UNSPEC) F.av_channel_layout_copy(&in_l, &f->ch_layout);
    else F.av_channel_layout_default(&in_l, f->ch_layout.nb_channels > 0 ? f->ch_layout.nb_channels : dec->ch_layout.nb_channels);
    int r = F.swr_alloc_set_opts2(&swr, &enc->ch_layout, enc->sample_fmt, enc->sample_rate, &in_l, (AVSampleFormat)f->format,
                                  f->sample_rate, 0, nullptr);
    F.av_channel_layout_uninit(&in_l);
    if (r < 0 || F.swr_init(swr) < 0) return (err = "não foi possível converter o áudio"), false;
    return true;
  }

  bool encode(AVFrame* f) {
    int r = F.avcodec_send_frame(enc, f);
    if (r < 0 && r != AVERROR_EOF) return (err = "falha ao codificar o áudio (" + av_err(r) + ")"), false;
    for (;;) {
      r = F.avcodec_receive_packet(enc, out);
      if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) return true;
      if (r < 0) return (err = "falha ao codificar o áudio (" + av_err(r) + ")"), false;
      bool ok = sink(out);
      F.av_packet_unref(out);
      if (!ok) return false;
    }
  }

  bool emit(int n) {
    F.av_frame_unref(ef);
    ef->format = enc->sample_fmt;
    F.av_channel_layout_copy(&ef->ch_layout, &enc->ch_layout);
    ef->sample_rate = enc->sample_rate;
    ef->nb_samples = n;
    if (F.av_frame_get_buffer(ef, 0) < 0) return (err = "sem memória"), false;
    if (F.av_audio_fifo_read(fifo, (void**)ef->extended_data, n) < n) return (err = "falha ao converter o áudio"), false;
    ef->pts = next_pts;
    next_pts += n;
    last_us = F.av_rescale_q(next_pts, enc->time_base, US);
    return encode(ef);
  }

  bool convert(const AVFrame* f) {
    if (!swr && !make_swr(f)) return false;
    if (next_pts == AV_NOPTS_VALUE) {
      int64_t t = f ? (f->best_effort_timestamp != AV_NOPTS_VALUE ? f->best_effort_timestamp : f->pts) : AV_NOPTS_VALUE;
      next_pts = t == AV_NOPTS_VALUE ? 0 : std::max<int64_t>(0, F.av_rescale_q(t - offset, st->time_base, enc->time_base));
    }
    int in_rate = f ? f->sample_rate : enc->sample_rate;
    int64_t cap = (int64_t)(F.swr_get_delay(swr, in_rate) + (f ? f->nb_samples : 0)) * enc->sample_rate / std::max(1, in_rate) + 256;
    F.av_frame_unref(tmp);
    tmp->format = enc->sample_fmt;
    F.av_channel_layout_copy(&tmp->ch_layout, &enc->ch_layout);
    tmp->sample_rate = enc->sample_rate;
    tmp->nb_samples = (int)cap;
    if (F.av_frame_get_buffer(tmp, 0) < 0) return (err = "sem memória"), false;
    int n = F.swr_convert(swr, tmp->extended_data, (int)cap, f ? (const uint8_t**)f->extended_data : nullptr, f ? f->nb_samples : 0);
    if (n < 0) return (err = "falha ao converter o áudio"), false;
    if (n > 0 && F.av_audio_fifo_write(fifo, (void**)tmp->extended_data, n) < n) return (err = "sem memória"), false;
    int fs = frame_size();
    while (F.av_audio_fifo_size(fifo) >= fs)
      if (!emit(fs)) return false;
    return true;
  }

  bool drain() {
    for (;;) {
      int r = F.avcodec_receive_frame(dec, fr);
      if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) return true;
      if (r < 0) return true;
      bool ok = convert(fr);
      F.av_frame_unref(fr);
      if (!ok) return false;
    }
  }

  bool push(const AVPacket* pk) {
    int r = F.avcodec_send_packet(dec, pk);
    if (r == AVERROR(EAGAIN)) {
      if (!drain()) return false;
      F.avcodec_send_packet(dec, pk);
    }
    return drain();
  }

  bool finish() {
    F.avcodec_send_packet(dec, nullptr);
    if (!drain()) return false;
    if (swr && !convert(nullptr)) return false;
    int left = F.av_audio_fifo_size(fifo);
    if (left > 0) {
      // codecs de quadro fixo sem "último quadro menor": completa com silêncio
      int fs = frame_size();
      bool small_ok = (enc->codec->capabilities & (AV_CODEC_CAP_SMALL_LAST_FRAME | AV_CODEC_CAP_VARIABLE_FRAME_SIZE)) != 0;
      if (!small_ok && left < fs) {
        F.av_frame_unref(tmp);
        tmp->format = enc->sample_fmt;
        F.av_channel_layout_copy(&tmp->ch_layout, &enc->ch_layout);
        tmp->sample_rate = enc->sample_rate;
        tmp->nb_samples = fs - left;
        if (F.av_frame_get_buffer(tmp, 0) < 0) return (err = "sem memória"), false;
        bool planar = F.av_sample_fmt_is_planar(enc->sample_fmt);
        int bps = F.av_get_bytes_per_sample(enc->sample_fmt);
        int planes = planar ? enc->ch_layout.nb_channels : 1;
        size_t bytes = (size_t)tmp->nb_samples * bps * (planar ? 1 : enc->ch_layout.nb_channels);
        for (int c = 0; c < planes; c++) memset(tmp->extended_data[c], 0, bytes);
        F.av_audio_fifo_write(fifo, (void**)tmp->extended_data, tmp->nb_samples);
        left = fs;
      }
      if (!emit(left)) return false;
    }
    return encode(nullptr);
  }
};

// O áudio pode ir como está?
//   destino só de áudio: mesmo codec, sem mudar taxa/canais e (com perda) sem ficar menor recodificando
//   destino de vídeo, codec automático: o contêiner aceita e é um codec comum para ele
bool audio_copyable(const AVOutputFormat* of, const AVCodecParameters* p, int target_ac, bool explicit_ac, bool audio_only,
                    const FlMConvertOptions& o) {
  if (!accepts(of, p->codec_id)) return false;
  if (o.sample_rate > 0 && o.sample_rate != p->sample_rate) return false;
  int ch = p->ch_layout.nb_channels;
  if ((o.channels == 1 && ch != 1) || (o.channels == 2 && ch != 2)) return false;
  std::string m = mux_name(of);
  bool deep = deep_audio(p);
  bool be = m == "aiff";
  AVCodecID want = codec_id_of(target_ac, be, deep);
  if (audio_only || explicit_ac) {
    if (p->codec_id != want) return false;
    if (lossless_audio(want)) return true;
    int kbps = o.audio_kbps > 0 ? o.audio_kbps : default_kbps(target_ac, o.quality);
    int64_t limit = (int64_t)kbps * 1000 * std::max(ch, 1) / 2;
    return p->bit_rate <= 0 || p->bit_rate <= limit * 11 / 10;
  }
  if (m == "matroska") return true;
  switch (p->codec_id) {
    case AV_CODEC_ID_AAC: case AV_CODEC_ID_EAC3:
      // AAC/E-AC-3 em AVI tocam mal nos players do Windows: lá vira MP3
      return m != "avi";
    case AV_CODEC_ID_MP3: case AV_CODEC_ID_AC3:
      return true;
    case AV_CODEC_ID_OPUS:
      return is_mp4ish(m) || m == "webm";
    default:
      return false;
  }
}

bool is_audio_container(const std::string& m) {
  return m == "mp3" || m == "ipod" || m == "adts" || m == "ogg" || m == "oga" || m == "opus" || m == "flac" || m == "wav" ||
         m == "w64" || m == "aiff" || m == "asf";
}

// contêineres de uma faixa só
bool single_audio(const std::string& m) {
  return m == "mp3" || m == "adts" || m == "flac" || m == "wav" || m == "w64" || m == "aiff" || m == "opus" || m == "oga";
}

bool cover_ok(const std::string& m) { return m == "mp3" || m == "ipod" || m == "mp4" || m == "mov" || m == "flac"; }

// ------------------------------------------------------------ conversão
using Progress = std::function<bool(double)>;

class Converter {
 public:
  Converter(std::string in_path, std::string out_path, const FlMConvertOptions& o, Progress pr)
      : in_path(std::move(in_path)), out_path(std::move(out_path)), o(o), progress(std::move(pr)) {}
  ~Converter() { close_out(); }

  std::string err, tmp;
  FlMConvertResult res{};

  int run() {
    In in;
    if (!in.open(in_path, err)) return -1;
    int64_t duration = in.duration_us();
    const AVOutputFormat* of = F.av_guess_format(nullptr, out_path.c_str(), nullptr);
    if (!of) return (err = "formato de saída não suportado"), -1;
    std::string m = mux_name(of);
    bool audio_only = is_audio_container(m);
    tmp = out_path + ".fltmp";
    int r = F.avformat_alloc_output_context2(&oc, of, nullptr, tmp.c_str());
    if (r < 0 || !oc) return (err = "formato de saída não suportado"), -1;
    bool gh = (oc->oformat->flags & AVFMT_GLOBALHEADER) != 0;
    if (!o.strip_metadata) {
      F.av_dict_copy(&oc->metadata, in.f->metadata, 0);
      F.av_dict_set(&oc->metadata, "encoder", nullptr, 0);
    }

    std::vector<int> map(in.f->nb_streams, -1);
    std::vector<std::unique_ptr<AudioEnc>> aenc(in.f->nb_streams);
    std::vector<int64_t> off(in.f->nb_streams, 0);
    std::vector<int64_t> last_us(in.f->nb_streams, 0);
    for (unsigned i = 0; i < in.f->nb_streams; i++) off[i] = F.av_rescale_q(in.start_us, US, in.f->streams[i]->time_base);
    std::unique_ptr<VideoEnc> venc;
    int audio_kept = 0;
    bool explicit_ac = o.audio > 0;
    int target_ac = explicit_ac ? o.audio : default_audio(m);
    bool be = m == "aiff";

    for (unsigned i = 0; i < in.f->nb_streams; i++) {
      AVStream* is = in.f->streams[i];
      AVCodecParameters* ip = is->codecpar;
      bool cover = ip->codec_type == AVMEDIA_TYPE_VIDEO && (is->disposition & AV_DISPOSITION_ATTACHED_PIC);
      bool video = ip->codec_type == AVMEDIA_TYPE_VIDEO && !cover;
      bool audio = ip->codec_type == AVMEDIA_TYPE_AUDIO;
      bool sub = ip->codec_type == AVMEDIA_TYPE_SUBTITLE;
      bool att = ip->codec_type == AVMEDIA_TYPE_ATTACHMENT;
      bool copy = false;
      if (video) {
        if ((int)i != in.vi || audio_only || o.video < 0) continue;
        bool want_hevc = o.video == 2;
        AVCodecID want = want_hevc ? AV_CODEC_ID_HEVC : AV_CODEC_ID_H264;
        bool same = o.video == 0 || ip->codec_id == want;
        copy = same && !needs_resize(is, o.max_height) && video_copyable(oc->oformat, ip->codec_id);
        if (!copy) {
          if (!accepts(oc->oformat, want)) return (err = "este formato não aceita vídeo H.264/H.265"), -1;
          venc = std::make_unique<VideoEnc>();
          if (!venc->open(is, want_hevc, o, gh)) return (err = venc->err), -1;
          venc->offset = off[i];
        }
      } else if (audio) {
        if (o.audio < 0) continue;
        if (!o.all_audio && (int)i != in.ai) continue;
        if (single_audio(m) && audio_kept > 0) continue;
        if (ip->codec_id == AV_CODEC_ID_NONE) continue;
        copy = audio_copyable(oc->oformat, ip, target_ac, explicit_ac, audio_only, o);
        if (!copy) {
          AVCodecID want = codec_id_of(target_ac, be, deep_audio(ip));
          if (!accepts(oc->oformat, want))
            return (err = std::string("este formato não aceita áudio ") + audio_label(target_ac)), -1;
          if (!F.swr_alloc_set_opts2) return (err = "o motor de edição de vídeo instalado não converte áudio; atualize-o"), -1;
          auto a = std::make_unique<AudioEnc>();
          if (!a->open(is, target_ac, be, o, gh)) return (err = a->err), -1;
          a->offset = off[i];
          aenc[i] = std::move(a);
        }
        audio_kept++;
      } else if (sub) {
        if (audio_only) continue;
        if (!accepts(oc->oformat, ip->codec_id)) {
          res.subs_dropped++;
          continue;
        }
        copy = true;
        res.subs_copied++;
      } else if (cover) {
        if (o.strip_metadata || !cover_ok(m) || !accepts(oc->oformat, ip->codec_id)) continue;
        copy = true;
      } else if (att) {
        if (m != "matroska") continue;
        copy = true;
      } else {
        continue;
      }
      AVStream* os = F.avformat_new_stream(oc, nullptr);
      if (!os) return (err = "sem memória"), -1;
      map[i] = os->index;
      os->disposition = is->disposition;
      if (!o.strip_metadata || sub) F.av_dict_copy(&os->metadata, is->metadata, 0);
      F.av_dict_set(&os->metadata, "encoder", nullptr, 0);
      if (video && venc) {
        F.avcodec_parameters_from_context(os->codecpar, venc->enc);
        os->time_base = venc->enc->time_base;
        os->avg_frame_rate = venc->enc->framerate;
        os->sample_aspect_ratio = venc->enc->sample_aspect_ratio;
        if (o.video == 2 && is_mp4ish(m)) os->codecpar->codec_tag = MKTAG('h', 'v', 'c', '1');
        for (int k = 0; k < ip->nb_coded_side_data; k++) {
          const AVPacketSideData& sd = ip->coded_side_data[k];
          if (sd.type != AV_PKT_DATA_DISPLAYMATRIX && sd.type != AV_PKT_DATA_MASTERING_DISPLAY_METADATA &&
              sd.type != AV_PKT_DATA_CONTENT_LIGHT_LEVEL)
            continue;
          AVPacketSideData* n =
              F.av_packet_side_data_new(&os->codecpar->coded_side_data, &os->codecpar->nb_coded_side_data, sd.type, sd.size, 0);
          if (n) memcpy(n->data, sd.data, sd.size);
        }
        res.video_encoded++;
      } else if (aenc[i]) {
        F.avcodec_parameters_from_context(os->codecpar, aenc[i]->enc);
        os->time_base = aenc[i]->enc->time_base;
        res.audio_encoded++;
      } else {
        F.avcodec_parameters_copy(os->codecpar, ip);
        os->time_base = is->time_base;
        os->avg_frame_rate = is->avg_frame_rate;
        uint32_t tag = ip->codec_tag;
        os->codecpar->codec_tag = 0;
        if (tag && oc->oformat->codec_tag && F.av_codec_get_id(oc->oformat->codec_tag, tag) == ip->codec_id)
          os->codecpar->codec_tag = tag;
        if (video) res.video_copied++;
        if (audio) res.audio_copied++;
      }
    }
    if (oc->nb_streams == 0 || (res.video_copied + res.video_encoded + res.audio_copied + res.audio_encoded) == 0) {
      if (audio_only && in.ai < 0) return (err = "este arquivo não tem áudio"), -1;
      return (err = "nada para converter neste arquivo"), -1;
    }
    if (!audio_only || m == "ipod") {
      for (unsigned c = 0; c < in.f->nb_chapters; c++) {
        AVChapter* ch = in.f->chapters[c];
        auto** arr = (AVChapter**)F.av_realloc_array(oc->chapters, oc->nb_chapters + 1, sizeof(AVChapter*));
        if (!arr) return (err = "sem memória"), -1;
        oc->chapters = arr;
        AVChapter* n = (AVChapter*)F.av_mallocz(sizeof(AVChapter));
        n->id = ch->id;
        n->time_base = US;
        n->start = std::max<int64_t>(0, F.av_rescale_q(ch->start, ch->time_base, US) - in.start_us);
        n->end = std::max<int64_t>(n->start, F.av_rescale_q(ch->end, ch->time_base, US) - in.start_us);
        F.av_dict_copy(&n->metadata, ch->metadata, 0);
        oc->chapters[oc->nb_chapters++] = n;
      }
    }
    r = F.avio_open(&oc->pb, tmp.c_str(), AVIO_FLAG_WRITE);
    if (r < 0) return (err = "não foi possível criar " + fl::file_name_of(out_path) + " (" + av_err(r) + ")"), -1;
    AVDictionary* mo = nullptr;
    if (is_mp4ish(m)) F.av_dict_set(&mo, "movflags", "+faststart", 0);
    r = F.avformat_write_header(oc, &mo);
    F.av_dict_free(&mo);
    if (r < 0) return (err = "não foi possível iniciar o arquivo de saída (" + av_err(r) + ")"), -1;

    if (venc) {
      int idx = map[in.vi];
      VideoEnc* v = venc.get();
      v->sink = [this, v, idx](AVPacket* p) {
        p->stream_index = idx;
        F.av_packet_rescale_ts(p, v->enc->time_base, oc->streams[idx]->time_base);
        int r = F.av_interleaved_write_frame(oc, p);
        if (r < 0) return (err = "falha ao gravar (" + av_err(r) + ")"), false;
        return true;
      };
    }
    for (unsigned i = 0; i < in.f->nb_streams; i++) {
      if (!aenc[i]) continue;
      AudioEnc* a = aenc[i].get();
      int idx = map[i];
      a->sink = [this, a, idx](AVPacket* p) {
        p->stream_index = idx;
        F.av_packet_rescale_ts(p, a->enc->time_base, oc->streams[idx]->time_base);
        int r = F.av_interleaved_write_frame(oc, p);
        if (r < 0) return (err = "falha ao gravar (" + av_err(r) + ")"), false;
        return true;
      };
    }
    for (unsigned i = 0; i < in.f->nb_streams; i++)
      if (map[i] < 0) in.f->streams[i]->discard = AVDISCARD_ALL;

    Pkt k;
    int n = 0;
    for (;;) {
      int rr = F.av_read_frame(in.f, k.p);
      if (rr < 0) break;
      int s = k.p->stream_index;
      bool ok = true;
      if (s >= 0 && s < (int)map.size() && map[s] >= 0) {
        if (s == in.vi && venc) {
          ok = venc->push(k.p);
          if (!ok && err.empty()) err = venc->err;
          last_us[s] = venc->last_us;
        } else if (aenc[s]) {
          ok = aenc[s]->push(k.p);
          if (!ok && err.empty()) err = aenc[s]->err;
          last_us[s] = aenc[s]->last_us;
        } else {
          AVStream* is = in.f->streams[s];
          AVStream* os = oc->streams[map[s]];
          if (k.p->pts != AV_NOPTS_VALUE) k.p->pts -= off[s];
          if (k.p->dts != AV_NOPTS_VALUE) k.p->dts -= off[s];
          int64_t t = k.p->pts != AV_NOPTS_VALUE ? k.p->pts : k.p->dts;
          if (t != AV_NOPTS_VALUE) last_us[s] = F.av_rescale_q(t, is->time_base, US);
          k.p->stream_index = map[s];
          k.p->pos = -1;
          F.av_packet_rescale_ts(k.p, is->time_base, os->time_base);
          int w = F.av_interleaved_write_frame(oc, k.p);
          if (w < 0) ok = false, err = "falha ao gravar (" + av_err(w) + ")";
        }
      }
      F.av_packet_unref(k.p);
      if (!ok) return -1;
      if ((++n & 63) == 0 && progress && duration > 0) {
        int64_t done = INT64_MAX;
        for (unsigned i = 0; i < map.size(); i++)
          if (map[i] >= 0 && (int)i == in.vi) done = std::min(done, last_us[i]);
        if (done == INT64_MAX)
          for (unsigned i = 0; i < map.size(); i++)
            if (map[i] >= 0) done = std::min(done, last_us[i]);
        if (done == INT64_MAX) done = 0;
        if (!progress(std::clamp((double)done / duration, 0.0, 0.999))) return 1;
      }
    }
    if (venc) {
      if (!venc->finish()) return (err = venc->err), -1;
      if (venc->frames == 0) return (err = "nenhum quadro de vídeo foi decodificado"), -1;
    }
    for (auto& a : aenc)
      if (a && !a->finish()) return (err = a->err), -1;
    r = F.av_write_trailer(oc);
    if (r < 0) return (err = "falha ao gravar o arquivo (" + av_err(r) + ")"), -1;
    F.avio_closep(&oc->pb);
    res.duration_us = duration;
    if (progress) progress(1.0);
    return 0;
  }

 private:
  std::string in_path, out_path;
  FlMConvertOptions o;
  Progress progress;
  AVFormatContext* oc = nullptr;

  void close_out() {
    if (oc) {
      if (oc->pb) F.avio_closep(&oc->pb);
      F.avformat_free_context(oc);
      oc = nullptr;
    }
  }
};

bool replace_file(const std::string& from, const std::string& to) {
#ifdef _WIN32
  return MoveFileExW(fl::widen(from).c_str(), fl::widen(to).c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_COPY_ALLOWED) != 0;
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

int fl_mconvert_engine(void) {
  if (!load()) return fl::set_error(why()), -1;
  if (!F.avcodec_find_encoder_by_name("libx264") || !has_audio_encoder())
    return fl::set_error("o motor de edição de vídeo instalado é de uma versão antiga; atualize-o"), -1;
  return 0;
}

int fl_mconvert_has_audio(int32_t codec) {
  if (!load() || !F.swr_alloc_set_opts2) return 0;
  const char* n = encoder_name(codec, false, false);
  return n && F.avcodec_find_encoder_by_name(n) ? 1 : 0;
}

int fl_mconvert_probe(const char* path, FlMProbe* out) {
  if (!path || !out) return -1;
  *out = FlMProbe{};
  if (!load()) return fl::set_error(why()), -1;
  In in;
  std::string err;
  if (!in.open(path, err)) return fl::set_error(err), -1;
  out->duration_us = in.duration_us();
  fl::copy_str(out->container, sizeof out->container, in.f->iformat && in.f->iformat->name ? in.f->iformat->name : "");
  for (unsigned i = 0; i < in.f->nb_streams; i++) {
    AVCodecParameters* c = in.f->streams[i]->codecpar;
    if (c->codec_type == AVMEDIA_TYPE_AUDIO) out->audio_tracks++;
    if (c->codec_type == AVMEDIA_TYPE_SUBTITLE) out->subtitle_tracks++;
  }
  if (in.vi >= 0) {
    AVStream* s = in.f->streams[in.vi];
    out->has_video = 1;
    out->width = s->codecpar->width;
    out->height = s->codecpar->height;
    const AVPacketSideData* sd =
        F.av_packet_side_data_get(s->codecpar->coded_side_data, s->codecpar->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
    if (sd && sd->size >= 9 * 4) {
      double rot = F.av_display_rotation_get((const int32_t*)sd->data);
      int q = ((int)std::lround(rot / 90.0) % 4 + 4) % 4;
      if (q == 1 || q == 3) std::swap(out->width, out->height);
    }
    out->fps = src_fps(s);
    out->video_bps = s->codecpar->bit_rate;
    fl::copy_str(out->video_codec, sizeof out->video_codec, F.avcodec_get_name(s->codecpar->codec_id));
  }
  if (in.ai >= 0) {
    AVCodecParameters* c = in.f->streams[in.ai]->codecpar;
    out->has_audio = 1;
    out->channels = c->ch_layout.nb_channels;
    out->sample_rate = c->sample_rate;
    out->audio_bps = c->bit_rate;
    fl::copy_str(out->audio_codec, sizeof out->audio_codec, F.avcodec_get_name(c->codec_id));
  }
  return 0;
}

int fl_mconvert_run(const char* in, const char* out, const FlMConvertOptions* opts, FlVSplitProgress progress, void* user,
                    FlMConvertResult* res) {
  if (!in || !out || !opts) return -1;
  if (!load()) return fl::set_error(why()), -1;
  if (res) *res = FlMConvertResult{};
  if (fl::lower(in) == fl::lower(out)) return fl::set_error("escolha um nome diferente do arquivo original"), -1;
  int code;
  std::string tmp;
  FlMConvertResult r{};
  {
    Converter c(in, out, *opts, [&](double f) { return !progress || progress(user, 0, f) != 0; });
    code = c.run();
    tmp = c.tmp;
    r = c.res;
    if (code < 0) fl::set_error(c.err);
  }
  if (code != 0) {
    if (!tmp.empty()) remove_file(tmp);
    return code;
  }
  if (!replace_file(tmp, out)) {
    remove_file(tmp);
    return fl::set_error("não foi possível gravar " + fl::file_name_of(out)), -1;
  }
  r.bytes = (int64_t)fl::file_size(out);
  if (res) *res = r;
  return 0;
}

}  // extern "C"
