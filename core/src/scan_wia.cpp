// Driver WIA nativo (Windows), sem .NET.
//
// Lógica portada do NAPS2 (GPL-2.0+, WiaScanDriver.cs) e do NAPS2.Wia (MIT,
// Copyright (c) 2020 Ben Olden-Cooligan, github.com/cyanfish/naps2-wia):
//  * WIA 2.0 primeiro; se o driver responder E_INVALIDARG, tenta o WIA 1.0;
//  * cada propriedade é gravada separadamente e recusas são ignoradas;
//  * dpi = valor aceito mais próximo (lista ou faixa com passo);
//  * área = tamanho do papel limitado à área máxima do scanner;
//  * erros do WIA traduzidos; 0x00210001 = "não há mais páginas";
//  * no WIA 1.0 o BMP é montado a partir das faixas (o WIA não manda o
//    cabeçalho de arquivo) e o alimentador é lido até PAPER_EMPTY.
// As interfaces do WIA 2.0 não estão nos cabeçalhos do MinGW: declaradas aqui
// na mesma ordem do wia_lh.h do Windows SDK.
#ifdef _WIN32
#include <windows.h>
#include <objbase.h>
#include <oleauto.h>
#include <shlwapi.h>
#include <wia.h>

#include <algorithm>
#include <cmath>
#include <cstring>
#include <string>
#include <vector>

#include "common.hpp"
#include "scan.hpp"

