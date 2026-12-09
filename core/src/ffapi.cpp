// Carregador do FFmpeg compartilhado pelo Dividir e pelo Comprimir.
#include "ffapi.hpp"

#include <cstdlib>
#include <mutex>
#include <vector>

#include "common.hpp"

#ifndef _WIN32
#include <dlfcn.h>
#endif

namespace flff {

Api F;

namespace {

std::mutex g_load;
bool g_ready = false;
bool g_swr = false;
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

}  // namespace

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
    // swresample antes da avcodec (que depende dela quando foi compilada com ela;
    // no Linux o dlopen não procura dependências na mesma pasta). Opcional: o
    // motor da 1ª versão não tinha.
    void* swr_lib = nullptr;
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
      // depende só da avutil
      if (i == 0 && h[0]) swr_lib = open_lib(fl::join(d, lib_name("swresample", LIBSWRESAMPLE_VERSION_MAJOR)));
    }
    if (!ok) continue;
#define X(name) \
  if (!(F.name = reinterpret_cast<decltype(F.name)>(sym(h[0], #name)))) ok = false;
    FL_LAVU(X)
#undef X
#define X(name) \
  if (!(F.name = reinterpret_cast<decltype(F.name)>(sym(h[1], #name)))) ok = false;
    FL_SWS(X)
#undef X
#define X(name) \
  if (!(F.name = reinterpret_cast<decltype(F.name)>(sym(h[2], #name)))) ok = false;
    FL_LAVC(X)
#undef X
#define X(name) \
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
    // swresample: opcional
    g_swr = false;
    if (void* s = swr_lib) {
      bool all = true;
#define X(name) \
  if (!(F.name = reinterpret_cast<decltype(F.name)>(sym(s, #name)))) all = false;
      FL_SWR(X)
#undef X
      g_swr = all;
    }
    F.av_log_set_level(AV_LOG_ERROR);
    g_dir = d;
    g_ready = true;
    return true;
  }
  return false;
}

const std::string& why() { return g_why; }
const std::string& dir() { return g_dir; }

bool has_audio_encoder() { return load() && g_swr && F.avcodec_find_encoder_by_name("aac") != nullptr; }

std::string av_err(int e) {
  char b[256] = {};
  F.av_strerror(e, b, sizeof b);
  return b;
}

}  // namespace flff
