// Utilidades internas do núcleo FiLume (não exportadas).
#pragma once

#include <cctype>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

class QPDF;

namespace fl {
// Remove da árvore de páginas filhos que não são dicionários (referências a
// objetos ausentes em PDFs danificados). Sem isto o qpdf lança exceção em
// pushInheritedAttributesToPage/getAllPages e nenhuma ferramenta abre o arquivo.
void sanitize_page_tree(QPDF& q);


void set_error(const std::string& msg);
void clear_error();

// Copia string para buffer fixo (sempre termina em '\0', corta em UTF-8 válido).
void copy_str(char* dst, size_t cap, const std::string& src);
// Aloca cópia com malloc (liberada por fl_free).
char* dup_cstr(const std::string& s);

#ifdef _WIN32
std::wstring widen(const std::string& utf8);
std::string narrow(const std::wstring& w);
#endif

FILE* open_file(const std::string& utf8_path, const char* mode);
// edit_annot.inl: prepara os campos de formulário para a cópia de páginas.
bool pdf_tag_fields(const std::vector<uint8_t>& in, const std::string& password, std::vector<uint8_t>& out);
bool read_file(const std::string& path, std::vector<uint8_t>& out, size_t limit = SIZE_MAX);
bool read_head(const std::string& path, std::vector<uint8_t>& out, size_t n);
bool write_file(const std::string& path, const void* data, size_t len);
bool file_exists(const std::string& path);
bool is_directory(const std::string& path);
uint64_t file_size(const std::string& path);
bool make_dirs(const std::string& path);

std::string exe_dir();
std::string data_dir();
std::string temp_dir();
std::string join(const std::string& a, const std::string& b);
std::string lower(std::string s);
std::string extension_of(const std::string& path);  // minúsculas, sem ponto
std::string file_name_of(const std::string& path);

// HTTP/1.1 simples (sem TLS), usado pelo eSCL e pelo IPP.
struct HttpResult {
  int status = 0;
  std::string content_type;
  std::string body;
};
// Aceita "192.168.0.9", "host:porta/caminho", "http://..." e "ipp://...".
bool http_parse_host(const std::string& in, int default_port, std::string& host, int& port, std::string& path,
                     bool& explicit_port);
bool http_request(const std::string& host, int port, const std::string& method, const std::string& path,
                  const std::string& ctype, const std::string& body, HttpResult& out, int timeout_ms);

}  // namespace fl
