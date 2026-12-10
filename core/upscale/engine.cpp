// Motor de ampliação com IA (engine-upscale): uma DLL pequena em volta do
// ncnn (Tencent, BSD-3), aberta pelo núcleo só quando o usuário amplia uma
// imagem. Roda UM bloco por chamada; o núcleo (core/src/upscale.cpp) cuida
// de dividir a imagem, emendar, transparência, escala final e cancelamento.
//
// Placa de vídeo: Vulkan carregado em tempo de execução pelo ncnn
// (NCNN_SIMPLEVK). Sem driver Vulkan, tudo roda na CPU.
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

#ifdef _WIN32
#include <windows.h>
#endif

#include "cpu.h"
#include "gpu.h"
#include "net.h"

#ifdef _WIN32
#define FLU_API extern "C" __declspec(dllexport)
#else
#define FLU_API extern "C" __attribute__((visibility("default")))
#endif

namespace {

std::mutex g_gpu_mx;
bool g_gpu_init = false, g_gpu_off = false;
int g_gpu_count = 0;

int gpus() {
  std::lock_guard<std::mutex> lk(g_gpu_mx);
  if (!g_gpu_init && (g_gpu_off || std::getenv("FILUME_UPSCALE_NO_GPU"))) return 0;
  if (!g_gpu_init) {
    g_gpu_init = true;
    // create_gpu_instance devolve != 0 quando não há Vulkan (sem driver, sem
    // placa): fica tudo na CPU
    g_gpu_count = ncnn::create_gpu_instance() == 0 ? ncnn::get_gpu_count() : 0;
  }
  return g_gpu_count;
}

// caminhos em UTF-8 (no Windows, fopen usaria a página de código ANSI)
FILE* open_utf8(const char* path) {
#ifdef _WIN32
  int n = MultiByteToWideChar(CP_UTF8, 0, path, -1, nullptr, 0);
  if (n <= 0) return nullptr;
  std::wstring w((size_t)n, L'\0');
  MultiByteToWideChar(CP_UTF8, 0, path, -1, &w[0], n);
  return _wfopen(w.c_str(), L"rb");
#else
  return std::fopen(path, "rb");
#endif
}

bool read_file(const char* path, std::vector<float>& out, size_t& bytes) {
  FILE* f = open_utf8(path);
  if (!f) return false;
  std::fseek(f, 0, SEEK_END);
  long n = std::ftell(f);
  std::fseek(f, 0, SEEK_SET);
  if (n <= 0) {
    std::fclose(f);
    return false;
  }
  bytes = (size_t)n;
  out.assign((bytes + 3) / 4, 0.f);
  bool ok = std::fread(out.data(), 1, bytes, f) == bytes;
  std::fclose(f);
  return ok;
}

struct Model {
  ncnn::Net net;
  std::vector<float> weights;  // o ncnn referencia esta memória: fica viva
  std::string param;
  int gpu = -1;
};

}  // namespace

FLU_API int flu_version() { return 1; }

FLU_API int flu_gpu_count() { return gpus(); }

// Nunca toca no Vulkan (opção "só CPU"; driver de vídeo defeituoso pode
// derrubar o programa ao iniciar). Só vale antes do primeiro uso da placa.
FLU_API void flu_gpu_disable() {
  std::lock_guard<std::mutex> lk(g_gpu_mx);
  g_gpu_off = true;
}

// type: 0 dedicada · 1 integrada · 2 virtual · 3 CPU (Vulkan por software)
FLU_API int flu_gpu_info(int i, char* name, int cap, uint32_t* heap_mb, int* type) {
  if (i < 0 || i >= gpus()) return -1;
  const ncnn::GpuInfo& info = ncnn::get_gpu_info(i);
  if (name && cap > 0) {
    std::snprintf(name, (size_t)cap, "%s", info.device_name());
  }
  if (type) *type = info.type();
  if (heap_mb) {
    ncnn::VulkanDevice* dev = ncnn::get_gpu_device(i);
    *heap_mb = dev ? dev->get_heap_budget() : 0;
  }
  return 0;
}

FLU_API int flu_cpu_threads() { return ncnn::get_physical_big_cpu_count(); }

// param/bin: modelo ncnn. bin2 (opcional, mesma estrutura em fp32): mistura
// dos pesos, w = (1 - mix)·bin + mix·bin2 (grau de remoção de ruído).
// gpu: índice da placa ou -1 = CPU. threads: 0 = automático.
FLU_API void* flu_open(const char* param, const char* bin, const char* bin2, float mix, int gpu, int threads) {
  auto m = std::make_unique<Model>();
  if (gpu >= gpus()) gpu = -1;
  m->gpu = gpu;
  ncnn::Option& o = m->net.opt;
  o.use_vulkan_compute = gpu >= 0;
  o.num_threads = threads > 0 ? threads : ncnn::get_physical_big_cpu_count();
  o.use_fp16_packed = true;
  o.use_fp16_storage = true;
  o.use_fp16_arithmetic = false;  // precisão: fp16 só no armazenamento
  o.use_int8_inference = false;
  o.lightmode = true;
  if (gpu >= 0) m->net.set_vulkan_device(gpu);
  size_t bytes = 0;
  std::vector<float> text;
  if (!read_file(param, text, bytes)) return nullptr;
  m->param.assign(reinterpret_cast<const char*>(text.data()), bytes);
  if (m->net.load_param_mem(m->param.c_str()) != 0) return nullptr;
  if (!(bin2 && *bin2 && mix > 0.f)) {
    FILE* f = open_utf8(bin);
    if (!f) return nullptr;
    int rc = m->net.load_model(f);
    std::fclose(f);
    return rc == 0 ? m.release() : nullptr;
  }
  if (!read_file(bin, m->weights, bytes)) return nullptr;
  std::vector<float> other;
  size_t bytes2 = 0;
  if (!read_file(bin2, other, bytes2) || bytes2 != bytes) return nullptr;
  // pesos em fp32 (marcas de tipo = 0 continuam 0)
  for (size_t k = 0; k < m->weights.size(); ++k) m->weights[k] = (1.f - mix) * m->weights[k] + mix * other[k];
  int used = m->net.load_model(reinterpret_cast<const unsigned char*>(m->weights.data()));
  if (used <= 0) return nullptr;
  return m.release();
}

// Entrada: RGB planar float 0..1 (w×h por canal). Saída: RGB planar de
// (w·s)×(h·s), s = escala do modelo (4). 0 ok · -1 erro · -2 falta de memória.
FLU_API int flu_run(void* h, const float* in, int w, int hgt, float* out, int scale) {
  auto* m = static_cast<Model*>(h);
  if (!m || w <= 0 || hgt <= 0) return -1;
  ncnn::Mat x(w, hgt, 3);
  if (x.empty()) return -2;
  for (int c = 0; c < 3; ++c) std::memcpy(x.channel(c), in + (size_t)c * w * hgt, sizeof(float) * w * hgt);
  ncnn::Extractor ex = m->net.create_extractor();
  if (ex.input("in0", x) != 0) return -1;
  ncnn::Mat y;
  if (ex.extract("out0", y) != 0 || y.empty()) return -2;
  if (y.w != w * scale || y.h != hgt * scale || y.c != 3) return -1;
  size_t plane = (size_t)y.w * y.h;
  for (int c = 0; c < 3; ++c) std::memcpy(out + c * plane, y.channel(c), sizeof(float) * plane);
  return 0;
}

FLU_API void flu_close(void* h) { delete static_cast<Model*>(h); }
