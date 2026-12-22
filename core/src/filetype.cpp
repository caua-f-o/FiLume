// Detecção de tipo de arquivo: assinatura binária (magic bytes) + extensão.
#include <algorithm>

#include "common.hpp"
#include "filume_core.h"

namespace {

struct TypeDef {
  const char* ext;
  FlKind kind;
  const char* format;
  const char* label;
  const char* mime;
};

// Tabela de extensões conhecidas.
const TypeDef kTypes[] = {
    {"pdf", FL_KIND_PDF, "PDF", "Documento PDF", "application/pdf"},

    {"png", FL_KIND_IMAGE, "PNG", "Imagem PNG", "image/png"},
    {"jpg", FL_KIND_IMAGE, "JPEG", "Imagem JPEG", "image/jpeg"},
    {"jpeg", FL_KIND_IMAGE, "JPEG", "Imagem JPEG", "image/jpeg"},
    {"jfif", FL_KIND_IMAGE, "JPEG", "Imagem JPEG", "image/jpeg"},
    {"gif", FL_KIND_IMAGE, "GIF", "Imagem GIF", "image/gif"},
    {"bmp", FL_KIND_IMAGE, "BMP", "Imagem bitmap", "image/bmp"},
    {"webp", FL_KIND_IMAGE, "WEBP", "Imagem WebP", "image/webp"},
    {"tif", FL_KIND_IMAGE, "TIFF", "Imagem TIFF", "image/tiff"},
    {"tiff", FL_KIND_IMAGE, "TIFF", "Imagem TIFF", "image/tiff"},
    {"ico", FL_KIND_IMAGE, "ICO", "Ícone do Windows", "image/x-icon"},
    {"heic", FL_KIND_IMAGE, "HEIC", "Imagem HEIC", "image/heic"},
    {"heif", FL_KIND_IMAGE, "HEIF", "Imagem HEIF", "image/heif"},
    {"hif", FL_KIND_IMAGE, "HEIF", "Imagem HEIF", "image/heif"},
    {"avif", FL_KIND_IMAGE, "AVIF", "Imagem AVIF", "image/avif"},
    {"svg", FL_KIND_IMAGE, "SVG", "Imagem vetorial SVG", "image/svg+xml"},
    {"psd", FL_KIND_IMAGE, "PSD", "Imagem do Photoshop", "image/vnd.adobe.photoshop"},
    {"tga", FL_KIND_IMAGE, "TGA", "Imagem TGA", "image/x-tga"},
    {"jpe", FL_KIND_IMAGE, "JPEG", "Imagem JPEG", "image/jpeg"},
    {"apng", FL_KIND_IMAGE, "PNG", "Imagem PNG animada", "image/apng"},
    {"dib", FL_KIND_IMAGE, "BMP", "Imagem bitmap", "image/bmp"},
    {"svgz", FL_KIND_IMAGE, "SVG", "Imagem vetorial SVG", "image/svg+xml"},
    {"jxl", FL_KIND_IMAGE, "JXL", "Imagem JPEG XL", "image/jxl"},
    {"jxr", FL_KIND_IMAGE, "JXR", "Imagem JPEG XR", "image/jxr"},
    {"wdp", FL_KIND_IMAGE, "JXR", "Imagem JPEG XR", "image/jxr"},
    {"hdp", FL_KIND_IMAGE, "JXR", "Imagem JPEG XR", "image/jxr"},
    {"qoi", FL_KIND_IMAGE, "QOI", "Imagem QOI", "image/qoi"},
    {"exr", FL_KIND_IMAGE, "EXR", "Imagem OpenEXR", "image/x-exr"},
    {"hdr", FL_KIND_IMAGE, "HDR", "Imagem Radiance HDR", "image/vnd.radiance"},
    {"dds", FL_KIND_IMAGE, "DDS", "Textura DirectDraw", "image/vnd-ms.dds"},
    {"pbm", FL_KIND_IMAGE, "PNM", "Imagem Netpbm", "image/x-portable-bitmap"},
    {"pgm", FL_KIND_IMAGE, "PNM", "Imagem Netpbm", "image/x-portable-graymap"},
    {"ppm", FL_KIND_IMAGE, "PNM", "Imagem Netpbm", "image/x-portable-pixmap"},
    {"pnm", FL_KIND_IMAGE, "PNM", "Imagem Netpbm", "image/x-portable-anymap"},
    {"pam", FL_KIND_IMAGE, "PNM", "Imagem Netpbm", "image/x-portable-arbitrarymap"},
    {"ff", FL_KIND_IMAGE, "FARBFELD", "Imagem farbfeld", "image/x-farbfeld"},
    {"cur", FL_KIND_IMAGE, "ICO", "Cursor do Windows", "image/x-icon"},
    // fotos RAW de câmera (abertas pela prévia embutida ou pelo codec do Windows)
    {"dng", FL_KIND_IMAGE, "RAW", "Foto RAW (DNG)", "image/x-adobe-dng"},
    {"cr2", FL_KIND_IMAGE, "RAW", "Foto RAW Canon", "image/x-canon-cr2"},
    {"cr3", FL_KIND_IMAGE, "RAW", "Foto RAW Canon", "image/x-canon-cr3"},
    {"crw", FL_KIND_IMAGE, "RAW", "Foto RAW Canon", "image/x-canon-crw"},
    {"nef", FL_KIND_IMAGE, "RAW", "Foto RAW Nikon", "image/x-nikon-nef"},
    {"nrw", FL_KIND_IMAGE, "RAW", "Foto RAW Nikon", "image/x-nikon-nrw"},
    {"arw", FL_KIND_IMAGE, "RAW", "Foto RAW Sony", "image/x-sony-arw"},
    {"srf", FL_KIND_IMAGE, "RAW", "Foto RAW Sony", "image/x-sony-srf"},
    {"sr2", FL_KIND_IMAGE, "RAW", "Foto RAW Sony", "image/x-sony-sr2"},
    {"orf", FL_KIND_IMAGE, "RAW", "Foto RAW Olympus", "image/x-olympus-orf"},
    {"rw2", FL_KIND_IMAGE, "RAW", "Foto RAW Panasonic", "image/x-panasonic-rw2"},
    {"raf", FL_KIND_IMAGE, "RAW", "Foto RAW Fujifilm", "image/x-fuji-raf"},
    {"pef", FL_KIND_IMAGE, "RAW", "Foto RAW Pentax", "image/x-pentax-pef"},
    {"srw", FL_KIND_IMAGE, "RAW", "Foto RAW Samsung", "image/x-samsung-srw"},
    {"3fr", FL_KIND_IMAGE, "RAW", "Foto RAW Hasselblad", "image/x-hasselblad-3fr"},
    {"erf", FL_KIND_IMAGE, "RAW", "Foto RAW Epson", "image/x-epson-erf"},
    {"kdc", FL_KIND_IMAGE, "RAW", "Foto RAW Kodak", "image/x-kodak-kdc"},
    {"mrw", FL_KIND_IMAGE, "RAW", "Foto RAW Minolta", "image/x-minolta-mrw"},
    {"rwl", FL_KIND_IMAGE, "RAW", "Foto RAW Leica", "image/x-leica-rwl"},
    {"iiq", FL_KIND_IMAGE, "RAW", "Foto RAW Phase One", "image/x-phaseone-iiq"},
    {"x3f", FL_KIND_IMAGE, "RAW", "Foto RAW Sigma", "image/x-sigma-x3f"},

    {"mp4", FL_KIND_VIDEO, "MP4", "Vídeo MP4", "video/mp4"},
    {"m4v", FL_KIND_VIDEO, "M4V", "Vídeo M4V", "video/x-m4v"},
    {"mkv", FL_KIND_VIDEO, "MKV", "Vídeo Matroska", "video/x-matroska"},
    {"webm", FL_KIND_VIDEO, "WEBM", "Vídeo WebM", "video/webm"},
    {"avi", FL_KIND_VIDEO, "AVI", "Vídeo AVI", "video/x-msvideo"},
    {"mov", FL_KIND_VIDEO, "MOV", "Vídeo QuickTime", "video/quicktime"},
    {"wmv", FL_KIND_VIDEO, "WMV", "Vídeo do Windows Media", "video/x-ms-wmv"},
    {"flv", FL_KIND_VIDEO, "FLV", "Vídeo Flash", "video/x-flv"},
    {"mpg", FL_KIND_VIDEO, "MPEG", "Vídeo MPEG", "video/mpeg"},
    {"mpeg", FL_KIND_VIDEO, "MPEG", "Vídeo MPEG", "video/mpeg"},
    {"3gp", FL_KIND_VIDEO, "3GP", "Vídeo 3GP", "video/3gpp"},
    {"ts", FL_KIND_VIDEO, "MPEG-TS", "Vídeo MPEG-TS", "video/mp2t"},
    {"ogv", FL_KIND_VIDEO, "OGV", "Vídeo Ogg", "video/ogg"},

    {"mp3", FL_KIND_AUDIO, "MP3", "Áudio MP3", "audio/mpeg"},
    {"wav", FL_KIND_AUDIO, "WAV", "Áudio WAV", "audio/wav"},
    {"flac", FL_KIND_AUDIO, "FLAC", "Áudio FLAC", "audio/flac"},
    {"ogg", FL_KIND_AUDIO, "OGG", "Áudio Ogg", "audio/ogg"},
    {"oga", FL_KIND_AUDIO, "OGG", "Áudio Ogg", "audio/ogg"},
    {"opus", FL_KIND_AUDIO, "OPUS", "Áudio Opus", "audio/opus"},
    {"m4a", FL_KIND_AUDIO, "M4A", "Áudio M4A", "audio/mp4"},
    {"aac", FL_KIND_AUDIO, "AAC", "Áudio AAC", "audio/aac"},
    {"wma", FL_KIND_AUDIO, "WMA", "Áudio do Windows Media", "audio/x-ms-wma"},
    {"aiff", FL_KIND_AUDIO, "AIFF", "Áudio AIFF", "audio/aiff"},
    {"mid", FL_KIND_AUDIO, "MIDI", "MIDI", "audio/midi"},
    {"midi", FL_KIND_AUDIO, "MIDI", "MIDI", "audio/midi"},

    {"doc", FL_KIND_DOCUMENT, "DOC", "Documento do Word 97-2003", "application/msword"},
    {"docx", FL_KIND_DOCUMENT, "DOCX", "Documento do Word",
     "application/vnd.openxmlformats-officedocument.wordprocessingml.document"},
    {"odt", FL_KIND_DOCUMENT, "ODT", "Documento OpenDocument", "application/vnd.oasis.opendocument.text"},
    {"rtf", FL_KIND_DOCUMENT, "RTF", "Documento RTF", "application/rtf"},
    {"pages", FL_KIND_DOCUMENT, "PAGES", "Documento do Pages", "application/x-iwork-pages-sffpages"},
    {"docm", FL_KIND_DOCUMENT, "DOCX", "Documento do Word com macros", "application/vnd.ms-word.document.macroEnabled.12"},
    {"dotx", FL_KIND_DOCUMENT, "DOCX", "Modelo do Word", "application/vnd.openxmlformats-officedocument.wordprocessingml.template"},
    {"dot", FL_KIND_DOCUMENT, "DOC", "Modelo do Word 97-2003", "application/msword"},
    {"ott", FL_KIND_DOCUMENT, "OTT", "Modelo OpenDocument", "application/vnd.oasis.opendocument.text-template"},
    {"wps", FL_KIND_DOCUMENT, "DOC", "Documento do Works", "application/vnd.ms-works"},
    {"wpd", FL_KIND_DOCUMENT, "WPD", "Documento do WordPerfect", "application/vnd.wordperfect"},

    {"xls", FL_KIND_SPREADSHEET, "XLS", "Planilha do Excel 97-2003", "application/vnd.ms-excel"},
    {"xlsx", FL_KIND_SPREADSHEET, "XLSX", "Planilha do Excel",
     "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"},
    {"ods", FL_KIND_SPREADSHEET, "ODS", "Planilha OpenDocument", "application/vnd.oasis.opendocument.spreadsheet"},
    {"csv", FL_KIND_SPREADSHEET, "CSV", "Valores separados por vírgula", "text/csv"},
    {"tsv", FL_KIND_SPREADSHEET, "TSV", "Valores separados por tabulação", "text/tab-separated-values"},

    {"ppt", FL_KIND_PRESENTATION, "PPT", "Apresentação do PowerPoint 97-2003", "application/vnd.ms-powerpoint"},
    {"pptx", FL_KIND_PRESENTATION, "PPTX", "Apresentação do PowerPoint",
     "application/vnd.openxmlformats-officedocument.presentationml.presentation"},
    {"odp", FL_KIND_PRESENTATION, "ODP", "Apresentação OpenDocument",
     "application/vnd.oasis.opendocument.presentation"},
    {"pptm", FL_KIND_PRESENTATION, "PPTX", "Apresentação do PowerPoint com macros",
     "application/vnd.ms-powerpoint.presentation.macroEnabled.12"},
    {"ppsx", FL_KIND_PRESENTATION, "PPTX", "Apresentação de slides do PowerPoint",
     "application/vnd.openxmlformats-officedocument.presentationml.slideshow"},
    {"potx", FL_KIND_PRESENTATION, "PPTX", "Modelo do PowerPoint",
     "application/vnd.openxmlformats-officedocument.presentationml.template"},
    {"pps", FL_KIND_PRESENTATION, "PPT", "Apresentação de slides do PowerPoint 97-2003", "application/vnd.ms-powerpoint"},

    {"txt", FL_KIND_TEXT, "TXT", "Texto simples", "text/plain"},
    {"md", FL_KIND_TEXT, "Markdown", "Texto Markdown", "text/markdown"},
    {"log", FL_KIND_TEXT, "LOG", "Arquivo de log", "text/plain"},
    {"json", FL_KIND_TEXT, "JSON", "Dados JSON", "application/json"},
    {"xml", FL_KIND_TEXT, "XML", "Documento XML", "application/xml"},
    {"yaml", FL_KIND_TEXT, "YAML", "Dados YAML", "application/yaml"},
    {"yml", FL_KIND_TEXT, "YAML", "Dados YAML", "application/yaml"},
    {"ini", FL_KIND_TEXT, "INI", "Configuração INI", "text/plain"},
    {"html", FL_KIND_TEXT, "HTML", "Página HTML", "text/html"},
    {"htm", FL_KIND_TEXT, "HTML", "Página HTML", "text/html"},
    {"css", FL_KIND_TEXT, "CSS", "Folha de estilos CSS", "text/css"},
    {"js", FL_KIND_TEXT, "JavaScript", "Código JavaScript", "text/javascript"},
    {"py", FL_KIND_TEXT, "Python", "Código Python", "text/x-python"},
    {"rs", FL_KIND_TEXT, "Rust", "Código Rust", "text/x-rust"},
    {"c", FL_KIND_TEXT, "C", "Código C", "text/x-c"},
    {"h", FL_KIND_TEXT, "C", "Cabeçalho C", "text/x-c"},
    {"cpp", FL_KIND_TEXT, "C++", "Código C++", "text/x-c++"},
    {"hpp", FL_KIND_TEXT, "C++", "Cabeçalho C++", "text/x-c++"},
    {"dart", FL_KIND_TEXT, "Dart", "Código Dart", "text/x-dart"},
    {"java", FL_KIND_TEXT, "Java", "Código Java", "text/x-java"},
    {"cs", FL_KIND_TEXT, "C#", "Código C#", "text/x-csharp"},
    {"sql", FL_KIND_TEXT, "SQL", "Script SQL", "application/sql"},
    {"bat", FL_KIND_TEXT, "Batch", "Script em lote", "text/plain"},
    {"ps1", FL_KIND_TEXT, "PowerShell", "Script PowerShell", "text/plain"},
    {"sh", FL_KIND_TEXT, "Shell", "Script de shell", "text/x-sh"},
    {"markdown", FL_KIND_TEXT, "Markdown", "Texto Markdown", "text/markdown"},
    {"nfo", FL_KIND_TEXT, "NFO", "Arquivo de informações", "text/plain"},
    {"jsonl", FL_KIND_TEXT, "JSON", "Dados JSON por linha", "application/json"},
    {"toml", FL_KIND_TEXT, "TOML", "Configuração TOML", "application/toml"},
    {"cfg", FL_KIND_TEXT, "CFG", "Configuração", "text/plain"},
    {"conf", FL_KIND_TEXT, "CONF", "Configuração", "text/plain"},
    {"properties", FL_KIND_TEXT, "Properties", "Configuração", "text/plain"},
    {"tsx", FL_KIND_TEXT, "TypeScript", "Código TypeScript", "text/plain"},
    {"jsx", FL_KIND_TEXT, "JavaScript", "Código JavaScript", "text/javascript"},
    {"kt", FL_KIND_TEXT, "Kotlin", "Código Kotlin", "text/plain"},
    {"go", FL_KIND_TEXT, "Go", "Código Go", "text/plain"},
    {"php", FL_KIND_TEXT, "PHP", "Código PHP", "text/plain"},
    {"rb", FL_KIND_TEXT, "Ruby", "Código Ruby", "text/plain"},
    {"lua", FL_KIND_TEXT, "Lua", "Código Lua", "text/plain"},
    {"diff", FL_KIND_TEXT, "DIFF", "Diferenças entre arquivos", "text/plain"},
    {"patch", FL_KIND_TEXT, "PATCH", "Diferenças entre arquivos", "text/plain"},
    {"tex", FL_KIND_TEXT, "TeX", "Documento TeX", "text/plain"},
    {"cmd", FL_KIND_TEXT, "Batch", "Script em lote", "text/plain"},
    {"reg", FL_KIND_TEXT, "REG", "Entradas do Registro do Windows", "text/plain"},
    {"vbs", FL_KIND_TEXT, "VBScript", "Script VBScript", "text/plain"},

    {"zip", FL_KIND_ARCHIVE, "ZIP", "Arquivo compactado ZIP", "application/zip"},
    {"rar", FL_KIND_ARCHIVE, "RAR", "Arquivo compactado RAR", "application/vnd.rar"},
    {"7z", FL_KIND_ARCHIVE, "7Z", "Arquivo compactado 7-Zip", "application/x-7z-compressed"},
    {"tar", FL_KIND_ARCHIVE, "TAR", "Arquivo TAR", "application/x-tar"},
    {"gz", FL_KIND_ARCHIVE, "GZIP", "Arquivo compactado GZIP", "application/gzip"},
    {"tgz", FL_KIND_ARCHIVE, "TGZ", "Arquivo TAR compactado", "application/gzip"},
    {"bz2", FL_KIND_ARCHIVE, "BZIP2", "Arquivo compactado BZIP2", "application/x-bzip2"},
    {"xz", FL_KIND_ARCHIVE, "XZ", "Arquivo compactado XZ", "application/x-xz"},

    {"epub", FL_KIND_EBOOK, "EPUB", "Livro digital EPUB", "application/epub+zip"},
    {"mobi", FL_KIND_EBOOK, "MOBI", "Livro digital MOBI", "application/x-mobipocket-ebook"},
    {"azw3", FL_KIND_EBOOK, "AZW3", "Livro digital Kindle", "application/vnd.amazon.ebook"},
    {"fb2", FL_KIND_EBOOK, "FB2", "Livro digital FictionBook", "application/x-fictionbook+xml"},
    {"djvu", FL_KIND_EBOOK, "DJVU", "Documento DjVu", "image/vnd.djvu"},
};

const TypeDef* by_ext(const std::string& ext) {
  for (const auto& t : kTypes)
    if (ext == t.ext) return &t;
  return nullptr;
}

const TypeDef* by_format(const char* fmt) {
  for (const auto& t : kTypes)
    if (std::strcmp(fmt, t.format) == 0) return &t;
  return nullptr;
}

bool starts(const std::vector<uint8_t>& b, size_t off, const char* sig, size_t n) {
  return b.size() >= off + n && std::memcmp(b.data() + off, sig, n) == 0;
}

bool contains(const std::vector<uint8_t>& b, const char* needle, size_t limit = SIZE_MAX) {
  size_t n = std::strlen(needle);
  size_t end = std::min(b.size(), limit);
  if (end < n) return false;
  return std::search(b.begin(), b.begin() + end, needle, needle + n) != b.begin() + end;
}

bool looks_like_text(const std::vector<uint8_t>& b) {
  if (b.empty()) return false;
  size_t n = std::min<size_t>(b.size(), 8192), bad = 0;
  for (size_t i = 0; i < n; ++i) {
    uint8_t c = b[i];
    if (c == 0) return false;
    if (c < 0x09 || (c > 0x0D && c < 0x20 && c != 0x1B)) ++bad;
  }
  return bad * 100 < n;  // < 1% de bytes de controle
}

// Retorna o "format" detectado pelo conteúdo, ou nullptr.
const char* sniff(const std::vector<uint8_t>& b, const std::string& ext) {
  if (contains(b, "%PDF-", 1024)) return "PDF";
  if (starts(b, 0, "\x89PNG\r\n\x1a\n", 8)) return "PNG";
  if (starts(b, 0, "\xFF\xD8\xFF", 3)) return "JPEG";
  if (starts(b, 0, "GIF87a", 6) || starts(b, 0, "GIF89a", 6)) return "GIF";
  // RAW de câmera com cabeçalho próprio ou TIFF com extensão de RAW
  if (starts(b, 0, "FUJIFILMCCD-RAW", 15) || starts(b, 0, "IIRO", 4) || starts(b, 0, "IIRS", 4) ||
      starts(b, 0, "MMOR", 4) || starts(b, 0, "IIU\0", 4) || starts(b, 0, "\0MRM", 4) || starts(b, 0, "FOVb", 4))
    return "RAW";
  if (starts(b, 0, "II*\0", 4) || starts(b, 0, "MM\0*", 4)) {
    const TypeDef* e = by_ext(ext);
    return (e && std::strcmp(e->format, "RAW") == 0) ? "RAW" : "TIFF";
  }
  if (starts(b, 0, "\xFF\x0A", 2) || starts(b, 0, "\0\0\0\x0CJXL \r\n\x87\n", 12)) return "JXL";
  if (starts(b, 0, "II\xBC", 3)) return "JXR";
  if (starts(b, 0, "qoif", 4)) return "QOI";
  if (starts(b, 0, "\x76\x2F\x31\x01", 4)) return "EXR";
  if (starts(b, 0, "#?RADIANCE", 10) || starts(b, 0, "#?RGBE", 6)) return "HDR";
  if (starts(b, 0, "DDS ", 4)) return "DDS";
  if (starts(b, 0, "farbfeld", 8)) return "FARBFELD";
  if (starts(b, 0, "RIFF", 4)) {
    if (starts(b, 8, "WEBP", 4)) return "WEBP";
    if (starts(b, 8, "WAVE", 4)) return "WAV";
    if (starts(b, 8, "AVI ", 4)) return "AVI";
  }
  if (starts(b, 4, "ftyp", 4)) {
    std::string brand(b.begin() + 8, b.begin() + std::min<size_t>(12, b.size()));
    if (brand == "heic" || brand == "heix" || brand == "hevc" || brand == "hevx" || brand == "heim" || brand == "heis" || brand == "mif1" || brand == "msf1") return "HEIC";
    if (brand == "avif" || brand == "avis") return "AVIF";
    if (brand == "crx ") return "RAW";
    if (brand == "M4A " || brand == "M4B ") return "M4A";
    if (brand == "qt  ") return "MOV";
    if (brand == "3gp4" || brand == "3gp5" || brand == "3g2a") return "3GP";
    if (ext == "m4a") return "M4A";
    if (ext == "mov") return "MOV";
    return "MP4";
  }
  if (starts(b, 0, "\x1A\x45\xDF\xA3", 4)) return contains(b, "webm", 64) ? "WEBM" : "MKV";
  if (starts(b, 0, "FLV\x01", 4)) return "FLV";
  if (starts(b, 0, "\x30\x26\xB2\x75\x8E\x66\xCF\x11", 8)) return (ext == "wma") ? "WMA" : "WMV";
  if (starts(b, 0, "ID3", 3)) return "MP3";
  if (b.size() >= 2 && b[0] == 0xFF && (b[1] & 0xE0) == 0xE0 && (b[1] & 0x06) != 0) {
    if (ext == "aac") return "AAC";
    return "MP3";
  }
  if (starts(b, 0, "fLaC", 4)) return "FLAC";
  if (starts(b, 0, "OggS", 4)) {
    if (contains(b, "theora", 128) || ext == "ogv") return "OGV";
    if (contains(b, "OpusHead", 128)) return "OPUS";
    return "OGG";
  }
  if (starts(b, 0, "FORM", 4) && starts(b, 8, "AIFF", 4)) return "AIFF";
  if (starts(b, 0, "MThd", 4)) return "MIDI";
  if (starts(b, 0, "BM", 2) && b.size() > 14) return "BMP";
  if (starts(b, 0, "\0\0\1\0", 4) && ext == "ico") return "ICO";
  if (starts(b, 0, "8BPS", 4)) return "PSD";
  if (starts(b, 0, "Rar!\x1A\x07", 6)) return "RAR";
  if (starts(b, 0, "7z\xBC\xAF\x27\x1C", 6)) return "7Z";
  if (starts(b, 0, "\x1F\x8B", 2)) return (ext == "tgz") ? "TGZ" : "GZIP";
  if (starts(b, 0, "BZh", 3)) return "BZIP2";
  if (starts(b, 0, "\xFD" "7zXZ\0", 6)) return "XZ";
  if (starts(b, 257, "ustar", 5)) return "TAR";
  if (starts(b, 60, "BOOKMOBI", 8)) return "MOBI";
  if (starts(b, 0, "AT&TFORM", 8)) return "DJVU";
  if (starts(b, 0, "{\\rtf", 5)) return "RTF";
  if (starts(b, 0, "PK\3\4", 4)) {
    // Contêineres ZIP: OOXML, OpenDocument, EPUB...
    if (contains(b, "mimetypeapplication/epub+zip", 128)) return "EPUB";
    if (contains(b, "mimetypeapplication/vnd.oasis.opendocument.text", 128)) return "ODT";
    if (contains(b, "mimetypeapplication/vnd.oasis.opendocument.spreadsheet", 128)) return "ODS";
    if (contains(b, "mimetypeapplication/vnd.oasis.opendocument.presentation", 128)) return "ODP";
    if (contains(b, "word/")) return "DOCX";
    if (contains(b, "xl/")) return "XLSX";
    if (contains(b, "ppt/")) return "PPTX";
    if (ext == "docx") return "DOCX";
    if (ext == "xlsx") return "XLSX";
    if (ext == "pptx") return "PPTX";
    return "ZIP";
  }
  if (starts(b, 0, "\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1", 8)) {
    // OLE2: o formato exato depende da extensão.
    if (ext == "xls") return "XLS";
    if (ext == "ppt" || ext == "pps" || ext == "pot") return "PPT";
    return "DOC";
  }
  if (looks_like_text(b)) {
    if (contains(b, "<svg", 4096)) return "SVG";
    return nullptr;  // texto: decide pela extensão
  }
  return nullptr;
}

}  // namespace

