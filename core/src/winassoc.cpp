// Associação de tipos de arquivo no Windows, só para o usuário atual (HKCU,
// sem administrador). Registra o app para aparecer em "Abrir com" e em
// Configurações > Aplicativos padrão. Desde o Windows 10 nenhum programa pode
// se tornar o padrão sozinho: quem escolhe é o usuário, no Windows.
#include "common.hpp"
#include "filume_core.h"

#ifdef _WIN32
#include <windows.h>
#include <shellapi.h>
#include <shlobj.h>

namespace {

const wchar_t* kClasses = L"Software\\Classes\\";

bool set_str(HKEY root, const std::wstring& path, const wchar_t* name, const std::wstring& value) {
  HKEY k = nullptr;
  if (RegCreateKeyExW(root, path.c_str(), 0, nullptr, 0, KEY_SET_VALUE, nullptr, &k, nullptr) != ERROR_SUCCESS)
    return false;
  LONG r = RegSetValueExW(k, name, 0, REG_SZ, reinterpret_cast<const BYTE*>(value.c_str()),
                          (DWORD)((value.size() + 1) * sizeof(wchar_t)));
  RegCloseKey(k);
  return r == ERROR_SUCCESS;
}

std::wstring get_str(HKEY root, const std::wstring& path, const wchar_t* name) {
  wchar_t buf[512];
  DWORD size = sizeof(buf);
  if (RegGetValueW(root, path.c_str(), name, RRF_RT_REG_SZ, nullptr, buf, &size) != ERROR_SUCCESS) return L"";
  return buf;
}

// Ícone dos arquivos do tipo: o recurso de ícone `id` do executável (o desenho
// daquele formato), se existir; senão o recurso 2 (ícone genérico do tipo de
// arquivo); senão, o ícone do próprio aplicativo.
std::wstring type_icon(const std::wstring& exe, int id) {
  int use = 0;
  if (HMODULE m = LoadLibraryExW(exe.c_str(), nullptr, LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE)) {
    auto has = [&](int r) { return r > 0 && FindResourceW(m, MAKEINTRESOURCEW(r), MAKEINTRESOURCEW(14) /* RT_GROUP_ICON */) != nullptr; };
    use = has(id) ? id : has(2) ? 2 : 0;
    FreeLibrary(m);
  }
  return L"\"" + exe + (use ? L"\",-" + std::to_wstring(use) : std::wstring(L"\",0"));
}

// Miniaturas: o Explorador procura o gerador de miniaturas primeiro no ProgID
// escolhido e na extensão, depois em SystemFileAssociations (onde o Windows
// registra o de vídeo). Apontar os dois primeiros para um CLSID que não existe
// faz o Explorador desistir da miniatura e mostrar o ícone do formato.
const wchar_t* kThumbKeys[] = {
    L"\\ShellEx\\{e357fccd-a995-4576-b01f-234630154e96}",  // IThumbnailProvider
    L"\\ShellEx\\{BB2E617C-0920-11d1-9A0B-00C04FC2D6C1}",  // IExtractImage (antigo)
};
const wchar_t* kNoThumb = L"{F11C0FF0-0000-4000-8000-46694C756D65}";  // marca do FiLume

// true se mudou algo
bool set_no_thumb(const std::wstring& key, bool on) {
  std::wstring cur = get_str(HKEY_CURRENT_USER, key, nullptr);
  if (on) {
    if (cur == kNoThumb) return false;
    if (!cur.empty()) return false;  // outro programa pôs um gerador próprio: respeita
    return set_str(HKEY_CURRENT_USER, key, nullptr, kNoThumb);
  }
  if (cur != kNoThumb) return false;
  RegDeleteTreeW(HKEY_CURRENT_USER, key.c_str());
  return true;
}

std::wstring exe_name(const std::wstring& exe) {
  size_t p = exe.find_last_of(L"\\/");
  return p == std::wstring::npos ? exe : exe.substr(p + 1);
}

}  // namespace

