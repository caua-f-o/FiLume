// Cores e dobras de código: um documento mínimo para os analisadores da
// Lexilla. Guarda uma cópia do texto em UTF-8, um estilo por byte e, por linha,
// o estado do analisador e o nível de dobra. Depois de uma edição só se
// analisa de novo da linha alterada em diante, aos pedaços e sob demanda.
#include <algorithm>
#include <cstdint>
#include <cstring>
#include <memory>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include "ILexer.h"
#include "Scintilla.h"
#include "LexerModule.h"
#include "filume_core.h"

using Lexilla::LexerModule;
extern const LexerModule lmCPP, lmPython, lmHTML, lmXML, lmPHPSCRIPT, lmJSON, lmCss, lmRust, lmSQL, lmBash, lmPowerShell,
    lmBatch, lmLua, lmRuby, lmPerl, lmYAML, lmTOML, lmProps, lmDiff, lmMake, lmCmake, lmLatex, lmPascal, lmVB, lmVBScript, lmR,
    lmDart, lmRegistry, lmMarkdown, lmZig;

namespace {
const LexerModule* const kModules[] = {&lmCPP,   &lmPython, &lmHTML,  &lmXML,   &lmPHPSCRIPT, &lmJSON,       &lmCss,
                                       &lmRust,  &lmSQL,    &lmBash,  &lmPowerShell, &lmBatch, &lmLua,       &lmRuby,
                                       &lmPerl,  &lmYAML,   &lmTOML,  &lmProps, &lmDiff,      &lmMake,       &lmCmake,
                                       &lmLatex, &lmPascal, &lmVB,    &lmVBScript, &lmR,      &lmDart,       &lmRegistry,
                                       &lmMarkdown, &lmZig};
/* Estes guardam estado fora do documento (textos crus, interpolação): depois
 * de uma edição, o resto precisa ser analisado de novo por inteiro. */
const char* const kHidden[] = {"cpp", "sql", "hypertext", "phpscript", "python"};
constexpr size_t kChunk = 64 << 10;
}  // namespace

struct FlLex final : Scintilla::IDocument {
  Scintilla::ILexer5* lexer = nullptr;
  bool hidden = false, dead = false;
  std::string text;
  std::vector<uint8_t> styles;
  std::vector<Sci_Position> starts{0};
  std::vector<int> states{0}, levels{SC_FOLDLEVELBASE};
  size_t styled = 0;   // até aqui os estilos valem
  size_t before = 0;   // até onde valiam antes da última edição (nas posições atuais)
  size_t touched = 0;  // fim do trecho editado
  size_t pen = 0;

  ~FlLex() {
    if (lexer) lexer->Release();
  }
  size_t line_of(size_t p) const { return std::upper_bound(starts.begin(), starts.end(), (Sci_Position)p) - starts.begin() - 1; }
  size_t start_of(size_t l) const { return l < starts.size() ? (size_t)starts[l] : text.size(); }

