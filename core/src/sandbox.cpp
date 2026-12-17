// Isolamento do trabalhador do FiConverter.
//
// O app inicia o trabalhador (o próprio executável com --worker), prende-o
// num Job Object (limite de memória, um só processo, sem área de
// transferência e sem mexer na área de trabalho; fechar o Job encerra o
// processo) e só então manda a tarefa. O trabalhador, antes de abrir o
// arquivo, baixa a própria integridade para "baixa" (não grava fora da pasta
// de trabalho, marcada como de integridade baixa pelo app) e proíbe criar
// processos. Se o arquivo explorar uma falha de um decodificador, o código
// fica preso nesse processo.
#include "common.hpp"
#include "filume_core.h"

#ifdef _WIN32
#include <aclapi.h>
#include <sddl.h>
#else
#include <sys/prctl.h>
#include <sys/resource.h>
#endif

namespace {

#ifdef _WIN32
// Windows 10 1709+: ProcessChildProcessPolicy (13). Declarado aqui para não
// depender da versão dos cabeçalhos do MinGW.
struct ChildPolicy {
  DWORD flags;  // bit 0: NoChildProcessCreation
};
typedef BOOL(WINAPI* SetMitigationFn)(int, PVOID, SIZE_T);

bool lower_integrity() {
  HANDLE tok = nullptr;
  if (!OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_DEFAULT | TOKEN_QUERY, &tok)) return false;
  PSID sid = nullptr;
  bool ok = false;
  if (ConvertStringSidToSidW(L"S-1-16-4096", &sid)) {
    TOKEN_MANDATORY_LABEL tml{};
    tml.Label.Attributes = SE_GROUP_INTEGRITY;
    tml.Label.Sid = sid;
    ok = SetTokenInformation(tok, TokenIntegrityLevel, &tml, sizeof tml + GetLengthSid(sid)) != 0;
    LocalFree(sid);
  }
  CloseHandle(tok);
  return ok;
}

bool forbid_children() {
  auto fn = (SetMitigationFn)GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "SetProcessMitigationPolicy");
  if (!fn) return false;
  ChildPolicy p{1};
  return fn(13, &p, sizeof p) != 0;
}
#endif

}  // namespace

extern "C" {

void* fl_sandbox_job(uint32_t pid, int64_t memory_mb, int32_t max_processes) {
#ifdef _WIN32
  HANDLE job = CreateJobObjectW(nullptr, nullptr);
  if (!job) return fl::set_error("não foi possível criar o Job do trabalhador"), nullptr;
  JOBOBJECT_EXTENDED_LIMIT_INFORMATION li{};
  DWORD f = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
  if (max_processes > 0) {
    f |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    li.BasicLimitInformation.ActiveProcessLimit = (DWORD)max_processes;
  }
  if (memory_mb > 0) {
    f |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    li.ProcessMemoryLimit = (SIZE_T)memory_mb << 20;
  }
  li.BasicLimitInformation.LimitFlags = f;
  SetInformationJobObject(job, JobObjectExtendedLimitInformation, &li, sizeof li);
  JOBOBJECT_BASIC_UI_RESTRICTIONS ui{};
  ui.UIRestrictionsClass = JOB_OBJECT_UILIMIT_DESKTOP | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS | JOB_OBJECT_UILIMIT_EXITWINDOWS |
                           JOB_OBJECT_UILIMIT_GLOBALATOMS | JOB_OBJECT_UILIMIT_HANDLES | JOB_OBJECT_UILIMIT_READCLIPBOARD |
                           JOB_OBJECT_UILIMIT_WRITECLIPBOARD | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS;
  SetInformationJobObject(job, JobObjectBasicUIRestrictions, &ui, sizeof ui);
  HANDLE p = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, FALSE, pid);
  if (!p || !AssignProcessToJobObject(job, p)) {
    if (p) {
      TerminateProcess(p, 1);
      CloseHandle(p);
    }
    CloseHandle(job);
    return fl::set_error("não foi possível isolar o trabalhador"), nullptr;
  }
  CloseHandle(p);
  return job;
#else
  (void)pid, (void)memory_mb, (void)max_processes;
  // sem Job fora do Windows: o trabalhador limita a si mesmo (fl_sandbox_enter)
  return (void*)1;
#endif
}

void fl_sandbox_job_close(void* job) {
#ifdef _WIN32
  if (job) CloseHandle((HANDLE)job);
#else
  (void)job;
#endif
}

int fl_sandbox_prepare_dir(const char* dir) {
  if (!dir) return -1;
#ifdef _WIN32
  PSECURITY_DESCRIPTOR sd = nullptr;
  // rótulo obrigatório "baixa" herdado por arquivos e pastas criados dentro
  if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(L"S:(ML;OICI;NW;;;LW)", SDDL_REVISION_1, &sd, nullptr))
    return fl::set_error("não foi possível preparar a pasta de trabalho"), -1;
  PACL sacl = nullptr;
  BOOL present = FALSE, defaulted = FALSE;
  int rc = -1;
  if (GetSecurityDescriptorSacl(sd, &present, &sacl, &defaulted) && present) {
    std::wstring w = fl::widen(dir);
    if (SetNamedSecurityInfoW(&w[0], SE_FILE_OBJECT, LABEL_SECURITY_INFORMATION, nullptr, nullptr, nullptr, sacl) == ERROR_SUCCESS)
      rc = 0;
  }
  LocalFree(sd);
  if (rc) fl::set_error("não foi possível preparar a pasta de trabalho");
  return rc;
#else
  return 0;
#endif
}

int32_t fl_sandbox_enter(int64_t memory_mb, int32_t cpu_seconds, int32_t allow_children) {
  int32_t got = 0;
#ifdef _WIN32
  (void)memory_mb, (void)cpu_seconds;  // memória e processos: pelo Job do app
  SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
  if (lower_integrity()) got |= 1;
  // o motor de Office precisa iniciar o LibreOffice: o limite de processos
  // fica com o Job (fl_sandbox_job), que o LibreOffice herda
  if (!allow_children && forbid_children()) got |= 2;
#else
  (void)allow_children;
  prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
  if (memory_mb > 0) {
    rlimit r{(rlim_t)memory_mb << 20, (rlim_t)memory_mb << 20};
    if (setrlimit(RLIMIT_DATA, &r) == 0) got |= 4;
  }
  if (cpu_seconds > 0) {
    rlimit r{(rlim_t)cpu_seconds, (rlim_t)cpu_seconds + 5};
    if (setrlimit(RLIMIT_CPU, &r) == 0) got |= 8;
  }
#endif
  return got;
}

}  // extern "C"
