#include "filume/core.hpp"

#include <algorithm>
#include <array>
#include <cstring>

namespace filume::core {
namespace {

Detection make(FileKind kind, std::string mime, std::string label, Method method) {
    return Detection{kind, std::move(mime), std::move(label), method};
}

bool starts_with(std::span<const uint8_t> data, std::initializer_list<uint8_t> magic,
                 std::size_t offset = 0) {
    if (data.size() < offset + magic.size()) return false;
    return std::equal(magic.begin(), magic.end(), data.begin() + static_cast<std::ptrdiff_t>(offset));
}

bool has_ascii(std::span<const uint8_t> data, std::size_t offset, std::string_view text) {
    if (data.size() < offset + text.size()) return false;
    return std::memcmp(data.data() + offset, text.data(), text.size()) == 0;
}

struct ExtEntry {
    std::string_view ext;
    FileKind kind;
    std::string_view mime;
    std::string_view label;
};

// Extension table. Container formats (docx, epub…) are listed here so that a ZIP
// signature does not override them.
constexpr std::array kExtensions = {
    // Documents
    ExtEntry{"pdf", FileKind::Document, "application/pdf", "Documento PDF"},
    ExtEntry{"docx", FileKind::Document, "application/vnd.openxmlformats-officedocument.wordprocessingml.document", "Documento do Word"},
    ExtEntry{"doc", FileKind::Document, "application/msword", "Documento do Word (antigo)"},
    ExtEntry{"odt", FileKind::Document, "application/vnd.oasis.opendocument.text", "Documento ODT"},
    ExtEntry{"rtf", FileKind::Document, "application/rtf", "Documento RTF"},
    ExtEntry{"epub", FileKind::Document, "application/epub+zip", "Livro EPUB"},
    ExtEntry{"xlsx", FileKind::Document, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "Planilha do Excel"},
    ExtEntry{"ods", FileKind::Document, "application/vnd.oasis.opendocument.spreadsheet", "Planilha ODS"},
    ExtEntry{"pptx", FileKind::Document, "application/vnd.openxmlformats-officedocument.presentationml.presentation", "Apresentação do PowerPoint"},
    ExtEntry{"odp", FileKind::Document, "application/vnd.oasis.opendocument.presentation", "Apresentação ODP"},
    // Images
    ExtEntry{"png", FileKind::Image, "image/png", "Imagem PNG"},
    ExtEntry{"jpg", FileKind::Image, "image/jpeg", "Imagem JPEG"},
    ExtEntry{"jpeg", FileKind::Image, "image/jpeg", "Imagem JPEG"},
    ExtEntry{"gif", FileKind::Image, "image/gif", "Imagem GIF"},
    ExtEntry{"webp", FileKind::Image, "image/webp", "Imagem WebP"},
    ExtEntry{"bmp", FileKind::Image, "image/bmp", "Imagem BMP"},
    ExtEntry{"tif", FileKind::Image, "image/tiff", "Imagem TIFF"},
    ExtEntry{"tiff", FileKind::Image, "image/tiff", "Imagem TIFF"},
    ExtEntry{"ico", FileKind::Image, "image/vnd.microsoft.icon", "Ícone"},
    ExtEntry{"svg", FileKind::Image, "image/svg+xml", "Imagem SVG"},
    ExtEntry{"heic", FileKind::Image, "image/heic", "Imagem HEIC"},
    ExtEntry{"avif", FileKind::Image, "image/avif", "Imagem AVIF"},
    // Audio
    ExtEntry{"mp3", FileKind::Audio, "audio/mpeg", "Áudio MP3"},
    ExtEntry{"wav", FileKind::Audio, "audio/wav", "Áudio WAV"},
    ExtEntry{"flac", FileKind::Audio, "audio/flac", "Áudio FLAC"},
    ExtEntry{"ogg", FileKind::Audio, "audio/ogg", "Áudio Ogg"},
    ExtEntry{"oga", FileKind::Audio, "audio/ogg", "Áudio Ogg"},
    ExtEntry{"opus", FileKind::Audio, "audio/opus", "Áudio Opus"},
    ExtEntry{"m4a", FileKind::Audio, "audio/mp4", "Áudio M4A"},
    ExtEntry{"aac", FileKind::Audio, "audio/aac", "Áudio AAC"},
    // Video
    ExtEntry{"mp4", FileKind::Video, "video/mp4", "Vídeo MP4"},
    ExtEntry{"m4v", FileKind::Video, "video/mp4", "Vídeo MP4"},
    ExtEntry{"mov", FileKind::Video, "video/quicktime", "Vídeo QuickTime"},
    ExtEntry{"mkv", FileKind::Video, "video/x-matroska", "Vídeo MKV"},
    ExtEntry{"webm", FileKind::Video, "video/webm", "Vídeo WebM"},
    ExtEntry{"avi", FileKind::Video, "video/x-msvideo", "Vídeo AVI"},
    ExtEntry{"ogv", FileKind::Video, "video/ogg", "Vídeo Ogg"},
    // Archives
    ExtEntry{"zip", FileKind::Archive, "application/zip", "Arquivo ZIP"},
    ExtEntry{"7z", FileKind::Archive, "application/x-7z-compressed", "Arquivo 7-Zip"},
    ExtEntry{"rar", FileKind::Archive, "application/vnd.rar", "Arquivo RAR"},
    ExtEntry{"gz", FileKind::Archive, "application/gzip", "Arquivo GZip"},
    ExtEntry{"tgz", FileKind::Archive, "application/gzip", "Arquivo TAR.GZ"},
    ExtEntry{"tar", FileKind::Archive, "application/x-tar", "Arquivo TAR"},
    ExtEntry{"xz", FileKind::Archive, "application/x-xz", "Arquivo XZ"},
    ExtEntry{"bz2", FileKind::Archive, "application/x-bzip2", "Arquivo BZip2"},
    ExtEntry{"zst", FileKind::Archive, "application/zstd", "Arquivo Zstandard"},
    // Text & code
    ExtEntry{"txt", FileKind::Text, "text/plain", "Texto"},
    ExtEntry{"md", FileKind::Text, "text/markdown", "Markdown"},
    ExtEntry{"csv", FileKind::Text, "text/csv", "Tabela CSV"},
    ExtEntry{"json", FileKind::Text, "application/json", "JSON"},
    ExtEntry{"xml", FileKind::Text, "application/xml", "XML"},
    ExtEntry{"yaml", FileKind::Text, "application/yaml", "YAML"},
    ExtEntry{"yml", FileKind::Text, "application/yaml", "YAML"},
    ExtEntry{"toml", FileKind::Text, "application/toml", "TOML"},
    ExtEntry{"ini", FileKind::Text, "text/plain", "Configuração INI"},
    ExtEntry{"log", FileKind::Text, "text/plain", "Log"},
    ExtEntry{"html", FileKind::Text, "text/html", "Página HTML"},
    ExtEntry{"css", FileKind::Text, "text/css", "Folha de estilo CSS"},
    ExtEntry{"js", FileKind::Text, "text/javascript", "Código JavaScript"},
    ExtEntry{"ts", FileKind::Text, "text/x-typescript", "Código TypeScript"},
    ExtEntry{"c", FileKind::Text, "text/x-c", "Código C"},
    ExtEntry{"h", FileKind::Text, "text/x-c", "Cabeçalho C/C++"},
    ExtEntry{"cpp", FileKind::Text, "text/x-c++", "Código C++"},
    ExtEntry{"hpp", FileKind::Text, "text/x-c++", "Cabeçalho C++"},
    ExtEntry{"rs", FileKind::Text, "text/x-rust", "Código Rust"},
    ExtEntry{"py", FileKind::Text, "text/x-python", "Código Python"},
    ExtEntry{"java", FileKind::Text, "text/x-java", "Código Java"},
    ExtEntry{"sh", FileKind::Text, "application/x-sh", "Script de shell"},
    ExtEntry{"slint", FileKind::Text, "text/plain", "Interface Slint"},
    // Executables: recognised so they can be refused
    ExtEntry{"exe", FileKind::Executable, "application/vnd.microsoft.portable-executable", "Programa do Windows"},
    ExtEntry{"dll", FileKind::Executable, "application/vnd.microsoft.portable-executable", "Biblioteca do Windows"},
    ExtEntry{"msi", FileKind::Executable, "application/x-msi", "Instalador do Windows"},
    ExtEntry{"so", FileKind::Executable, "application/x-sharedlib", "Biblioteca compartilhada"},
    ExtEntry{"bat", FileKind::Executable, "application/x-bat", "Script em lote do Windows"},
    ExtEntry{"ps1", FileKind::Executable, "text/x-powershell", "Script do PowerShell"},
    ExtEntry{"appimage", FileKind::Executable, "application/x-executable", "AppImage"},
};

Detection riff(std::span<const uint8_t> h) {
    if (has_ascii(h, 8, "WEBP")) return make(FileKind::Image, "image/webp", "Imagem WebP", Method::Signature);
    if (has_ascii(h, 8, "WAVE")) return make(FileKind::Audio, "audio/wav", "Áudio WAV", Method::Signature);
    if (has_ascii(h, 8, "AVI ")) return make(FileKind::Video, "video/x-msvideo", "Vídeo AVI", Method::Signature);
    return make(FileKind::Unknown, "application/octet-stream", "Contêiner RIFF", Method::Signature);
}

// ISO base media ("ftyp" box): MP4, MOV, M4A, HEIC, AVIF share it.
Detection iso_bmff(std::span<const uint8_t> h) {
    std::string brand(reinterpret_cast<const char*>(h.data()) + 8, 4);
    if (brand == "M4A " || brand == "M4B ")
        return make(FileKind::Audio, "audio/mp4", "Áudio M4A", Method::Signature);
    if (brand == "heic" || brand == "heix" || brand == "mif1" || brand == "msf1")
        return make(FileKind::Image, "image/heic", "Imagem HEIC", Method::Signature);
    if (brand == "avif" || brand == "avis")
        return make(FileKind::Image, "image/avif", "Imagem AVIF", Method::Signature);
    if (brand == "qt  ") return make(FileKind::Video, "video/quicktime", "Vídeo QuickTime", Method::Signature);
    return make(FileKind::Video, "video/mp4", "Vídeo MP4", Method::Signature);
}

}  // namespace

std::string_view kind_id(FileKind kind) {
    switch (kind) {
        case FileKind::Document: return "document";
        case FileKind::Image: return "image";
        case FileKind::Audio: return "audio";
        case FileKind::Video: return "video";
        case FileKind::Archive: return "archive";
        case FileKind::Text: return "text";
        case FileKind::Executable: return "executable";
        case FileKind::Unknown: break;
    }
    return "unknown";
}

std::string_view kind_label(FileKind kind) {
    switch (kind) {
        case FileKind::Document: return "Documento";
        case FileKind::Image: return "Imagem";
        case FileKind::Audio: return "Áudio";
        case FileKind::Video: return "Vídeo";
        case FileKind::Archive: return "Arquivo compactado";
        case FileKind::Text: return "Texto e código";
        case FileKind::Executable: return "Executável";
        case FileKind::Unknown: break;
    }
    return "Desconhecido";
}

std::string_view method_label(Method method) {
    switch (method) {
        case Method::Signature: return "assinatura do conteúdo";
        case Method::Extension: return "extensão do nome";
        case Method::TextHeuristic: return "análise do conteúdo (texto)";
        case Method::Unknown: break;
    }
    return "não identificado";
}

std::optional<Detection> detect_signature(std::span<const uint8_t> h) {
    const auto sig = Method::Signature;
    if (starts_with(h, {0x89, 'P', 'N', 'G', 0x0D, 0x0A, 0x1A, 0x0A}))
        return make(FileKind::Image, "image/png", "Imagem PNG", sig);
    if (starts_with(h, {0xFF, 0xD8, 0xFF})) return make(FileKind::Image, "image/jpeg", "Imagem JPEG", sig);
    if (has_ascii(h, 0, "GIF87a") || has_ascii(h, 0, "GIF89a"))
        return make(FileKind::Image, "image/gif", "Imagem GIF", sig);
    if (has_ascii(h, 0, "BM") && h.size() >= 14) return make(FileKind::Image, "image/bmp", "Imagem BMP", sig);
    if (starts_with(h, {'I', 'I', 0x2A, 0x00}) || starts_with(h, {'M', 'M', 0x00, 0x2A}))
        return make(FileKind::Image, "image/tiff", "Imagem TIFF", sig);
    if (starts_with(h, {0x00, 0x00, 0x01, 0x00})) return make(FileKind::Image, "image/vnd.microsoft.icon", "Ícone", sig);
    if (has_ascii(h, 0, "RIFF") && h.size() >= 12) return riff(h);
    if (has_ascii(h, 4, "ftyp") && h.size() >= 12) return iso_bmff(h);
    if (has_ascii(h, 0, "%PDF-")) return make(FileKind::Document, "application/pdf", "Documento PDF", sig);
    if (has_ascii(h, 0, "{\\rtf")) return make(FileKind::Document, "application/rtf", "Documento RTF", sig);
    if (starts_with(h, {0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1}))
        return make(FileKind::Document, "application/x-ole-storage", "Documento do Office (antigo)", sig);
    if (has_ascii(h, 0, "ID3") || starts_with(h, {0xFF, 0xFB}) || starts_with(h, {0xFF, 0xF3}) ||
        starts_with(h, {0xFF, 0xF2}))
        return make(FileKind::Audio, "audio/mpeg", "Áudio MP3", sig);
    if (has_ascii(h, 0, "fLaC")) return make(FileKind::Audio, "audio/flac", "Áudio FLAC", sig);
    if (has_ascii(h, 0, "OggS")) return make(FileKind::Audio, "audio/ogg", "Áudio Ogg", sig);
    if (starts_with(h, {0x1A, 0x45, 0xDF, 0xA3})) return make(FileKind::Video, "video/x-matroska", "Vídeo MKV/WebM", sig);
    if (starts_with(h, {'P', 'K', 0x03, 0x04}) || starts_with(h, {'P', 'K', 0x05, 0x06}))
        return make(FileKind::Archive, "application/zip", "Arquivo ZIP", sig);
    if (starts_with(h, {'7', 'z', 0xBC, 0xAF, 0x27, 0x1C}))
        return make(FileKind::Archive, "application/x-7z-compressed", "Arquivo 7-Zip", sig);
    if (has_ascii(h, 0, "Rar!")) return make(FileKind::Archive, "application/vnd.rar", "Arquivo RAR", sig);
    if (starts_with(h, {0x1F, 0x8B})) return make(FileKind::Archive, "application/gzip", "Arquivo GZip", sig);
    if (starts_with(h, {0xFD, '7', 'z', 'X', 'Z', 0x00})) return make(FileKind::Archive, "application/x-xz", "Arquivo XZ", sig);
    if (has_ascii(h, 0, "BZh")) return make(FileKind::Archive, "application/x-bzip2", "Arquivo BZip2", sig);
    if (starts_with(h, {0x28, 0xB5, 0x2F, 0xFD})) return make(FileKind::Archive, "application/zstd", "Arquivo Zstandard", sig);
    if (has_ascii(h, 257, "ustar")) return make(FileKind::Archive, "application/x-tar", "Arquivo TAR", sig);
    // Executables
    if (starts_with(h, {0x7F, 'E', 'L', 'F'})) return make(FileKind::Executable, "application/x-elf", "Programa ELF", sig);
    if (has_ascii(h, 0, "MZ")) return make(FileKind::Executable, "application/vnd.microsoft.portable-executable", "Programa do Windows", sig);
    if (starts_with(h, {0xCF, 0xFA, 0xED, 0xFE}) || starts_with(h, {0xCE, 0xFA, 0xED, 0xFE}) ||
        starts_with(h, {0xCA, 0xFE, 0xBA, 0xBE}))
        return make(FileKind::Executable, "application/x-mach-binary", "Programa do macOS", sig);
    if (has_ascii(h, 0, "#!")) return make(FileKind::Executable, "text/x-script", "Script executável", sig);
    return std::nullopt;
}

std::optional<Detection> detect_extension(std::string_view ext) {
    for (const auto& e : kExtensions) {
        if (e.ext == ext)
            return make(e.kind, std::string(e.mime), std::string(e.label), Method::Extension);
    }
    return std::nullopt;
}

bool looks_like_text(std::span<const uint8_t> h) {
    if (h.empty()) return false;
    std::size_t i = 0;
    // Skip a UTF-8 BOM.
    if (h.size() >= 3 && h[0] == 0xEF && h[1] == 0xBB && h[2] == 0xBF) i = 3;
    std::size_t control = 0;
    while (i < h.size()) {
        const uint8_t c = h[i];
        if (c == 0) return false;
        if (c < 0x80) {
            if (c < 0x20 && c != '\n' && c != '\r' && c != '\t' && c != '\f') ++control;
            ++i;
            continue;
        }
        // Validate a UTF-8 multi-byte sequence.
        std::size_t len = (c & 0xE0) == 0xC0 ? 2 : (c & 0xF0) == 0xE0 ? 3 : (c & 0xF8) == 0xF0 ? 4 : 0;
        if (len == 0) return false;
        if (i + len > h.size()) break;  // sequence cut by the header limit
        for (std::size_t k = 1; k < len; ++k)
            if ((h[i + k] & 0xC0) != 0x80) return false;
        i += len;
    }
    return control * 100 <= h.size();  // tolerate up to 1% stray control bytes
}

}  // namespace filume::core
