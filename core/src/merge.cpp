// Mesclar PDFs (qpdf): copia as páginas escolhidas de cada arquivo sem
// rasterizar nada, mantendo texto, links internos, campos de formulário
// (renomeados se colidirem) e marcadores — opcionalmente com um marcador por
// arquivo que agrupa os marcadores originais.

#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

#include <cstdio>
#include <map>
#include <memory>
#include <set>
#include <string>
#include <vector>

#include <qpdf/QPDF.hh>
#include <qpdf/QPDFAcroFormDocumentHelper.hh>
#include <qpdf/QPDFExc.hh>
#include <qpdf/QPDFObjectHandle.hh>
#include <qpdf/QPDFOutlineDocumentHelper.hh>
#include <qpdf/QPDFOutlineObjectHelper.hh>
#include <qpdf/QPDFPageDocumentHelper.hh>
#include <qpdf/QPDFPageObjectHelper.hh>
#include <qpdf/QPDFWriter.hh>

#include "common.hpp"
#include "filume_core.h"
#include "pdfx.hpp"

namespace {

using namespace fl::pdfx;
using QH = QPDFObjectHandle;


struct Reporter : QPDFWriter::ProgressReporter {
  FlCompressProgress cb;
  void* user;
  Reporter(FlCompressProgress c, void* u) : cb(c), user(u) {}
  void reportProgress(int pct) override {
    if (cb) cb(user, 0.8f + 0.2f * pct / 100.f, 3, pct, 100);
  }
};

}  // namespace

