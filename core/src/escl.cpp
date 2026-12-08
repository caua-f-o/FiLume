// Cliente eSCL ("AirScan"/Mopria) para scanners de rede acessados pelo IP.
// HTTP/1.1 simples sobre sockets (sem TLS): GET ScannerCapabilities,
// POST ScanJobs, GET .../NextDocument até o scanner responder 404.
#include <chrono>
#include <ctime>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

#include "common.hpp"
#include "filume_core.h"

#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
typedef SOCKET sock_t;
#define FL_BAD_SOCK INVALID_SOCKET
#define fl_closesock closesocket
#else
#include <netdb.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>
typedef int sock_t;
#define FL_BAD_SOCK (-1)
#define fl_closesock close
#endif

namespace {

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

void net_init() {
#ifdef _WIN32
  static bool done = false;
  if (!done) {
    WSADATA d;
    WSAStartup(MAKEWORD(2, 2), &d);
    done = true;
  }
#endif
}

std::string lower_copy(std::string s) {
  for (auto& c : s) c = (char)std::tolower((unsigned char)c);
  return s;
}

// "192.168.0.10", "192.168.0.10:8080", "http://impressora.local/eSCL"
bool parse_host(const std::string& in, Url& u) {
  std::string s = in;
  while (!s.empty() && std::isspace((unsigned char)s.back())) s.pop_back();
  while (!s.empty() && std::isspace((unsigned char)s.front())) s.erase(s.begin());
  if (s.empty()) return false;
  std::string ls = lower_copy(s);
  if (ls.rfind("https://", 0) == 0) return false;  // TLS não suportado
  if (ls.rfind("http://", 0) == 0) s = s.substr(7);
  size_t slash = s.find('/');
  if (slash != std::string::npos) {
    std::string path = s.substr(slash);
    while (path.size() > 1 && path.back() == '/') path.pop_back();
    if (path.size() > 1) u.root = path;
    s = s.substr(0, slash);
  }
  if (!s.empty() && s[0] == '[') {  // IPv6 [::1]:80
    size_t end = s.find(']');
    if (end == std::string::npos) return false;
    u.host = s.substr(1, end - 1);
    if (end + 2 < s.size() && s[end + 1] == ':') {
      u.port = std::atoi(s.c_str() + end + 2);
      u.explicit_port = true;
    }
  } else {
    size_t colon = s.find(':');
    if (colon != std::string::npos && s.find(':', colon + 1) == std::string::npos) {
      u.host = s.substr(0, colon);
      u.port = std::atoi(s.c_str() + colon + 1);
      u.explicit_port = true;
    } else {
      u.host = s;
    }
  }
  return !u.host.empty() && u.port > 0 && u.port < 65536;
}

sock_t connect_to(const Url& u, int timeout_ms) {
  net_init();
  addrinfo hints{};
  hints.ai_family = AF_UNSPEC;
  hints.ai_socktype = SOCK_STREAM;
  addrinfo* res = nullptr;
  if (getaddrinfo(u.host.c_str(), std::to_string(u.port).c_str(), &hints, &res) != 0 || !res) return FL_BAD_SOCK;
  sock_t s = FL_BAD_SOCK;
  for (addrinfo* a = res; a; a = a->ai_next) {
    s = socket(a->ai_family, a->ai_socktype, a->ai_protocol);
    if (s == FL_BAD_SOCK) continue;
#ifdef _WIN32
    DWORD tv = (DWORD)timeout_ms;
#else
    timeval tv{timeout_ms / 1000, (timeout_ms % 1000) * 1000};
#endif
    setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, reinterpret_cast<const char*>(&tv), sizeof(tv));
    setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, reinterpret_cast<const char*>(&tv), sizeof(tv));
    if (connect(s, a->ai_addr, (int)a->ai_addrlen) == 0) break;
    fl_closesock(s);
    s = FL_BAD_SOCK;
  }
  freeaddrinfo(res);
  return s;
}

bool send_all(sock_t s, const std::string& data) {
  size_t off = 0;
  while (off < data.size()) {
    int n = send(s, data.data() + off, (int)(data.size() - off), 0);
    if (n <= 0) return false;
    off += (size_t)n;
  }
  return true;
}

