// Janela sem barra de título do sistema (Windows): bordas de redimensionamento,
// botão maximizar com "Snap Layouts", fundo Mica/Acrílico do DWM, cantos
// arredondados e cor de destaque do Windows. Em outros sistemas, tudo é no-op.
#include "common.hpp"
#include "filume_core.h"

#ifdef _WIN32
#include <dwmapi.h>
#include <windowsx.h>

#include <algorithm>
#include <map>
#include <mutex>

namespace {

struct Chrome {
  WNDPROC prev = nullptr;
  RECT maxbtn{0, 0, 0, 0};
  bool max_hover = false;
  bool max_down = false;
  bool fullscreen = false;  // ocupando o monitor inteiro (tela cheia)
};

constexpr UINT kRefreshFrame = WM_APP + 0x2F1;

std::recursive_mutex g_mx;
std::map<HWND, Chrome> g_win;

constexpr DWORD kDarkMode = 20;          // DWMWA_USE_IMMERSIVE_DARK_MODE
constexpr DWORD kCorner = 33;            // DWMWA_WINDOW_CORNER_PREFERENCE
constexpr DWORD kBackdrop = 38;          // DWMWA_SYSTEMBACKDROP_TYPE (22H2+)
constexpr DWORD kMicaLegacy = 1029;      // DWMWA_MICA_EFFECT (21H2, não documentado)

int build_number() {
  static int build = -1;
  if (build >= 0) return build;
  build = 0;
  typedef LONG(WINAPI * RtlGetVersionFn)(OSVERSIONINFOW*);
  if (HMODULE nt = GetModuleHandleW(L"ntdll.dll")) {
    auto f = reinterpret_cast<RtlGetVersionFn>(reinterpret_cast<void*>(GetProcAddress(nt, "RtlGetVersion")));
    OSVERSIONINFOW v{};
    v.dwOSVersionInfoSize = sizeof(v);
    if (f && f(&v) == 0) build = (int)v.dwBuildNumber;
  }
  return build;
}

UINT dpi_of(HWND h) {
  typedef UINT(WINAPI * Fn)(HWND);
  static Fn f = reinterpret_cast<Fn>(reinterpret_cast<void*>(GetProcAddress(GetModuleHandleW(L"user32.dll"), "GetDpiForWindow")));
  return f ? f(h) : 96;
}

void redraw(HWND h) { InvalidateRect(h, nullptr, FALSE); }

LRESULT CALLBACK chrome_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
  WNDPROC prev = nullptr;
  {
    std::lock_guard<std::recursive_mutex> g(g_mx);
    auto it = g_win.find(h);
    if (it == g_win.end()) return DefWindowProcW(h, m, w, l);
    prev = it->second.prev;
  }
  auto state = [&]() -> Chrome& { return g_win[h]; };
  switch (m) {
    case WM_NCCALCSIZE: {
      // O winit limita a área cliente de uma janela maximizada à área de
      // trabalho (sem a barra de tarefas) — inclusive em tela cheia, quando a
      // janela foi maximizada antes. Em tela cheia a janela cobre o monitor
      // exato: aí a área cliente deve ser o monitor inteiro.
      if (!w) break;
      auto* p = reinterpret_cast<NCCALCSIZE_PARAMS*>(l);
      RECT want = p->rgrc[0];
      MONITORINFO mi{sizeof(mi)};
      HMONITOR mon = MonitorFromRect(&want, MONITOR_DEFAULTTONEAREST);
      bool fs = mon && GetMonitorInfoW(mon, &mi) && EqualRect(&want, &mi.rcMonitor);
      bool was;
      {
        std::lock_guard<std::recursive_mutex> g(g_mx);
        was = state().fullscreen;
        state().fullscreen = fs;
      }
      if (fs) return 0;  // área cliente = janela inteira = monitor
      LRESULT r = CallWindowProcW(prev, h, m, w, l);
      // Saindo da tela cheia: recalcula o quadro de novo depois que o winit
      // termina de restaurar a posição, para o conteúdo não ficar deslocado.
      if (was) PostMessageW(h, kRefreshFrame, 0, 0);
      return r;
    }
    case kRefreshFrame:
      SetWindowPos(h, nullptr, 0, 0, 0, 0,
                   SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
      redraw(h);
      return 0;
    case WM_STYLECHANGING:
      // Sem WS_SYSMENU o DWM não desenha os botões nativos sobre o quadro estendido.
      if (w == (WPARAM)GWL_STYLE) reinterpret_cast<STYLESTRUCT*>(l)->styleNew &= ~WS_SYSMENU;
      break;
    case WM_NCHITTEST: {
      LRESULT r = CallWindowProcW(prev, h, m, w, l);
      if (r != HTCLIENT) return r;
      POINT pt{GET_X_LPARAM(l), GET_Y_LPARAM(l)};
      ScreenToClient(h, &pt);
      RECT rc;
      GetClientRect(h, &rc);
      bool zoomed = IsZoomed(h) != 0;
      int b = MulDiv(6, (int)dpi_of(h), 96);
      if (!zoomed) {
        bool L = pt.x < b, R = pt.x >= rc.right - b, T = pt.y < b, B = pt.y >= rc.bottom - b;
        if (T && L) return HTTOPLEFT;
        if (T && R) return HTTOPRIGHT;
        if (B && L) return HTBOTTOMLEFT;
        if (B && R) return HTBOTTOMRIGHT;
        if (T) return HTTOP;
        if (B) return HTBOTTOM;
        if (L) return HTLEFT;
        if (R) return HTRIGHT;
      }
      std::lock_guard<std::recursive_mutex> g(g_mx);
      const RECT& mb = state().maxbtn;
      if (mb.right > mb.left && PtInRect(&mb, pt)) return HTMAXBUTTON;
      return HTCLIENT;
    }
    case WM_NCMOUSEMOVE: {
      std::lock_guard<std::recursive_mutex> g(g_mx);
      Chrome& s = state();
      bool over = w == HTMAXBUTTON;
      if (over != s.max_hover) {
        s.max_hover = over;
        if (!over) s.max_down = false;
        redraw(h);
      }
      if (over) {
        TRACKMOUSEEVENT t{sizeof(t), TME_LEAVE | TME_NONCLIENT, h, 0};
        TrackMouseEvent(&t);
        return 0;
      }
      break;
    }
    case WM_NCMOUSELEAVE:
    case WM_MOUSEMOVE: {
      std::lock_guard<std::recursive_mutex> g(g_mx);
      Chrome& s = state();
      if (s.max_hover || s.max_down) {
        s.max_hover = s.max_down = false;
        redraw(h);
      }
      break;
    }
    case WM_NCLBUTTONDOWN:
    case WM_NCLBUTTONDBLCLK:
      if (w == HTMAXBUTTON) {
        std::lock_guard<std::recursive_mutex> g(g_mx);
        state().max_down = true;
        redraw(h);
        return 0;
      }
      break;
    case WM_NCLBUTTONUP:
      if (w == HTMAXBUTTON) {
        bool was;
        {
          std::lock_guard<std::recursive_mutex> g(g_mx);
          was = state().max_down;
          state().max_down = false;
        }
        if (was) ShowWindow(h, IsZoomed(h) ? SW_RESTORE : SW_MAXIMIZE);
        redraw(h);
        return 0;
      }
      break;
    case WM_NCDESTROY: {
      {
        std::lock_guard<std::recursive_mutex> g(g_mx);
        g_win.erase(h);
      }
      SetWindowLongPtrW(h, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(prev));
      return CallWindowProcW(prev, h, m, w, l);
    }
    default:
      break;
  }
  return CallWindowProcW(prev, h, m, w, l);
}

}  // namespace