extern "C" {

int fl_assoc_register(const char* ext, const char* progid, const char* app_name, const char* exe_path,
                      const char* type_name, const char* description, int icon_id) {
  if (!ext || !progid || !app_name || !exe_path) return -1;
  std::wstring e = fl::widen(ext), id = fl::widen(progid), app = fl::widen(app_name), exe = fl::widen(exe_path);
  std::wstring type = fl::widen(type_name ? type_name : ""), desc = fl::widen(description ? description : "");
  std::wstring cls = kClasses;
  std::wstring cmd = L"\"" + exe + L"\" \"%1\"";
  std::wstring icon = L"\"" + exe + L"\",0";
  bool ok = true;
  // ProgID do tipo
  ok &= set_str(HKEY_CURRENT_USER, cls + id, nullptr, type);
  ok &= set_str(HKEY_CURRENT_USER, cls + id, L"FriendlyTypeName", type);
  ok &= set_str(HKEY_CURRENT_USER, cls + id + L"\\DefaultIcon", nullptr, type_icon(exe, icon_id));
  ok &= set_str(HKEY_CURRENT_USER, cls + id + L"\\shell\\open\\command", nullptr, cmd);
  ok &= set_str(HKEY_CURRENT_USER, cls + id + L"\\Application", L"ApplicationName", app);
  // aparece em "Abrir com" para a extensão
  ok &= set_str(HKEY_CURRENT_USER, cls + e + L"\\OpenWithProgids", id.c_str(), L"");
  // entrada do aplicativo (lista "Abrir com > Escolher outro aplicativo")
  std::wstring appkey = cls + L"Applications\\" + exe_name(exe);
  ok &= set_str(HKEY_CURRENT_USER, appkey, L"FriendlyAppName", app);
  ok &= set_str(HKEY_CURRENT_USER, appkey + L"\\DefaultIcon", nullptr, icon);
  ok &= set_str(HKEY_CURRENT_USER, appkey + L"\\shell\\open\\command", nullptr, cmd);
  ok &= set_str(HKEY_CURRENT_USER, appkey + L"\\SupportedTypes", e.c_str(), L"");
  // Capabilities + RegisteredApplications: Configurações > Aplicativos padrão
  std::wstring caps = L"Software\\FiLume\\" + app + L"\\Capabilities";
  ok &= set_str(HKEY_CURRENT_USER, caps, L"ApplicationName", app);
  ok &= set_str(HKEY_CURRENT_USER, caps, L"ApplicationDescription", desc);
  ok &= set_str(HKEY_CURRENT_USER, caps, L"ApplicationIcon", icon);
  ok &= set_str(HKEY_CURRENT_USER, caps + L"\\FileAssociations", e.c_str(), id);
  ok &= set_str(HKEY_CURRENT_USER, L"Software\\RegisteredApplications", app.c_str(), caps);
  SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, nullptr, nullptr);
  if (!ok) fl::set_error("Não foi possível gravar o registro do Windows");
  return ok ? 0 : -2;
}

int fl_assoc_unregister(const char* ext, const char* progid, const char* app_name, const char* exe_path) {
  if (!ext || !progid || !app_name || !exe_path) return -1;
  std::wstring e = fl::widen(ext), id = fl::widen(progid), app = fl::widen(app_name), exe = fl::widen(exe_path);
  std::wstring cls = kClasses;
  RegDeleteTreeW(HKEY_CURRENT_USER, (cls + id).c_str());
  RegDeleteKeyValueW(HKEY_CURRENT_USER, (cls + e + L"\\OpenWithProgids").c_str(), id.c_str());
  for (const wchar_t* k : kThumbKeys) set_no_thumb(cls + e + k, false);
  RegDeleteTreeW(HKEY_CURRENT_USER, (cls + L"Applications\\" + exe_name(exe)).c_str());
  RegDeleteTreeW(HKEY_CURRENT_USER, (L"Software\\FiLume\\" + app).c_str());
  RegDeleteKeyValueW(HKEY_CURRENT_USER, L"Software\\RegisteredApplications", app.c_str());
  SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, nullptr, nullptr);
  return 0;
}

int fl_assoc_state(const char* ext, const char* progid, const char* exe_path, int icon_id) {
  if (!ext || !progid || !exe_path) return 0;
  std::wstring e = fl::widen(ext), id = fl::widen(progid), exe = fl::widen(exe_path);
  int state = 0;
  std::wstring cmd = get_str(HKEY_CURRENT_USER, std::wstring(kClasses) + id + L"\\shell\\open\\command", nullptr);
  if (!cmd.empty()) {
    state |= 1;  // registrado
    if (cmd.find(exe) != std::wstring::npos) state |= 4;  // aponta para este executável
    // o ícone do tipo gravado é o desta versão (versões antigas gravavam o do app)
    if (get_str(HKEY_CURRENT_USER, std::wstring(kClasses) + id + L"\\DefaultIcon", nullptr) == type_icon(exe, icon_id)) state |= 8;
  }
  // Windows 11 recente grava a escolha em UserChoiceLatest; os anteriores, em UserChoice
  std::wstring base = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\" + e;
  std::wstring choice = get_str(HKEY_CURRENT_USER, base + L"\\UserChoiceLatest\\ProgId", L"ProgId");
  if (choice.empty()) choice = get_str(HKEY_CURRENT_USER, base + L"\\UserChoiceLatest", L"ProgId");
  if (choice.empty()) choice = get_str(HKEY_CURRENT_USER, base + L"\\UserChoice", L"ProgId");
  if (choice == id) state |= 2;  // é o padrão
  // escolhido pelo "Abrir com > Procurar" (ou versão antiga): é o padrão, mas o
  // Explorador mostra o ícone do app em vez do ícone do formato
  if (!choice.empty() && _wcsicmp(choice.c_str(), (L"Applications\\" + exe_name(exe)).c_str()) == 0) state |= 2 | 16;
  // miniaturas trocadas pelo ícone do formato
  if (get_str(HKEY_CURRENT_USER, std::wstring(kClasses) + e + kThumbKeys[0], nullptr) == kNoThumb) state |= 32;
  return state;
}