namespace fl::scan {
namespace {

// ------------------------------------------------------------- GUIDs e tipos

const CLSID kCLSID_WiaDevMgr2 = {0xB6C292BC, 0x7C88, 0x41ee, {0x8B, 0x54, 0x8E, 0xC9, 0x26, 0x17, 0xE5, 0x99}};
const IID kIID_IWiaDevMgr2 = {0x79C07CF1, 0xCBDD, 0x41ee, {0x8E, 0xC3, 0xF0, 0x00, 0x80, 0xCA, 0xDA, 0x7A}};
const IID kIID_IWiaTransfer = {0xc39d6942, 0x2f4e, 0x4d04, {0x92, 0xfe, 0x4e, 0xf4, 0xd3, 0xa1, 0xde, 0x5a}};
const IID kIID_IWiaTransferCallback = {0x27d4eaaf, 0x28a6, 0x4ca5, {0x9a, 0xab, 0xe6, 0x78, 0x16, 0x8b, 0x95, 0x27}};
const IID kIID_IWiaPropertyStorage = {0x98B5E8A0, 0x29CC, 0x491a, {0xAA, 0xC0, 0xE6, 0xDB, 0x4F, 0xDC, 0xCE, 0xB6}};
const CLSID kCLSID_WiaDevMgr = {0xa1f4e726, 0x8cf1, 0x11d1, {0xbf, 0x92, 0x00, 0x60, 0x08, 0x1e, 0xd8, 0x11}};
const IID kIID_IWiaDevMgr = {0x5eb2502a, 0x8cf1, 0x11d1, {0xbf, 0x92, 0x00, 0x60, 0x08, 0x1e, 0xd8, 0x11}};
const IID kIID_IWiaDataTransfer = {0xa6cef998, 0xa5b0, 0x11d2, {0xa0, 0x8f, 0x00, 0xc0, 0x4f, 0x72, 0xdc, 0x3c}};
const IID kIID_IWiaDataCallback = {0xa558a866, 0xa5b0, 0x11d2, {0xa0, 0x8f, 0x00, 0xc0, 0x4f, 0x72, 0xdc, 0x3c}};
const GUID kWiaImgFmt_BMP = {0xb96b3cab, 0x0728, 0x11d3, {0x9d, 0x7b, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e}};

struct WiaTransferParams2 {
  LONG lMessage;
  LONG lPercentComplete;
  ULONG64 ulTransferredBytes;
  HRESULT hrErrorStatus;
};

struct IWiaItem2X;
struct IEnumWiaItem2X : public IUnknown {
  virtual HRESULT STDMETHODCALLTYPE Next(ULONG cElt, IWiaItem2X** ppItem, ULONG* fetched) = 0;
  virtual HRESULT STDMETHODCALLTYPE Skip(ULONG cElt) = 0;
  virtual HRESULT STDMETHODCALLTYPE Reset() = 0;
  virtual HRESULT STDMETHODCALLTYPE Clone(IEnumWiaItem2X** pp) = 0;
  virtual HRESULT STDMETHODCALLTYPE GetCount(ULONG* n) = 0;
};
struct IWiaItem2X : public IUnknown {
  virtual HRESULT STDMETHODCALLTYPE CreateChildItem(LONG, LONG, BSTR, IWiaItem2X**) = 0;
  virtual HRESULT STDMETHODCALLTYPE DeleteItem(LONG) = 0;
  virtual HRESULT STDMETHODCALLTYPE EnumChildItems(const GUID* category, IEnumWiaItem2X** pp) = 0;
  virtual HRESULT STDMETHODCALLTYPE FindItemByName(LONG, BSTR, IWiaItem2X**) = 0;
  virtual HRESULT STDMETHODCALLTYPE GetItemCategory(GUID*) = 0;
  virtual HRESULT STDMETHODCALLTYPE GetItemType(LONG*) = 0;
};
struct IWiaTransferCallbackX : public IUnknown {
  virtual HRESULT STDMETHODCALLTYPE TransferCallback(LONG lFlags, WiaTransferParams2* p) = 0;
  virtual HRESULT STDMETHODCALLTYPE GetNextStream(LONG lFlags, BSTR name, BSTR fullName, IStream** pp) = 0;
};
struct IWiaTransferX : public IUnknown {
  virtual HRESULT STDMETHODCALLTYPE Download(LONG lFlags, IWiaTransferCallbackX* cb) = 0;
  virtual HRESULT STDMETHODCALLTYPE Upload(LONG lFlags, IStream* src, IWiaTransferCallbackX* cb) = 0;
  virtual HRESULT STDMETHODCALLTYPE Cancel() = 0;
};
struct IWiaDevMgr2X : public IUnknown {
  virtual HRESULT STDMETHODCALLTYPE EnumDeviceInfo(LONG lFlags, IEnumWIA_DEV_INFO** pp) = 0;
  virtual HRESULT STDMETHODCALLTYPE CreateDevice(LONG lFlags, BSTR id, IWiaItem2X** root) = 0;
};

template <class T>
struct Com {
  T* p = nullptr;
  Com() = default;
  Com(const Com&) = delete;
  Com& operator=(const Com&) = delete;
  Com(Com&& o) noexcept : p(o.p) { o.p = nullptr; }
  ~Com() { reset(); }
  void reset() {
    if (p) p->Release();
    p = nullptr;
  }
  T** out() {
    reset();
    return &p;
  }
  T* operator->() const { return p; }
  explicit operator bool() const { return p != nullptr; }
};

struct Bstr {
  BSTR b;
  explicit Bstr(const std::wstring& s) : b(SysAllocString(s.c_str())) {}
  ~Bstr() { SysFreeString(b); }
};

// ------------------------------------------------------------- propriedades

enum : PROPID {
  DIP_DEV_ID = 2,
  DIP_DEV_TYPE = 5,
  DIP_DEV_NAME = 7,
  DPS_HORIZONTAL_BED_SIZE = 3074,
  DPS_VERTICAL_BED_SIZE = 3075,
  DPS_HORIZONTAL_SHEET_FEED_SIZE = 3076,
  DPS_VERTICAL_SHEET_FEED_SIZE = 3077,
  DPS_DOCUMENT_HANDLING_CAPABILITIES = 3086,
  DPS_DOCUMENT_HANDLING_SELECT = 3088,  // = IPS_DOCUMENT_HANDLING_SELECT no WIA 2.0
  DPS_PAGES = 3096,                     // = IPS_PAGES no WIA 2.0
  IPA_ITEM_NAME = 4098,
  IPA_DATATYPE = 4103,
  IPA_FORMAT = 4106,
  IPA_TYMED = 4108,
  IPS_XRES = 6147,
  IPS_YRES = 6148,
  IPS_XPOS = 6149,
  IPS_YPOS = 6150,
  IPS_XEXTENT = 6151,
  IPS_YEXTENT = 6152,
  IPS_MAX_HORIZONTAL_SIZE = 6165,
  IPS_MAX_VERTICAL_SIZE = 6166,
};
enum : LONG { H_FEEDER = 1, H_FLATBED = 2, H_DUPLEX = 4, H_FRONT_ONLY = 32 };

PROPSPEC spec(PROPID id) {
  PROPSPEC s;
  s.ulKind = PRSPEC_PROPID;
  s.propid = id;
  return s;
}

bool get_int(IWiaPropertyStorage* st, PROPID id, LONG& v) {
  PROPSPEC s = spec(id);
  PROPVARIANT pv;
  PropVariantInit(&pv);
  bool ok = SUCCEEDED(st->ReadMultiple(1, &s, &pv)) && (pv.vt == VT_I4 || pv.vt == VT_UI4 || pv.vt == VT_INT);
  if (ok) v = pv.lVal;
  PropVariantClear(&pv);
  return ok;
}

std::string get_str(IWiaPropertyStorage* st, PROPID id) {
  PROPSPEC s = spec(id);
  PROPVARIANT pv;
  PropVariantInit(&pv);
  std::string r;
  if (SUCCEEDED(st->ReadMultiple(1, &s, &pv))) {
    if (pv.vt == VT_BSTR && pv.bstrVal) r = fl::narrow(pv.bstrVal);
    else if (pv.vt == VT_LPWSTR && pv.pwszVal) r = fl::narrow(pv.pwszVal);
  }
  PropVariantClear(&pv);
  return r;
}

bool set_int(IWiaPropertyStorage* st, PROPID id, LONG v) {
  PROPSPEC s = spec(id);
  PROPVARIANT pv;
  PropVariantInit(&pv);
  pv.vt = VT_I4;
  pv.lVal = v;
  return SUCCEEDED(st->WriteMultiple(1, &s, &pv, IPA_ITEM_NAME));
}

// NAPS2 SetPropertyClosest: escolhe o valor aceito mais próximo.
LONG set_closest(IWiaPropertyStorage* st, PROPID id, LONG want) {
  PROPSPEC s = spec(id);
  ULONG flags = 0;
  PROPVARIANT valid;
  PropVariantInit(&valid);
  LONG v = want;
  if (SUCCEEDED(st->GetPropertyAttributes(1, &s, &flags, &valid))) {
    if ((flags & WIA_PROP_LIST) && valid.vt == (VT_VECTOR | VT_I4) && valid.cal.cElems > WIA_LIST_VALUES) {
      LONG best = valid.cal.pElems[WIA_LIST_VALUES];
      for (ULONG k = WIA_LIST_VALUES; k < valid.cal.cElems; ++k)
        if (std::labs(valid.cal.pElems[k] - want) < std::labs(best - want)) best = valid.cal.pElems[k];
      v = best;
    } else if ((flags & WIA_PROP_RANGE) && valid.vt == (VT_VECTOR | VT_I4) && valid.cal.cElems > WIA_RANGE_STEP) {
      LONG mn = valid.cal.pElems[WIA_RANGE_MIN], mx = valid.cal.pElems[WIA_RANGE_MAX],
           step = valid.cal.pElems[WIA_RANGE_STEP];
      v = std::clamp(want, mn, mx);
      if (step > 0) v -= (v - mn) % step;
    }
  }
  PropVariantClear(&valid);
  set_int(st, id, v);
  return v;
}

Com<IWiaPropertyStorage> props_of(IUnknown* u) {
  Com<IWiaPropertyStorage> st;
  if (u) u->QueryInterface(kIID_IWiaPropertyStorage, (void**)st.out());
  return st;
}

// ------------------------------------------------------------------- erros

int map_hr(HRESULT hr) {
  switch ((uint32_t)hr) {
    case 0x80210003: return fail(FL_SCAN_FEEDER_EMPTY, "Não há papel no alimentador.");
    case 0x80210002: return fail(FL_SCAN_PAPER_JAM, "Papel preso no scanner.");
    case 0x80210005: return fail(FL_SCAN_OFFLINE, "O scanner está desligado ou desconectado.");
    case 0x80210006: return fail(FL_SCAN_BUSY, "O scanner está ocupado (outro programa pode estar usando-o).");
    case 0x80210007: return fail(FL_SCAN_WARMING_UP, "O scanner está aquecendo. Tente de novo em alguns segundos.");
    case 0x8021000A: return fail(FL_SCAN_COMMUNICATION, "Falha de comunicação com o scanner.");
    case 0x80210015: return fail(FL_SCAN_NOT_FOUND, "Scanner não encontrado. Verifique se está ligado e conectado.");
    case 0x80210016: return fail(FL_SCAN_COVER_OPEN, "A tampa do scanner está aberta.");
    case 0x80210017: return fail(FL_SCAN_FAILED, "A lâmpada do scanner está desligada.");
    case 0x8021000D: return fail(FL_SCAN_BUSY, "O scanner está bloqueado por outro programa.");
    case 0x8021000C: return fail(FL_SCAN_FAILED, "O scanner recusou as configurações escolhidas.");
    default: break;
  }
  char buf[16];
  snprintf(buf, sizeof buf, "0x%08lX", (unsigned long)(uint32_t)hr);
  return fail(FL_SCAN_FAILED, std::string("Erro do scanner (WIA ") + buf + ").");
}

// "No friendly name" → nome genérico, como no NAPS2.
std::string friendly(const std::string& n) {
  return (n.empty() || fl::lower(n) == "no friendly name") ? "Scanner desconhecido" : n;
}

bool is_scanner(IWiaPropertyStorage* st) {
  LONG t = 0;
  return !get_int(st, DIP_DEV_TYPE, t) || HIWORD(t) == 1;  // StiDeviceTypeScanner
}

struct DevInfo {
  std::string id, name;
};

template <class Mgr>
std::vector<DevInfo> list(Mgr* mgr) {
  std::vector<DevInfo> out;
  Com<IEnumWIA_DEV_INFO> e;
  if (FAILED(mgr->EnumDeviceInfo(WIA_DEVINFO_ENUM_LOCAL, e.out())) || !e) return out;
  for (;;) {
    IWiaPropertyStorage* st = nullptr;
    ULONG got = 0;
    if (e->Next(1, &st, &got) != S_OK || got != 1 || !st) break;
    if (is_scanner(st)) out.push_back({get_str(st, DIP_DEV_ID), friendly(get_str(st, DIP_DEV_NAME))});
    st->Release();
  }
  return out;
}

// O perfil guarda o nome (vindo do NAPS2) ou o id; aceita os dois.
bool pick(const std::vector<DevInfo>& devs, const std::string& want, DevInfo& out) {
  if (devs.empty()) return false;
  if (want.empty()) {
    out = devs[0];
    return true;
  }
  std::string w = fl::lower(want);
  for (auto& d : devs)
    if (fl::lower(d.id) == w || fl::lower(d.name) == w) return out = d, true;
  for (auto& d : devs)
    if (fl::lower(d.name).find(w) != std::string::npos || w.find(fl::lower(d.name)) != std::string::npos)
      return out = d, true;
  return false;
}

struct ComInit {
  bool owns;
  ComInit() {
    HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    owns = SUCCEEDED(hr);  // RPC_E_CHANGED_MODE: a thread já tem COM; segue assim
  }
  ~ComInit() {
    if (owns) CoUninitialize();
  }
};

std::string read_stream(IStream* s) {
  std::string out;
  STATSTG st{};
  if (SUCCEEDED(s->Stat(&st, STATFLAG_NONAME)) && st.cbSize.QuadPart > 0 &&
      st.cbSize.QuadPart < (ULONGLONG)2 * 1024 * 1024 * 1024)
    out.reserve((size_t)st.cbSize.QuadPart);
  LARGE_INTEGER zero{};
  s->Seek(zero, STREAM_SEEK_SET, nullptr);
  char buf[1 << 16];
  for (;;) {
    ULONG n = 0;
    HRESULT hr = s->Read(buf, sizeof buf, &n);
    if (n) out.append(buf, n);
    if (FAILED(hr) || n == 0) break;
  }
  return out;
}

// ---------------------------------------------------------- configuração comum

struct Choice {
  bool flatbed = true, duplex = false;
};

int choose_source(const std::string& source, LONG caps, Choice& c) {
  bool sup_flat = caps & H_FLATBED, sup_feed = caps & H_FEEDER, sup_dup = caps & H_DUPLEX;
  std::string s = fl::lower(source);
  if (s == "auto" || s.empty()) {
    c.flatbed = sup_flat || !sup_feed;  // NAPS2: mesa, se houver
  } else if (s == "glass") {
    c.flatbed = true;
  } else {
    c.flatbed = false;
    c.duplex = s == "duplex";
    if (!sup_feed && caps != 0) return fail(FL_SCAN_NO_FEEDER, "Este scanner não tem alimentador de folhas.");
    if (c.duplex && !sup_dup && caps != 0) return fail(FL_SCAN_NO_DUPLEX, "Este scanner não digitaliza frente e verso.");
  }
  return 0;
}

LONG datatype(const std::string& b) {
  std::string s = fl::lower(b);
  return s == "bw" ? 0 : s == "gray" ? 2 : 3;
}

// Cor, dpi e área no item (WIA 1 e 2). `max_w/max_h` em milésimos de polegada.
void configure_image(IWiaPropertyStorage* it, const FlScanRequest& r, LONG max_w, LONG max_h) {
  set_int(it, IPA_DATATYPE, datatype(r.bitdepth));
  LONG want = r.dpi > 0 ? r.dpi : 300;
  LONG xr = set_closest(it, IPS_XRES, want);
  LONG yr = set_closest(it, IPS_YRES, want);
  PaperSize ps = paper_size(r.pagesize);
  LONG pw = ps.w ? ps.w : max_w, ph = ps.h ? ps.h : max_h;
  if (pw <= 0 || ph <= 0) return;  // sem tamanho: o driver usa o padrão dele
  LONG w = pw * xr / 1000, h = ph * yr / 1000;
  if (max_w > 0) w = std::min(w, max_w * xr / 1000);
  if (max_h > 0) h = std::min(h, max_h * yr / 1000);
  set_int(it, IPS_XPOS, 0);
  set_int(it, IPS_YPOS, 0);
  set_int(it, IPS_XEXTENT, w);
  set_int(it, IPS_YEXTENT, h);
}

// ------------------------------------------------------------------ WIA 2.0

class Callback2 final : public IWiaTransferCallbackX {
 public:
  Callback2(Sink& sink, bool feeder) : sink_(sink), feeder_(feeder) {}
  HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** pp) override {
    if (riid == IID_IUnknown || riid == kIID_IWiaTransferCallback) {
      *pp = static_cast<IWiaTransferCallbackX*>(this);
      AddRef();
      return S_OK;
    }
    *pp = nullptr;
    return E_NOINTERFACE;
  }
  ULONG STDMETHODCALLTYPE AddRef() override { return InterlockedIncrement(&ref_); }
  ULONG STDMETHODCALLTYPE Release() override { return InterlockedDecrement(&ref_); }  // na pilha

