// Registro do ecossistema FiLume, roteamento tipo -> app e integração com o shell.
#include <cstring>
#include "common.hpp"
#include "filume_core.h"

#ifdef _WIN32
#include <shellapi.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <knownfolders.h>
#include <objbase.h>
#else
#include <spawn.h>
#include <sys/wait.h>
extern char** environ;
#endif

namespace {

constexpr uint32_t bit(FlKind k) { return 1u << (uint32_t)k; }

struct AppDef {
  const char* id;
  const char* name;
  const char* tagline;
  const char* exe;
  uint32_t kinds;
  uint32_t accent;
  bool shipped;  // já faz parte deste protótipo
  const char* legacy = nullptr;  // nome antigo do executável (até a atualização trocar)
};

// Ordem importa: o primeiro app que aceita um tipo é o "principal".
// Os nomes dos apps futuros são provisórios (o autor definirá depois).
const AppDef kApps[] = {
    {"filume.pdf", "FiPDF", "Digitalize, organize, edite e salve PDFs", "FiPDF.exe",
     bit(FL_KIND_PDF) | bit(FL_KIND_IMAGE), 0xF2683C, true},
    {"filume.image", "FiIMG", "Veja fotos e imagens em qualquer formato", "FiIMG.exe", bit(FL_KIND_IMAGE), 0x41B6E6,
     true},
    {"filume.video", "FiPlay", "Assista, divida, comprima e legende vídeos", "FiPlay.exe", bit(FL_KIND_VIDEO), 0xA77BF3,
     true, "FiVID.exe"},
    // o editor não abre tipos de arquivo pela central (só os próprios projetos)
    {"filume.motion", "FiMotion", "Edite vídeos: cortes, textos, música e efeitos", "FiMotion.exe", 0, 0xE24678, true},
    // o conversor também não é o "abridor" de nenhum tipo: recebe arquivos de qualquer app
    {"filume.convert", "FiTo", "Converta vídeos, músicas, imagens, PDFs e legendas", "FiTo.exe", 0, 0x2FB9A8,
     true, "FiConverter.exe"},
    {"filume.audio", "FiLume Áudio", "Player de música e áudio · nome provisório", "FiLume_Audio.exe",
     bit(FL_KIND_AUDIO), 0x4CC38A, false},
    {"filume.docs", "FiLume Docs", "Documentos, planilhas e apresentações · nome provisório", "FiLume_Docs.exe",
     bit(FL_KIND_DOCUMENT) | bit(FL_KIND_SPREADSHEET) | bit(FL_KIND_PRESENTATION), 0x4F8EF7, false},
    {"filume.text", "FiLume Texto", "Editor de texto e código · nome provisório", "FiLume_Text.exe",
     bit(FL_KIND_TEXT), 0x9FB2A8, false},
    {"filume.archive", "FiLume Pacotes", "Arquivos compactados · nome provisório", "FiLume_Archive.exe",
     bit(FL_KIND_ARCHIVE), 0xE3B341, false},
    {"filume.ebook", "FiLume Leitura", "Livros digitais · nome provisório", "FiLume_Ebook.exe", bit(FL_KIND_EBOOK),
     0xE46F9C, false},
};
constexpr int kAppCount = (int)(sizeof kApps / sizeof kApps[0]);

std::string exe_path_named(const char* name) {
  std::string exe = name;
#ifndef _WIN32
  // Build de desenvolvimento em Linux: sem ".exe".
  if (exe.size() > 4 && exe.substr(exe.size() - 4) == ".exe") exe = exe.substr(0, exe.size() - 4);
#endif
  return fl::join(fl::exe_dir(), exe);
}

std::string exe_path_for(const AppDef& a) {
  std::string p = exe_path_named(a.exe);
  // instalação ainda com o nome antigo (ex.: FiVID.exe antes de atualizar para o FiPlay)
  if (a.legacy && !fl::file_exists(p)) {
    std::string old = exe_path_named(a.legacy);
    if (fl::file_exists(old)) return old;
  }
  return p;
}

bool is_available(const AppDef& a) { return fl::file_exists(exe_path_for(a)); }

void fill(const AppDef& a, FlAppInfo* out) {
  std::memset(out, 0, sizeof *out);
  fl::copy_str(out->id, sizeof out->id, a.id);
  fl::copy_str(out->name, sizeof out->name, a.name);
  fl::copy_str(out->tagline, sizeof out->tagline, a.tagline);
  fl::copy_str(out->exe, sizeof out->exe, a.exe);
  out->kinds = a.kinds;
  out->accent = a.accent;
  out->available = is_available(a) ? 1 : 0;
  out->planned = a.shipped ? 0 : 1;
}

const AppDef* find(const char* id) {
  if (!id) return nullptr;
  for (const auto& a : kApps)
    if (std::strcmp(a.id, id) == 0) return &a;
  return nullptr;
}

#ifdef _WIN32
// Regras de citação do CommandLineToArgvW.
std::wstring quote_arg(const std::wstring& arg) {
  if (!arg.empty() && arg.find_first_of(L" \t\n\v\"") == std::wstring::npos) return arg;
  std::wstring out = L"\"";
  for (size_t i = 0;; ++i) {
    size_t backslashes = 0;
    while (i < arg.size() && arg[i] == L'\\') {
      ++i;
      ++backslashes;
    }
    if (i == arg.size()) {
      out.append(backslashes * 2, L'\\');
      break;
    } else if (arg[i] == L'"') {
      out.append(backslashes * 2 + 1, L'\\');
      out.push_back(L'"');
    } else {
      out.append(backslashes, L'\\');
      out.push_back(arg[i]);
    }
  }
  out.push_back(L'"');
  return out;
}
#endif

}  // namespace