extern "C" {

int32_t fl_win_build(void) { return build_number(); }

int fl_win_chrome_attach(void* hwnd) {
  HWND h = static_cast<HWND>(hwnd);
  if (!h || !IsWindow(h)) return 0;
  std::lock_guard<std::recursive_mutex> g(g_mx);
  if (g_win.count(h)) return 1;
  Chrome c;
  c.prev = reinterpret_cast<WNDPROC>(GetWindowLongPtrW(h, GWLP_WNDPROC));
  if (!c.prev) return 0;
  g_win[h] = c;
  SetWindowLongPtrW(h, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(&chrome_proc));
  LONG_PTR style = GetWindowLongPtrW(h, GWL_STYLE);
  SetWindowLongPtrW(h, GWL_STYLE, style & ~(LONG_PTR)WS_SYSMENU);
  SetWindowPos(h, nullptr, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
  return 1;
}

int fl_win_chrome_backdrop(void* hwnd, int32_t kind, int32_t dark) {
  HWND h = static_cast<HWND>(hwnd);
  if (!h) return 0;
  int build = build_number();
  BOOL d = dark ? TRUE : FALSE;
  DwmSetWindowAttribute(h, kDarkMode, &d, sizeof(d));
  if (build >= 22000) {
    int corner = 2;  // DWMWCP_ROUND
    DwmSetWindowAttribute(h, kCorner, &corner, sizeof(corner));
    // quadro estendido sobre toda a janela: o fundo do sistema aparece onde o
    // conteúdo é transparente (e o DWM desenha a sombra da janela)
    MARGINS m{-1, -1, -1, -1};
    DwmExtendFrameIntoClientArea(h, &m);
  } else {
    MARGINS m{0, 0, 0, 1};  // só para ganhar a sombra do DWM
    DwmExtendFrameIntoClientArea(h, &m);
  }
  int ok = 0;
  if (build >= 22621) {
    // 1 = nenhum, 2 = Mica, 3 = Acrílico, 4 = Mica alternativo (abas)
    int type = kind == 1 ? 2 : kind == 2 ? 4 : kind == 3 ? 3 : 1;
    ok = SUCCEEDED(DwmSetWindowAttribute(h, kBackdrop, &type, sizeof(type))) && kind > 0;
  } else if (build >= 22000) {
    BOOL on = kind > 0 ? TRUE : FALSE;
    ok = SUCCEEDED(DwmSetWindowAttribute(h, kMicaLegacy, &on, sizeof(on))) && kind > 0;
  }
  return ok;
}

void fl_win_chrome_set_maxbutton(void* hwnd, int32_t x, int32_t y, int32_t w, int32_t hgt) {
  HWND h = static_cast<HWND>(hwnd);
  std::lock_guard<std::recursive_mutex> g(g_mx);
  auto it = g_win.find(h);
  if (it == g_win.end()) return;
  it->second.maxbtn = RECT{x, y, x + std::max(0, w), y + std::max(0, hgt)};
}

int32_t fl_win_chrome_state(void* hwnd) {
  HWND h = static_cast<HWND>(hwnd);
  std::lock_guard<std::recursive_mutex> g(g_mx);
  auto it = g_win.find(h);
  if (it == g_win.end()) return 0;
  return (it->second.max_hover ? 1 : 0) | (it->second.max_down ? 2 : 0) | (IsZoomed(h) ? 4 : 0);
}

void fl_win_chrome_command(void* hwnd, int32_t cmd) {
  HWND h = static_cast<HWND>(hwnd);
  if (!h) return;
  switch (cmd) {
    case 0: ShowWindow(h, SW_MINIMIZE); break;
    case 1: ShowWindow(h, IsZoomed(h) ? SW_RESTORE : SW_MAXIMIZE); break;
    case 2: PostMessageW(h, WM_CLOSE, 0, 0); break;
    default: break;
  }
}

uint32_t fl_win_accent_color(void) {
  DWORD v = 0, size = sizeof(v);
  if (RegGetValueW(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\DWM", L"AccentColor", RRF_RT_REG_DWORD, nullptr, &v,
                   &size) == ERROR_SUCCESS) {
    // ABGR -> RGB
    uint32_t r = v & 0xFF, g = (v >> 8) & 0xFF, b = (v >> 16) & 0xFF;
    return (r << 16) | (g << 8) | b | 0x01000000u;  // bit 24 = válido
  }
  // Sem o valor no registro (ex.: Windows 10 antigo): cor de colorização do DWM (ARGB).
  DWORD argb = 0;
  BOOL opaque = FALSE;
  if (SUCCEEDED(DwmGetColorizationColor(&argb, &opaque))) return (argb & 0xFFFFFFu) | 0x01000000u;
  return 0;
}

}  // extern "C"

#else  // !_WIN32

extern "C" {
int32_t fl_win_build(void) { return 0; }
int fl_win_chrome_attach(void*) { return 0; }
int fl_win_chrome_backdrop(void*, int32_t, int32_t) { return 0; }
void fl_win_chrome_set_maxbutton(void*, int32_t, int32_t, int32_t, int32_t) {}
int32_t fl_win_chrome_state(void*) { return 0; }
void fl_win_chrome_command(void*, int32_t) {}
uint32_t fl_win_accent_color(void) { return 0; }
}

#endif
