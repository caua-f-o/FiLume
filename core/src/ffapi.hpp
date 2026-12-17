// FFmpeg carregado em tempo de execução (engines/ffmpeg): usado pelo Dividir
// (vsplit.cpp) e pelo Comprimir (vcompress.cpp) do FiPlay e pelo editor do FiMotion.
//
// Só os cabeçalhos entram na compilação; as funções são procuradas nas DLLs
// (ou .so, nos testes) na primeira chamada de flff::load().
#pragma once

#include <string>

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/audio_fifo.h>
#include <libavutil/avutil.h>
#include <libavutil/display.h>
#include <libavutil/channel_layout.h>
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <libavutil/pixdesc.h>
#include <libswresample/swresample.h>
#include <libswscale/swscale.h>
}

#define FL_LAVU(X)            \
  X(avutil_version)           \
  X(av_frame_alloc)           \
  X(av_frame_free)            \
  X(av_frame_unref)           \
  X(av_frame_get_buffer)      \
  X(av_frame_copy_props)      \
  X(av_frame_move_ref)        \
  X(av_frame_make_writable)   \
  X(av_rescale_q)             \
  X(av_rescale_q_rnd)         \
  X(av_dict_set)              \
  X(av_dict_copy)             \
  X(av_dict_get)              \
  X(av_dict_free)             \
  X(av_opt_set)               \
  X(av_opt_set_int)           \
  X(av_strerror)              \
  X(av_malloc)                \
  X(av_mallocz)               \
  X(av_free)                  \
  X(av_realloc_array)         \
  X(av_log_set_level)         \
  X(av_pix_fmt_desc_get)      \
  X(av_channel_layout_default) \
  X(av_channel_layout_copy)   \
  X(av_channel_layout_uninit) \
  X(av_get_sample_fmt_name)   \
  X(av_sample_fmt_is_planar)  \
  X(av_get_bytes_per_sample)  \
  X(av_audio_fifo_alloc)      \
  X(av_audio_fifo_write)      \
  X(av_audio_fifo_read)       \
  X(av_audio_fifo_size)       \
  X(av_audio_fifo_free)       \
  X(av_display_rotation_get)
#define FL_LAVC(X)                    \
  X(avcodec_version)                  \
  X(avcodec_find_decoder)             \
  X(avcodec_find_encoder_by_name)     \
  X(avcodec_get_name)                 \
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
  X(avcodec_flush_buffers)            \
  X(av_packet_alloc)                  \
  X(av_packet_free)                   \
  X(av_packet_unref)                  \
  X(av_packet_ref)                    \
  X(av_packet_clone)                  \
  X(av_packet_rescale_ts)             \
  X(av_new_packet)                    \
  X(av_packet_copy_props)             \
  X(av_packet_side_data_new)          \
  X(av_packet_side_data_get)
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
  X(avio_size)                           \
  X(avformat_query_codec)                \
  X(av_guess_format)                     \
  X(av_codec_get_id)                     \
  X(avformat_index_get_entries_count)    \
  X(avformat_index_get_entry)
#define FL_SWS(X)       \
  X(sws_getContext)     \
  X(sws_scale_frame)    \
  X(sws_scale)          \
  X(sws_freeContext)
// opcional: motores antigos (engine-ffmpeg build 1) não traziam a swresample;
// o Dividir funciona sem ela, o Comprimir precisa dela para recodificar o áudio
#define FL_SWR(X)        \
  X(swr_alloc_set_opts2) \
  X(swr_init)            \
  X(swr_convert)         \
  X(swr_get_delay)       \
  X(swr_free)

namespace flff {

struct Api {
#define X(name) decltype(&::name) name = nullptr;
  FL_LAVU(X) FL_LAVC(X) FL_LAVF(X) FL_SWS(X) FL_SWR(X)
#undef X
};

extern Api F;

// Carrega as bibliotecas (uma vez). Falso: motivo em why().
bool load();
const std::string& why();
const std::string& dir();
// a swresample e o codificador AAC estão disponíveis
bool has_audio_encoder();
std::string av_err(int e);

}  // namespace flff
