// Digitalização direta: interface comum dos drivers (WIA, teste) com o pipeline.
#pragma once
#include <string>

#include "filume_core.h"

namespace fl::scan {

// O que o driver entrega ao pipeline. Chamado da thread do driver.
struct Sink {
  virtual ~Sink() = default;
  virtual void page_start() = 0;
  virtual void progress(float fraction) = 0;
  // Um arquivo de imagem completo (BMP, PNG, JPEG ou TIFF) e o dpi pedido.
  // Pode bloquear um pouco se o pipeline estiver cheio (o scanner espera).
  virtual void page(std::string&& encoded, double dpi) = 0;
  virtual bool cancelled() const = 0;
};

// Tamanho do papel em milésimos de polegada (0 = área máxima do scanner).
struct PaperSize {
  int w = 0, h = 0;
};
PaperSize paper_size(const std::string& name);

// Cada driver retorna 0 ou um FL_SCAN_* (com fl::set_error).
int fake_scan(const FlScanRequest& r, Sink& sink);
std::string fake_devices();
#ifdef _WIN32
int wia_scan(const FlScanRequest& r, Sink& sink);
std::string wia_devices(bool& ok);
#endif

int fail(int code, const std::string& msg);

// Scanner de rede pelo IP (eSCL/AirScan): req.device = "ip[:porta][/caminho]".
int escl_scan(const FlScanRequest& r, Sink& sink);

}  // namespace fl::scan
