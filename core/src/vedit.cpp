// Editor de vídeo do FiMotion: peças de baixo nível usadas pelo compositor
// (em Rust, filume-core/src/vedit):
//
//  * FlVReader  — quadro exibido num instante qualquer, já reduzido ao tamanho
//                 pedido e girado conforme a matriz de exibição. Tocar para a
//                 frente só decodifica; voltar ou pular longe busca o
//                 quadro-chave anterior e decodifica até o instante (exato).
//  * FlAReader  — áudio de um arquivo como PCM float estéreo 48 kHz a partir de
//                 um instante; leituras seguidas continuam sem buscar.
//  * FlVWriter  — grava quadros RGBA + PCM em MP4/MKV (H.264/H.265 + AAC) ou só
//                 áudio (M4A).
//  * FlAOut     — saída de som para a prévia (WASAPI no Windows, ALSA no Linux;
//                 sem placa de som, um relógio consome as amostras no ritmo
//                 certo, então a prévia anda igual).
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstring>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "common.hpp"
#include "ffapi.hpp"
#include "filume_core.h"

#ifdef _WIN32
#include <audioclient.h>
#include <mmdeviceapi.h>
#include <objbase.h>
#else
#include <dlfcn.h>
#endif

#pragma GCC diagnostic ignored "-Wdeprecated-declarations"

using namespace flff;