namespace fl {

#ifdef _WIN32
std::wstring build_command_line(const std::string& exe, const std::vector<std::string>& args) {
  std::wstring cmd = quote_arg(widen(exe));
  for (const auto& a : args) {
    cmd += L' ';
    cmd += quote_arg(widen(a));
  }
  return cmd;
}
#endif

bool spawn_detached(const std::string& exe, const std::vector<std::string>& args) {
#ifdef _WIN32
  std::wstring cmd = build_command_line(exe, args);
  STARTUPINFOW si{};
  si.cb = sizeof si;
  PROCESS_INFORMATION pi{};
  std::wstring dir = widen(exe_dir());
  if (!CreateProcessW(nullptr, &cmd[0], nullptr, nullptr, FALSE, 0, nullptr, dir.c_str(), &si, &pi)) {
    set_error("Não foi possível iniciar " + exe + " (erro " + std::to_string(GetLastError()) + ")");
    return false;
  }
  CloseHandle(pi.hThread);
  CloseHandle(pi.hProcess);
  return true;
#else
  std::vector<char*> argv;
  argv.push_back(const_cast<char*>(exe.c_str()));
  for (const auto& a : args) argv.push_back(const_cast<char*>(a.c_str()));
  argv.push_back(nullptr);
  pid_t pid;
  if (posix_spawn(&pid, exe.c_str(), nullptr, nullptr, argv.data(), environ) != 0) {
    set_error("Não foi possível iniciar " + exe);
    return false;
  }
  return true;
#endif
}

}  // namespace fl

