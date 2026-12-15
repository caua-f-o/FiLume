// Download de arquivos grandes (modelos de fala), com progresso, cancelamento,
// retomada (o que já baixou fica em "<destino>.part") e conferência SHA-256.
// Windows: WinHTTP (usa o proxy configurado no sistema). Outros sistemas
// (só desenvolvimento/testes): o programa curl.
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <thread>

#include "common.hpp"
#include "filume_core.h"

#ifdef _WIN32
#include <windows.h>
#include <winhttp.h>
#else
#include <sys/stat.h>
#endif

namespace {

// ------------------------------------------------------------ SHA-256 (FIPS 180-4)
struct Sha256 {
  uint32_t h[8] = {0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19};
  uint8_t buf[64];
  size_t blen = 0;
  uint64_t total = 0;

  static uint32_t ror(uint32_t x, int n) { return (x >> n) | (x << (32 - n)); }
  void block(const uint8_t* p) {
    static const uint32_t k[64] = {
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01,
        0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
        0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
        0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08,
        0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
        0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2};
    uint32_t w[64];
    for (int i = 0; i < 16; ++i) w[i] = (uint32_t)p[i * 4] << 24 | (uint32_t)p[i * 4 + 1] << 16 | (uint32_t)p[i * 4 + 2] << 8 | p[i * 4 + 3];
    for (int i = 16; i < 64; ++i) {
      uint32_t s0 = ror(w[i - 15], 7) ^ ror(w[i - 15], 18) ^ (w[i - 15] >> 3);
      uint32_t s1 = ror(w[i - 2], 17) ^ ror(w[i - 2], 19) ^ (w[i - 2] >> 10);
      w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint32_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], hh = h[7];
    for (int i = 0; i < 64; ++i) {
      uint32_t S1 = ror(e, 6) ^ ror(e, 11) ^ ror(e, 25);
      uint32_t ch = (e & f) ^ (~e & g);
      uint32_t t1 = hh + S1 + ch + k[i] + w[i];
      uint32_t S0 = ror(a, 2) ^ ror(a, 13) ^ ror(a, 22);
      uint32_t mj = (a & b) ^ (a & c) ^ (b & c);
      uint32_t t2 = S0 + mj;
      hh = g, g = f, f = e, e = d + t1, d = c, c = b, b = a, a = t1 + t2;
    }
    h[0] += a, h[1] += b, h[2] += c, h[3] += d, h[4] += e, h[5] += f, h[6] += g, h[7] += hh;
  }
  void update(const void* data, size_t n) {
    const uint8_t* p = static_cast<const uint8_t*>(data);
    total += n;
    while (n) {
      size_t take = std::min(n, 64 - blen);
      std::memcpy(buf + blen, p, take);
      blen += take, p += take, n -= take;
      if (blen == 64) block(buf), blen = 0;
    }
  }
  std::string hex() {
    uint64_t bits = total * 8;
    uint8_t pad = 0x80;
    update(&pad, 1);
    uint8_t z = 0;
    while (blen != 56) update(&z, 1);
    uint8_t len[8];
    for (int i = 0; i < 8; ++i) len[i] = (uint8_t)(bits >> (56 - 8 * i));
    update(len, 8);
    static const char* d = "0123456789abcdef";
    std::string s;
    for (uint32_t v : h)
      for (int i = 28; i >= 0; i -= 4) s += d[(v >> i) & 15];
    return s;
  }
};

bool hash_file(const std::string& path, Sha256& sh) {
  FILE* f = fl::open_file(path, "rb");
  if (!f) return false;
  std::vector<uint8_t> b(1 << 20);
  size_t n;
  while ((n = fread(b.data(), 1, b.size(), f)) > 0) sh.update(b.data(), n);
  fclose(f);
  return true;
}

bool rename_over(const std::string& from, const std::string& to) {
#ifdef _WIN32
  return MoveFileExW(fl::widen(from).c_str(), fl::widen(to).c_str(), MOVEFILE_REPLACE_EXISTING) != 0;
#else
  return std::rename(from.c_str(), to.c_str()) == 0;
#endif
}

}  // namespace