  // ---- IDocument
  int SCI_METHOD Version() const override { return Scintilla::dvRelease4; }
  void SCI_METHOD SetErrorStatus(int) override {}
  Sci_Position SCI_METHOD Length() const override { return (Sci_Position)text.size(); }
  void SCI_METHOD GetCharRange(char* out, Sci_Position p, Sci_Position n) const override {
    for (; n > 0 && p < 0; p++, n--) *out++ = 0;
    const Sci_Position have = std::max<Sci_Position>(0, std::min(n, Length() - p));
    if (have > 0) memcpy(out, text.data() + p, (size_t)have);
    if (n > have) memset(out + have, 0, (size_t)(n - have));
  }
  char SCI_METHOD StyleAt(Sci_Position p) const override { return p >= 0 && p < Length() ? (char)styles[(size_t)p] : 0; }
  Sci_Position SCI_METHOD LineFromPosition(Sci_Position p) const override { return p <= 0 ? 0 : (Sci_Position)line_of((size_t)p); }
  Sci_Position SCI_METHOD LineStart(Sci_Position l) const override { return l < 0 ? 0 : (Sci_Position)start_of((size_t)l); }
  Sci_Position SCI_METHOD LineEnd(Sci_Position l) const override {
    if (l < 0) return 0;
    size_t a = start_of((size_t)l), b = start_of((size_t)l + 1);
    while (b > a && (text[b - 1] == '\n' || text[b - 1] == '\r')) b--;
    return (Sci_Position)b;
  }
  int SCI_METHOD GetLevel(Sci_Position l) const override { return l >= 0 && l < (Sci_Position)levels.size() ? levels[(size_t)l] : SC_FOLDLEVELBASE; }
  int SCI_METHOD SetLevel(Sci_Position l, int v) override {
    if (l < 0 || l >= (Sci_Position)levels.size()) return SC_FOLDLEVELBASE;
    return std::exchange(levels[(size_t)l], v);
  }
  int SCI_METHOD GetLineState(Sci_Position l) const override { return l >= 0 && l < (Sci_Position)states.size() ? states[(size_t)l] : 0; }
  int SCI_METHOD SetLineState(Sci_Position l, int v) override {
    if (l < 0 || l >= (Sci_Position)states.size()) return 0;
    return std::exchange(states[(size_t)l], v);
  }
  void SCI_METHOD StartStyling(Sci_Position p) override { pen = (size_t)std::max<Sci_Position>(0, p); }
  bool SCI_METHOD SetStyleFor(Sci_Position n, char s) override {
    const size_t e = std::min(styles.size(), pen + (size_t)std::max<Sci_Position>(0, n));
    if (pen < e) std::fill(styles.begin() + pen, styles.begin() + e, (uint8_t)s);
    pen = std::max(pen, e);
    return true;
  }
  bool SCI_METHOD SetStyles(Sci_Position n, const char* s) override {
    const size_t e = std::min(styles.size(), pen + (size_t)std::max<Sci_Position>(0, n));
    if (pen < e) memcpy(styles.data() + pen, s, e - pen);
    pen = std::max(pen, e);
    return true;
  }
  void SCI_METHOD DecorationSetCurrentIndicator(int) override {}
  void SCI_METHOD DecorationFillRange(Sci_Position, int, Sci_Position) override {}
  void SCI_METHOD ChangeLexerState(Sci_Position, Sci_Position) override {}
  int SCI_METHOD CodePage() const override { return SC_CP_UTF8; }
  bool SCI_METHOD IsDBCSLeadByte(char) const override { return false; }
  const char* SCI_METHOD BufferPointer() override { return text.c_str(); }
  int SCI_METHOD GetLineIndentation(Sci_Position l) override {
    int n = 0;
    for (size_t p = (size_t)LineStart(l); p < text.size(); p++) {
      if (text[p] == ' ') n++;
      else if (text[p] == '\t') n = (n / 4 + 1) * 4;
      else break;
    }
    return n;
  }
  Sci_Position SCI_METHOD GetRelativePosition(Sci_Position p, Sci_Position d) const override {
    auto cont = [&](Sci_Position q) { return q > 0 && q < Length() && ((uint8_t)text[(size_t)q] & 0xC0) == 0x80; };
    for (; d > 0; d--) {
      if (p >= Length()) return INVALID_POSITION;
      do p++; while (cont(p));
    }
    for (; d < 0; d++) {
      if (p <= 0) return INVALID_POSITION;
      do p--; while (cont(p));
    }
    return p;
  }
  int SCI_METHOD GetCharacterAndWidth(Sci_Position p, Sci_Position* w) const override {
    int c = 0;
    Sci_Position n = 1;
    if (p >= 0 && p < Length()) {
      const auto* s = (const uint8_t*)text.data() + p;
      const Sci_Position have = Length() - p;
      c = s[0];
      const int more = c >= 0xF0 ? 3 : c >= 0xE0 ? 2 : c >= 0xC2 ? 1 : 0;
      if (more && have > more) {
        int v = c & (0x3F >> more);
        for (int i = 1; i <= more; i++) v = v << 6 | (s[i] & 0x3F);
        c = v;
        n = more + 1;
      }
    }
    if (w) *w = n;
    return c;
  }