  HRESULT STDMETHODCALLTYPE TransferCallback(LONG, WiaTransferParams2* p) override {
    if (!p) return S_OK;
    switch (p->lMessage) {
      case 1:  // WIA_TRANSFER_MSG_STATUS
        sink_.progress(p->lPercentComplete / 100.f);
        break;
      case 2: {  // END_OF_STREAM
        IStream* s = streams_.empty() ? nullptr : streams_.front();
        if (s) {
          streams_.erase(streams_.begin());
          if (!sink_.cancelled()) {
            std::string bytes = read_stream(s);
            if (!bytes.empty()) {
              ++pages;
              sink_.page(std::move(bytes), 0);
              if (feeder_) sink_.page_start();  // pode haver outra folha
            }
          }
          s->Release();
        }
        break;
      }
      default:
        break;
    }
    return sink_.cancelled() ? S_FALSE : S_OK;
  }
  HRESULT STDMETHODCALLTYPE GetNextStream(LONG, BSTR, BSTR, IStream** pp) override {
    IStream* s = SHCreateMemStream(nullptr, 0);
    if (!s) return E_OUTOFMEMORY;
    s->AddRef();
    streams_.push_back(s);
    *pp = s;
    return S_OK;
  }
  ~Callback2() {
    for (IStream* s : streams_) s->Release();
  }
  int pages = 0;