extern "C" {

int fl_app_count(void) { return kAppCount; }

int fl_app_get(int index, FlAppInfo* out) {
  if (index < 0 || index >= kAppCount || !out) return -1;
  fill(kApps[index], out);
  return 0;
}

int fl_app_find(const char* id, FlAppInfo* out) {
  const AppDef* a = find(id);
  if (!a || !out) return -1;
  fill(*a, out);
  return 0;
}

int fl_route(const FlFileInfo* info, FlRoute* out) {
  if (!info || !out) return -1;
  std::memset(out, 0, sizeof *out);
  if (info->kind <= FL_KIND_UNKNOWN || info->kind >= FL_KIND_COUNT) {
    out->use_system = 1;
    return 0;
  }
  uint32_t b = 1u << (uint32_t)info->kind;
  const AppDef* primary = nullptr;
  const AppDef* fallback = nullptr;
  // Principal: o app "dono" do tipo (o primeiro cujo foco é exatamente este tipo
  // ou, se não houver, o primeiro que aceita).
  for (const auto& a : kApps) {
    if (!(a.kinds & b)) continue;
    bool dedicated = (a.kinds == b) || (std::strcmp(a.id, "filume.docs") == 0);
    if (std::strcmp(a.id, "filume.pdf") == 0 && info->kind == FL_KIND_PDF) dedicated = true;
    if (dedicated) {
      primary = &a;
      break;
    }
  }
  if (!primary)
    for (const auto& a : kApps)
      if (a.kinds & b) {
        primary = &a;
        break;
      }
  if (primary && !is_available(*primary)) {
    for (const auto& a : kApps)
      if ((a.kinds & b) && &a != primary && is_available(a)) {
        fallback = &a;
        break;
      }
  }
  if (primary) fl::copy_str(out->primary, sizeof out->primary, primary->id);
  if (fallback) fl::copy_str(out->fallback, sizeof out->fallback, fallback->id);
  out->use_system = (primary && is_available(*primary)) || fallback ? 0 : 1;
  return 0;
}

int fl_launch_app(const char* app_id, const char* const* paths, int32_t count) {
  const AppDef* a = find(app_id);
  if (!a) {
    fl::set_error(std::string("App desconhecido: ") + (app_id ? app_id : "(nulo)"));
    return -1;
  }
  std::string exe = exe_path_for(*a);
  if (!fl::file_exists(exe)) {
    fl::set_error(std::string(a->name) + " ainda não está disponível nesta instalação.");
    return -2;
  }
  std::vector<std::string> args;
  for (int i = 0; i < count; ++i)
    if (paths && paths[i]) args.emplace_back(paths[i]);
  return fl::spawn_detached(exe, args) ? 0 : -3;
}

int fl_shell_open(const char* path) {
  if (!path) return -1;
#ifdef _WIN32
  auto r = (INT_PTR)ShellExecuteW(nullptr, L"open", fl::widen(path).c_str(), nullptr, nullptr, SW_SHOWNORMAL);
  if (r <= 32) {
    fl::set_error("Nenhum aplicativo do sistema está associado a este arquivo.");
    return -2;
  }
  return 0;
#else
  return fl::spawn_detached("/usr/bin/xdg-open", {path}) ? 0 : -2;
#endif
}

int fl_shell_print(const char* path) {
  if (!path) return -1;
#ifdef _WIN32
  auto r = (INT_PTR)ShellExecuteW(nullptr, L"print", fl::widen(path).c_str(), nullptr, nullptr, SW_SHOWNORMAL);
  if (r <= 32) {
    // Alguns leitores de PDF não registram o verbo "print": abre normalmente.
    r = (INT_PTR)ShellExecuteW(nullptr, L"open", fl::widen(path).c_str(), nullptr, nullptr, SW_SHOWNORMAL);
    if (r <= 32) {
      fl::set_error("Não há aplicativo de impressão de PDF associado no sistema.");
      return -2;
    }
    return 1;  // aberto para impressão manual
  }
  return 0;
#else
  return fl::spawn_detached("/usr/bin/lp", {path}) ? 0 : -2;
#endif
}

int fl_shell_reveal(const char* path) {
  if (!path) return -1;
#ifdef _WIN32
  std::wstring args = L"/select,\"" + fl::widen(path) + L"\"";
  auto r = (INT_PTR)ShellExecuteW(nullptr, L"open", L"explorer.exe", args.c_str(), nullptr, SW_SHOWNORMAL);
  return r > 32 ? 0 : -2;
#else
  std::string p(path);
  size_t pos = p.find_last_of('/');
  return fl::spawn_detached("/usr/bin/xdg-open", {pos == std::string::npos ? "." : p.substr(0, pos)}) ? 0 : -2;
#endif
}

}  // extern "C"

// ------------------------------------------------------- atalhos no menu Iniciar
// Pasta "FiLume" em Programas do menu Iniciar do usuário (sem administrador),
// com um atalho para a central e um para cada app instalado.

#ifdef _WIN32
namespace {
std::wstring start_menu_dir() {
  PWSTR raw = nullptr;
  std::wstring out;
  if (SUCCEEDED(SHGetKnownFolderPath(FOLDERID_Programs, 0, nullptr, &raw)) && raw) out = std::wstring(raw) + L"\\FiLume";
  if (raw) CoTaskMemFree(raw);
  return out;
}

bool make_link(const std::wstring& lnk, const std::string& exe, const char* desc) {
  IShellLinkW* sl = nullptr;
  if (FAILED(CoCreateInstance(CLSID_ShellLink, nullptr, CLSCTX_INPROC_SERVER, IID_IShellLinkW, (void**)&sl))) return false;
  std::wstring w = fl::widen(exe);
  sl->SetPath(w.c_str());
  sl->SetWorkingDirectory(fl::widen(fl::exe_dir()).c_str());
  sl->SetIconLocation(w.c_str(), 0);
  if (desc) sl->SetDescription(fl::widen(desc).c_str());
  IPersistFile* pf = nullptr;
  bool ok = SUCCEEDED(sl->QueryInterface(IID_IPersistFile, (void**)&pf)) && SUCCEEDED(pf->Save(lnk.c_str(), TRUE));
  if (pf) pf->Release();
  sl->Release();
  return ok;
}

// Atalho com o nome antigo do app (FiVID.lnk, FiConverter.lnk): some, o novo o substitui.
void drop_legacy_link(const std::wstring& dir, const AppDef& a) {
  if (!a.legacy) return;
  std::string n = a.legacy;
  if (n.size() > 4) n.resize(n.size() - 4);
  DeleteFileW((dir + L"\\" + fl::widen(n) + L".lnk").c_str());
}
}  // namespace
#endif