extern "C" {

const char* fl_kind_name(int32_t kind) {
  switch (kind) {
    case FL_KIND_PDF: return "PDF";
    case FL_KIND_IMAGE: return "Imagens";
    case FL_KIND_VIDEO: return "Vídeos";
    case FL_KIND_AUDIO: return "Áudio";
    case FL_KIND_DOCUMENT: return "Documentos";
    case FL_KIND_SPREADSHEET: return "Planilhas";
    case FL_KIND_PRESENTATION: return "Apresentações";
    case FL_KIND_TEXT: return "Texto e código";
    case FL_KIND_ARCHIVE: return "Arquivos compactados";
    case FL_KIND_EBOOK: return "Livros digitais";
    default: return "Desconhecido";
  }
}

int fl_detect_file(const char* path_c, FlFileInfo* out) {
  if (!path_c || !out) return -1;
  std::memset(out, 0, sizeof *out);
  std::string path(path_c);
  std::string ext = fl::extension_of(path);
  fl::copy_str(out->ext, sizeof out->ext, ext);

  out->exists = fl::file_exists(path) ? 1 : 0;
  if (!out->exists) {
    fl::set_error("Arquivo não encontrado: " + path);
    return -2;
  }
  if (fl::is_directory(path)) {
    out->is_dir = 1;
    fl::copy_str(out->label, sizeof out->label, "Pasta");
    fl::copy_str(out->format, sizeof out->format, "Pasta");
    return 0;
  }
  out->size = fl::file_size(path);

  std::vector<uint8_t> head;
  fl::read_head(path, head, 64 * 1024);

  const TypeDef* by_e = by_ext(ext);
  const char* fmt = sniff(head, ext);
  const TypeDef* by_c = fmt ? by_format(fmt) : nullptr;

  const TypeDef* chosen = nullptr;
  if (by_c) {
    chosen = by_c;
    if (!by_e || by_e->kind == by_c->kind)
      out->detect = FL_DETECT_CONTENT;
    else
      out->detect = FL_DETECT_MISMATCH;
    // Extensão mais específica dentro do mesmo tipo (ex.: .jfif, .m4v).
    if (by_e && by_e->kind == by_c->kind && std::strcmp(by_e->format, by_c->format) == 0) chosen = by_e;
  } else if (by_e) {
    chosen = by_e;
    out->detect = FL_DETECT_EXTENSION;
  } else if (looks_like_text(head)) {
    out->kind = FL_KIND_TEXT;
    out->detect = FL_DETECT_CONTENT;
    fl::copy_str(out->format, sizeof out->format, ext.empty() ? "TXT" : fl::lower(ext));
    fl::copy_str(out->label, sizeof out->label, "Arquivo de texto");
    fl::copy_str(out->mime, sizeof out->mime, "text/plain");
    return 0;
  }

  if (chosen) {
    out->kind = chosen->kind;
    fl::copy_str(out->format, sizeof out->format, chosen->format);
    fl::copy_str(out->label, sizeof out->label, chosen->label);
    fl::copy_str(out->mime, sizeof out->mime, chosen->mime);
  } else {
    out->kind = FL_KIND_UNKNOWN;
    out->detect = FL_DETECT_NONE;
    std::string up = ext;
    for (auto& c : up) c = (char)std::toupper((unsigned char)c);
    fl::copy_str(out->format, sizeof out->format, up.empty() ? "?" : up);
    fl::copy_str(out->label, sizeof out->label, up.empty() ? "Arquivo" : "Arquivo " + up);
    fl::copy_str(out->mime, sizeof out->mime, "application/octet-stream");
  }
  return 0;
}

}  // extern "C"