 private:
  Sink& sink_;
  bool feeder_;
  LONG ref_ = 1;
  std::vector<IStream*> streams_;
};

int scan2(const FlScanRequest& r, Sink& sink, bool& try_wia1) {
  try_wia1 = false;
  Com<IWiaDevMgr2X> mgr;
  if (FAILED(CoCreateInstance(kCLSID_WiaDevMgr2, nullptr, CLSCTX_LOCAL_SERVER, kIID_IWiaDevMgr2, (void**)mgr.out()))) {
    try_wia1 = true;  // Windows sem WIA 2.0
    return FL_SCAN_UNAVAILABLE;
  }
  DevInfo dev;
  if (!pick(list(mgr.p), r.device, dev)) return fail(FL_SCAN_NOT_FOUND, "Scanner não encontrado. Verifique se está ligado e conectado.");
  Com<IWiaItem2X> root;
  Bstr id(fl::widen(dev.id));
  HRESULT hr = mgr->CreateDevice(0, id.b, root.out());
  if (FAILED(hr)) return map_hr(hr);
  auto rp = props_of(root.p);
  LONG caps = 0;
  if (rp) get_int(rp.p, DPS_DOCUMENT_HANDLING_CAPABILITIES, caps);
  Choice c;
  if (int e = choose_source(r.source, caps, c)) return e;

  // filhos "Flatbed" / "Feeder"
  Com<IWiaItem2X> item;
  {
    Com<IEnumWiaItem2X> e;
    if (SUCCEEDED(root->EnumChildItems(nullptr, e.out())) && e) {
      const char* want = c.flatbed ? "flatbed" : "feeder";
      for (;;) {
        IWiaItem2X* child = nullptr;
        ULONG got = 0;
        if (e->Next(1, &child, &got) != S_OK || got != 1 || !child) break;
        auto cp = props_of(child);
        bool match = cp && fl::lower(get_str(cp.p, IPA_ITEM_NAME)) == want;
        if (!item || match) {
          if (match || !item) {
            item.reset();
            item.p = child;
            child = nullptr;
          }
        }
        if (child) child->Release();
        if (match) break;
      }
    }
  }
  if (!item) return fail(FL_SCAN_FAILED, "O scanner não informou a mesa nem o alimentador.");
  auto ip = props_of(item.p);
  if (ip) {
    if (!c.flatbed) {
      set_int(ip.p, DPS_PAGES, 0);  // todas as folhas
      set_int(ip.p, DPS_DOCUMENT_HANDLING_SELECT, c.duplex ? H_DUPLEX : H_FRONT_ONLY);
    }
    LONG mw = 0, mh = 0;
    get_int(ip.p, IPS_MAX_HORIZONTAL_SIZE, mw);
    get_int(ip.p, IPS_MAX_VERTICAL_SIZE, mh);
    configure_image(ip.p, r, mw, mh);
  }
  Com<IWiaTransferX> tr;
  if (FAILED(item->QueryInterface(kIID_IWiaTransfer, (void**)tr.out())) || !tr)
    return fail(FL_SCAN_FAILED, "O scanner não aceitou a transferência.");
  Callback2 cb(sink, !c.flatbed);
  sink.page_start();
  hr = tr->Download(0, &cb);
  if (hr == S_FALSE || sink.cancelled()) return 0;          // cancelado
  if ((uint32_t)hr == 0x00210001) hr = S_OK;                // "não há mais páginas" (não documentado)
  if (hr == E_INVALIDARG && cb.pages == 0) {
    try_wia1 = true;  // NAPS2: alguns drivers só funcionam pelo WIA 1.0
    return map_hr(hr);
  }
  if (FAILED(hr)) {
    if ((uint32_t)hr == 0x80210003 && cb.pages > 0) return 0;  // acabou o papel depois de ler
    return map_hr(hr);
  }
  if (cb.pages == 0 && !c.flatbed) return fail(FL_SCAN_FEEDER_EMPTY, "Não há papel no alimentador.");
  return 0;
}

// ------------------------------------------------------------------ WIA 1.0

class Callback1 final : public IWiaDataCallback {
 public:
  Callback1(Sink& sink) : sink_(sink) {}
  HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** pp) override {
    if (riid == IID_IUnknown || riid == kIID_IWiaDataCallback) {
      *pp = static_cast<IWiaDataCallback*>(this);
      AddRef();
      return S_OK;
    }
    *pp = nullptr;
    return E_NOINTERFACE;
  }
  ULONG STDMETHODCALLTYPE AddRef() override { return InterlockedIncrement(&ref_); }
  ULONG STDMETHODCALLTYPE Release() override { return InterlockedDecrement(&ref_); }

