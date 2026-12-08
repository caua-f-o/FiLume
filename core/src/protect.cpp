// Proteger PDF (qpdf): criptografa com senha para abrir e/ou senha de
// permissões (AES-256 R6, AES-128 R4 ou RC4-128 R3), lê o estado de segurança
// e remove a proteção — esta só com a senha de permissões quando há restrições.

#include <cstdio>
#include <memory>
#include <string>
#include <vector>

#include <qpdf/QPDF.hh>
#include <qpdf/QPDFExc.hh>
#include <qpdf/QPDFObjectHandle.hh>
#include <qpdf/QPDFWriter.hh>
#include <qpdf/QUtil.hh>

#include "common.hpp"
#include "filume_core.h"
#include "pdfx.hpp"

namespace {

using fl::pdfx::remove_path;
using fl::pdfx::rename_path;

struct Reporter : QPDFWriter::ProgressReporter {
  FlCompressProgress cb;
  void* user;
  Reporter(FlCompressProgress c, void* u) : cb(c), user(u) {}
  void reportProgress(int pct) override {
    if (cb) cb(user, 0.1f + 0.9f * pct / 100.f, 3, pct, 100);
  }
};

struct PasswordError {};

bool is_ascii(const std::string& s) {
  for (unsigned char c : s)
    if (c >= 0x80) return false;
  return true;
}

// Abre o PDF. Senhas não ASCII também são tentadas nas codificações antigas
// (PDFDocEncoding, WinAnsi, MacRoman) usadas por PDFs R2–R4.
std::unique_ptr<QPDF> open_pdf(const char* path, const std::string& pw) {
  std::vector<std::string> tries{pw};
  if (!is_ascii(pw)) {
    std::string t;
    if (QUtil::utf8_to_pdf_doc(pw, t)) tries.push_back(t);
    if (QUtil::utf8_to_win_ansi(pw, t)) tries.push_back(t);
    if (QUtil::utf8_to_mac_roman(pw, t)) tries.push_back(t);
  }
  for (size_t i = 0; i < tries.size(); ++i) {
    auto q = std::make_unique<QPDF>();
    q->setSuppressWarnings(true);
    try {
      q->processFile(path, tries[i].c_str());
      fl::sanitize_page_tree(*q);
      return q;
    } catch (QPDFExc& x) {
      if (x.getErrorCode() != qpdf_e_password) throw;
    }
  }
  throw PasswordError{};
}

FlPermissions read_perms(QPDF& q) {
  FlPermissions p{};
  p.print = q.allowPrintHighRes() ? FL_PRINT_HIGH : q.allowPrintLowRes() ? FL_PRINT_LOW : FL_PRINT_NONE;
  p.copy = q.allowExtractAll();
  p.modify = q.allowModifyOther();
  p.annotate = q.allowModifyAnnotation();
  p.fill_forms = q.allowModifyForm();
  p.assemble = q.allowModifyAssembly();
  p.accessibility = q.allowAccessibility();
  return p;
}

bool restricted(const FlPermissions& p) {
  return p.print != FL_PRINT_HIGH || !p.copy || !p.modify || !p.annotate || !p.fill_forms || !p.assemble ||
         !p.accessibility;
}

bool commit(const std::string& tmp, const char* out) {
  remove_path(out);
  if (rename_path(tmp, out)) return true;
  std::vector<uint8_t> bytes;
  bool ok = fl::read_file(tmp, bytes) && fl::write_file(out, bytes.data(), bytes.size());
  remove_path(tmp);
  return ok;
}

// Abre a origem e confere se a proteção atual pode ser alterada.
std::unique_ptr<QPDF> open_for_change(const char* in, const char* password) {
  auto q = open_pdf(in, password ? password : "");
  if (q->isEncrypted() && !q->ownerPasswordMatched() && restricted(read_perms(*q))) {
    fl::set_error("Este PDF tem restrições: informe a senha de permissões para alterar a proteção");
    return nullptr;
  }
  return q;
}

template <class F>
int guarded(const std::string& tmp, F&& f) {
  try {
    return f();
  } catch (PasswordError&) {
    remove_path(tmp);
    fl::set_error("senha");
    return 0;
  } catch (QPDFExc& x) {
    remove_path(tmp);
    fl::set_error("Não foi possível ler o PDF (" + x.getMessageDetail() + ")");
    return 0;
  } catch (std::exception& x) {
    remove_path(tmp);
    fl::set_error(std::string("Falha ao gravar o PDF (") + x.what() + ")");
    return 0;
  }
}

}  // namespace

extern "C" int fl_pdf_security_info(const char* in, const char* password, FlSecurityInfo* out) {
  fl::clear_error();
  if (!in || !out) {
    fl::set_error("Parâmetros inválidos");
    return 0;
  }
  return guarded(std::string(), [&]() {
    FlSecurityInfo s{};
    std::unique_ptr<QPDF> q;
    try {
      q = open_pdf(in, "");
    } catch (PasswordError&) {
      s.needs_password = 1;
      if (!password || !*password) throw;
      q = open_pdf(in, password);
    }
    s.pages = (int32_t)q->getAllPages().size();
    int R = 0, P = 0, V = 0;
    QPDF::encryption_method_e sm, strm, fm;
    if (q->isEncrypted(R, P, V, sm, strm, fm)) {
      s.encrypted = 1;
      s.revision = R;
      QPDFObjectHandle enc = q->getTrailer().getKey("/Encrypt");
      int bits = 40;
      if (enc.isDictionary() && enc.getKey("/Length").isInteger()) bits = enc.getKey("/Length").getIntValueAsInt();
      if (V >= 5) {
        s.algorithm = FL_CRYPT_AES256;
        bits = 256;
      } else if (sm == QPDF::e_aes) {
        s.algorithm = FL_CRYPT_AES128;
        bits = 128;
      } else {
        s.algorithm = bits >= 128 ? FL_CRYPT_RC4_128 : FL_CRYPT_OTHER;
      }
      s.key_bits = bits;
      s.perms = read_perms(*q);
      s.restricted = restricted(s.perms);
      s.owner = q->ownerPasswordMatched() || !s.restricted;
      QPDFObjectHandle em = enc.isDictionary() ? enc.getKey("/EncryptMetadata") : QPDFObjectHandle();
      s.encrypt_metadata = !(em.isBool() && !em.getBoolValue());
    } else {
      s.perms = FlPermissions{FL_PRINT_HIGH, 1, 1, 1, 1, 1, 1};
      s.owner = 1;
    }
    *out = s;
    return 1;
  });
}

