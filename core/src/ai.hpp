// Motor de IA compartilhado (engine-ai: filume_ai.dll / libfilume_ai.so).
//
// Carregado só quando uma ferramenta de IA é usada. Ampliação (upscale.cpp)
// e remoção de fundo (matte.cpp) usam a mesma biblioteca; cada uma guarda o
// seu modelo aberto.
#pragma once

#include <cstdint>
#include <mutex>
#include <string>
#include <vector>

namespace fl::ai {

struct Api {
  int (*version)() = nullptr;
  int (*gpu_count)() = nullptr;
  int (*gpu_info)(int, char*, int, uint32_t*, int*) = nullptr;
  int (*cpu_threads)() = nullptr;
  void (*gpu_disable)() = nullptr;
  void* (*open)(const char*, const char*, const char*, float, int, int) = nullptr;
  int (*run)(void*, const float*, int, int, float*, int) = nullptr;
  // versão >= 2: entrada e saída com canais e tamanhos quaisquer
  int (*run_ex)(void*, const float*, int, int, int, float*, int, int, int) = nullptr;
  void (*close)(void*) = nullptr;
};

extern Api E;

// Carrega o motor (só o sucesso fica guardado: pode ser instalado com o app
// aberto). `min_version` recusa motores antigos.
bool load(int min_version = 1);
// Pasta do motor carregado e motivo da última falha.
const std::string& dir();
const std::string& why();

struct Device {
  int index, type;  // tipo: 0 dedicada, 1 integrada, 2 virtual, 3 CPU/software
  uint32_t heap_mb;
  std::string name;
};
std::vector<Device> devices();
// Placa automática: dedicada > integrada > virtual; -1 = CPU.
int pick_gpu(const std::vector<Device>& ds);
std::string device_name(int gpu, const std::vector<Device>& ds, int threads);

// Uma rede neural só roda por vez (memória da placa).
extern std::mutex run_lock;

}  // namespace fl::ai