  HRESULT STDMETHODCALLTYPE BandedDataCallback(LONG msg, LONG, LONG pct, LONG offset, LONG len, LONG, LONG,
                                               BYTE* buf) override {
    switch (msg) {
      case 0x0002:  // IT_MSG_DATA
        if (buf && len > 0) {
          if (data_.empty()) data_.assign(14, '\0');  // cabeçalho de arquivo, preenchido no fim
          (void)offset;  // como no NAPS2: as faixas chegam em ordem e são acrescentadas
          data_.append((const char*)buf, (size_t)len);
        }
        sink_.progress(pct / 100.f);
        break;
      case 0x0003:  // STATUS
        sink_.progress(pct / 100.f);
        break;
      case 0x0005:  // NEW_PAGE
      case 0x0004:  // TERMINATION
        flush();
        break;
      default:
        break;
    }
    return sink_.cancelled() ? S_FALSE : S_OK;
  }
  int pages = 0;

 private:
  void flush() {
    if (data_.size() <= 14 + 40) {
      data_.clear();
      return;
    }
    uint8_t* p = (uint8_t*)data_.data();
    uint32_t bi = 0;
    memcpy(&bi, p + 14, 4);
    int32_t w = 0, h = 0;
    uint16_t bpp = 0;
    uint32_t comp = 0, clr = 0;
    memcpy(&w, p + 18, 4);
    memcpy(&h, p + 22, 4);
    memcpy(&bpp, p + 28, 2);
    memcpy(&comp, p + 30, 4);
    memcpy(&clr, p + 46, 4);
    uint32_t pal = bpp <= 8 ? (clr ? clr : (1u << bpp)) * 4 : 0;
    if (comp == 3 && bi == 40) pal += 12;  // máscaras BI_BITFIELDS
    uint32_t off = 14 + bi + pal;
    if (h == 0 && w > 0 && bpp > 0) {
      // altura desconhecida no início (alimentador): calcula pelos dados recebidos
      size_t stride = (((size_t)w * bpp + 31) / 32) * 4;
      if (data_.size() > off) h = -(int32_t)((data_.size() - off) / stride);
      memcpy(p + 22, &h, 4);
    }
    p[0] = 'B';
    p[1] = 'M';
    uint32_t size = (uint32_t)data_.size();
    memcpy(p + 2, &size, 4);
    memcpy(p + 10, &off, 4);
    ++pages;
    sink_.page(std::move(data_), 0);
    data_.clear();
  }
  Sink& sink_;
  LONG ref_ = 1;
  std::string data_;
};