extern "C" int fl_pdf_protect(const char* in, const char* password, const char* out, const FlProtectOptions* o,
                              FlCompressProgress progress, void* user) {
  fl::clear_error();
  if (!in || !out || !o) {
    fl::set_error("Parâmetros inválidos");
    return 0;
  }
  std::string upw = o->user_password ? o->user_password : "";
  std::string opw = o->owner_password ? o->owner_password : "";
  const FlPermissions& p = o->perms;
  bool restrict_ = restricted(p);
  if (upw.empty() && opw.empty()) {
    fl::set_error("Defina uma senha para abrir ou uma senha de permissões");
    return 0;
  }
  if (restrict_ && opw.empty()) {
    fl::set_error("Para restringir permissões, defina a senha de permissões");
    return 0;
  }
  if (opw.empty()) opw = upw;
  if (restrict_ && opw == upw) {
    fl::set_error("A senha de permissões precisa ser diferente da senha para abrir");
    return 0;
  }
  int alg = o->algorithm;
  if (alg != FL_CRYPT_AES256 && alg != FL_CRYPT_AES128 && alg != FL_CRYPT_RC4_128) alg = FL_CRYPT_AES256;
  if (alg != FL_CRYPT_AES256) {
    // R3/R4: senhas em PDFDocEncoding, no máximo 32 bytes
    std::string u, w;
    if (!QUtil::utf8_to_pdf_doc(upw, u) || !QUtil::utf8_to_pdf_doc(opw, w)) {
      fl::set_error("A senha tem caracteres que este algoritmo não aceita — use AES-256");
      return 0;
    }
    if (u.size() > 32 || w.size() > 32) {
      fl::set_error("Este algoritmo aceita senhas de até 32 caracteres — use AES-256");
      return 0;
    }
    upw = u;
    opw = w;
  } else if (upw.size() > 127 || opw.size() > 127) {
    fl::set_error("A senha é longa demais (máximo de 127 bytes)");
    return 0;
  }
  if (progress) progress(user, 0.f, 0, 0, 0);
  std::string tmp = std::string(out) + ".fipdf-tmp";
  return guarded(tmp, [&]() {
    {
      auto q = open_for_change(in, password);
      if (!q) return 0;
      if (progress) progress(user, 0.1f, 3, 0, 100);
      QPDFWriter w(*q, tmp.c_str());
      qpdf_r3_print_e pr = p.print == FL_PRINT_HIGH ? qpdf_r3p_full : p.print == FL_PRINT_LOW ? qpdf_r3p_low : qpdf_r3p_none;
      bool forms = p.fill_forms || p.annotate;
      if (alg == FL_CRYPT_AES256)
        w.setR6EncryptionParameters(upw.c_str(), opw.c_str(), p.accessibility, p.copy, p.assemble, p.annotate, forms,
                                    p.modify, pr, o->encrypt_metadata != 0);
      else if (alg == FL_CRYPT_AES128)
        w.setR4EncryptionParametersInsecure(upw.c_str(), opw.c_str(), p.accessibility, p.copy, p.assemble, p.annotate,
                                            forms, p.modify, pr, o->encrypt_metadata != 0, true);
      else
        w.setR3EncryptionParametersInsecure(upw.c_str(), opw.c_str(), p.accessibility, p.copy, p.assemble, p.annotate,
                                            forms, p.modify, pr);
      w.registerProgressReporter(std::make_shared<Reporter>(progress, user));
      w.write();
    }
    if (!commit(tmp, out)) {
      fl::set_error("Não foi possível gravar o arquivo");
      return 0;
    }
    if (progress) progress(user, 1.f, 4, 0, 0);
    return 1;
  });
}

extern "C" int fl_pdf_unprotect(const char* in, const char* password, const char* out, FlCompressProgress progress,
                                void* user) {
  fl::clear_error();
  if (!in || !out) {
    fl::set_error("Parâmetros inválidos");
    return 0;
  }
  if (progress) progress(user, 0.f, 0, 0, 0);
  std::string tmp = std::string(out) + ".fipdf-tmp";
  return guarded(tmp, [&]() {
    {
      auto q = open_for_change(in, password);
      if (!q) return 0;
      QPDFWriter w(*q, tmp.c_str());
      w.setPreserveEncryption(false);
      w.registerProgressReporter(std::make_shared<Reporter>(progress, user));
      w.write();
    }
    if (!commit(tmp, out)) {
      fl::set_error("Não foi possível gravar o arquivo");
      return 0;
    }
    if (progress) progress(user, 1.f, 4, 0, 0);
    return 1;
  });
}

extern "C" void fl_random_bytes(uint8_t* out, int32_t n) {
  if (out && n > 0) QUtil::initializeWithRandomBytes(out, (size_t)n);
}