namespace {

const AVRational US = {1, 1000000};
const int RATE = 48000;

int64_t frame_ts(const AVFrame* f) { return f->best_effort_timestamp != AV_NOPTS_VALUE ? f->best_effort_timestamp : f->pts; }

// Rotação (graus no sentido horário, múltiplo de 90) da matriz de exibição.
int display_rotation(const AVStream* s) {
  const AVPacketSideData* sd =
      F.av_packet_side_data_get(s->codecpar->coded_side_data, s->codecpar->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
  if (!sd || sd->size < 9 * 4) return 0;
  const int32_t* m = (const int32_t*)sd->data;
  // mesma conta do av_display_rotation_get (16.16)
  double sx = std::hypot((double)m[0], (double)m[3]), sy = std::hypot((double)m[1], (double)m[4]);
  if (sx == 0 || sy == 0) return 0;
  double ang = std::atan2((double)m[1] / sy, (double)m[0] / sx) * 180.0 / 3.14159265358979323846;  // anti-horário
  int r = (int)std::lround(-ang);  // horário
  r = ((r % 360) + 360) % 360;
  r = (int)std::lround(r / 90.0) * 90 % 360;
  return r;
}

struct Input {
  AVFormatContext* f = nullptr;
  int64_t start_us = 0;
  ~Input() {
    if (f) F.avformat_close_input(&f);
  }
  bool open(const char* path, std::string& err) {
    int r = F.avformat_open_input(&f, path, nullptr, nullptr);
    if (r < 0) return (err = "não foi possível abrir " + fl::file_name_of(path) + " (" + av_err(r) + ")"), false;
    if ((r = F.avformat_find_stream_info(f, nullptr)) < 0) return (err = "não foi possível ler " + fl::file_name_of(path)), false;
    start_us = f->start_time != AV_NOPTS_VALUE ? f->start_time : 0;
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
  int video_stream() const {
    int best = F.av_find_best_stream(f, AVMEDIA_TYPE_VIDEO, -1, -1, nullptr, 0);
    if (best >= 0 && !(f->streams[best]->disposition & AV_DISPOSITION_ATTACHED_PIC)) return best;
    for (unsigned i = 0; i < f->nb_streams; i++) {
      AVStream* s = f->streams[i];
      if (s->codecpar->codec_type == AVMEDIA_TYPE_VIDEO && !(s->disposition & AV_DISPOSITION_ATTACHED_PIC)) return (int)i;
    }
    return -1;
  }
  int audio_stream() const { return F.av_find_best_stream(f, AVMEDIA_TYPE_AUDIO, -1, -1, nullptr, 0); }
  // busca o ponto de entrada anterior a `us` (tempo do arquivo, sem start_us) no fluxo `si`
  void seek(int si, int64_t us) {
    AVStream* s = f->streams[si];
    int64_t ts = F.av_rescale_q(std::max<int64_t>(0, us) + start_us, US, s->time_base);
    if (F.av_seek_frame(f, si, ts, AVSEEK_FLAG_BACKWARD) < 0) F.av_seek_frame(f, -1, std::max<int64_t>(0, us) + start_us, AVSEEK_FLAG_BACKWARD);
  }
};

AVCodecContext* open_decoder(AVStream* s, bool threads, std::string& err) {
  const AVCodec* dc = F.avcodec_find_decoder(s->codecpar->codec_id);
  if (!dc) return (err = "formato não suportado"), nullptr;
  AVCodecContext* c = F.avcodec_alloc_context3(dc);
  F.avcodec_parameters_to_context(c, s->codecpar);
  c->pkt_timebase = s->time_base;
  c->thread_count = threads ? 0 : 1;
  int r = F.avcodec_open2(c, dc, nullptr);
  if (r < 0) {
    F.avcodec_free_context(&c);
    err = "não foi possível decodificar (" + av_err(r) + ")";
    return nullptr;
  }
  return c;
}

}  // namespace

// ================================================================ leitor de quadros
struct FlVReader {
  Input in;
  int vi = -1;
  AVStream* st = nullptr;
  AVCodecContext* dec = nullptr;
  AVPacket* pkt = nullptr;
  AVFrame* cur = nullptr;   // quadro exibido mais recente decodificado (pts <= alvo)
  AVFrame* next = nullptr;  // quadro seguinte já decodificado (pts > alvo), se houver
  AVFrame* tmp = nullptr;
  int64_t cur_us = INT64_MIN, next_us = INT64_MIN;
  bool have_cur = false, have_next = false, eof = false;
  int rotation = 0;
  double fps = 0;
  int64_t duration = 0;
  SwsContext* sws = nullptr;
  int sws_key[6] = {};
  std::vector<uint8_t> plane;  // antes de girar
  std::mutex mu;

  ~FlVReader() {
    if (dec) F.avcodec_free_context(&dec);
    if (pkt) F.av_packet_free(&pkt);
    if (cur) F.av_frame_free(&cur);
    if (next) F.av_frame_free(&next);
    if (tmp) F.av_frame_free(&tmp);
    if (sws) F.sws_freeContext(sws);
  }

  int64_t to_us(int64_t ts) const { return F.av_rescale_q(ts, st->time_base, US) - in.start_us; }

  // Decodifica o próximo quadro para `tmp`. Falso no fim do arquivo.
  bool decode_one() {
    for (;;) {
      int r = F.avcodec_receive_frame(dec, tmp);
      if (r == 0) {
        if (frame_ts(tmp) == AV_NOPTS_VALUE) {
          F.av_frame_unref(tmp);
          continue;
        }
        return true;
      }
      if (r == AVERROR_EOF) return false;
      if (eof) return false;
      // precisa de mais pacotes
      for (;;) {
        r = F.av_read_frame(in.f, pkt);
        if (r < 0) {
          eof = true;
          F.avcodec_send_packet(dec, nullptr);
          break;
        }
        if (pkt->stream_index != vi) {
          F.av_packet_unref(pkt);
          continue;
        }
        r = F.avcodec_send_packet(dec, pkt);
        F.av_packet_unref(pkt);
        break;
      }
    }
  }

  void restart(int64_t us) {
    F.avcodec_flush_buffers(dec);
    in.seek(vi, us);
    eof = false;
    have_cur = have_next = false;
    F.av_frame_unref(cur);
    F.av_frame_unref(next);
  }

  // Avança até cur = último quadro com tempo <= t (ou o primeiro, se t vier antes).
  bool advance_to(int64_t t) {
    for (;;) {
      if (have_next) {
        if (next_us > t && have_cur) return true;
        std::swap(cur, next);
        F.av_frame_unref(next);
        cur_us = next_us;
        have_cur = true;
        have_next = false;
        if (cur_us > t) return true;  // primeiro quadro já depois do alvo
        continue;
      }
      if (!decode_one()) return have_cur;  // fim: fica no último
      F.av_frame_unref(next);
      F.av_frame_move_ref(next, tmp);
      next_us = to_us(frame_ts(next));
      have_next = true;
    }
  }

  int64_t first_us = INT64_MIN;  // tempo do 1º quadro do arquivo (depois de buscar o início)

  bool seek_to(int64_t t) {
    if (have_cur && t < cur_us && cur_us == first_us) return true;  // antes do 1º quadro
    if (have_cur && cur_us <= t) {
      if (have_next && next_us > t) return true;
      if (!have_next && eof) return true;  // depois do último: fica nele
      // para a frente e perto: decodifica sem buscar
      double step = fps > 0 ? 1e6 / fps : 40000;
      if (t - cur_us < std::max(2000000.0, step * 24)) return advance_to(t);
    }
    restart(t);
    if (!advance_to(t)) return false;
    // a busca pode cair depois do alvo (índice impreciso): recua mais
    if (cur_us > t) {
      int64_t back = t > 0 ? std::max<int64_t>(0, t - 3000000) : 0;
      if (t > 0) {
        restart(back);
        if (!advance_to(t)) return false;
      }
      if (cur_us > t && back == 0) first_us = cur_us;
    }
    return true;
  }

  int render(int32_t max_w, int32_t max_h, int hq, uint8_t* out, int32_t cap, int32_t* ow, int32_t* oh) {
    AVFrame* f = cur;
    int sw = f->width, sh = f->height;
    // tamanho de exibição (SAR) antes de girar
    double sar = f->sample_aspect_ratio.num > 0 && f->sample_aspect_ratio.den > 0 ? av_q2d(f->sample_aspect_ratio) : 1.0;
    double dw = sw * sar, dh = sh;
    bool swap = rotation == 90 || rotation == 270;
    double rw = swap ? dh : dw, rh = swap ? dw : dh;  // depois de girar
    double k = std::min({1.0, max_w > 0 ? max_w / rw : 1.0, max_h > 0 ? max_h / rh : 1.0});
    int tw = std::max(1, (int)std::lround(rw * k)), th = std::max(1, (int)std::lround(rh * k));
    int pw = swap ? th : tw, ph = swap ? tw : th;  // antes de girar
    *ow = tw;
    *oh = th;
    if (!out) return 0;
    if ((int64_t)tw * th * 4 > cap) return fl::set_error("buffer pequeno"), -1;
    int key[6] = {sw, sh, f->format, pw, ph, hq};
    if (!sws || memcmp(key, sws_key, sizeof key) != 0) {
      if (sws) F.sws_freeContext(sws);
      sws = F.sws_getContext(sw, sh, (AVPixelFormat)f->format, pw, ph, AV_PIX_FMT_RGBA, hq ? SWS_BICUBIC : SWS_BILINEAR, nullptr,
                             nullptr, nullptr);
      memcpy(sws_key, key, sizeof key);
    }
    if (!sws) return fl::set_error("conversão de cor não suportada"), -1;
    uint8_t* dst = rotation == 0 ? out : nullptr;
    if (!dst) {
      plane.resize((size_t)pw * ph * 4);
      dst = plane.data();
    }
    uint8_t* d[4] = {dst, nullptr, nullptr, nullptr};
    int ls[4] = {pw * 4, 0, 0, 0};
    if (F.sws_scale(sws, f->data, f->linesize, 0, sh, d, ls) <= 0) return fl::set_error("falha ao converter o quadro"), -1;
    if (rotation != 0) {
      const uint32_t* s = (const uint32_t*)plane.data();
      uint32_t* o = (uint32_t*)out;
      for (int y = 0; y < ph; y++)
        for (int x = 0; x < pw; x++) {
          int nx, ny;
          if (rotation == 90) nx = ph - 1 - y, ny = x;
          else if (rotation == 180) nx = pw - 1 - x, ny = ph - 1 - y;
          else nx = y, ny = pw - 1 - x;
          o[(size_t)ny * tw + nx] = s[(size_t)y * pw + x];
        }
    }
    return 0;
  }
};

// ================================================================ leitor de áudio
struct FlAReader {
  Input in;
  int ai = -1;
  AVStream* st = nullptr;
  AVCodecContext* dec = nullptr;
  AVPacket* pkt = nullptr;
  AVFrame* fr = nullptr;
  SwrContext* swr = nullptr;
  std::vector<float> fifo;   // estéreo intercalado
  int64_t fifo_pos = 0;      // amostra (48 kHz, tempo do arquivo) do início do fifo
  bool pos_known = false;
  bool eof = false;
  std::mutex mu;

  ~FlAReader() {
    if (dec) F.avcodec_free_context(&dec);
    if (pkt) F.av_packet_free(&pkt);
    if (fr) F.av_frame_free(&fr);
    if (swr) F.swr_free(&swr);
  }

  bool make_swr(const AVFrame* f) {
    if (swr) F.swr_free(&swr);
    AVChannelLayout in_l{}, out_l{};
    if (f->ch_layout.nb_channels > 0 && f->ch_layout.order != AV_CHANNEL_ORDER_UNSPEC) F.av_channel_layout_copy(&in_l, &f->ch_layout);
    else F.av_channel_layout_default(&in_l, f->ch_layout.nb_channels > 0 ? f->ch_layout.nb_channels : 2);
    F.av_channel_layout_default(&out_l, 2);
    int r = F.swr_alloc_set_opts2(&swr, &out_l, AV_SAMPLE_FMT_FLT, RATE, &in_l, (AVSampleFormat)f->format, f->sample_rate, 0, nullptr);
    F.av_channel_layout_uninit(&in_l);
    F.av_channel_layout_uninit(&out_l);
    return r >= 0 && F.swr_init(swr) >= 0;
  }

  void restart(int64_t sample) {
    F.avcodec_flush_buffers(dec);
    in.seek(ai, sample * 1000000 / RATE - 100000);
    if (swr) F.swr_free(&swr);
    fifo.clear();
    pos_known = false;
    eof = false;
  }

  // Decodifica mais um pedaço para o fifo. Falso no fim.
  bool more() {
    for (;;) {
      int r = F.avcodec_receive_frame(dec, fr);
      if (r == 0) {
        if (!swr && !make_swr(fr)) {
          F.av_frame_unref(fr);
          return false;
        }
        if (!pos_known) {
          int64_t ts = frame_ts(fr);
          int64_t us = ts == AV_NOPTS_VALUE ? 0 : F.av_rescale_q(ts, st->time_base, US) - in.start_us;
          fifo_pos = (int64_t)std::llround(us * (double)RATE / 1e6);
          pos_known = true;
        }
        int cap = (int)((int64_t)fr->nb_samples * RATE / std::max(1, fr->sample_rate)) + 256 + (int)F.swr_get_delay(swr, RATE);
        size_t old = fifo.size();
        fifo.resize(old + (size_t)cap * 2);
        uint8_t* o[1] = {(uint8_t*)(fifo.data() + old)};
        int n = F.swr_convert(swr, o, cap, (const uint8_t**)fr->extended_data, fr->nb_samples);
        fifo.resize(old + (size_t)std::max(0, n) * 2);
        F.av_frame_unref(fr);
        return true;
      }
      if (r == AVERROR_EOF || eof) return false;
      for (;;) {
        r = F.av_read_frame(in.f, pkt);
        if (r < 0) {
          eof = true;
          F.avcodec_send_packet(dec, nullptr);
          break;
        }
        if (pkt->stream_index != ai) {
          F.av_packet_unref(pkt);
          continue;
        }
        F.avcodec_send_packet(dec, pkt);
        F.av_packet_unref(pkt);
        break;
      }
    }
  }

  int64_t fifo_end() const { return fifo_pos + (int64_t)(fifo.size() / 2); }

  // Exato para qualquer posição perto da última leitura (guarda um histórico
  // curto); longe dela, busca no arquivo.
  int32_t read(int64_t start_us, float* out, int32_t frames) {
    const int64_t KEEP = 16384;
    int64_t want = (int64_t)std::llround(start_us * (double)RATE / 1e6);
    std::fill(out, out + (size_t)frames * 2, 0.0f);
    int32_t off = 0;
    if (want < 0) {
      // começa antes do arquivo: silêncio até o início
      if (-want >= frames) return 0;
      off = (int32_t)-want;
      want = 0;
    }
    int32_t n = frames - off;
    bool close_by = pos_known && want >= fifo_pos && want <= fifo_end() + RATE;
    if (!close_by) restart(want);
    while (!pos_known || fifo_end() < want + n) {
      if (!more()) break;
      // pedaços muito antes do pedido (busca caiu cedo): descarta
      if (pos_known && fifo_end() < want - KEEP) {
        fifo_pos = fifo_end();
        fifo.clear();
      }
    }
    if (!pos_known) return 0;
    int32_t got = 0;
    int64_t a = std::max(want, fifo_pos), b = std::min(want + n, fifo_end());
    if (b > a) {
      memcpy(out + (size_t)(off + (a - want)) * 2, fifo.data() + (size_t)(a - fifo_pos) * 2, (size_t)(b - a) * 2 * sizeof(float));
      got = (int32_t)(b - a);
    }
    // guarda só um histórico curto antes do fim desta leitura
    int64_t keep_from = want + n - KEEP;
    if (keep_from > fifo_pos) {
      size_t drop = (size_t)std::min<int64_t>(keep_from - fifo_pos, fifo.size() / 2);
      fifo.erase(fifo.begin(), fifo.begin() + drop * 2);
      fifo_pos += (int64_t)drop;
    }
    return got;
  }
};

// ================================================================ gravador
struct FlVWriter {
  std::string out_path, tmp_path;
  AVFormatContext* oc = nullptr;
  AVCodecContext* venc = nullptr;
  AVCodecContext* aenc = nullptr;
  AVStream* vs = nullptr;
  AVStream* as = nullptr;
  SwsContext* sws = nullptr;
  AVFrame* vf = nullptr;
  AVFrame* af = nullptr;
  AVPacket* pkt = nullptr;
  std::vector<float> afifo;  // estéreo intercalado
  int64_t vframes = 0, asamples = 0;
  int w = 0, h = 0;
  bool header = false;
  std::string err;

  ~FlVWriter() {
    if (venc) F.avcodec_free_context(&venc);
    if (aenc) F.avcodec_free_context(&aenc);
    if (sws) F.sws_freeContext(sws);
    if (vf) F.av_frame_free(&vf);
    if (af) F.av_frame_free(&af);
    if (pkt) F.av_packet_free(&pkt);
    if (oc) {
      if (oc->pb) F.avio_closep(&oc->pb);
      F.avformat_free_context(oc);
    }
  }

  bool write_packets(AVCodecContext* c, AVStream* s) {
    for (;;) {
      int r = F.avcodec_receive_packet(c, pkt);
      if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) return true;
      if (r < 0) return (err = "falha ao codificar (" + av_err(r) + ")"), false;
      F.av_packet_rescale_ts(pkt, c->time_base, s->time_base);
      pkt->stream_index = s->index;
      r = F.av_interleaved_write_frame(oc, pkt);
      if (r < 0) return (err = "falha ao gravar (" + av_err(r) + ")"), false;
    }
  }

  bool open(const char* path, const FlVWriterOptions& o) {
    out_path = path;
    std::string ext = fl::extension_of(path);
    tmp_path = out_path + ".filume-tmp";
    const char* fmt = ext == "mkv" ? "matroska" : (ext == "m4a" ? "ipod" : (ext == "mov" ? "mov" : "mp4"));
    int r = F.avformat_alloc_output_context2(&oc, nullptr, fmt, tmp_path.c_str());
    if (r < 0 || !oc) return (err = "formato de saída não suportado"), false;
    bool gh = (oc->oformat->flags & AVFMT_GLOBALHEADER) != 0;
    pkt = F.av_packet_alloc();
    w = o.width & ~1;
    h = o.height & ~1;
    if (w > 0 && h > 0) {
      bool hevc = o.codec == 1;
      const AVCodec* codec = F.avcodec_find_encoder_by_name(hevc ? "libx265" : "libx264");
      if (!codec) return (err = std::string("o codificador ") + (hevc ? "H.265" : "H.264") + " não está disponível"), false;
      venc = F.avcodec_alloc_context3(codec);
      venc->width = w;
      venc->height = h;
      venc->pix_fmt = AV_PIX_FMT_YUV420P;
      venc->color_range = AVCOL_RANGE_MPEG;
      venc->colorspace = h >= 720 ? AVCOL_SPC_BT709 : AVCOL_SPC_SMPTE170M;
      venc->color_primaries = h >= 720 ? AVCOL_PRI_BT709 : AVCOL_PRI_SMPTE170M;
      venc->color_trc = h >= 720 ? AVCOL_TRC_BT709 : AVCOL_TRC_SMPTE170M;
      venc->time_base = AVRational{std::max(1, o.fps_den), std::max(1, o.fps_num)};
      venc->framerate = AVRational{std::max(1, o.fps_num), std::max(1, o.fps_den)};
      venc->gop_size = std::max(1, (int)std::lround(2.0 * o.fps_num / std::max(1, o.fps_den)));
      venc->thread_count = 0;
      if (gh) venc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
      static const char* x264_presets[] = {"veryfast", "medium", "slow"};
      static const char* x265_presets[] = {"veryfast", "fast", "medium"};
      int sp = std::clamp(o.speed, 0, 2);
      std::string crf = std::to_string(std::clamp(o.crf, 0, 51));
      F.av_opt_set(venc->priv_data, "preset", hevc ? x265_presets[sp] : x264_presets[sp], 0);
      F.av_opt_set(venc->priv_data, "crf", crf.c_str(), 0);
      // Teto (qualidades abaixo da Alta): sem ele, o CRF gasta bits copiando o
      // granulado de vídeos de câmera.
      std::string x264p = "log-level=error", x265p = "log-level=error:info=0";
      if (o.max_kbps > 0) {
        venc->rc_max_rate = (int64_t)o.max_kbps * 1000;
        venc->rc_buffer_size = (int)std::min<int64_t>((int64_t)o.max_kbps * 2000, INT32_MAX);
        x265p += ":vbv-maxrate=" + std::to_string(o.max_kbps) + ":vbv-bufsize=" + std::to_string(o.max_kbps * 2);
      }
      if (o.denoise > 0) {
        x264p += ":nr=" + std::to_string(o.denoise);
        x265p += ":nr-inter=" + std::to_string(o.denoise) + ":nr-intra=" + std::to_string(o.denoise / 2);
      }
      F.av_opt_set(venc->priv_data, hevc ? "x265-params" : "x264-params", (hevc ? x265p : x264p).c_str(), 0);
      if ((r = F.avcodec_open2(venc, codec, nullptr)) < 0) return (err = "não foi possível iniciar o codificador (" + av_err(r) + ")"), false;
      vs = F.avformat_new_stream(oc, nullptr);
      F.avcodec_parameters_from_context(vs->codecpar, venc);
      vs->time_base = venc->time_base;
      vs->avg_frame_rate = venc->framerate;
      if (hevc && fmt != std::string("matroska")) vs->codecpar->codec_tag = MKTAG('h', 'v', 'c', '1');
      vf = F.av_frame_alloc();
      vf->format = venc->pix_fmt;
      vf->width = w;
      vf->height = h;
      if (F.av_frame_get_buffer(vf, 0) < 0) return (err = "sem memória"), false;
      sws = F.sws_getContext(w, h, AV_PIX_FMT_RGBA, w, h, venc->pix_fmt, SWS_BICUBIC, nullptr, nullptr, nullptr);
      if (!sws) return (err = "conversão de cor não suportada"), false;
    }
    if (o.audio_kbps > 0) {
      if (!has_audio_encoder()) return (err = "o motor de vídeo instalado não tem o codificador de áudio; atualize-o"), false;
      const AVCodec* ac = F.avcodec_find_encoder_by_name("aac");
      aenc = F.avcodec_alloc_context3(ac);
      F.av_channel_layout_default(&aenc->ch_layout, 2);
      aenc->sample_rate = RATE;
      aenc->sample_fmt = AV_SAMPLE_FMT_FLTP;
      aenc->time_base = AVRational{1, RATE};
      aenc->bit_rate = (int64_t)o.audio_kbps * 1000;
      if (gh) aenc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
      if ((r = F.avcodec_open2(aenc, ac, nullptr)) < 0) return (err = "não foi possível iniciar o AAC (" + av_err(r) + ")"), false;
      as = F.avformat_new_stream(oc, nullptr);
      F.avcodec_parameters_from_context(as->codecpar, aenc);
      as->time_base = aenc->time_base;
      af = F.av_frame_alloc();
    }
    if (!vs && !as) return (err = "nada para gravar"), false;
    if (o.chapters && ext != "m4a") {
      for (int32_t c = 0; c < o.chapter_count; c++) {
        const FlVChapter& ch = o.chapters[c];
        auto** arr = (AVChapter**)F.av_realloc_array(oc->chapters, oc->nb_chapters + 1, sizeof(AVChapter*));
        if (!arr) return (err = "sem memória"), false;
        oc->chapters = arr;
        AVChapter* n = (AVChapter*)F.av_mallocz(sizeof(AVChapter));
        if (!n) return (err = "sem memória"), false;
        n->id = c + 1;
        n->time_base = US;
        n->start = std::max<int64_t>(0, ch.start_us);
        n->end = std::max<int64_t>(n->start + 1, ch.end_us);
        if (ch.title && *ch.title) F.av_dict_set(&n->metadata, "title", ch.title, 0);
        oc->chapters[oc->nb_chapters++] = n;
      }
    }
    if ((r = F.avio_open(&oc->pb, tmp_path.c_str(), AVIO_FLAG_WRITE)) < 0)
      return (err = "não foi possível criar " + fl::file_name_of(out_path) + " (" + av_err(r) + ")"), false;
    AVDictionary* mo = nullptr;
    if (fmt != std::string("matroska")) F.av_dict_set(&mo, "movflags", "+faststart", 0);
    r = F.avformat_write_header(oc, &mo);
    F.av_dict_free(&mo);
    if (r < 0) return (err = "não foi possível iniciar o arquivo (" + av_err(r) + ")"), false;
    header = true;
    return true;
  }

  bool video(const uint8_t* rgba) {
    if (!venc) return true;
    if (F.av_frame_make_writable(vf) < 0) return (err = "sem memória"), false;
    const uint8_t* src[4] = {rgba, nullptr, nullptr, nullptr};
    int ls[4] = {w * 4, 0, 0, 0};
    F.sws_scale(sws, src, ls, 0, h, vf->data, vf->linesize);
    vf->pts = vframes++;
    if (F.avcodec_send_frame(venc, vf) < 0) return (err = "falha ao codificar o vídeo"), false;
    return write_packets(venc, vs);
  }

  bool emit_audio(int n) {
    F.av_frame_unref(af);
    af->format = AV_SAMPLE_FMT_FLTP;
    F.av_channel_layout_default(&af->ch_layout, 2);
    af->sample_rate = RATE;
    af->nb_samples = n;
    if (F.av_frame_get_buffer(af, 0) < 0) return (err = "sem memória"), false;
    float* l = (float*)af->extended_data[0];
    float* r = (float*)af->extended_data[1];
    for (int i = 0; i < n; i++) {
      l[i] = afifo[(size_t)i * 2];
      r[i] = afifo[(size_t)i * 2 + 1];
    }
    afifo.erase(afifo.begin(), afifo.begin() + (size_t)n * 2);
    af->pts = asamples;
    asamples += n;
    if (F.avcodec_send_frame(aenc, af) < 0) return (err = "falha ao codificar o áudio"), false;
    return write_packets(aenc, as);
  }

  bool audio(const float* pcm, int32_t frames) {
    if (!aenc) return true;
    afifo.insert(afifo.end(), pcm, pcm + (size_t)frames * 2);
    int fs = aenc->frame_size > 0 ? aenc->frame_size : 1024;
    while ((int)(afifo.size() / 2) >= fs)
      if (!emit_audio(fs)) return false;
    return true;
  }

  bool finish() {
    if (venc) {
      F.avcodec_send_frame(venc, nullptr);
      if (!write_packets(venc, vs)) return false;
    }
    if (aenc) {
      if (!afifo.empty() && !emit_audio((int)(afifo.size() / 2))) return false;
      F.avcodec_send_frame(aenc, nullptr);
      if (!write_packets(aenc, as)) return false;
    }
    int r = F.av_write_trailer(oc);
    if (r < 0) return (err = "falha ao concluir o arquivo (" + av_err(r) + ")"), false;
    F.avio_closep(&oc->pb);
#ifdef _WIN32
    bool ok = MoveFileExW(fl::widen(tmp_path).c_str(), fl::widen(out_path).c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_COPY_ALLOWED) != 0;
#else
    bool ok = std::rename(tmp_path.c_str(), out_path.c_str()) == 0;
#endif
    if (!ok) return (err = "não foi possível gravar " + fl::file_name_of(out_path)), false;
    tmp_path.clear();
    return true;
  }

  void discard() {
    if (oc && oc->pb) F.avio_closep(&oc->pb);
    if (!tmp_path.empty()) {
#ifdef _WIN32
      DeleteFileW(fl::widen(tmp_path).c_str());
#else
      std::remove(tmp_path.c_str());
#endif
    }
  }
};

// ================================================================ saída de som
struct FlAOut {
  FlAudioPull pull;
  void* user;
  std::thread th;
  std::atomic<bool> stop{false};
  std::atomic<int64_t> pulled{0};
  std::atomic<int64_t> queued{0};  // puxado e ainda não tocado
  std::atomic<int> backend{0};     // 0 relógio · 1 placa

