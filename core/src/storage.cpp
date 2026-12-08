// Configurações (chave=valor) e lista de arquivos recentes, no diretório de dados.
#include <algorithm>
#include <ctime>
#include <map>
#include <mutex>
#include <sstream>

#include "common.hpp"
#include "filume_core.h"

namespace {

std::mutex g_mutex;

std::string settings_path() { return fl::join(fl::data_dir(), "settings.ini"); }
std::string recents_path() { return fl::join(fl::data_dir(), "recent.tsv"); }

std::vector<std::string> read_lines(const std::string& path) {
  std::vector<uint8_t> data;
  std::vector<std::string> lines;
  if (!fl::file_exists(path) || !fl::read_file(path, data)) return lines;
  std::string s(data.begin(), data.end());
  std::stringstream ss(s);
  std::string line;
  while (std::getline(ss, line)) {
    if (!line.empty() && line.back() == '\r') line.pop_back();
    if (!line.empty()) lines.push_back(line);
  }
  return lines;
}

bool write_lines(const std::string& path, const std::vector<std::string>& lines) {
  std::string out;
  for (const auto& l : lines) out += l + "\n";
  // grava em arquivo temporário e substitui (evita corromper em caso de falha)
  std::string tmp = path + ".tmp";
  if (!fl::write_file(tmp, out.data(), out.size())) return false;
#ifdef _WIN32
  return MoveFileExW(fl::widen(tmp).c_str(), fl::widen(path).c_str(), MOVEFILE_REPLACE_EXISTING) != 0;
#else
  return std::rename(tmp.c_str(), path.c_str()) == 0;
#endif
}

std::map<std::string, std::string> load_settings() {
  std::map<std::string, std::string> m;
  for (const auto& l : read_lines(settings_path())) {
    if (l[0] == '#' || l[0] == ';') continue;
    size_t eq = l.find('=');
    if (eq == std::string::npos) continue;
    m[l.substr(0, eq)] = l.substr(eq + 1);
  }
  return m;
}

std::string sanitize(std::string s) {
  for (auto& c : s)
    if (c == '\n' || c == '\r' || c == '\t') c = ' ';
  return s;
}

struct Recent {
  int64_t when;
  int32_t kind;
  std::string app;
  std::string path;
};

std::vector<Recent> load_recents() {
  std::vector<Recent> v;
  for (const auto& l : read_lines(recents_path())) {
    std::vector<std::string> parts;
    size_t start = 0;
    for (int i = 0; i < 3; ++i) {
      size_t tab = l.find('\t', start);
      if (tab == std::string::npos) break;
      parts.push_back(l.substr(start, tab - start));
      start = tab + 1;
    }
    if (parts.size() != 3) continue;
    Recent r;
    r.when = std::atoll(parts[0].c_str());
    r.kind = std::atoi(parts[1].c_str());
    r.app = parts[2];
    r.path = l.substr(start);
    v.push_back(r);
  }
  return v;
}

bool save_recents(const std::vector<Recent>& v) {
  std::vector<std::string> lines;
  for (const auto& r : v)
    lines.push_back(std::to_string(r.when) + "\t" + std::to_string(r.kind) + "\t" + r.app + "\t" + r.path);
  return write_lines(recents_path(), lines);
}

constexpr size_t kMaxRecents = 40;

}  // namespace

extern "C" {

char* fl_setting_get(const char* key) {
  if (!key) return nullptr;
  std::lock_guard<std::mutex> lock(g_mutex);
  auto m = load_settings();
  auto it = m.find(key);
  return it == m.end() ? nullptr : fl::dup_cstr(it->second);
}

int fl_setting_set(const char* key, const char* value) {
  if (!key || !*key) return -1;
  std::lock_guard<std::mutex> lock(g_mutex);
  auto m = load_settings();
  std::string k = sanitize(key);
  k.erase(std::remove(k.begin(), k.end(), '='), k.end());
  if (value)
    m[k] = sanitize(value);
  else
    m.erase(k);
  std::vector<std::string> lines{"# FiLume - configurações"};
  for (const auto& kv : m) lines.push_back(kv.first + "=" + kv.second);
  return write_lines(settings_path(), lines) ? 0 : -2;
}

int fl_recent_add(const char* path, const char* app_id, int32_t kind) {
  if (!path || !*path) return -1;
  std::lock_guard<std::mutex> lock(g_mutex);
  auto v = load_recents();
  std::string p = sanitize(path);
  v.erase(std::remove_if(v.begin(), v.end(), [&](const Recent& r) { return r.path == p; }), v.end());
  v.insert(v.begin(), Recent{(int64_t)std::time(nullptr), kind, sanitize(app_id ? app_id : ""), p});
  if (v.size() > kMaxRecents) v.resize(kMaxRecents);
  return save_recents(v) ? 0 : -2;
}

int fl_recent_count(void) {
  std::lock_guard<std::mutex> lock(g_mutex);
  return (int)load_recents().size();
}

int fl_recent_get(int index, FlRecent* out) {
  if (!out) return -1;
  std::lock_guard<std::mutex> lock(g_mutex);
  auto v = load_recents();
  if (index < 0 || index >= (int)v.size()) return -1;
  std::memset(out, 0, sizeof *out);
  fl::copy_str(out->path, sizeof out->path, v[index].path);
  fl::copy_str(out->app_id, sizeof out->app_id, v[index].app);
  out->when = v[index].when;
  out->kind = v[index].kind;
  return 0;
}

int fl_recent_clear(void) {
  std::lock_guard<std::mutex> lock(g_mutex);
  return save_recents({}) ? 0 : -2;
}

}  // extern "C"
