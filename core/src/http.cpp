// HTTP/1.1 simples sobre sockets (sem TLS), só para aparelhos da rede local.
// Fica separado do scanner para que imprimir não traga junto o motor de PDF.
#include <cstring>
#include <mutex>
#include <string>

#include "common.hpp"
#include "net.hpp"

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

namespace fl::net {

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
             int timeout_ms, const std::string& ctype, const DataFn& on_data) {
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
  std::vector<char> buf(256 * 1024);
  size_t hdr = std::string::npos, total = 0;
  for (;;) {
    int n = recv(s, buf.data(), (int)buf.size(), 0);
    if (n <= 0) break;
    raw.append(buf.data(), (size_t)n);
    if (raw.size() > (size_t)512 * 1024 * 1024) break;
    if (!on_data) continue;
    if (hdr == std::string::npos) {
      hdr = raw.find("\r\n\r\n");
      if (hdr == std::string::npos) continue;
      std::string h = lower_copy(raw.substr(0, hdr));
      size_t cl = h.find("\r\ncontent-length:");
      if (cl != std::string::npos) total = std::strtoull(h.c_str() + cl + 17, nullptr, 10);
    }
    if (!on_data(raw.size() - hdr - 4, total)) {
      fl_closesock(s);
      fl::set_error("Cancelado");
      return false;
    }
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

}  // namespace fl::net

namespace fl {

using net::Response;
using net::Url;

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
