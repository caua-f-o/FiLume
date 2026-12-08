// Ponte com o NAPS2 (bundle portátil em engines\naps2): digitalização, OCR e e-mail
// via NAPS2.Console.exe, executado sem janela e com a saída capturada.
#include "common.hpp"
#include "filume_core.h"

namespace fl {
#ifdef _WIN32
std::wstring build_command_line(const std::string& exe, const std::vector<std::string>& args);
#endif
bool spawn_detached(const std::string& exe, const std::vector<std::string>& args);
}  // namespace fl

namespace {

std::vector<std::string> naps2_roots() {
  std::string d = fl::exe_dir();
  std::vector<std::string> r = {fl::join(d, "engines\\naps2"), fl::join(d, "naps2")};
#ifdef _WIN32
  for (const char* pf : {"ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"})
    if (const char* base = std::getenv(pf)) r.push_back(fl::join(base, "NAPS2"));
#endif
  return r;
}

std::string find_console() {
  for (const auto& root : naps2_roots()) {
    for (const char* rel : {"App\\NAPS2.Console.exe", "NAPS2.Console.exe"}) {
      std::string p = fl::join(root, rel);
      if (fl::file_exists(p)) return p;
    }
  }
  return "";
}

std::string find_gui() {
  for (const auto& root : naps2_roots()) {
    for (const char* rel : {"NAPS2.Portable.exe", "App\\NAPS2.exe", "NAPS2.exe"}) {
      std::string p = fl::join(root, rel);
      if (fl::file_exists(p)) return p;
    }
  }
  return "";
}

// Executa e captura stdout+stderr. Retorna o código de saída (ou <0 em falha).
int run_capture(const std::string& exe, const std::vector<std::string>& args, std::string& output) {
  output.clear();
#ifdef _WIN32
  SECURITY_ATTRIBUTES sa{sizeof sa, nullptr, TRUE};
  HANDLE rd = nullptr, wr = nullptr;
  if (!CreatePipe(&rd, &wr, &sa, 0)) return -10;
  SetHandleInformation(rd, HANDLE_FLAG_INHERIT, 0);

  STARTUPINFOW si{};
  si.cb = sizeof si;
  si.dwFlags = STARTF_USESTDHANDLES;
  si.hStdOutput = wr;
  si.hStdError = wr;
  si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
  PROCESS_INFORMATION pi{};
  std::wstring cmd = fl::build_command_line(exe, args);
  std::string dir = exe.substr(0, exe.find_last_of("\\/"));
  BOOL ok = CreateProcessW(nullptr, &cmd[0], nullptr, nullptr, TRUE, CREATE_NO_WINDOW, nullptr,
                           fl::widen(dir).c_str(), &si, &pi);
  CloseHandle(wr);
  if (!ok) {
    CloseHandle(rd);
    fl::set_error("Não foi possível executar o NAPS2 (erro " + std::to_string(GetLastError()) + ")");
    return -11;
  }
  std::string raw;
  char buf[4096];
  DWORD n = 0;
  while (ReadFile(rd, buf, sizeof buf, &n, nullptr) && n > 0) raw.append(buf, n);
  CloseHandle(rd);
  WaitForSingleObject(pi.hProcess, INFINITE);
  DWORD code = 1;
  GetExitCodeProcess(pi.hProcess, &code);
  CloseHandle(pi.hThread);
  CloseHandle(pi.hProcess);

  // Saída do console .NET vem na página de código OEM quando redirecionada.
  if (!raw.empty()) {
    int wn = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, raw.data(), (int)raw.size(), nullptr, 0);
    if (wn > 0) {
      output = raw;
    } else {
      wn = MultiByteToWideChar(CP_OEMCP, 0, raw.data(), (int)raw.size(), nullptr, 0);
      std::wstring w(wn, L'\0');
      MultiByteToWideChar(CP_OEMCP, 0, raw.data(), (int)raw.size(), &w[0], wn);
      output = fl::narrow(w);
    }
  }
  return (int)code;
#else
  (void)exe;
  (void)args;
  fl::set_error("A integração com o NAPS2 está disponível apenas no Windows.");
  return -12;
#endif
}

