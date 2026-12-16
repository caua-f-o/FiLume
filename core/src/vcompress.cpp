// Comprimir vídeo (FiPlay).
//
// O vídeo principal é decodificado e recodificado em H.264 (x264) ou H.265
// (x265), por qualidade constante (CRF) ou para caber num tamanho (duas
// passagens: a 1ª mede o vídeo, a 2ª distribui os bits). Opcionalmente reduz
// a resolução (pelo lado menor: 720p vale para vídeos deitados e em pé) e os quadros por
// segundo (descartando quadros, sem mudar a velocidade).
//
// Áudio: copiado quando o contêiner aceita e já é leve; senão recodificado em
// AAC (swresample converte o formato e, acima de 5.1, mistura para estéreo).
// Legendas, capítulos, metadados, rotação e HDR (metadados) vão junto.
//
// Estimativa: codifica alguns trechos curtos espalhados pelo vídeo e projeta
// o tamanho, separando os quadros-chave (que pesam mais nos trechos curtos).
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
  int vi = -1;
  int64_t start_us = 0;
  ~In() {
    if (f) F.avformat_close_input(&f);
  }
  bool open(const std::string& path, std::string& err) {
    int r = F.avformat_open_input(&f, path.c_str(), nullptr, nullptr);
    if (r < 0) return (err = "não foi possível abrir o vídeo (" + av_err(r) + ")"), false;
    if ((r = F.avformat_find_stream_info(f, nullptr)) < 0) return (err = "não foi possível ler o vídeo (" + av_err(r) + ")"), false;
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
  void seek_us(int64_t us) {
    if (us <= 0) {
      std::string n = f->iformat->name;
      if ((n == "mpegts" || n == "mpeg") && F.av_seek_frame(f, -1, 0, AVSEEK_FLAG_BYTE) >= 0) return;
      F.av_seek_frame(f, -1, f->start_time != AV_NOPTS_VALUE ? f->start_time : 0, AVSEEK_FLAG_BACKWARD);
      return;
    }
    if (vi >= 0 && F.av_seek_frame(f, vi, F.av_rescale_q(us + start_us, US, f->streams[vi]->time_base), AVSEEK_FLAG_BACKWARD) >= 0)
      return;
    F.av_seek_frame(f, -1, us + start_us, AVSEEK_FLAG_BACKWARD);
  }
};

struct Pkt {
  AVPacket* p;
  Pkt() : p(F.av_packet_alloc()) {}
  ~Pkt() { F.av_packet_free(&p); }
};

bool fmt_supported(const AVCodec* c, AVPixelFormat f) {
  if (!c->pix_fmts) return true;
  for (const AVPixelFormat* p = c->pix_fmts; *p != AV_PIX_FMT_NONE; p++)
    if (*p == f) return true;
  return false;
}

int even(double v) { return std::max(2, (int)std::lround(v / 2.0) * 2); }

// Dimensões codificadas da saída. max_side limita o lado MENOR ("720p" é
// 1280×720 na horizontal e 720×1280 na vertical), então a rotação não importa.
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

double src_fps(const AVStream* s) {
  AVRational r = s->avg_frame_rate.num ? s->avg_frame_rate : s->r_frame_rate;
  return r.num && r.den ? av_q2d(r) : 0;
}

std::string quoted(const std::string& p) { return "'" + p + "'"; }

// ------------------------------------------------------------ níveis
// Só o CRF não basta: vídeo de celular tem ruído do sensor e o CRF gasta bits
// reproduzindo esse ruído — o arquivo pode até crescer. Cada nível tem um
// teto de taxa de bits (VBV), o menor entre um valor pela resolução e uma
// fração do vídeo original, e os níveis menores reduzem o ruído.
struct LevelCaps {
  double bps_1080p30;  // H.264 em 1080p a 30 q/s
  double src_frac;     // fração da taxa do vídeo original
  int nr;              // redução de ruído do x264 (0 = desligada)
  int audio_kbps;      // áudio "manter" acima disso vira AAC
};
constexpr LevelCaps kLevels[4] = {
    {10.0e6, 0.80, 0, 0},     // Alta
    {5.0e6, 0.55, 0, 0},      // Equilibrada
    {2.8e6, 0.35, 250, 128},  // Compacta
    {1.6e6, 0.22, 500, 96},   // Mínima
};

const LevelCaps* level_caps(const FlVCompressOptions& o) {
  return o.mode == 0 && o.level >= 0 && o.level < 4 ? &kLevels[o.level] : nullptr;
}

// Opções efetivas do nível: áudio mais leve e, na Mínima, no máximo 1080p.
FlVCompressOptions with_level(FlVCompressOptions o) {
  const LevelCaps* c = level_caps(o);
  if (!c) return o;
  if (o.audio_kbps == 0 && c->audio_kbps > 0) o.audio_kbps = c->audio_kbps;
  if (o.level == 3 && (o.max_height <= 0 || o.max_height > 1080)) o.max_height = 1080;
  return o;
}