int fl_assoc_thumbnails(const char* ext, const char* progid, int show_frame) {
  if (!ext || !progid) return -1;
  std::wstring e = fl::widen(ext), id = fl::widen(progid), cls = kClasses;
  bool changed = false;
  for (const wchar_t* k : kThumbKeys) {
    // no ProgID só quando ele existe (registrado); na extensão, sempre que pedido
    if (!get_str(HKEY_CURRENT_USER, cls + id + L"\\shell\\open\\command", nullptr).empty() || show_frame)
      changed |= set_no_thumb(cls + id + k, !show_frame);
    changed |= set_no_thumb(cls + e + k, !show_frame);
  }
  if (changed) SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, nullptr, nullptr);
  return changed ? 1 : 0;
}

// Verbo extra no menu de contexto do Explorador para várias extensões, em
// SystemFileAssociations (vale qualquer que seja o app padrão do tipo).
int fl_shell_verb_set(const char* exts, const char* verb, const char* label, const char* exe_path, int on) {
  if (!exts || !verb || !*verb) return -1;
  std::wstring v = fl::widen(verb), lab = fl::widen(label ? label : ""), exe = fl::widen(exe_path ? exe_path : "");
  std::wstring cmd = L"\"" + exe + L"\" \"%1\"";
  std::string all(exts);
  bool ok = true;
  size_t i = 0;
  while (i <= all.size()) {
    size_t j = all.find(';', i);
    if (j == std::string::npos) j = all.size();
    std::string e = all.substr(i, j - i);
    i = j + 1;
    if (e.empty()) continue;
    std::wstring key = std::wstring(kClasses) + L"SystemFileAssociations\\" + fl::widen(e) + L"\\shell\\" + v;
    if (on) {
      ok &= set_str(HKEY_CURRENT_USER, key, nullptr, lab);
      ok &= set_str(HKEY_CURRENT_USER, key, L"MUIVerb", lab);
      ok &= set_str(HKEY_CURRENT_USER, key, L"Icon", L"\"" + exe + L"\",0");
      ok &= set_str(HKEY_CURRENT_USER, key, L"MultiSelectModel", L"Player");
      ok &= set_str(HKEY_CURRENT_USER, key + L"\\command", nullptr, cmd);
    } else {
      RegDeleteTreeW(HKEY_CURRENT_USER, key.c_str());
      RegDeleteKeyW(HKEY_CURRENT_USER, key.c_str());
    }
  }
  SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, nullptr, nullptr);
  return ok ? 0 : -1;
}

int fl_shell_verb_state(const char* ext, const char* verb, const char* exe_path) {
  if (!ext || !verb) return 0;
  std::wstring key = std::wstring(kClasses) + L"SystemFileAssociations\\" + fl::widen(ext) + L"\\shell\\" + fl::widen(verb) + L"\\command";
  std::wstring cmd = get_str(HKEY_CURRENT_USER, key, nullptr);
  if (cmd.empty()) return 0;
  std::wstring want = L"\"" + fl::widen(exe_path ? exe_path : "") + L"\" \"%1\"";
  return _wcsicmp(cmd.c_str(), want.c_str()) == 0 ? 2 : 1;
}

int fl_assoc_open_settings(const char* app_name) {
  std::wstring uri = L"ms-settings:defaultapps";
  if (app_name && *app_name) uri += L"?registeredAppUser=" + fl::widen(app_name);
  HINSTANCE r = ShellExecuteW(nullptr, L"open", uri.c_str(), nullptr, nullptr, SW_SHOWNORMAL);
  if ((INT_PTR)r <= 32) r = ShellExecuteW(nullptr, L"open", L"ms-settings:defaultapps", nullptr, nullptr, SW_SHOWNORMAL);
  return (INT_PTR)r > 32 ? 0 : -1;
}

}  // extern "C"

#else  // !_WIN32

extern "C" {
int fl_assoc_register(const char*, const char*, const char*, const char*, const char*, const char*, int) {
  fl::set_error("Associação de arquivos só está disponível no Windows");
  return -1;
}
int fl_assoc_unregister(const char*, const char*, const char*, const char*) { return -1; }
int fl_assoc_state(const char*, const char*, const char*, int) { return 0; }
int fl_assoc_open_settings(const char*) { return -1; }
int fl_assoc_thumbnails(const char*, const char*, int) { return 0; }
int fl_shell_verb_set(const char*, const char*, const char*, const char*, int) {
  fl::set_error("Menu de contexto só está disponível no Windows");
  return -1;
}
int fl_shell_verb_state(const char*, const char*, const char*) { return 0; }
}

#endif