  int64_t played() const { return std::max<int64_t>(0, pulled.load() - queued.load()); }

  void fill(float* buf, int32_t n) {
    int32_t got = pull(user, buf, n);
    if (got < n) std::fill(buf + (size_t)std::max(0, got) * 2, buf + (size_t)n * 2, 0.0f);
    pulled += n;
  }

  // sem placa: consome no ritmo do relógio
  void run_clock() {
    backend = 0;
    std::vector<float> buf;
    auto t0 = std::chrono::steady_clock::now();
    int64_t base = pulled.load();
    while (!stop) {
      std::this_thread::sleep_for(std::chrono::milliseconds(10));
      double el = std::chrono::duration<double>(std::chrono::steady_clock::now() - t0).count();
      int64_t due = base + (int64_t)(el * RATE) - pulled.load();
      if (due <= 0) continue;
      due = std::min<int64_t>(due, RATE / 2);
      buf.resize((size_t)due * 2);
      fill(buf.data(), (int32_t)due);
      queued = 0;
    }
  }

#ifdef _WIN32
  bool run_wasapi() {
    static const GUID CLSID_Enum = {0xBCDE0395, 0xE52F, 0x467C, {0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E}};
    static const GUID IID_Enum = {0xA95664D2, 0x9614, 0x4F35, {0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6}};
    static const GUID IID_Client = {0x1CB9AD4C, 0xDBFA, 0x4c32, {0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2}};
    static const GUID IID_Render = {0xF294ACFC, 0x3146, 0x4483, {0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2}};
    static const GUID SUB_FLOAT = {0x00000003, 0x0000, 0x0010, {0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71}};
    HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool com = SUCCEEDED(hr);
    IMMDeviceEnumerator* en = nullptr;
    IMMDevice* dev = nullptr;
    IAudioClient* cl = nullptr;
    IAudioRenderClient* rc = nullptr;
    HANDLE ev = nullptr;
    bool ok = false;
    do {
      if (FAILED(CoCreateInstance(CLSID_Enum, nullptr, CLSCTX_ALL, IID_Enum, (void**)&en))) break;
      if (FAILED(en->GetDefaultAudioEndpoint(eRender, eConsole, &dev))) break;
      if (FAILED(dev->Activate(IID_Client, CLSCTX_ALL, nullptr, (void**)&cl))) break;
      WAVEFORMATEXTENSIBLE wf{};
      wf.Format.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
      wf.Format.nChannels = 2;
      wf.Format.nSamplesPerSec = RATE;
      wf.Format.wBitsPerSample = 32;
      wf.Format.nBlockAlign = 8;
      wf.Format.nAvgBytesPerSec = RATE * 8;
      wf.Format.cbSize = sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX);
      wf.Samples.wValidBitsPerSample = 32;
      wf.dwChannelMask = SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT;
      wf.SubFormat = SUB_FLOAT;
      DWORD flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | 0x80000000 /*AUTOCONVERTPCM*/ | 0x08000000 /*SRC_DEFAULT_QUALITY*/;
      if (FAILED(cl->Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 600000 /*60 ms*/, 0, (WAVEFORMATEX*)&wf, nullptr))) break;
      ev = CreateEventW(nullptr, FALSE, FALSE, nullptr);
      if (!ev || FAILED(cl->SetEventHandle(ev))) break;
      UINT32 size = 0;
      if (FAILED(cl->GetBufferSize(&size))) break;
      if (FAILED(cl->GetService(IID_Render, (void**)&rc))) break;
      if (FAILED(cl->Start())) break;
      ok = true;
      backend = 1;
      while (!stop) {
        WaitForSingleObject(ev, 200);
        UINT32 pad = 0;
        if (FAILED(cl->GetCurrentPadding(&pad))) {
          ok = false;  // dispositivo removido: segue no relógio
          break;
        }
        queued = pad;
        UINT32 avail = size - pad;
        if (avail == 0) continue;
        BYTE* data = nullptr;
        if (FAILED(rc->GetBuffer(avail, &data))) {
          ok = false;
          break;
        }
        fill((float*)data, (int32_t)avail);
        rc->ReleaseBuffer(avail, 0);
        queued = pad + avail;
      }
      cl->Stop();
    } while (false);
    if (rc) rc->Release();
    if (cl) cl->Release();
    if (dev) dev->Release();
    if (en) en->Release();
    if (ev) CloseHandle(ev);
    if (com) CoUninitialize();
    return ok || stop;
  }