// Taxa de bits do vídeo original (bits/s); 0 se não der para saber.
int64_t source_video_bps(const AVFormatContext* f, int vi, int64_t dur_us) {
  const AVStream* s = f->streams[vi];
  if (s->codecpar->bit_rate > 0) return s->codecpar->bit_rate;
  int64_t total = f->bit_rate;
  if (total <= 0 && f->pb && dur_us > 0) {
    int64_t size = F.avio_size(f->pb);
    if (size > 0) total = (int64_t)(size * 8.0 / (dur_us / 1e6));
  }
  if (total <= 0) return 0;
  for (unsigned i = 0; i < f->nb_streams; i++) {
    const AVCodecParameters* c = f->streams[i]->codecpar;
    if (c->codec_type == AVMEDIA_TYPE_AUDIO) total -= c->bit_rate > 0 ? c->bit_rate : 128000;
  }
  return std::max<int64_t>(total, 0);
}

// Teto (bits/s) para a saída w×h a fps quadros/s.
int64_t level_cap_bps(const LevelCaps& c, bool hevc, int w, int h, double fps, int64_t src_bps) {
  double px = (double)w * h * (fps > 0 ? std::min(fps, 120.0) : 30.0);
  double k = std::pow(px / (1920.0 * 1080.0 * 30.0), 0.75);
  double cap = c.bps_1080p30 * k * (hevc ? 0.65 : 1.0);
  if (src_bps > 0) cap = std::min(cap, src_bps * c.src_frac);
  return (int64_t)std::max(cap, 150000.0);
}

// ------------------------------------------------------------ vídeo
struct VideoEnc {
  int64_t src_bps = 0;  // taxa do vídeo original (teto dos níveis)
  int64_t cap_bps = 0;  // teto aplicado (0 = sem teto)
  AVStream* st = nullptr;
  AVCodecContext* dec = nullptr;
  AVCodecContext* enc = nullptr;
  SwsContext* sws = nullptr;
  int sws_w = 0, sws_h = 0, sws_f = -1;
  AVFrame* fr = nullptr;
  AVFrame* conv = nullptr;
  AVPacket* out = nullptr;
  int64_t offset = 0;                      // início do arquivo, no tempo do fluxo
  int64_t lo = INT64_MIN, hi = INT64_MAX;  // trecho (estimativa), no tempo do fluxo
  int64_t min_step = 0, last_kept = AV_NOPTS_VALUE;
  int64_t seen_pts = AV_NOPTS_VALUE, seen_step = 0;
  int64_t last_us = 0;            // tempo do último quadro (progresso)
  int64_t first_us = AV_NOPTS_VALUE;  // tempo do primeiro quadro codificado
  // pacotes sem pts (AVI com quadros B): o tempo vem do dts, atrasado pela
  // reordenação; o 1º quadro volta para o tempo do 1º pacote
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