  // ---- edição
  void edit(size_t at, size_t del, std::string_view ins) {
    at = std::min(at, text.size());
    del = std::min(del, text.size() - at);
    // só as linhas em volta mudam; as quebras vizinhas entram porque um CRLF
    // pode ser partido ou formado na borda
    const size_t first = line_of(at ? at - 1 : 0), last = line_of(std::min(at + del + 1, text.size()));
    const bool tail = last + 1 >= starts.size();
    const size_t old_end = start_of(last + 1);
    text.replace(at, del, ins);
    if (del > ins.size()) styles.erase(styles.begin() + at, styles.begin() + at + (del - ins.size()));
    else styles.insert(styles.begin() + at, ins.size() - del, 0);
    const Sci_Position d = (Sci_Position)ins.size() - (Sci_Position)del;
    const size_t end = (size_t)((Sci_Position)old_end + d);
    std::vector<Sci_Position> fresh;
    for (size_t p = (size_t)starts[first]; p < end; p++) {
      const char c = text[p];
      if (c == '\n' || (c == '\r' && (p + 1 >= text.size() || text[p + 1] != '\n'))) {
        if (p + 1 < end || tail) fresh.push_back((Sci_Position)p + 1);
      }
    }
    for (size_t i = last + 1; i < starts.size(); i++) starts[i] += d;
    auto splice = [&](auto& v, auto fill) {
      const size_t have = last - first, want = fresh.size();
      if (want > have) v.insert(v.begin() + (ptrdiff_t)last + 1, want - have, fill);
      else v.erase(v.begin() + (ptrdiff_t)(first + 1 + want), v.begin() + (ptrdiff_t)last + 1);
    };
    splice(starts, (Sci_Position)0);
    splice(states, 0);
    splice(levels, levels[first]);
    std::copy(fresh.begin(), fresh.end(), starts.begin() + (ptrdiff_t)first + 1);
    // o fim do que era válido anda junto com o texto
    const size_t valid = std::max(styled, before);
    before = !hidden && valid >= at + del ? (size_t)((Sci_Position)valid + d) : 0;
    touched = std::max(touched > at + del ? (size_t)((Sci_Position)touched + d) : 0, at + ins.size());
    styled = std::min(styled, (size_t)starts[first]);
  }

  size_t run(size_t until, size_t budget) {
    until = std::min(until, text.size());
    std::vector<uint8_t> old;
    std::vector<int> old_states, old_levels;
    size_t spent = 0;
    while (!dead && styled < until && spent < budget) {
      const size_t l0 = line_of(styled), a = (size_t)starts[l0];
      size_t l1 = starts.size();
      if (a + kChunk < text.size()) l1 = std::max(line_of(a + kChunk), l0 + 1);
      const size_t b = start_of(l1);
      // o que já estava certo depois da edição não muda: dá para parar antes
      const bool check = a >= touched && before > b;
      if (check) {
        old.assign(styles.begin() + a, styles.begin() + b);
        old_states.assign(states.begin() + l0, states.begin() + l1);
        old_levels.assign(levels.begin() + l0, levels.begin() + l1);
      }
      const int init = a ? styles[a - 1] : 0;
      pen = a;
      lexer->Lex(a, (Sci_Position)(b - a), init, this);
      lexer->Fold(a, (Sci_Position)(b - a), init, this);
      spent += b - a;
      styled = b;
      if (check && std::equal(old.begin(), old.end(), styles.begin() + a) && std::equal(old_states.begin(), old_states.end(), states.begin() + l0) &&
          std::equal(old_levels.begin(), old_levels.end(), levels.begin() + l0)) {
        styled = std::max(styled, start_of(line_of(before)));
        if (before == text.size()) styled = before;
        before = 0;
      }
    }
    if (styled >= before) before = 0;
    if (styled >= text.size()) touched = 0;
    return styled;
  }
};

extern "C" {
FlLex* fl_lex_new(const char* name) {
  try {
    for (const auto* m : kModules) {
      if (strcmp(m->languageName, name)) continue;
      auto x = std::make_unique<FlLex>();
      x->lexer = m->Create();
      for (const char* h : kHidden) x->hidden |= !strcmp(h, name);
      return x.release();
    }
  } catch (...) {
  }
  return nullptr;
}
void fl_lex_free(FlLex* x) { delete x; }
void fl_lex_set(FlLex* x, const char* key, const char* value) { x->lexer->PropertySet(key, value); }
void fl_lex_words(FlLex* x, int32_t list, const char* words) { x->lexer->WordListSet(list, words); }
int fl_lex_edit(FlLex* x, size_t at, size_t del, const char* ins, size_t n) {
  try {
    x->edit(at, del, std::string_view(ins, n));
    return 0;
  } catch (...) {
    x->dead = true;
    return -1;
  }
}
size_t fl_lex_run(FlLex* x, size_t until, size_t budget) {
  try {
    return x->run(until, budget);
  } catch (...) {
    x->dead = true;
    return x->styled;
  }
}
const uint8_t* fl_lex_styles(const FlLex* x, size_t* n) {
  *n = x->styles.size();
  return x->styles.data();
}
const int32_t* fl_lex_levels(const FlLex* x, size_t* n) {
  *n = x->levels.size();
  return x->levels.data();
}
}