std::string decode_chunked(const std::string& raw) {
  std::string out;
  size_t pos = 0;
  while (pos < raw.size()) {
    size_t eol = raw.find("\r\n", pos);
    if (eol == std::string::npos) break;
    size_t len = std::strtoul(raw.substr(pos, eol - pos).c_str(), nullptr, 16);
    pos = eol + 2;
    if (len == 0) break;
    if (pos + len > raw.size()) len = raw.size() - pos;
    out.append(raw, pos, len);
    pos += len + 2;
  }
  return out;
}

bool request(const Url& u, const std::string& method, const std::string& path, const std::string& body, Response& r,
             int timeout_ms = 15000, const std::string& ctype = "text/xml") {
  sock_t s = connect_to(u, timeout_ms);
  if (s == FL_BAD_SOCK) {
    fl::set_error("Não foi possível conectar a " + u.host + ":" + std::to_string(u.port));
    return false;
  }
  std::string host_hdr = u.host.find(':') != std::string::npos ? "[" + u.host + "]" : u.host;
  if (u.port != 80) host_hdr += ":" + std::to_string(u.port);
  std::string req = method + " " + path + " HTTP/1.1\r\nHost: " + host_hdr +
                    "\r\nUser-Agent: FiLume\r\nAccept: */*\r\nConnection: close\r\n";
  if (!body.empty() || method == "POST")
    req += "Content-Type: " + ctype + "\r\nContent-Length: " + std::to_string(body.size()) + "\r\n";
  req += "\r\n" + body;
  if (!send_all(s, req)) {
    fl_closesock(s);
    fl::set_error("Falha ao enviar dados para " + u.host);
    return false;
  }
  std::string raw;
  char buf[65536];
  for (;;) {
    int n = recv(s, buf, sizeof(buf), 0);
    if (n <= 0) break;
    raw.append(buf, (size_t)n);
    if (raw.size() > (size_t)512 * 1024 * 1024) break;
  }
  fl_closesock(s);
  size_t hdr_end = raw.find("\r\n\r\n");
  if (raw.size() < 12 || hdr_end == std::string::npos) {
    fl::set_error("Resposta inválida de " + u.host);
    return false;
  }
  std::string head = raw.substr(0, hdr_end);
  r.status = std::atoi(head.c_str() + 9);
  r.body = raw.substr(hdr_end + 4);
  bool chunked = false;
  size_t pos = head.find("\r\n");
  while (pos != std::string::npos && pos < head.size()) {
    size_t next = head.find("\r\n", pos + 2);
    std::string line = head.substr(pos + 2, (next == std::string::npos ? head.size() : next) - pos - 2);
    size_t colon = line.find(':');
    if (colon != std::string::npos) {
      std::string k = lower_copy(line.substr(0, colon));
      std::string v = line.substr(colon + 1);
      while (!v.empty() && v[0] == ' ') v.erase(v.begin());
      if (k == "location") r.location = v;
      else if (k == "content-type") r.content_type = lower_copy(v);
      else if (k == "transfer-encoding" && lower_copy(v).find("chunked") != std::string::npos) chunked = true;
    }
    pos = next;
  }
  if (chunked) r.body = decode_chunked(r.body);
  return true;
}

// Valor do primeiro elemento <prefixo:nome> (ignora o prefixo do namespace).
std::string xml_value(const std::string& xml, const std::string& name, size_t from = 0) {
  size_t p = from;
  while ((p = xml.find(name, p)) != std::string::npos) {
    size_t lt = xml.rfind('<', p);
    if (lt != std::string::npos && xml[lt + 1] != '/' && xml.find('>', lt) > p) {
      size_t gt = xml.find('>', p);
      if (gt == std::string::npos) return "";
      size_t end = xml.find('<', gt);
      if (end == std::string::npos) return "";
      return xml.substr(gt + 1, end - gt - 1);
    }
    p += name.size();
  }
  return "";
}

bool fetch_caps(Url& u, std::string& caps) {
  Response r;
  // tenta o caminho informado e as variações mais comuns
  std::vector<std::string> roots{u.root};
  if (u.root != "/eSCL") roots.push_back("/eSCL");
  roots.push_back("/escl");
  for (const auto& root : roots) {
    if (!request(u, "GET", root + "/ScannerCapabilities", "", r, 6000)) return false;
    if (r.status == 200 && r.body.find("ScannerCapabilities") != std::string::npos) {
      u.root = root;
      caps = r.body;
      return true;
    }
  }
  fl::set_error("O dispositivo respondeu, mas não parece ser um scanner eSCL (HTTP " + std::to_string(r.status) + ")");
  return false;
}