  // pass: 0 = uma passagem · 1/2 = duas passagens
  bool open(AVStream* s, const FlVCompressOptions& o, int pass, const std::string& stats, int64_t bitrate, bool global_header) {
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

    bool hevc = o.codec == 1;
    const AVCodec* codec = F.avcodec_find_encoder_by_name(hevc ? "libx265" : "libx264");
    if (!codec) return (err = std::string("o codificador ") + (hevc ? "H.265" : "H.264") + " não está disponível"), false;
    enc = F.avcodec_alloc_context3(codec);
    AVCodecParameters* p = s->codecpar;
    out_dims(s, o.max_height, enc->width, enc->height);
    enc->sample_aspect_ratio = p->sample_aspect_ratio.num ? p->sample_aspect_ratio : s->sample_aspect_ratio;
    const AVPixFmtDescriptor* d = F.av_pix_fmt_desc_get((AVPixelFormat)p->format);
    bool deep = d && d->comp[0].depth > 8;
    // H.264 em 10 bits quase não tem decodificação por hardware: sempre 8 bits
    enc->pix_fmt = hevc && deep && fmt_supported(codec, AV_PIX_FMT_YUV420P10LE) ? AV_PIX_FMT_YUV420P10LE : AV_PIX_FMT_YUV420P;
    enc->color_range = p->color_range == AVCOL_RANGE_JPEG ? AVCOL_RANGE_JPEG : AVCOL_RANGE_MPEG;
    enc->color_primaries = p->color_primaries;
    enc->color_trc = p->color_trc;
    enc->colorspace = p->color_space;
    enc->chroma_sample_location = p->chroma_location;
    enc->field_order = AV_FIELD_PROGRESSIVE;
    enc->time_base = s->time_base;
    double fps = src_fps(s);
    if (o.max_fps > 0 && fps > o.max_fps * 1.05) {
      // descarta quadros: guarda um a cada 1/max_fps (com folga para tempos arredondados)
      min_step = F.av_rescale_q((int64_t)(1e6 / o.max_fps * 0.97), US, s->time_base);
      enc->framerate = AVRational{o.max_fps, 1};
    } else {
      AVRational fr_ = s->avg_frame_rate.num ? s->avg_frame_rate : s->r_frame_rate;
      if (fr_.num && fr_.den) enc->framerate = fr_;
    }
    enc->thread_count = 0;
    if (global_header) enc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    static const char* x264_presets[] = {"veryfast", "medium", "slow"};
    static const char* x265_presets[] = {"veryfast", "fast", "medium"};
    int sp = std::clamp(o.speed, 0, 2);
    std::string crf = std::to_string(std::clamp(o.crf, 0, 51));
    const LevelCaps* lc = pass == 0 ? level_caps(o) : nullptr;
    if (lc) {
      double ofps = enc->framerate.num && enc->framerate.den ? av_q2d(enc->framerate) : fps;
      cap_bps = level_cap_bps(*lc, hevc, enc->width, enc->height, ofps, src_bps);
    }
    if (!hevc) {
      F.av_opt_set(enc->priv_data, "preset", x264_presets[sp], 0);
      if (pass == 0) {
        F.av_opt_set(enc->priv_data, "crf", crf.c_str(), 0);
        if (cap_bps > 0) {
          enc->rc_max_rate = cap_bps;
          enc->rc_buffer_size = (int)std::min<int64_t>(cap_bps * 2, INT32_MAX);
        }
        if (lc && lc->nr > 0) F.av_opt_set_int(enc->priv_data, "nr", lc->nr, 0);
      } else {
        enc->bit_rate = bitrate;
        enc->flags |= pass == 1 ? AV_CODEC_FLAG_PASS1 : AV_CODEC_FLAG_PASS2;
        F.av_opt_set(enc->priv_data, "stats", stats.c_str(), 0);
      }
      F.av_opt_set(enc->priv_data, "x264-params", "log-level=error", 0);
    } else {
      F.av_opt_set(enc->priv_data, "preset", x265_presets[sp], 0);
      std::string xp = "log-level=error:info=0";
      if (pass == 0) {
        F.av_opt_set(enc->priv_data, "crf", crf.c_str(), 0);
        if (cap_bps > 0) {
          int kbps = (int)std::max<int64_t>(cap_bps / 1000, 1);
          xp += ":vbv-maxrate=" + std::to_string(kbps) + ":vbv-bufsize=" + std::to_string(kbps * 2);
        }
        if (lc && lc->nr > 0) xp += ":nr-inter=" + std::to_string(lc->nr) + ":nr-intra=" + std::to_string(lc->nr / 2);
      } else {
        enc->bit_rate = bitrate;
        xp += ":pass=" + std::to_string(pass) + ":stats=" + quoted(stats);
      }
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
      if (pts <= seen_pts) return true;  // tempo repetido ou voltando: o codificador recusaria
      seen_step = pts - seen_pts;
    }
    seen_pts = pts;
    if (!shift_known) {
      shift_known = true;
      if (no_pts && first_pkt != AV_NOPTS_VALUE && pts > first_pkt) shift = pts - first_pkt;
    }
    pts -= shift;
    if (pts < lo || pts >= hi) return true;
    if (min_step > 0 && last_kept != AV_NOPTS_VALUE && pts - last_kept < min_step) return true;
    last_kept = pts;
    last_us = F.av_rescale_q(pts - offset, st->time_base, US);
    if (first_us == AV_NOPTS_VALUE) first_us = last_us;
    f->pts = pts - offset;
    f->pict_type = AV_PICTURE_TYPE_NONE;
    AVFrame* src = f;
    if (f->format != enc->pix_fmt || f->width != enc->width || f->height != enc->height) {
      if (!sws || sws_w != f->width || sws_h != f->height || sws_f != f->format) {
        if (sws) F.sws_freeContext(sws);
        sws = F.sws_getContext(f->width, f->height, (AVPixelFormat)f->format, enc->width, enc->height, enc->pix_fmt,
                               SWS_BICUBIC, nullptr, nullptr, nullptr);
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
const int AAC_RATES[] = {96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350};

struct AudioEnc {
  AVStream* st = nullptr;
  AVCodecContext* dec = nullptr;
  AVCodecContext* enc = nullptr;
  SwrContext* swr = nullptr;
  AVFrame* fr = nullptr;
  AVFrame* ef = nullptr;
  AVPacket* out = nullptr;
  std::vector<std::vector<float>> fifo;  // amostras convertidas, por canal
  int64_t offset = 0;                    // início do arquivo, no tempo do fluxo
  int64_t next_pts = AV_NOPTS_VALUE;     // em amostras de saída
  std::string err;
  std::function<bool(AVPacket*)> sink;

  ~AudioEnc() {
    if (dec) F.avcodec_free_context(&dec);
    if (enc) F.avcodec_free_context(&enc);
    if (swr) F.swr_free(&swr);
    if (fr) F.av_frame_free(&fr);
    if (ef) F.av_frame_free(&ef);
    if (out) F.av_packet_free(&out);
  }

  bool open(AVStream* s, int kbps_stereo, bool global_header) {
    st = s;
    const AVCodec* dc = F.avcodec_find_decoder(s->codecpar->codec_id);
    if (!dc) return (err = "não há decodificador para o áudio"), false;
    dec = F.avcodec_alloc_context3(dc);
    F.avcodec_parameters_to_context(dec, s->codecpar);
    dec->pkt_timebase = s->time_base;
    int r = F.avcodec_open2(dec, dc, nullptr);
    if (r < 0) return (err = "não foi possível decodificar o áudio (" + av_err(r) + ")"), false;
    const AVCodec* ac = F.avcodec_find_encoder_by_name("aac");
    if (!ac) return (err = "o codificador AAC não está disponível"), false;
    enc = F.avcodec_alloc_context3(ac);
    int ch = dec->ch_layout.nb_channels > 0 ? dec->ch_layout.nb_channels : 2;
    int och = ch <= 2 ? ch : (ch == 6 ? 6 : 2);  // 5.1 fica; outros mistura para estéreo
    F.av_channel_layout_default(&enc->ch_layout, och);
    int rate = dec->sample_rate > 0 ? dec->sample_rate : 48000;
    bool ok_rate = false;
    for (int x : AAC_RATES) ok_rate |= x == rate;
    if (!ok_rate) rate = rate > 48000 ? 48000 : 44100;
    enc->sample_rate = rate;
    enc->sample_fmt = AV_SAMPLE_FMT_FLTP;
    enc->time_base = AVRational{1, rate};
    enc->bit_rate = (int64_t)kbps_stereo * 1000 * std::max(och, 2) / 2;
    if (global_header) enc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    if ((r = F.avcodec_open2(enc, ac, nullptr)) < 0) return (err = "não foi possível iniciar o AAC (" + av_err(r) + ")"), false;
    fr = F.av_frame_alloc();
    ef = F.av_frame_alloc();
    out = F.av_packet_alloc();
    fifo.assign(och, {});
    return true;
  }

  bool make_swr(const AVFrame* f) {
    AVChannelLayout in_l{};
    if (f->ch_layout.nb_channels > 0 && f->ch_layout.order != AV_CHANNEL_ORDER_UNSPEC) F.av_channel_layout_copy(&in_l, &f->ch_layout);
    else F.av_channel_layout_default(&in_l, f->ch_layout.nb_channels > 0 ? f->ch_layout.nb_channels : dec->ch_layout.nb_channels);
    int r = F.swr_alloc_set_opts2(&swr, &enc->ch_layout, AV_SAMPLE_FMT_FLTP, enc->sample_rate, &in_l, (AVSampleFormat)f->format,
                                  f->sample_rate, 0, nullptr);
    F.av_channel_layout_uninit(&in_l);
    if (r < 0 || F.swr_init(swr) < 0) return (err = "não foi possível converter o áudio"), false;
    return true;
  }

  bool emit(int n) {
    F.av_frame_unref(ef);
    ef->format = AV_SAMPLE_FMT_FLTP;
    F.av_channel_layout_copy(&ef->ch_layout, &enc->ch_layout);
    ef->sample_rate = enc->sample_rate;
    ef->nb_samples = n;
    if (F.av_frame_get_buffer(ef, 0) < 0) return (err = "sem memória"), false;
    for (size_t c = 0; c < fifo.size(); c++) {
      memcpy(ef->extended_data[c], fifo[c].data(), n * sizeof(float));
      fifo[c].erase(fifo[c].begin(), fifo[c].begin() + n);
    }
    ef->pts = next_pts;
    next_pts += n;
    return encode(ef);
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

  bool convert(const AVFrame* f) {
    if (!swr && !make_swr(f)) return false;
    if (next_pts == AV_NOPTS_VALUE) {
      int64_t t = f->best_effort_timestamp != AV_NOPTS_VALUE ? f->best_effort_timestamp : f->pts;
      next_pts = t == AV_NOPTS_VALUE ? 0 : std::max<int64_t>(0, F.av_rescale_q(t - offset, st->time_base, enc->time_base));
    }
    int cap = (int)F.swr_get_delay(swr, f ? f->sample_rate : enc->sample_rate) + (f ? f->nb_samples : 0) * 2 + 256;
    cap = (int)((int64_t)cap * enc->sample_rate / std::max(1, f ? f->sample_rate : enc->sample_rate)) + 256;
    std::vector<std::vector<float>> tmp(fifo.size(), std::vector<float>(cap));
    std::vector<uint8_t*> ptrs(fifo.size());
    for (size_t c = 0; c < fifo.size(); c++) ptrs[c] = (uint8_t*)tmp[c].data();
    int n = F.swr_convert(swr, ptrs.data(), cap, f ? (const uint8_t**)f->extended_data : nullptr, f ? f->nb_samples : 0);
    if (n < 0) return (err = "falha ao converter o áudio"), false;
    for (size_t c = 0; c < fifo.size(); c++) fifo[c].insert(fifo[c].end(), tmp[c].begin(), tmp[c].begin() + n);
    int fs = enc->frame_size > 0 ? enc->frame_size : 1024;
    while ((int)fifo[0].size() >= fs)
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
    if (!fifo.empty() && !fifo[0].empty() && !emit((int)fifo[0].size())) return false;
    return encode(nullptr);
  }
};

// O áudio pode ser copiado? (contêiner aceita e, com bitrate pedido, já é leve)
bool audio_copyable(const AVOutputFormat* of, const AVCodecParameters* p, int kbps_stereo) {
  if (F.avformat_query_codec(of, p->codec_id, FF_COMPLIANCE_NORMAL) != 1) return false;
  switch (p->codec_id) {
    case AV_CODEC_ID_PCM_S16LE: case AV_CODEC_ID_PCM_S16BE: case AV_CODEC_ID_PCM_S24LE: case AV_CODEC_ID_PCM_S24BE:
    case AV_CODEC_ID_PCM_S32LE: case AV_CODEC_ID_PCM_F32LE: case AV_CODEC_ID_PCM_U8: case AV_CODEC_ID_FLAC:
    case AV_CODEC_ID_ALAC: case AV_CODEC_ID_TRUEHD: case AV_CODEC_ID_DTS: case AV_CODEC_ID_MP2:
      return false;  // sem perda/pesado (ou MP2 de TV, pouco aceito em MP4): sempre vale recodificar
    default:
      break;
  }
  if (kbps_stereo <= 0) return true;  // "manter"
  int ch = std::max(p->ch_layout.nb_channels, 1);
  int64_t limit = (int64_t)kbps_stereo * 1000 * std::max(ch, 2) / 2;
  return p->codec_id == AV_CODEC_ID_AAC && p->bit_rate > 0 && p->bit_rate <= limit * 11 / 10;
}

int64_t audio_bits_per_sec(const AVCodecParameters* p, int kbps, bool copy) {
  int ch = std::max(p->ch_layout.nb_channels, 1);
  if (copy) return p->bit_rate > 0 ? p->bit_rate : 128000LL * std::max(ch, 2) / 2;
  int och = ch <= 2 ? ch : (ch == 6 ? 6 : 2);
  return (int64_t)kbps * 1000 * std::max(och, 2) / 2;
}

// bitrate padrão do AAC quando "manter" não consegue copiar
constexpr int KEEP_AAC_KBPS = 192;

bool sub_ok_mp4(AVCodecID id) { return id == AV_CODEC_ID_MOV_TEXT; }

std::string pick_ext(In& in) {
  for (unsigned i = 0; i < in.f->nb_streams; i++) {
    AVCodecParameters* c = in.f->streams[i]->codecpar;
    if (c->codec_type == AVMEDIA_TYPE_SUBTITLE && !sub_ok_mp4(c->codec_id)) return "mkv";
  }
  return "mp4";
}

// ------------------------------------------------------------ compressão
using Progress = std::function<bool(int, double)>;

class Compressor {
 public:
  Compressor(std::string in_path, std::string out_path, const FlVCompressOptions& o, Progress pr)
      : in_path(std::move(in_path)), out_path(std::move(out_path)), o(o), progress(std::move(pr)) {}
  ~Compressor() { close_out(); }

  std::string err;

  // 0 ok · 1 cancelado · -1 erro
  int run(FlVCompressResult& res) {
    {
      In probe;
      if (!probe.open(in_path, err)) return -1;
      if (probe.vi < 0) return (err = "este arquivo não tem vídeo"), -1;
      duration = probe.duration_us();
    }
    int64_t bitrate = 0;
    if (o.mode == 1) {
      if (duration <= 0) return (err = "não foi possível saber a duração do vídeo"), -1;
      In p;
      if (!p.open(in_path, err)) return -1;
      int64_t audio = 0;
      const AVOutputFormat* of = F.av_guess_format(nullptr, out_path.c_str(), nullptr);
      for (unsigned i = 0; i < p.f->nb_streams; i++) {
        AVCodecParameters* c = p.f->streams[i]->codecpar;
        if (c->codec_type != AVMEDIA_TYPE_AUDIO || o.audio_kbps < 0) continue;
        bool copy = of && audio_copyable(of, c, o.audio_kbps);
        audio += audio_bits_per_sec(c, o.audio_kbps > 0 ? o.audio_kbps : KEEP_AAC_KBPS, copy);
      }
      // ~2% para o contêiner
      double total_bits = (double)o.target_bytes * 8.0 * 0.97;
      bitrate = (int64_t)(total_bits / (duration / 1e6)) - audio;
      if (bitrate < 40000) return (err = "o tamanho pedido é pequeno demais para este vídeo"), -1;
      stats = fl::join(fl::temp_dir(), "filume-2pass-" + std::to_string((uintptr_t)this) + ".log");
      int r = pass(1, bitrate);
      remove_stats_on_exit = true;
      if (r != 0) return cleanup_stats(), r;
      r = pass(2, bitrate);
      cleanup_stats();
      if (r != 0) return r;
    } else {
      int r = pass(0, 0);
      if (r != 0) return r;
    }
    res.bytes = (int64_t)fl::file_size(tmp);
    res.in_bytes = (int64_t)fl::file_size(in_path);
    res.width = out_w;
    res.height = out_h;
    res.audio_copied = a_copied;
    res.audio_encoded = a_encoded;
    return 0;
  }

  std::string tmp;

 private:
  std::string in_path, out_path;
  FlVCompressOptions o;
  Progress progress;
  int64_t duration = 0;
  std::string stats;
  bool remove_stats_on_exit = false;
  AVFormatContext* oc = nullptr;
  int out_w = 0, out_h = 0, a_copied = 0, a_encoded = 0;

  void cleanup_stats() {
    if (stats.empty()) return;
    for (const char* suf : {"", ".mbtree", ".temp", ".mbtree.temp", ".cutree", ".cutree.temp"}) {
      std::string p = stats + suf;
#ifdef _WIN32
      DeleteFileW(fl::widen(p).c_str());
#else
      std::remove(p.c_str());
#endif
    }
  }

  void close_out() {
    if (oc) {
      if (oc->pb) F.avio_closep(&oc->pb);
      F.avformat_free_context(oc);
      oc = nullptr;
    }
  }

  // pass 0: uma passagem · 1: medição (sem arquivo) · 2: final
  int pass(int which, int64_t bitrate) {
    In in;
    if (!in.open(in_path, err)) return -1;
    AVStream* vs = in.f->streams[in.vi];
    bool write = which != 1;
    std::vector<int> map(in.f->nb_streams, -1);
    std::vector<std::unique_ptr<AudioEnc>> aenc(in.f->nb_streams);
    std::vector<int64_t> off(in.f->nb_streams, 0);
    for (unsigned i = 0; i < in.f->nb_streams; i++) off[i] = F.av_rescale_q(in.start_us, US, in.f->streams[i]->time_base);
    VideoEnc venc;
    if (write) {
      // grava num temporário com o formato do nome final (o "faststart" do MP4
      // reabre o arquivo pelo nome do contexto)
      tmp = out_path + ".fltmp";
      const AVOutputFormat* of = F.av_guess_format(nullptr, out_path.c_str(), nullptr);
      if (!of) return (err = "formato de saída não suportado"), -1;
      int r = F.avformat_alloc_output_context2(&oc, of, nullptr, tmp.c_str());
      if (r < 0 || !oc) return (err = "formato de saída não suportado"), -1;
    }
    bool gh = write ? (oc->oformat->flags & AVFMT_GLOBALHEADER) != 0 : true;
    venc.src_bps = source_video_bps(in.f, in.vi, in.duration_us());
    if (!venc.open(vs, o, which, stats, bitrate, gh)) return (err = venc.err), -1;
    venc.offset = off[in.vi];
    out_w = venc.enc->width, out_h = venc.enc->height;

    if (write) {
      F.av_dict_copy(&oc->metadata, in.f->metadata, 0);
      F.av_dict_set(&oc->metadata, "encoder", nullptr, 0);
      bool mkv = std::string(oc->oformat->name).find("matroska") != std::string::npos;
      bool mp4 = !mkv;
      for (unsigned i = 0; i < in.f->nb_streams; i++) {
        AVStream* is = in.f->streams[i];
        AVCodecParameters* ip = is->codecpar;
        bool main = (int)i == in.vi;
        bool audio = ip->codec_type == AVMEDIA_TYPE_AUDIO;
        bool sub = ip->codec_type == AVMEDIA_TYPE_SUBTITLE;
        bool att = ip->codec_type == AVMEDIA_TYPE_ATTACHMENT && mkv;
        if (!main && !(audio && o.audio_kbps >= 0) && !sub && !att) continue;
        if (sub && F.avformat_query_codec(oc->oformat, ip->codec_id, FF_COMPLIANCE_NORMAL) != 1) continue;
        bool copy_audio = audio && audio_copyable(oc->oformat, ip, o.audio_kbps);
        if (audio && !copy_audio) {
          if (!has_audio_encoder()) return (err = "o motor de vídeo instalado não recodifica áudio; atualize o motor"), -1;
          auto a = std::make_unique<AudioEnc>();
          if (!a->open(is, o.audio_kbps > 0 ? o.audio_kbps : KEEP_AAC_KBPS, gh)) {
            if (F.avformat_query_codec(oc->oformat, ip->codec_id, FF_COMPLIANCE_NORMAL) == 1) {
              copy_audio = true;  // não deu para recodificar, mas cabe como está
            } else {
              continue;  // faixa de áudio que não dá para manter
            }
          } else {
            a->offset = off[i];
            aenc[i] = std::move(a);
          }
        }
        AVStream* os = F.avformat_new_stream(oc, nullptr);
        if (!os) return (err = "sem memória"), -1;
        map[i] = os->index;
        os->disposition = is->disposition;
        F.av_dict_copy(&os->metadata, is->metadata, 0);
        if (main) {
          F.avcodec_parameters_from_context(os->codecpar, venc.enc);
          os->time_base = venc.enc->time_base;
          os->avg_frame_rate = venc.enc->framerate;
          os->sample_aspect_ratio = venc.enc->sample_aspect_ratio;
          if (o.codec == 1 && mp4) os->codecpar->codec_tag = MKTAG('h', 'v', 'c', '1');  // aceito pela Apple
          // rotação e metadados de HDR do original
          for (int k = 0; k < ip->nb_coded_side_data; k++) {
            const AVPacketSideData& sd = ip->coded_side_data[k];
            if (sd.type != AV_PKT_DATA_DISPLAYMATRIX && sd.type != AV_PKT_DATA_MASTERING_DISPLAY_METADATA &&
                sd.type != AV_PKT_DATA_CONTENT_LIGHT_LEVEL)
              continue;
            AVPacketSideData* n =
                F.av_packet_side_data_new(&os->codecpar->coded_side_data, &os->codecpar->nb_coded_side_data, sd.type, sd.size, 0);
            if (n) memcpy(n->data, sd.data, sd.size);
          }
          F.av_dict_set(&os->metadata, "encoder", nullptr, 0);
        } else if (aenc[i]) {
          F.avcodec_parameters_from_context(os->codecpar, aenc[i]->enc);
          os->time_base = aenc[i]->enc->time_base;
          a_encoded++;
        } else {
          F.avcodec_parameters_copy(os->codecpar, ip);
          os->time_base = is->time_base;
          uint32_t tag = ip->codec_tag;
          os->codecpar->codec_tag = 0;
          if (tag && oc->oformat->codec_tag && F.av_codec_get_id(oc->oformat->codec_tag, tag) == ip->codec_id)
            os->codecpar->codec_tag = tag;
          if (audio) a_copied++;
        }
      }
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
      int r = F.avio_open(&oc->pb, tmp.c_str(), AVIO_FLAG_WRITE);
      if (r < 0) return (err = "não foi possível criar " + fl::file_name_of(out_path) + " (" + av_err(r) + ")"), -1;
      AVDictionary* mo = nullptr;
      if (mp4) F.av_dict_set(&mo, "movflags", "+faststart", 0);  // começa a tocar antes de baixar tudo
      r = F.avformat_write_header(oc, &mo);
      F.av_dict_free(&mo);
      if (r < 0) return (err = "não foi possível iniciar o arquivo de saída (" + av_err(r) + ")"), -1;
    } else {
      for (unsigned i = 0; i < in.f->nb_streams; i++)
        if ((int)i != in.vi) in.f->streams[i]->discard = AVDISCARD_ALL;
    }

    bool cancelled = false;
    int vout = map[in.vi];
    venc.sink = [&](AVPacket* p) {
      if (!write) return true;
      p->stream_index = vout;
      F.av_packet_rescale_ts(p, venc.enc->time_base, oc->streams[vout]->time_base);
      int r = F.av_interleaved_write_frame(oc, p);
      if (r < 0) return (err = "falha ao gravar (" + av_err(r) + ")"), false;
      return true;
    };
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

    Pkt k;
    double base = which == 2 ? 0.5 : 0.0, span = which == 0 ? 1.0 : 0.5;
    int n = 0;
    for (;;) {
      int r = F.av_read_frame(in.f, k.p);
      if (r < 0) break;
      int s = k.p->stream_index;
      bool ok = true;
      if (s == in.vi) {
        ok = venc.push(k.p);
        if (!ok && err.empty()) err = venc.err;
      } else if (write && map[s] >= 0) {
        if (aenc[s]) {
          ok = aenc[s]->push(k.p);
          if (!ok && err.empty()) err = aenc[s]->err;
        } else {
          AVStream* is = in.f->streams[s];
          AVStream* os = oc->streams[map[s]];
          if (k.p->pts != AV_NOPTS_VALUE) k.p->pts -= off[s];
          if (k.p->dts != AV_NOPTS_VALUE) k.p->dts -= off[s];
          k.p->stream_index = map[s];
          k.p->pos = -1;
          F.av_packet_rescale_ts(k.p, is->time_base, os->time_base);
          r = F.av_interleaved_write_frame(oc, k.p);
          if (r < 0) ok = false, err = "falha ao gravar (" + av_err(r) + ")";
        }
      }
      F.av_packet_unref(k.p);
      if (!ok) return -1;
      if ((++n & 31) == 0 && progress) {
        double f = duration > 0 ? std::clamp((double)venc.last_us / duration, 0.0, 1.0) : 0;
        if (!progress(which == 2 ? 1 : 0, base + span * f)) {
          cancelled = true;
          break;
        }
      }
    }
    if (cancelled) return 1;
    if (!venc.finish()) return (err = venc.err), -1;
    for (auto& a : aenc)
      if (a && !a->finish()) return (err = a->err), -1;
    if (venc.frames == 0) return (err = "nenhum quadro de vídeo foi decodificado"), -1;
    if (write) {
      int r = F.av_write_trailer(oc);
      if (r < 0) return (err = "falha ao gravar o arquivo (" + av_err(r) + ")"), -1;
      F.avio_closep(&oc->pb);
    }
    if (progress) progress(which == 2 ? 1 : 0, base + span);
    return 0;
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

// ------------------------------------------------------------ estimativa
// Codifica trechos curtos e projeta: bytes dos quadros comuns por segundo +
// bytes por quadro-chave (um a cada ~8 s, como o x264/x265 fazem em média).
int estimate(const std::string& path, const FlVCompressOptions& o, int64_t& bytes, const Progress& progress, std::string& err) {
  In in;
  if (!in.open(path, err)) return -1;
  if (in.vi < 0) return (err = "este arquivo não tem vídeo"), -1;
  int64_t dur = in.duration_us();
  if (dur <= 0) return (err = "não foi possível saber a duração do vídeo"), -1;
  AVStream* vs = in.f->streams[in.vi];
  for (unsigned i = 0; i < in.f->nb_streams; i++)
    if ((int)i != in.vi) in.f->streams[i]->discard = AVDISCARD_ALL;
  int64_t src_bps = source_video_bps(in.f, in.vi, dur);
  FlVCompressOptions eo = o;
  eo.speed = std::min(o.speed, 1);  // a estimativa não precisa do modo lento
  const int64_t W = 2'000'000;
  int K = dur <= 12'000'000 ? 1 : (int)std::min<int64_t>(4, dur / 10'000'000 + 1);
  double key_bytes = 0, other_bytes = 0, other_us = 0;
  int keys = 0;
  for (int w = 0; w < K; w++) {
    int64_t t0 = K == 1 ? 0 : (int64_t)((double)dur * (w + 0.5) / K) - W / 2;
    t0 = std::max<int64_t>(0, t0);
    int64_t t1 = K == 1 ? dur : std::min(dur, t0 + W);
    VideoEnc v;
    v.src_bps = src_bps;
    if (!v.open(vs, eo, 0, "", 0, true)) return (err = v.err), -1;
    v.offset = F.av_rescale_q(in.start_us, US, vs->time_base);
    v.lo = F.av_rescale_q(t0 + in.start_us, US, vs->time_base);
    v.hi = F.av_rescale_q(t1 + in.start_us, US, vs->time_base);
    int64_t kb = 0, ob = 0;
    int kn = 0;
    v.sink = [&](AVPacket* p) {
      if (p->flags & AV_PKT_FLAG_KEY) kb += p->size, kn++;
      else ob += p->size;
      return true;
    };
    in.seek_us(t0);
    F.avcodec_flush_buffers(v.dec);
    Pkt k;
    int n = 0;
    bool past = false, keyed = false;
    while (!past && F.av_read_frame(in.f, k.p) >= 0) {
      // sem índice (TS), a busca cai em qualquer quadro: começa no próximo quadro-chave
      if (k.p->stream_index == in.vi && !keyed && !(k.p->flags & AV_PKT_FLAG_KEY)) {
        F.av_packet_unref(k.p);
        continue;
      }
      if (k.p->stream_index == in.vi) {
        keyed = true;
        int64_t ts = k.p->dts != AV_NOPTS_VALUE ? k.p->dts : k.p->pts;
        if (ts != AV_NOPTS_VALUE && ts > v.hi + F.av_rescale_q(1'000'000, US, vs->time_base)) past = true;
        if (!v.push(k.p)) {
          F.av_packet_unref(k.p);
          return (err = v.err), -1;
        }
      }
      F.av_packet_unref(k.p);
      if ((++n & 15) == 0 && progress) {
        double inner = t1 > t0 ? std::clamp((double)(v.last_us - t0) / (t1 - t0), 0.0, 1.0) : 1;
        if (!progress(0, (w + inner) / K)) return 1;
      }
    }
    if (!v.finish()) return (err = v.err), -1;
    // trecho de fato codificado (o início pode ter ido até o quadro-chave seguinte)
    double fps = src_fps(vs);
    double span = v.first_us != AV_NOPTS_VALUE ? (double)(v.last_us - v.first_us) + (fps > 0 ? 1e6 / fps : 0) : 0;
    if (span <= 0) continue;
    key_bytes += kb;
    keys += kn;
    other_bytes += ob;
    other_us += span;
  }
  if (other_us <= 0) return (err = "não foi possível medir o vídeo"), -1;
  double video;
  if (K == 1) {
    video = key_bytes + other_bytes;  // vídeo curto: codificado inteiro
  } else {
    double per_key = keys ? key_bytes / keys : 0;
    double n_keys = std::max(1.0, dur / 8e6);
    video = other_bytes / other_us * dur + per_key * n_keys;
  }
  // áudio
  const AVOutputFormat* of = F.av_guess_format("mp4", nullptr, nullptr);
  double audio = 0;
  if (o.audio_kbps >= 0) {
    for (unsigned i = 0; i < in.f->nb_streams; i++) {
      AVCodecParameters* c = in.f->streams[i]->codecpar;
      if (c->codec_type != AVMEDIA_TYPE_AUDIO) continue;
      bool copy = of && audio_copyable(of, c, o.audio_kbps);
      audio += audio_bits_per_sec(c, o.audio_kbps > 0 ? o.audio_kbps : KEEP_AAC_KBPS, copy) / 8.0 * (dur / 1e6);
    }
  }
  bytes = (int64_t)((video + audio) * 1.01);
  if (progress) progress(0, 1.0);
  return 0;
}

}  // namespace

// ------------------------------------------------------------ API C
extern "C" {

int fl_vcompress_engine(void) {
  if (!load()) return fl::set_error(why()), -1;
  if (!F.avcodec_find_encoder_by_name("libx264") || !F.avcodec_find_encoder_by_name("libx265"))
    return fl::set_error("o motor de vídeo não tem os codificadores H.264/H.265"), -1;
  if (!has_audio_encoder())
    return fl::set_error("o motor de edição de vídeo instalado é de uma versão antiga, sem o codificador de áudio; atualize-o"), -1;
  return 0;
}

int fl_vcompress_ext(const char* path, char* out, int32_t cap) {
  if (!path || !out || cap <= 0) return -1;
  if (!load()) return fl::set_error(why()), -1;
  In in;
  std::string err;
  if (!in.open(path, err)) return fl::set_error(err), -1;
  fl::copy_str(out, (size_t)cap, pick_ext(in));
  return 0;
}

int fl_vcompress_estimate(const char* path, const FlVCompressOptions* opts, int64_t* bytes, FlVSplitProgress progress,
                          void* user) {
  if (!path || !opts || !bytes) return -1;
  if (!load()) return fl::set_error(why()), -1;
  *bytes = 0;
  std::string err;
  Progress pr = [&](int part, double f) { return !progress || progress(user, part, f) != 0; };
  int r = estimate(path, with_level(*opts), *bytes, pr, err);
  if (r < 0) fl::set_error(err);
  return r;
}

int fl_vcompress_run(const char* in, const char* out, const FlVCompressOptions* opts, FlVSplitProgress progress, void* user,
                     FlVCompressResult* res) {
  if (!in || !out || !opts) return -1;
  if (!load()) return fl::set_error(why()), -1;
  if (res) *res = FlVCompressResult{};
  if (!opts->overwrite && fl::file_exists(out)) return fl::set_error(std::string("já existe ") + fl::file_name_of(out)), -2;
  if (fl::lower(in) == fl::lower(out)) return fl::set_error("escolha um nome diferente do vídeo original"), -1;
  FlVCompressResult r{};
  int code;
  std::string tmp;
  {
    Compressor c(in, out, with_level(*opts), [&](int part, double f) { return !progress || progress(user, part, f) != 0; });
    code = c.run(r);
    tmp = c.tmp;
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
  if (res) *res = r;
  return 0;
}

}  // extern "C"