int run_naps2(const std::vector<std::string>& args, char** output) {
  if (output) *output = nullptr;
  std::string exe = find_console();
  if (exe.empty()) {
    fl::set_error(
        "NAPS2 não encontrado. Mantenha a pasta engines\\naps2 ao lado do FiLume ou instale o NAPS2.");
    return -1;
  }
  std::string out;
  int code = run_capture(exe, args, out);
  if (output) *output = fl::dup_cstr(out);
  if (code != 0 && code > -10) {
    std::string msg = out;
    while (!msg.empty() && (msg.back() == '\n' || msg.back() == '\r' || msg.back() == ' ')) msg.pop_back();
    fl::set_error(msg.empty() ? "O NAPS2 terminou com erro (código " + std::to_string(code) + ")" : msg);
  }
  return code;
}

std::string str(const char* s) { return s ? std::string(s) : std::string(); }

}  // namespace

extern "C" {

char* fl_naps2_console_path(void) {
  std::string p = find_console();
  return p.empty() ? nullptr : fl::dup_cstr(p);
}

int fl_naps2_list_devices(const char* driver, char** output) {
  std::string d = str(driver);
  if (d.empty()) d = "wia";
  return run_naps2({"--listdevices", "--driver", d}, output);
}

int fl_naps2_scan(const FlScanOptions* o, const char* out_pdf, char** output) {
  if (!o || !out_pdf) return -1;
  std::vector<std::string> a = {"--noprofile", "-o", out_pdf, "-f", "--driver", o->driver[0] ? o->driver : "wia"};
  if (o->device[0]) {
    a.push_back("--device");
    a.push_back(o->device);
  }
  if (o->source[0] && std::string(o->source) != "auto") {
    a.push_back("--source");
    a.push_back(o->source);
  }
  if (o->bitdepth[0]) {
    a.push_back("--bitdepth");
    a.push_back(o->bitdepth);
  }
  if (o->pagesize[0]) {
    a.push_back("--pagesize");
    a.push_back(o->pagesize);
  }
  if (o->dpi > 0) {
    a.push_back("--dpi");
    a.push_back(std::to_string(o->dpi));
  }
  if (o->count > 1) {
    a.push_back("-n");
    a.push_back(std::to_string(o->count));
  }
  if (o->deskew) a.push_back("--deskew");
  // O OCR é feito pelo FiPDF ao salvar (só nas páginas sem texto). Sem isto o
  // NAPS2 pode reconhecer cada página já na digitalização, se a configuração
  // dele tiver OCR ligado, e a digitalização fica muito mais lenta.
  a.push_back("--disableocr");
  a.push_back("-v");
  int code = run_naps2(a, output);
  if (code == 0 && !fl::file_exists(out_pdf)) {
    fl::set_error("Nenhuma página foi digitalizada.");
    return -2;
  }
  return code;
}

int fl_naps2_ocr(const char* in_pdf, const char* out_pdf, const char* lang, char** output) {
  if (!in_pdf || !out_pdf) return -1;
  std::string l = str(lang);
  if (l.empty()) l = "por";
  // "-n 0": só importar. Sem isto o NAPS2.Console importa o PDF e em seguida
  // tenta digitalizar 1 página (o padrão); sem scanner configurado ele para com
  // "No device was specified" e o OCR nunca acontece.
  return run_naps2({"-i", in_pdf, "-n", "0", "-o", out_pdf, "-f", "--enableocr", "--ocrlang", l, "-v"}, output);
}

int fl_naps2_install(const char* component, char** output) {
  if (!component) return -1;
  return run_naps2({"--install", component}, output);
}

int fl_naps2_email(const char* in_pdf, const char* attachment_name, char** output) {
  if (!in_pdf) return -1;
  std::string name = str(attachment_name);
  if (name.empty()) name = "documento.pdf";
  return run_naps2({"-i", in_pdf, "-n", "0", "-e", name}, output);  // "-n 0": só importar (ver fl_naps2_ocr)
}

int fl_naps2_open_gui(void) {
  std::string gui = find_gui();
  if (gui.empty()) {
    fl::set_error("NAPS2 não encontrado.");
    return -1;
  }
  return fl::spawn_detached(gui, {}) ? 0 : -2;
}

}  // extern "C"