int scan1(const FlScanRequest& r, Sink& sink) {
  Com<IWiaDevMgr> mgr;
  if (FAILED(CoCreateInstance(kCLSID_WiaDevMgr, nullptr, CLSCTX_LOCAL_SERVER, kIID_IWiaDevMgr, (void**)mgr.out())))
    return fail(FL_SCAN_UNAVAILABLE, "O serviço de digitalização do Windows (WIA) não está disponível.");
  DevInfo dev;
  if (!pick(list(mgr.p), r.device, dev)) return fail(FL_SCAN_NOT_FOUND, "Scanner não encontrado. Verifique se está ligado e conectado.");
  Com<IWiaItem> root;
  Bstr id(fl::widen(dev.id));
  HRESULT hr = mgr->CreateDevice(id.b, root.out());
  if (FAILED(hr)) return map_hr(hr);
  auto rp = props_of(root.p);
  LONG caps = 0;
  if (rp) get_int(rp.p, DPS_DOCUMENT_HANDLING_CAPABILITIES, caps);
  Choice c;
  if (int e = choose_source(r.source, caps, c)) return e;
  LONG mw = 0, mh = 0;
  if (rp) {
    if (!c.flatbed) set_int(rp.p, DPS_PAGES, 1);  // NAPS2: 1 por chamada, repetida até PAPER_EMPTY
    set_int(rp.p, DPS_DOCUMENT_HANDLING_SELECT, c.flatbed ? H_FLATBED : (c.duplex ? H_FEEDER | H_DUPLEX : H_FEEDER));
    get_int(rp.p, c.flatbed ? DPS_HORIZONTAL_BED_SIZE : DPS_HORIZONTAL_SHEET_FEED_SIZE, mw);
    get_int(rp.p, c.flatbed ? DPS_VERTICAL_BED_SIZE : DPS_VERTICAL_SHEET_FEED_SIZE, mh);
  }
  // No WIA 1.0 a raiz tem um único filho, "Scan".
  Com<IWiaItem> item;
  {
    Com<IEnumWiaItem> e;
    if (SUCCEEDED(root->EnumChildItems(e.out())) && e) {
      ULONG got = 0;
      e->Next(1, item.out(), &got);
    }
  }
  if (!item) return fail(FL_SCAN_FAILED, "O scanner não informou a área de digitalização.");
  auto ip = props_of(item.p);
  if (!ip) return fail(FL_SCAN_FAILED, "O scanner não aceitou as configurações.");
  configure_image(ip.p, r, mw, mh);
  {
    PROPSPEC s[2] = {spec(IPA_FORMAT), spec(IPA_TYMED)};
    PROPVARIANT v[2];
    PropVariantInit(&v[0]);
    PropVariantInit(&v[1]);
    GUID fmt = kWiaImgFmt_BMP;
    v[0].vt = VT_CLSID;
    v[0].puuid = &fmt;
    v[1].vt = VT_I4;
    v[1].lVal = TYMED_CALLBACK;
    ip->WriteMultiple(2, s, v, IPA_ITEM_NAME);
  }
  Com<IWiaDataTransfer> tr;
  if (FAILED(item->QueryInterface(kIID_IWiaDataTransfer, (void**)tr.out())) || !tr)
    return fail(FL_SCAN_FAILED, "O scanner não aceitou a transferência.");
  Callback1 cb(sink);
  WIA_DATA_TRANSFER_INFO info{};
  info.ulSize = sizeof info;
  info.ulBufferSize = 131072 * 2;
  info.bDoubleBuffer = TRUE;
  for (int round = 0;; ++round) {
    if (sink.cancelled()) return 0;
    sink.page_start();
    hr = tr->idtGetBandedData(&info, &cb);
    if (hr == S_FALSE || sink.cancelled()) return 0;
    if ((uint32_t)hr == 0x00210001) hr = S_OK;
    if ((uint32_t)hr == 0x80210003) {  // PAPER_EMPTY
      if (cb.pages > 0 || c.flatbed) return 0;
      return map_hr(hr);
    }
    if (FAILED(hr)) return cb.pages > 0 && round > 0 ? 0 : map_hr(hr);
    if (c.flatbed) return 0;
  }
}

}  // namespace