extern "C" int fl_pdf_merge(const FlMergeInput* inputs, int32_t n, const char* out, const FlMergeOptions* opts,
                            FlMergeStats* stats, FlCompressProgress progress, void* user) {
  fl::clear_error();
  if (!inputs || n <= 0 || !out || !opts) {
    fl::set_error("Nada para mesclar");
    return 0;
  }
  auto report = [&](float f, int stage, int a, int b) {
    if (progress) progress(user, f, stage, a, b);
  };
  FlMergeStats st{};
  std::string tmp = std::string(out) + ".fipdf-tmp";
  std::string current;
  try {
    // mantém os arquivos de origem abertos até gravar (o qpdf lê sob demanda)
    std::vector<std::unique_ptr<QPDF>> sources;
    QPDF dst;
    dst.emptyPDF();
    dst.setSuppressWarnings(true);
    QPDFPageDocumentHelper dst_pages(dst);
    QPDFAcroFormDocumentHelper dst_form(dst);
    std::vector<Node> outline;
    bool any_form = false;
    int total_sel = 0;
    for (int i = 0; i < n; ++i) total_sel += inputs[i].page_count > 0 ? inputs[i].page_count : 0;
    int done_pages = 0;

    for (int i = 0; i < n; ++i) {
      const FlMergeInput& in = inputs[i];
      current = in.path ? in.path : "";
      report(0.8f * i / n, 0, i + 1, n);
      auto src = std::make_unique<QPDF>();
      src->setSuppressWarnings(true);
      src->processFile(in.path, in.password && *in.password ? in.password : nullptr);
      fl::sanitize_page_tree(*src);
      src->pushInheritedAttributesToPage();
      std::vector<QH> all = src->getAllPages();
      std::vector<int> sel;
      if (in.pages && in.page_count > 0) {
        for (int k = 0; k < in.page_count; ++k)
          if (in.pages[k] >= 0 && in.pages[k] < (int)all.size()) sel.push_back(in.pages[k]);
      } else {
        for (int k = 0; k < (int)all.size(); ++k) sel.push_back(k);
      }
      if (sel.empty()) continue;
      QPDFOutlineDocumentHelper src_outlines(*src);
      QPDFAcroFormDocumentHelper src_form(*src);
      bool has_form = opts->keep_forms && src_form.hasAcroForm();
      any_form = any_form || has_form;
      for (int k : sel) resolve_named_links(*src, src_outlines, all[k]);

      std::map<QPDFObjGen, QH> page_map;  // página de origem -> cópia (1ª ocorrência)
      QH first_copy;
      QH last_copy;
      for (size_t s = 0; s < sel.size(); ++s) {
        QH from = all[sel[s]];
        // mesma página repetida: cópia rasa para não compartilhar o objeto
        QH to_add = page_map.count(from.getObjGen()) ? QPDFPageObjectHelper(from).shallowCopyPage().getObjectHandle() : from;
        dst_pages.addPage(QPDFPageObjectHelper(to_add), false);
        QH copied = dst.getAllPages().back();
        if (!page_map.count(from.getObjGen())) page_map[from.getObjGen()] = copied;
        if (has_form) {
          std::set<QPDFObjGen> nf;
          dst_form.fixCopiedAnnotations(copied, from, src_form, &nf);
          st.fields += (int32_t)nf.size();
        } else if (!opts->keep_forms) {
          // sem formulários: tira os widgets (campos) e mantém o resto (links, notas)
          QH annots = copied.getKey("/Annots");
          if (annots.isArray()) {
            QH keep = QH::newArray();
            for (auto& a : annots.aitems())
              if (!(a.isDictionary() && a.getKey("/Subtype").isNameAndEquals("/Widget"))) keep.appendItem(a);
            copied.replaceKey("/Annots", keep);
          }
        }
        if (!first_copy.isInitialized()) first_copy = copied;
        last_copy = copied;
        ++st.pages;
        ++done_pages;
        if (total_sel > 0)
          report(0.8f * done_pages / std::max(total_sel, 1), 2, done_pages, total_sel);
        else
          report(0.8f * (i + (float)(s + 1) / sel.size()) / n, 2, (int)s + 1, (int)sel.size());
      }
      ++st.files;

      // marcadores
      std::vector<Node> orig;
      if (opts->keep_bookmarks && src_outlines.hasOutlines())
        for (auto& o : src_outlines.getTopLevelOutlines()) convert_outline(o, page_map, orig, 0);
      if (opts->bookmark_per_file) {
        Node f;
        f.title = in.title && *in.title ? in.title : base_name(current);
        f.dest = fit_dest(first_copy);
        f.kids = std::move(orig);
        f.open = false;
        outline.push_back(std::move(f));
      } else {
        for (auto& o : orig) outline.push_back(std::move(o));
      }

      // página em branco após arquivos com nº ímpar de páginas (frente e verso)
      if (opts->blank_after_odd && sel.size() % 2 == 1 && i + 1 < n) {
        QH mb = last_copy.getKey("/MediaBox");
        QH blank = QH::newDictionary();
        blank.replaceKey("/Type", QH::newName("/Page"));
        blank.replaceKey("/MediaBox", mb.isArray() ? mb.shallowCopy() : QH::parse("[0 0 595 842]"));
        QH rot = last_copy.getKey("/Rotate");
        if (rot.isInteger()) blank.replaceKey("/Rotate", QH::newInteger(rot.getIntValue()));
        blank.replaceKey("/Resources", QH::newDictionary());
        blank.replaceKey("/Contents", dst.newStream(std::string()));
        dst_pages.addPage(QPDFPageObjectHelper(dst.makeIndirectObject(blank)), false);
        ++st.blank_pages;
        ++st.pages;
      }
      sources.push_back(std::move(src));
    }
    current.clear();
    if (st.pages == 0) {
      fl::set_error("Nenhuma página selecionada para mesclar");
      return 0;
    }
    drop_dangling_links(dst);
    QH root = dst.getRoot();
    if (!outline.empty()) {
      QH ol = dst.makeIndirectObject(QH::newDictionary());
      ol.replaceKey("/Type", QH::newName("/Outlines"));
      int c = link_children(dst, ol, outline);
      ol.replaceKey("/Count", QH::newInteger(c));
      root.replaceKey("/Outlines", ol);
      root.replaceKey("/PageMode", QH::newName("/UseOutlines"));
      st.bookmarks = count_nodes(outline);
    }
    if (!any_form) root.removeKey("/AcroForm");
    report(0.8f, 3, 0, 100);
    {
      QPDFWriter w(dst, tmp.c_str());
      w.setObjectStreamMode(qpdf_o_generate);
      w.setCompressStreams(true);
      w.setDecodeLevel(qpdf_dl_generalized);
      w.registerProgressReporter(std::make_shared<Reporter>(progress, user));
      w.write();
    }
  } catch (QPDFExc& x) {
    remove_path(tmp);
    std::string who = current.empty() ? "" : file_label(current) + ": ";
    if (x.getErrorCode() == qpdf_e_password)
      fl::set_error(who + "o PDF está protegido por senha");
    else
      fl::set_error(who + "não foi possível ler o PDF (" + x.getMessageDetail() + ")");
    return 0;
  } catch (std::exception& x) {
    remove_path(tmp);
    std::string who = current.empty() ? "" : file_label(current) + ": ";
    fl::set_error(who + "falha ao mesclar (" + x.what() + ")");
    return 0;
  }
  // os arquivos de origem já foram fechados: o destino pode ser um deles
  remove_path(out);
  if (!rename_path(tmp, out)) {
    std::vector<uint8_t> bytes;
    if (!fl::read_file(tmp, bytes) || !fl::write_file(out, bytes.data(), bytes.size())) {
      remove_path(tmp);
      fl::set_error("Não foi possível gravar o arquivo");
      return 0;
    }
    remove_path(tmp);
  }
  st.out_bytes = (int64_t)fl::file_size(out);
  report(1.0f, 4, 0, 0);
  if (stats) *stats = st;
  return 1;
}
