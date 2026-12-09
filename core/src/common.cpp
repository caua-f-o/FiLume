#include "common.hpp"

#include <algorithm>
#include <cctype>

#include "filume_core.h"

#ifdef _WIN32
#include <shlobj.h>
#else
#include <limits.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

namespace fl {

static thread_local std::string g_last_error;

void set_error(const std::string& msg) { g_last_error = msg; }
void clear_error() { g_last_error.clear(); }

void copy_str(char* dst, size_t cap, const std::string& src) {
  if (!dst || cap == 0) return;
  size_t n = std::min(src.size(), cap - 1);
  // não corta no meio de um caractere UTF-8
  while (n > 0 && n < src.size() && (static_cast<unsigned char>(src[n]) & 0xC0) == 0x80) --n;
  std::memcpy(dst, src.data(), n);
  dst[n] = '\0';
}

char* dup_cstr(const std::string& s) {
  char* p = static_cast<char*>(std::malloc(s.size() + 1));
  if (!p) return nullptr;
  std::memcpy(p, s.c_str(), s.size() + 1);
  return p;
}

#ifdef _WIN32
std::wstring widen(const std::string& s) {
  if (s.empty()) return {};
  int n = MultiByteToWideChar(CP_UTF8, 0, s.data(), (int)s.size(), nullptr, 0);
  std::wstring w(n, L'\0');
  MultiByteToWideChar(CP_UTF8, 0, s.data(), (int)s.size(), &w[0], n);
  return w;
}
std::string narrow(const std::wstring& w) {
  if (w.empty()) return {};
  int n = WideCharToMultiByte(CP_UTF8, 0, w.data(), (int)w.size(), nullptr, 0, nullptr, nullptr);
  std::string s(n, '\0');
  WideCharToMultiByte(CP_UTF8, 0, w.data(), (int)w.size(), &s[0], n, nullptr, nullptr);
  return s;
}
#endif

FILE* open_file(const std::string& path, const char* mode) {
#ifdef _WIN32
  return _wfopen(widen(path).c_str(), widen(mode).c_str());
#else
  return std::fopen(path.c_str(), mode);
#endif
}

bool read_file(const std::string& path, std::vector<uint8_t>& out, size_t limit) {
  FILE* f = open_file(path, "rb");
  if (!f) {
    set_error("Não foi possível abrir o arquivo: " + path);
    return false;
  }
  out.clear();
  uint8_t buf[1 << 16];
  size_t n;
  while ((n = std::fread(buf, 1, sizeof buf, f)) > 0) {
    out.insert(out.end(), buf, buf + n);
    if (out.size() >= limit) {
      out.resize(limit);
      break;
    }
  }
  std::fclose(f);
  return true;
}

bool read_head(const std::string& path, std::vector<uint8_t>& out, size_t n) {
  return read_file(path, out, n);
}

bool write_file(const std::string& path, const void* data, size_t len) {
  FILE* f = open_file(path, "wb");
  if (!f) {
    set_error("Não foi possível gravar o arquivo: " + path);
    return false;
  }
  bool ok = std::fwrite(data, 1, len, f) == len;
  ok = (std::fclose(f) == 0) && ok;
  if (!ok) set_error("Falha ao gravar: " + path);
  return ok;
}

bool file_exists(const std::string& path) {
#ifdef _WIN32
  DWORD a = GetFileAttributesW(widen(path).c_str());
  return a != INVALID_FILE_ATTRIBUTES;
#else
  struct stat st;
  return stat(path.c_str(), &st) == 0;
#endif
}

bool is_directory(const std::string& path) {
#ifdef _WIN32
  DWORD a = GetFileAttributesW(widen(path).c_str());
  return a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_DIRECTORY);
#else
  struct stat st;
  return stat(path.c_str(), &st) == 0 && S_ISDIR(st.st_mode);
#endif
}

uint64_t file_size(const std::string& path) {
#ifdef _WIN32
  WIN32_FILE_ATTRIBUTE_DATA d;
  if (!GetFileAttributesExW(widen(path).c_str(), GetFileExInfoStandard, &d)) return 0;
  return (uint64_t(d.nFileSizeHigh) << 32) | d.nFileSizeLow;
#else
  struct stat st;
  if (stat(path.c_str(), &st) != 0) return 0;
  return (uint64_t)st.st_size;
#endif
}