bool probe(const std::string& host, Url& u, std::string& caps) {
  if (!parse_host(host, u)) {
    fl::set_error("Endereço inválido. Use o IP do scanner, ex.: 192.168.0.20");
    return false;
  }
  if (fetch_caps(u, caps)) return true;
  if (!u.explicit_port) {
    for (int port : {8080, 9095, 631}) {
      Url alt = u;
      alt.port = port;
      if (fetch_caps(alt, caps)) {
        u = alt;
        return true;
      }
    }
  }
  return false;
}

std::string path_of(const Url& u, const std::string& location) {
  // Location pode ser absoluto (http://ip:porta/eSCL/ScanJobs/x) ou relativo
  if (location.rfind("http://", 0) == 0) {
    size_t slash = location.find('/', 7);
    return slash == std::string::npos ? "/" : location.substr(slash);
  }
  if (!location.empty() && location[0] == '/') return location;
  return u.root + "/ScanJobs/" + location;
}

}  // namespace

namespace fl {

bool http_parse_host(const std::string& in, int default_port, std::string& host, int& port, std::string& path,
                     bool& explicit_port) {
  std::string s = in;
  std::string ls = lower(s);
  for (const char* scheme : {"ipp://", "http://"}) {
    size_t n = std::strlen(scheme);
    if (ls.rfind(scheme, 0) == 0) {
      s = s.substr(n);
      break;
    }
  }
  Url u;
  u.port = default_port;
  u.root = "";
  if (!parse_host(s, u)) return false;
  host = u.host;
  port = u.port;
  path = u.root;
  explicit_port = u.explicit_port;
  return true;
}

bool http_request(const std::string& host, int port, const std::string& method, const std::string& path,
                  const std::string& ctype, const std::string& body, HttpResult& out, int timeout_ms) {
  Url u;
  u.host = host;
  u.port = port;
  Response r;
  if (!request(u, method, path, body, r, timeout_ms, ctype)) return false;
  out.status = r.status;
  out.content_type = r.content_type;
  out.body = std::move(r.body);
  return true;
}

}  // namespace fl

