#include "ai.hpp"

#include <cstdlib>
#include <type_traits>

#include "common.hpp"

#ifndef _WIN32
#include <dlfcn.h>
#endif

namespace fl::ai {

Api E;
std::mutex run_lock;

namespace {

std::mutex g_load;
int g_version = 0;
std::string g_dir, g_why;

#ifdef _WIN32
const char* kLib = "filume_ai.dll";
#else
const char* kLib = "libfilume_ai.so";
#endif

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

std::vector<std::string> dirs() {
  std::vector<std::string> d;
  if (const char* env = std::getenv("FILUME_AI")) d.emplace_back(env);
  d.push_back(fl::join(fl::join(fl::exe_dir(), "engines"), "ai"));
  d.push_back(fl::exe_dir());
  return d;
}

}  // namespace

bool load(int min_version) {
  std::lock_guard<std::mutex> lk(g_load);
  if (g_version) {
    if (g_version >= min_version) return true;
    g_why = "o Motor de IA instalado é antigo: atualize o módulo engine-ai";
    return false;
  }
  g_why = "o Motor de IA (engine-ai) não está instalado";
  for (const auto& dir : dirs()) {
    std::string path = fl::join(dir, kLib);
    if (!fl::file_exists(path)) continue;
    void* lib = open_lib(path);
    if (!lib) {
#ifdef _WIN32
      g_why = "não foi possível carregar " + path + " (erro " + std::to_string(GetLastError()) + ")";
#else
      g_why = std::string("não foi possível carregar ") + path + ": " + dlerror();
#endif
      continue;
    }
    bool ok = true;
    Api a;
    auto get = [&](auto& fn, const char* name) {
      fn = reinterpret_cast<std::remove_reference_t<decltype(fn)>>(sym(lib, name));
      if (!fn) ok = false;
    };
    get(a.version, "flu_version");
    get(a.gpu_count, "flu_gpu_count");
    get(a.gpu_info, "flu_gpu_info");
    get(a.cpu_threads, "flu_cpu_threads");
    get(a.open, "flu_open");
    get(a.run, "flu_run");
    get(a.close, "flu_close");
    get(a.gpu_disable, "flu_gpu_disable");
    int v = ok ? a.version() : 0;
    if (v >= 2) {
      get(a.run_ex, "flu_run_ex");
      if (!ok) v = 0;
    }
    if (v < 1) {
      g_why = "o motor " + path + " não é compatível com esta versão";
      continue;
    }
    E = a;
    g_dir = dir;
    g_version = v;
    if (v < min_version) {
      g_why = "o Motor de IA instalado é antigo: atualize o módulo engine-ai";
      return false;
    }
    return true;
  }
  return false;
}

const std::string& dir() { return g_dir; }
const std::string& why() { return g_why; }

std::vector<Device> devices() {
  std::vector<Device> v;
  int n = E.gpu_count();
  for (int i = 0; i < n; ++i) {
    char name[256] = {0};
    uint32_t heap = 0;
    int type = 3;
    if (E.gpu_info(i, name, sizeof name, &heap, &type) == 0) v.push_back({i, type, heap, name});
  }
  return v;
}

// Vulkan por software (llvmpipe/SwiftShader) é mais lento que o ncnn na CPU.
int pick_gpu(const std::vector<Device>& ds) {
  int best = -1, score = 0;
  for (const auto& d : ds) {
    int s = d.type == 0 ? 3 : d.type == 1 ? 2 : d.type == 2 ? 1 : 0;
    if (s > score) score = s, best = d.index;
  }
  return best;
}

std::string device_name(int gpu, const std::vector<Device>& ds, int threads) {
  if (gpu >= 0) {
    for (const auto& d : ds)
      if (d.index == gpu) return d.name;
  }
  int n = E.cpu_threads();
  return "CPU (" + std::to_string(threads > 0 ? threads : n) + " núcleos)";
}

}  // namespace fl::ai