int wia_scan(const FlScanRequest& r, Sink& sink) {
  ComInit com;
  bool try1 = false;
  int rc = scan2(r, sink, try1);
  if (try1 && !sink.cancelled()) rc = scan1(r, sink);
  return rc;
}

std::string wia_devices(bool& ok) {
  ComInit com;
  ok = false;
  std::vector<DevInfo> devs;
  Com<IWiaDevMgr2X> mgr2;
  if (SUCCEEDED(CoCreateInstance(kCLSID_WiaDevMgr2, nullptr, CLSCTX_LOCAL_SERVER, kIID_IWiaDevMgr2, (void**)mgr2.out()))) {
    devs = list(mgr2.p);
    ok = true;
  } else {
    Com<IWiaDevMgr> mgr;
    if (SUCCEEDED(CoCreateInstance(kCLSID_WiaDevMgr, nullptr, CLSCTX_LOCAL_SERVER, kIID_IWiaDevMgr, (void**)mgr.out()))) {
      devs = list(mgr.p);
      ok = true;
    }
  }
  if (!ok) {
    fl::set_error("O serviço de digitalização do Windows (WIA) não está disponível.");
    return {};
  }
  std::string s;
  for (auto& d : devs) s += d.id + "\t" + d.name + "\n";
  return s;
}

}  // namespace fl::scan
#endif  // _WIN32