extern "C" {

int fl_escl_probe(const char* host, char** info) {
  fl::clear_error();
  if (info) *info = nullptr;
  Url u;
  std::string caps;
  if (!probe(host ? host : "", u, caps)) return 0;
  std::string model = xml_value(caps, "MakeAndModel");
  if (model.empty()) model = "Scanner eSCL";
  bool adf = caps.find("Adf") != std::string::npos;
  bool duplex = caps.find("AdfDuplexInputCaps") != std::string::npos || caps.find("DuplexInputCaps") != std::string::npos;
  bool platen = caps.find("Platen") != std::string::npos;
  std::string out = model + "\n" + u.host + ":" + std::to_string(u.port) + u.root + "\n" + (platen ? "platen " : "") +
                    (adf ? "feeder " : "") + (duplex ? "duplex" : "");
  if (info) *info = fl::dup_cstr(out);
  return 1;
}

int fl_escl_scan(const char* host, const char* source, const char* color, int32_t dpi, const char* pagesize,
                 const char* out_dir, char** files) {
  fl::clear_error();
  if (files) *files = nullptr;
  Url u;
  std::string caps;
  if (!probe(host ? host : "", u, caps)) return 0;
  std::string src = source ? source : "glass";
  std::string col = color ? color : "color";
  std::string ps = pagesize ? pagesize : "a4";
  // região em 1/300 pol.
  int w = 2480, h = 3508;  // A4
  if (ps == "letter") {
    w = 2550;
    h = 3300;
  } else if (ps == "legal") {
    w = 2550;
    h = 4200;
  } else if (ps == "a5") {
    w = 1748;
    h = 2480;
  }
  // respeita o máximo do scanner (alimentador costuma aceitar mais que o vidro)
  size_t section = caps.find(src == "glass" || src == "auto" ? "Platen" : "Adf");
  if (section == std::string::npos) section = 0;
  int maxw = std::atoi(xml_value(caps, "MaxWidth", section).c_str());
  int maxh = std::atoi(xml_value(caps, "MaxHeight", section).c_str());
  if (maxw > 0 && w > maxw) w = maxw;
  if (maxh > 0 && h > maxh) h = maxh;
  if (dpi <= 0) dpi = 300;

  bool feeder = src == "feeder" || src == "duplex";
  std::string mode = col == "gray" ? "Grayscale8" : col == "bw" ? "BlackAndWhite1" : "RGB24";
  std::vector<std::string> saved;
  for (int attempt = 0; attempt < 2; ++attempt) {
    std::string xml =
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"
        "<scan:ScanSettings xmlns:scan=\"http://schemas.hp.com/imaging/escl/2011/05/03\" "
        "xmlns:pwg=\"http://www.pwg.org/schemas/2010/12/sm\">"
        "<pwg:Version>2.6</pwg:Version>"
        "<pwg:ScanRegions><pwg:ScanRegion>"
        "<pwg:Height>" + std::to_string(h) + "</pwg:Height>"
        "<pwg:ContentRegionUnits>escl:ThreeHundredthsOfInches</pwg:ContentRegionUnits>"
        "<pwg:Width>" + std::to_string(w) + "</pwg:Width>"
        "<pwg:XOffset>0</pwg:XOffset><pwg:YOffset>0</pwg:YOffset>"
        "</pwg:ScanRegion></pwg:ScanRegions>"
        "<pwg:InputSource>" + std::string(feeder ? "Feeder" : "Platen") + "</pwg:InputSource>" +
        (src == "duplex" ? "<scan:Duplex>true</scan:Duplex>" : "") +
        "<scan:ColorMode>" + mode + "</scan:ColorMode>"
        "<scan:XResolution>" + std::to_string(dpi) + "</scan:XResolution>"
        "<scan:YResolution>" + std::to_string(dpi) + "</scan:YResolution>"
        "<pwg:DocumentFormat>image/jpeg</pwg:DocumentFormat>"
        "<scan:DocumentFormatExt>image/jpeg</scan:DocumentFormatExt>"
        "</scan:ScanSettings>";
    Response r;
    if (!request(u, "POST", u.root + "/ScanJobs", xml, r)) return 0;
    if (r.status == 409 && mode == "BlackAndWhite1") {
      mode = "Grayscale8";  // vários scanners não aceitam 1 bit
      continue;
    }
    if (r.status == 503) {
      fl::set_error("O scanner está ocupado. Tente novamente em instantes.");
      return 0;
    }
    if (r.status != 201 && r.status != 200) {
      fl::set_error("O scanner recusou a digitalização (HTTP " + std::to_string(r.status) + ")" +
                    (feeder ? ". Verifique se há papel no alimentador." : "."));
      return 0;
    }
    std::string job = path_of(u, r.location);
    if (r.location.empty()) {
      fl::set_error("O scanner não informou o trabalho de digitalização.");
      return 0;
    }
    while (!job.empty() && job.back() == '/') job.pop_back();
    int busy = 0;
    for (int page = 0; page < 500; ++page) {
      Response d;
      if (!request(u, "GET", job + "/NextDocument", "", d, 120000)) {
        if (!saved.empty()) break;
        return 0;
      }
      if (d.status == 503 && busy < 60) {  // ainda digitalizando
        ++busy;
        --page;
        std::this_thread::sleep_for(std::chrono::milliseconds(1000));
        continue;
      }
      if (d.status != 200 || d.body.empty()) break;  // 404 = acabou
      busy = 0;
      std::string ext = d.content_type.find("pdf") != std::string::npos   ? "pdf"
                        : d.content_type.find("png") != std::string::npos ? "png"
                                                                          : "jpg";
      std::string name = fl::join(out_dir ? out_dir : fl::temp_dir(),
                                  "escl-" + std::to_string((long long)std::time(nullptr)) + "-" + std::to_string(page) + "." + ext);
      if (!fl::write_file(name, d.body.data(), d.body.size())) {
        fl::set_error("Não foi possível gravar a página digitalizada");
        return 0;
      }
      saved.push_back(name);
      if (!feeder) break;  // vidro: uma página por trabalho
    }
    break;
  }
  if (saved.empty()) {
    fl::set_error(feeder ? "Nenhuma página recebida. Há papel no alimentador?" : "Nenhuma página recebida do scanner.");
    return 0;
  }
  std::string list;
  for (const auto& s : saved) list += s + "\n";
  if (files) *files = fl::dup_cstr(list);
  return 1;
}

}  // extern "C"