extern "C" {

char* fl_sha256_file(const char* path) {
  Sha256 sh;
  if (!path || !hash_file(path, sh)) {
    fl::set_error("não foi possível ler o arquivo");
    return nullptr;
  }
  return fl::dup_cstr(sh.hex());
}

int fl_download(const char* url, const char* dest, const char* sha256, FlDownloadProgress progress, void* user) {
  if (!url || !dest) return -1;
  std::string part = std::string(dest) + ".part";
  {
    std::string d = dest;
    size_t cut = d.find_last_of("\\/");
    if (cut != std::string::npos) fl::make_dirs(d.substr(0, cut));
  }
  uint64_t have = fl::file_exists(part) ? fl::file_size(part) : 0;
  Sha256 sh;
  bool cancelled = false;
#ifdef _WIN32
  std::wstring wurl = fl::widen(url);
  URL_COMPONENTS uc{};
  uc.dwStructSize = sizeof(uc);
  wchar_t host[256], path[2048];
  uc.lpszHostName = host, uc.dwHostNameLength = 256;
  uc.lpszUrlPath = path, uc.dwUrlPathLength = 2048;
  if (!WinHttpCrackUrl(wurl.c_str(), 0, 0, &uc)) {
    fl::set_error("endereço inválido");
    return -1;
  }
  HINTERNET s = WinHttpOpen(L"FiLume/0.1", WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0);
  if (!s) s = WinHttpOpen(L"FiLume/0.1", WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0);
  if (!s) {
    fl::set_error("não foi possível iniciar a conexão");
    return -2;
  }
  WinHttpSetTimeouts(s, 15000, 15000, 30000, 60000);
  HINTERNET c = WinHttpConnect(s, host, uc.nPort, 0);
  HINTERNET r = nullptr;
  r = c ? WinHttpOpenRequest(c, L"GET", path, nullptr, WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES,
                                       uc.nScheme == INTERNET_SCHEME_HTTPS ? WINHTTP_FLAG_SECURE : 0)
                  : nullptr;
  auto close_all = [&] {
    if (r) WinHttpCloseHandle(r);
    if (c) WinHttpCloseHandle(c);
    WinHttpCloseHandle(s);
  };
  if (!r) {
    close_all();
    fl::set_error("não foi possível conectar ao servidor");
    return -2;
  }
  std::wstring range;
  if (have > 0) range = L"Range: bytes=" + std::to_wstring(have) + L"-";
  if (!WinHttpSendRequest(r, range.empty() ? WINHTTP_NO_ADDITIONAL_HEADERS : range.c_str(), (DWORD)-1L, WINHTTP_NO_REQUEST_DATA, 0, 0, 0) ||
      !WinHttpReceiveResponse(r, nullptr)) {
    DWORD e = GetLastError();
    close_all();
    fl::set_error("sem conexão com a internet (erro " + std::to_string(e) + ")");
    return -2;
  }
  DWORD status = 0, sz = sizeof(status);
  WinHttpQueryHeaders(r, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_HEADER_NAME_BY_INDEX, &status, &sz, WINHTTP_NO_HEADER_INDEX);
  if (status != 200 && status != 206) {
    close_all();
    fl::set_error("o servidor respondeu " + std::to_string(status));
    return -3;
  }
  wchar_t lenbuf[32];
  DWORD lsz = sizeof(lenbuf);
  uint64_t len = 0;
  if (WinHttpQueryHeaders(r, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_HEADER_NAME_BY_INDEX, lenbuf, &lsz, WINHTTP_NO_HEADER_INDEX))
    len = _wcstoui64(lenbuf, nullptr, 10);
  if (status == 200) have = 0;  // o servidor não retomou: começa do zero
  else if (!hash_file(part, sh)) have = 0;
  uint64_t total = len ? have + len : 0;
  FILE* f = fl::open_file(part, have ? "ab" : "wb");
  if (!f) {
    close_all();
    fl::set_error("não foi possível gravar em " + part);
    return -4;
  }
  std::vector<uint8_t> b(1 << 16);
  uint64_t done = have;
  auto last = std::chrono::steady_clock::now();
  for (;;) {
    DWORD got = 0;
    if (!WinHttpReadData(r, b.data(), (DWORD)b.size(), &got)) {
      fclose(f);
      close_all();
      fl::set_error("a conexão caiu; tente de novo para continuar de onde parou");
      return -2;
    }
    if (got == 0) break;
    if (fwrite(b.data(), 1, got, f) != got) {
      fclose(f);
      close_all();
      fl::set_error("disco cheio ou sem permissão de gravação");
      return -4;
    }
    sh.update(b.data(), got);
    done += got;
    auto now = std::chrono::steady_clock::now();
    if (progress && now - last > std::chrono::milliseconds(100)) {
      last = now;
      if (!progress(user, done, total)) {
        cancelled = true;
        break;
      }
    }
  }
  fclose(f);
  close_all();
  if (cancelled) return 1;
  if (total && done != total) {
    fl::set_error("o download terminou incompleto; tente de novo");
    return -2;
  }
#else
  // curl em segundo plano; o progresso é o tamanho do arquivo parcial
  std::atomic<bool> finished{false};
  int rc = -1;
  long http = 0;  // código HTTP da última resposta (como o "o servidor respondeu" do Windows)
  std::string cmd = "curl -sSfL --retry 2 -C - -w '%{http_code}' -o '" + part + "' '" + url + "' 2>/dev/null";
  auto run = [&] {
    http = 0;
    FILE* pp = popen(cmd.c_str(), "r");
    if (!pp) return -1;
    char code[16] = {0};
    if (fgets(code, sizeof code, pp)) http = std::strtol(code, nullptr, 10);
    return pclose(pp);
  };
  std::thread t([&] {
    rc = run();
    finished = true;
  });
  while (!finished) {
    std::this_thread::sleep_for(std::chrono::milliseconds(150));
    if (progress && !progress(user, fl::file_exists(part) ? fl::file_size(part) : 0, 0)) {
      cancelled = true;
      std::system("pkill -f 'curl -sSfL --retry 2 -C - -w' >/dev/null 2>&1");
    }
  }
  t.join();
  if (cancelled) return 1;
  if (rc != 0 && have > 0 && !cancelled) {
    // o servidor não aceitou continuar: baixa do começo
    std::remove(part.c_str());
    rc = run();
  }
  if (rc != 0) {
    if (http >= 400) {
      fl::set_error("o servidor respondeu " + std::to_string(http));
      return -3;
    }
    fl::set_error("não foi possível baixar o arquivo");
    return -2;
  }
  hash_file(part, sh);
#endif
  if (sha256 && *sha256) {
    std::string got = sh.hex();
    if (fl::lower(got) != fl::lower(sha256)) {
#ifdef _WIN32
      DeleteFileW(fl::widen(part).c_str());
#else
      std::remove(part.c_str());
#endif
      fl::set_error("o arquivo baixado está corrompido (soma de verificação diferente); tente de novo");
      return -5;
    }
  }
  if (!rename_over(part, dest)) {
    fl::set_error("não foi possível gravar " + std::string(dest));
    return -4;
  }
  return 0;
}

}  // extern "C"