extern "C" {

int fl_start_menu(int on) {
#ifdef _WIN32
  std::wstring dir = start_menu_dir();
  if (dir.empty()) {
    fl::set_error("Não foi possível localizar o menu Iniciar");
    return -1;
  }
  HRESULT co = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
  struct Names { std::wstring file; std::string exe; const char* desc; };
  std::vector<Names> all;
  all.push_back({L"FiLume.lnk", exe_path_named("FiLume.exe"), "Central do FiLume"});
  for (const AppDef& a : kApps)
    if (a.shipped) all.push_back({fl::widen(a.name) + L".lnk", exe_path_for(a), a.tagline});
  int n = 0;
  if (on) {
    CreateDirectoryW(dir.c_str(), nullptr);
    for (auto& x : all) {
      std::wstring lnk = dir + L"\\" + x.file;
      if (fl::file_exists(x.exe)) {
        if (make_link(lnk, x.exe, x.desc)) n++;
      } else {
        DeleteFileW(lnk.c_str());  // app removido
      }
    }
    for (const AppDef& a : kApps) drop_legacy_link(dir, a);
  } else {
    for (auto& x : all) DeleteFileW((dir + L"\\" + x.file).c_str());
    for (const AppDef& a : kApps) drop_legacy_link(dir, a);
    RemoveDirectoryW(dir.c_str());  // só some se ficou vazia
  }
  if (SUCCEEDED(co)) CoUninitialize();
  SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW, dir.c_str(), nullptr);
  if (on && n == 0) {
    fl::set_error("Nenhum atalho pôde ser criado");
    return -1;
  }
  return n;
#else
  (void)on;
  fl::set_error("Atalhos no menu Iniciar só existem no Windows");
  return -1;
#endif
}

int fl_start_menu_link(const char* app_id, int on) {
#ifdef _WIN32
  std::wstring dir = start_menu_dir();
  if (dir.empty()) {
    fl::set_error("Não foi possível localizar o menu Iniciar");
    return -1;
  }
  std::wstring file;
  std::string exe;
  const char* desc = "Central do FiLume";
  if (!app_id || !*app_id) {
    file = L"FiLume.lnk";
    exe = exe_path_named("FiLume.exe");
  } else {
    const AppDef* def = nullptr;
    for (const AppDef& a : kApps)
      if (std::strcmp(a.id, app_id) == 0) def = &a;
    if (!def || !def->shipped) {
      fl::set_error("App desconhecido");
      return -1;
    }
    file = fl::widen(def->name) + L".lnk";
    exe = exe_path_for(*def);
    desc = def->tagline;
    drop_legacy_link(dir, *def);
  }
  std::wstring lnk = dir + L"\\" + file;
  int r = 0;
  if (on && fl::file_exists(exe)) {
    HRESULT co = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    CreateDirectoryW(dir.c_str(), nullptr);
    r = make_link(lnk, exe, desc) ? 1 : -1;
    if (SUCCEEDED(co)) CoUninitialize();
    if (r < 0) fl::set_error("Não foi possível criar o atalho");
  } else {
    DeleteFileW(lnk.c_str());  // desafixado ou app removido
    RemoveDirectoryW(dir.c_str());  // só some se ficou vazia
  }
  SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW, dir.c_str(), nullptr);
  return r;
#else
  (void)app_id;
  (void)on;
  fl::set_error("Atalhos no menu Iniciar só existem no Windows");
  return -1;
#endif
}

int fl_start_menu_link_state(const char* app_id) {
#ifdef _WIN32
  std::wstring dir = start_menu_dir();
  if (dir.empty()) return 0;
  std::wstring file = L"FiLume.lnk";
  if (app_id && *app_id)
    for (const AppDef& a : kApps)
      if (std::strcmp(a.id, app_id) == 0) file = fl::widen(a.name) + L".lnk";
  return GetFileAttributesW((dir + L"\\" + file).c_str()) != INVALID_FILE_ATTRIBUTES ? 1 : 0;
#else
  (void)app_id;
  return 0;
#endif
}

int fl_start_menu_state(void) {
#ifdef _WIN32
  std::wstring dir = start_menu_dir();
  if (dir.empty()) return 0;
  return GetFileAttributesW((dir + L"\\FiLume.lnk").c_str()) != INVALID_FILE_ATTRIBUTES ? 1 : 0;
#else
  return 0;
#endif
}

}  // extern "C"