bool make_dirs(const std::string& path) {
  if (path.empty() || is_directory(path)) return true;
  size_t pos = path.find_last_of("/\\");
  if (pos != std::string::npos && pos > 0) {
    std::string parent = path.substr(0, pos);
    if (!(parent.size() == 2 && parent[1] == ':')) make_dirs(parent);
  }
#ifdef _WIN32
  return CreateDirectoryW(widen(path).c_str(), nullptr) || GetLastError() == ERROR_ALREADY_EXISTS;
#else
  return mkdir(path.c_str(), 0755) == 0 || is_directory(path);
#endif
}

std::string join(const std::string& a, const std::string& b) {
  if (a.empty()) return b;
  char last = a.back();
  if (last == '/' || last == '\\') return a + b;
#ifdef _WIN32
  return a + "\\" + b;
#else
  return a + "/" + b;
#endif
}

std::string exe_dir() {
#ifdef _WIN32
  std::wstring buf(32768, L'\0');
  DWORD n = GetModuleFileNameW(nullptr, &buf[0], (DWORD)buf.size());
  buf.resize(n);
  std::string p = narrow(buf);
#else
  char buf[PATH_MAX];
  ssize_t n = readlink("/proc/self/exe", buf, sizeof buf - 1);
  std::string p = n > 0 ? std::string(buf, (size_t)n) : std::string(".");
#endif
  size_t pos = p.find_last_of("/\\");
  return pos == std::string::npos ? "." : p.substr(0, pos);
}

static bool dir_writable(const std::string& dir) {
  if (!make_dirs(dir)) return false;
  std::string probe = join(dir, ".filume-write-test");
  FILE* f = open_file(probe, "wb");
  if (!f) return false;
  std::fclose(f);
#ifdef _WIN32
  DeleteFileW(widen(probe).c_str());
#else
  unlink(probe.c_str());
#endif
  return true;
}

std::string data_dir() {
  static std::string cached;
  if (!cached.empty()) return cached;
  // Modo portátil: dados ao lado do executável.
  std::string portable = join(exe_dir(), "data");
  if (dir_writable(portable)) return cached = portable;
#ifdef _WIN32
  wchar_t* appdata = nullptr;
  std::string base;
  if (SHGetKnownFolderPath(FOLDERID_RoamingAppData, 0, nullptr, &appdata) == S_OK) {
    base = narrow(appdata);
    CoTaskMemFree(appdata);
  }
  std::string d = join(base.empty() ? temp_dir() : base, "FiLume");
#else
  const char* home = std::getenv("HOME");
  std::string d = join(home ? home : "/tmp", ".config/filume");
#endif
  make_dirs(d);
  return cached = d;
}

std::string temp_dir() {
#ifdef _WIN32
  wchar_t buf[MAX_PATH + 1];
  DWORD n = GetTempPathW(MAX_PATH + 1, buf);
  std::string t = n ? narrow(std::wstring(buf, n)) : exe_dir();
#else
  const char* t0 = std::getenv("TMPDIR");
  std::string t = t0 ? t0 : "/tmp";
#endif
  std::string d = join(t, "FiLume");
  make_dirs(d);
  return d;
}

std::string lower(std::string s) {
  for (auto& c : s) c = (char)std::tolower((unsigned char)c);
  return s;
}

std::string file_name_of(const std::string& path) {
  size_t pos = path.find_last_of("/\\");
  return pos == std::string::npos ? path : path.substr(pos + 1);
}

std::string extension_of(const std::string& path) {
  std::string name = file_name_of(path);
  size_t dot = name.find_last_of('.');
  if (dot == std::string::npos || dot == 0) return "";
  return lower(name.substr(dot + 1));
}

}  // namespace fl

extern "C" {

#ifndef FL_VERSION
#define FL_VERSION "dev"
#endif
const char* fl_version(void) { return FL_VERSION; }
const char* fl_last_error(void) { return fl::g_last_error.c_str(); }
void fl_free(void* p) { std::free(p); }
char* fl_exe_dir(void) { return fl::dup_cstr(fl::exe_dir()); }
char* fl_data_dir(void) { return fl::dup_cstr(fl::data_dir()); }
char* fl_temp_dir(void) { return fl::dup_cstr(fl::temp_dir()); }

}  // extern "C"
