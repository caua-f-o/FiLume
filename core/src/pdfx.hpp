// Utilitários compartilhados por mesclar/dividir PDF (qpdf): marcadores,
// destinos, links internos e gravação atômica.
#pragma once

#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

#include <cstdio>
#include <map>
#include <set>
#include <string>
#include <vector>

#include <qpdf/QPDF.hh>
#include <qpdf/QPDFObjectHandle.hh>
#include <qpdf/QPDFOutlineDocumentHelper.hh>
#include <qpdf/QPDFOutlineObjectHelper.hh>

#include "common.hpp"

namespace fl::pdfx {

using QH = QPDFObjectHandle;

struct Node {
  std::string title;
  QH dest;  // null = sem destino (só agrupa)
  bool open = false;
  QH color;       // /C (cor do texto), se houver
  int flags = 0;  // /F (negrito/itálico)
  std::vector<Node> kids;
};

// Página de destino de um marcador/link: referência ou número (0-based).
inline QH dest_page(QH d, const std::vector<QH>* all) {
  if (!d.isArray() || d.getArrayNItems() == 0) return QH();
  QH pg = d.getArrayItem(0);
  if (pg.isIndirect()) return pg;
  if (pg.isInteger() && all) {
    long long i = pg.getIntValue();
    if (i >= 0 && i < (long long)all->size()) return (*all)[(size_t)i];
  }
  return QH();
}

inline std::string base_name(const std::string& p) {
  size_t s = p.find_last_of("/\\");
  std::string n = s == std::string::npos ? p : p.substr(s + 1);
  size_t d = n.find_last_of('.');
  return d == std::string::npos || d == 0 ? n : n.substr(0, d);
}

inline std::string file_label(const std::string& p) {
  size_t s = p.find_last_of("/\\");
  return s == std::string::npos ? p : p.substr(s + 1);
}

// Destino com a página trocada pela cópia (os demais itens são números/nomes).
inline QH remap_dest(QH dest, QH page) {
  QH a = QH::newArray();
  a.appendItem(page);
  for (int i = 1; i < dest.getArrayNItems(); ++i) {
    QH it = dest.getArrayItem(i);
    if (it.isName())
      a.appendItem(QH::newName(it.getName()));
    else if (it.isInteger())
      a.appendItem(QH::newInteger(it.getIntValue()));
    else if (it.isNumber())
      a.appendItem(QH::newReal(it.getNumericValue(), 4));
    else
      a.appendItem(QH::newNull());
  }
  if (a.getArrayNItems() == 1) a.appendItem(QH::newName("/Fit"));
  return a;
}

inline QH fit_dest(QH page) {
  QH a = QH::newArray();
  a.appendItem(page);
  a.appendItem(QH::newName("/Fit"));
  return a;
}

// Converte um marcador original; descarta os que apontam para páginas fora da
// seleção (mantendo os filhos válidos). `group_first_child`: um grupo cujo
// destino ficou de fora passa a levar ao primeiro filho (senão fica sem destino).
inline void convert_outline(QPDFOutlineObjectHelper& o, const std::map<QPDFObjGen, QH>& pages, std::vector<Node>& out,
                            int depth, const std::vector<QH>* all = nullptr, bool group_first_child = true) {
  if (depth > 40) return;
  Node n;
  n.title = o.getTitle();
  n.open = o.getCount() > 0;
  QH oh = o.getObjectHandle();
  if (oh.getKey("/C").isArray()) n.color = oh.getKey("/C").shallowCopy();
  if (oh.getKey("/F").isInteger()) n.flags = oh.getKey("/F").getIntValueAsInt();
  try {
    QH d = o.getDest();
    QH pg = dest_page(d, all);
    if (pg.isInitialized()) {
      auto it = pages.find(pg.getObjGen());
      if (it != pages.end()) n.dest = remap_dest(d, it->second);
    }
  } catch (std::exception&) {
  }
  for (auto& k : o.getKids()) convert_outline(k, pages, n.kids, depth + 1, all, group_first_child);
  if (!n.dest.isInitialized() || n.dest.isNull()) {
    if (n.kids.empty()) return;
    if (group_first_child && n.kids.front().dest.isInitialized()) n.dest = n.kids.front().dest;
  }
  out.push_back(std::move(n));
}

inline int link_children(QPDF& q, QH parent, std::vector<Node>& kids) {
  QH prev;
  int count = 0;
  for (auto& k : kids) {
    QH d = q.makeIndirectObject(QH::newDictionary());
    d.replaceKey("/Title", QH::newUnicodeString(k.title));
    d.replaceKey("/Parent", parent);
    if (k.dest.isInitialized() && !k.dest.isNull()) d.replaceKey("/Dest", k.dest);
    if (k.color.isInitialized()) d.replaceKey("/C", k.color);
    if (k.flags) d.replaceKey("/F", QH::newInteger(k.flags));
    if (prev.isInitialized()) {
      prev.replaceKey("/Next", d);
      d.replaceKey("/Prev", prev);
    } else {
      parent.replaceKey("/First", d);
    }
    prev = d;
    ++count;
    if (!k.kids.empty()) {
      int c = link_children(q, d, k.kids);
      d.replaceKey("/Count", QH::newInteger(k.open ? c : -c));
      if (k.open) count += c;
    }
  }
  if (prev.isInitialized()) parent.replaceKey("/Last", prev);
  return count;
}

inline int count_nodes(const std::vector<Node>& v) {
  int n = 0;
  for (auto& k : v) n += 1 + count_nodes(k.kids);
  return n;
}

// Links com destino nomeado viram destinos explícitos (os nomes do arquivo de
// origem não vão para o resultado).
inline void resolve_named_links(QPDF& in, QPDFOutlineDocumentHelper& odh, QH page) {
  QH annots = page.getKey("/Annots");
  if (!annots.isArray()) return;
  for (auto& a : annots.aitems()) {
    if (!a.isDictionary() || !a.getKey("/Subtype").isNameAndEquals("/Link")) continue;
    auto fix = [&](QH holder, const char* key) {
      QH d = holder.getKey(key);
      if (d.isName() || d.isString()) {
        QH r = odh.resolveNamedDest(d);
        if (r.isArray()) holder.replaceKey(key, r.shallowCopy());
      }
    };
    fix(a, "/Dest");
    QH act = a.getKey("/A");
    if (act.isDictionary() && act.getKey("/S").isNameAndEquals("/GoTo")) fix(act, "/D");
  }
  (void)in;
}

// Remove links internos que apontam para páginas que ficaram de fora.
inline void drop_dangling_links(QPDF& out) {
  std::set<QPDFObjGen> pages;
  for (auto& p : out.getAllPages()) pages.insert(p.getObjGen());
  for (QH p : out.getAllPages()) {
    QH annots = p.getKey("/Annots");
    if (!annots.isArray()) continue;
    QH keep = QH::newArray();
    bool changed = false;
    for (auto& a : annots.aitems()) {
      bool drop = false;
      if (a.isDictionary() && a.getKey("/Subtype").isNameAndEquals("/Link")) {
        QH d = a.getKey("/Dest");
        QH act = a.getKey("/A");
        if (!d.isArray() && act.isDictionary() && act.getKey("/S").isNameAndEquals("/GoTo")) d = act.getKey("/D");
        if (d.isArray() && d.getArrayNItems() > 0) {
          QH pg = d.getArrayItem(0);
          if (pg.isNull() || (pg.isIndirect() && !pages.count(pg.getObjGen()) && !pg.isInteger())) drop = true;
        } else if (d.isName() || d.isString()) {
          drop = true;  // nome que não pôde ser resolvido
        }
      }
      if (drop)
        changed = true;
      else
        keep.appendItem(a);
    }
    if (changed) p.replaceKey("/Annots", keep);
  }
}

inline void remove_path(const std::string& p) {
#ifdef _WIN32
  _wremove(fl::widen(p).c_str());
#else
  std::remove(p.c_str());
#endif
}

inline bool rename_path(const std::string& a, const std::string& b) {
#ifdef _WIN32
  return MoveFileExW(fl::widen(a).c_str(), fl::widen(b).c_str(), MOVEFILE_REPLACE_EXISTING) != 0;
#else
  return std::rename(a.c_str(), b.c_str()) == 0;
#endif
}

}  // namespace fl::pdfx