#else
  bool run_alsa() {
    void* lib = dlopen("libasound.so.2", RTLD_NOW | RTLD_LOCAL);
    if (!lib) return false;
    typedef int (*open_t)(void**, const char*, int, int);
    typedef int (*set_t)(void*, int, int, unsigned, unsigned, int, unsigned);
    typedef long (*writei_t)(void*, const void*, unsigned long);
    typedef int (*close_t)(void*);
    typedef int (*recover_t)(void*, int, int);
    typedef int (*delay_t)(void*, long*);
    auto op = (open_t)dlsym(lib, "snd_pcm_open");
    auto sp = (set_t)dlsym(lib, "snd_pcm_set_params");
    auto wr = (writei_t)dlsym(lib, "snd_pcm_writei");
    auto cl = (close_t)dlsym(lib, "snd_pcm_close");
    auto rc = (recover_t)dlsym(lib, "snd_pcm_recover");
    auto dl = (delay_t)dlsym(lib, "snd_pcm_delay");
    void* pcm = nullptr;
    if (!op || !sp || !wr || !cl || !rc || !dl || op(&pcm, "default", 0 /*PLAYBACK*/, 0) < 0) return false;
    if (sp(pcm, 14 /*FLOAT_LE*/, 3 /*RW_INTERLEAVED*/, 2, RATE, 1, 60000) < 0) {
      cl(pcm);
      return false;
    }
    backend = 1;
    std::vector<float> buf(480 * 2);
    while (!stop) {
      fill(buf.data(), 480);
      long r = wr(pcm, buf.data(), 480);
      if (r < 0 && rc(pcm, (int)r, 1) < 0) break;
      long d = 0;
      if (dl(pcm, &d) == 0) queued = std::max<long>(0, d);
    }
    cl(pcm);
    return true;
  }
