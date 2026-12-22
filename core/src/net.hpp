// Cliente HTTP mínimo da rede local (scanners eSCL e impressoras IPP).
#pragma once
#include <functional>
#include <string>

namespace fl::net {

struct Url {
  std::string host;
  int port = 80;
  std::string root = "/eSCL";
  bool explicit_port = false;
};

struct Response {
  int status = 0;
  std::string location;
  std::string content_type;
  std::string body;
};

// "ip", "ip:porta" ou "http://ip:porta/raiz".
bool parse_host(const std::string& in, Url& u);

// on_data(recebido, total ou 0): progresso do corpo; false = interromper.
using DataFn = std::function<bool(size_t, size_t)>;

bool request(const Url& u, const std::string& method, const std::string& path, const std::string& body, Response& r,
             int timeout_ms = 15000, const std::string& ctype = "text/xml", const DataFn& on_data = nullptr);

}  // namespace fl::net