#endif

  void run() {
#ifdef _WIN32
    if (std::getenv("FILUME_NO_AUDIO") == nullptr && run_wasapi()) return;
#else
    if (std::getenv("FILUME_NO_AUDIO") == nullptr && run_alsa()) return;
#endif
    queued = 0;
    run_clock();
  }
};

// ================================================================ API C
extern "C" {

FlVReader* fl_vreader_open(const char* path, FlVMediaInfo* info) {
  if (!path) return nullptr;
  if (!load()) return fl::set_error(why()), nullptr;
  auto* r = new FlVReader();
  std::string err;
  if (!r->in.open(path, err)) {
    delete r;
    return fl::set_error(err), nullptr;
  }
  FlVMediaInfo mi{};
  mi.duration_us = r->in.duration_us();
  r->duration = mi.duration_us;
  r->vi = r->in.video_stream();
  int ai = r->in.audio_stream();
  mi.has_audio = ai >= 0;
  if (r->vi >= 0) {
    r->st = r->in.f->streams[r->vi];
    r->dec = open_decoder(r->st, true, err);
    if (!r->dec) {
      delete r;
      return fl::set_error(err), nullptr;
    }
    for (unsigned i = 0; i < r->in.f->nb_streams; i++)
      if ((int)i != r->vi) r->in.f->streams[i]->discard = AVDISCARD_ALL;
    r->pkt = F.av_packet_alloc();
    r->cur = F.av_frame_alloc();
    r->next = F.av_frame_alloc();
    r->tmp = F.av_frame_alloc();
    r->rotation = display_rotation(r->st);
    AVRational fr = r->st->avg_frame_rate.num ? r->st->avg_frame_rate : r->st->r_frame_rate;
    r->fps = fr.num && fr.den ? av_q2d(fr) : 0;
    const AVCodecParameters* p = r->st->codecpar;
    double sar = p->sample_aspect_ratio.num > 0 && p->sample_aspect_ratio.den > 0 ? av_q2d(p->sample_aspect_ratio) : 1.0;
    int dw = (int)std::lround(p->width * sar), dh = p->height;
    bool swap = r->rotation == 90 || r->rotation == 270;
    mi.width = swap ? dh : dw;
    mi.height = swap ? dw : dh;
    mi.rotation = r->rotation;
    mi.fps = r->fps;
    mi.has_video = 1;
    switch (p->codec_id) {
      case AV_CODEC_ID_H264: mi.codec = 1; break;
      case AV_CODEC_ID_HEVC: mi.codec = 2; break;
      case AV_CODEC_ID_AV1: mi.codec = 3; break;
      case AV_CODEC_ID_VP9: mi.codec = 4; break;
      case AV_CODEC_ID_PRORES: mi.codec = 5; break;
      default: mi.codec = 0;
    }
  }
  if (info) *info = mi;
  return r;
}

int fl_vreader_frame(FlVReader* r, int64_t t_us, int32_t max_w, int32_t max_h, int32_t hq, uint8_t* rgba, int32_t cap, int32_t* w,
                     int32_t* h, int64_t* pts_us) {
  if (!r || !w || !h) return -1;
  std::lock_guard<std::mutex> lk(r->mu);
  if (!r->dec) return fl::set_error("o arquivo não tem vídeo"), -1;
  if (!r->seek_to(std::max<int64_t>(0, t_us))) return fl::set_error("não foi possível ler o quadro"), -1;
  if (pts_us) *pts_us = r->cur_us;
  return r->render(max_w, max_h, hq, rgba, cap, w, h);
}

void fl_vreader_close(FlVReader* r) { delete r; }

FlAReader* fl_areader_open(const char* path, int64_t* duration_us) {
  if (!path) return nullptr;
  if (!load()) return fl::set_error(why()), nullptr;
  if (!F.swr_alloc_set_opts2) return fl::set_error("o motor de vídeo instalado é antigo (sem conversão de áudio); atualize-o"), nullptr;
  auto* a = new FlAReader();
  std::string err;
  if (!a->in.open(path, err)) {
    delete a;
    return fl::set_error(err), nullptr;
  }
  a->ai = a->in.audio_stream();
  if (a->ai < 0) {
    delete a;
    return fl::set_error("o arquivo não tem áudio"), nullptr;
  }
  a->st = a->in.f->streams[a->ai];
  a->dec = open_decoder(a->st, false, err);
  if (!a->dec) {
    delete a;
    return fl::set_error(err), nullptr;
  }
  for (unsigned i = 0; i < a->in.f->nb_streams; i++)
    if ((int)i != a->ai) a->in.f->streams[i]->discard = AVDISCARD_ALL;
  a->pkt = F.av_packet_alloc();
  a->fr = F.av_frame_alloc();
  if (duration_us) *duration_us = a->in.duration_us();
  return a;
}

int32_t fl_areader_read(FlAReader* a, int64_t start_us, float* out, int32_t frames) {
  if (!a || !out || frames <= 0) return 0;
  std::lock_guard<std::mutex> lk(a->mu);
  return a->read(start_us, out, frames);
}

void fl_areader_close(FlAReader* a) { delete a; }

FlVWriter* fl_vwriter_open(const char* path, const FlVWriterOptions* o) {
  if (!path || !o) return nullptr;
  if (!load()) return fl::set_error(why()), nullptr;
  auto* w = new FlVWriter();
  if (!w->open(path, *o)) {
    fl::set_error(w->err);
    w->discard();
    delete w;
    return nullptr;
  }
  return w;
}

int fl_vwriter_video(FlVWriter* w, const uint8_t* rgba) {
  if (!w || !rgba) return -1;
  if (!w->video(rgba)) return fl::set_error(w->err), -1;
  return 0;
}

int fl_vwriter_audio(FlVWriter* w, const float* pcm, int32_t frames) {
  if (!w || !pcm) return -1;
  if (!w->audio(pcm, frames)) return fl::set_error(w->err), -1;
  return 0;
}

int fl_vwriter_finish(FlVWriter* w) {
  if (!w) return -1;
  if (!w->finish()) {
    fl::set_error(w->err);
    w->discard();
    return -1;
  }
  return 0;
}

void fl_vwriter_close(FlVWriter* w) {
  if (!w) return;
  w->discard();
  delete w;
}

FlAOut* fl_aout_open(FlAudioPull pull, void* user) {
  if (!pull) return nullptr;
  auto* o = new FlAOut();
  o->pull = pull;
  o->user = user;
  o->th = std::thread([o] { o->run(); });
  return o;
}

int64_t fl_aout_played(FlAOut* o) { return o ? o->played() : 0; }
int64_t fl_aout_pulled(FlAOut* o) { return o ? o->pulled.load() : 0; }
int fl_aout_device(FlAOut* o) { return o ? o->backend.load() : 0; }

void fl_aout_close(FlAOut* o) {
  if (!o) return;
  o->stop = true;
  if (o->th.joinable()) o->th.join();
  delete o;
}

}  // extern "C"
