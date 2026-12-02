#include "filume/core.hpp"

#include <algorithm>
#include <cctype>
#include <filesystem>
#include <fstream>
#include <system_error>

namespace filume::core {
namespace fs = std::filesystem;

namespace {

std::string lower(std::string_view s) {
    std::string out(s);
    std::transform(out.begin(), out.end(), out.begin(),
                   [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
    return out;
}

std::string extension_of(std::string_view file_name) {
    const auto dot = file_name.rfind('.');
    if (dot == std::string_view::npos || dot == 0 || dot + 1 == file_name.size()) return {};
    return lower(file_name.substr(dot + 1));
}

// Formats whose ZIP container is expected: trust the extension, not the
// generic "ZIP" signature.
bool is_zip_based(std::string_view ext) {
    constexpr std::string_view kZipBased[] = {"docx", "xlsx", "pptx", "odt", "ods", "odp", "epub"};
    return std::find(std::begin(kZipBased), std::end(kZipBased), ext) != std::end(kZipBased);
}

bool is_ole_based(std::string_view ext) { return ext == "doc" || ext == "msi"; }

// Paths cross the API as UTF-8 (they come from Rust strings). On Windows a
// plain std::string would be read in the ANSI code page, so go through u8string.
fs::path path_from_utf8(const std::string& utf8) {
    return fs::path(std::u8string(utf8.begin(), utf8.end()));
}

std::string utf8_of(const fs::path& p) {
    const std::u8string s = p.u8string();
    return std::string(s.begin(), s.end());
}

}  // namespace

Engine::Engine() {
    // Placeholder catalogue: final names of the ecosystem apps come later.
    apps_ = {
        {"documentos", "Documentos", "PDF, Word, planilhas e livros", 0x4F8EF7, {FileKind::Document}},
        {"imagens", "Imagens", "Fotos, ilustrações e ícones", 0xF6C343, {FileKind::Image}},
        {"audio", "Áudio", "Músicas, gravações e podcasts", 0xE8735A, {FileKind::Audio}},
        {"video", "Vídeo", "Filmes, clipes e gravações de tela", 0xB57BEE, {FileKind::Video}},
        {"compactados", "Compactados", "ZIP, 7z, RAR, TAR…", 0x9CBF5A, {FileKind::Archive}},
        {"texto", "Texto e Código", "Notas, dados e código-fonte", 0x4CC2B5, {FileKind::Text}},
    };
}

const App* Engine::find_app(std::string_view id) const {
    for (const auto& app : apps_)
        if (app.id == id) return &app;
    return nullptr;
}

const App* Engine::app_for(FileKind kind) const {
    for (const auto& app : apps_)
        if (std::find(app.kinds.begin(), app.kinds.end(), kind) != app.kinds.end()) return &app;
    return nullptr;
}

Resolution Engine::resolve(const std::string& path) const {
    const fs::path p = path_from_utf8(path);
    const std::string name = utf8_of(p.filename());

    std::error_code ec;
    if (!fs::is_regular_file(p, ec)) {
        Resolution r;
        r.path = path;
        r.file_name = name;
        r.extension = extension_of(name);
        r.error = ec ? ec.message() : "não é um arquivo comum";
        return r;
    }
    const auto size = fs::file_size(p, ec);

    std::vector<uint8_t> header(kHeaderBytes);
    std::ifstream in(p, std::ios::binary);
    if (!in) {
        Resolution r;
        r.path = path;
        r.file_name = name;
        r.extension = extension_of(name);
        r.error = "sem permissão de leitura";
        return r;
    }
    in.read(reinterpret_cast<char*>(header.data()), static_cast<std::streamsize>(header.size()));
    header.resize(static_cast<std::size_t>(in.gcount()));

    Resolution r = resolve_bytes(name, header, ec ? 0 : size);
    r.path = path;
    return r;
}

Resolution Engine::resolve_bytes(std::string_view file_name, std::span<const uint8_t> header,
                                 uint64_t size_bytes) const {
    Resolution r;
    r.path = std::string(file_name);
    r.file_name = std::string(file_name);
    r.extension = extension_of(file_name);
    r.size_bytes = size_bytes;

    const auto by_sig = detect_signature(header);
    const auto by_ext = detect_extension(r.extension);

    if (by_sig && by_ext) {
        const bool container_ok =
            (by_sig->mime == "application/zip" && is_zip_based(r.extension)) ||
            (by_sig->mime == "application/x-ole-storage" && is_ole_based(r.extension)) ||
            // Ogg and Matroska carry audio or video; the extension tells which.
            (by_sig->mime == "audio/ogg" && by_ext->mime.ends_with("/ogg")) ||
            (by_sig->mime == "video/x-matroska" && (r.extension == "webm" || r.extension == "mkv")) ||
            // "#!" scripts with a known text extension (e.g. .sh, .py).
            (by_sig->mime == "text/x-script" && by_ext->kind == FileKind::Text);
        if (container_ok) {
            r.detection = *by_ext;
            r.detection.method = Method::Signature;
            if (by_sig->mime == "text/x-script") r.detection.method = Method::Extension;
        } else {
            r.detection = *by_sig;
            r.extension_mismatch = by_sig->kind != by_ext->kind;
        }
    } else if (by_sig) {
        r.detection = *by_sig;
    } else if (by_ext) {
        r.detection = *by_ext;
        // A "text" extension whose content is binary is suspicious.
        if (by_ext->kind == FileKind::Text && !header.empty() && !looks_like_text(header))
            r.extension_mismatch = true;
    } else if (looks_like_text(header)) {
        r.detection = Detection{FileKind::Text, "text/plain", "Texto", Method::TextHeuristic};
    }

    // An empty file has no content to contradict its name.
    if (header.empty()) r.extension_mismatch = false;

    if (r.detection.kind != FileKind::Executable && r.detection.kind != FileKind::Unknown) {
        if (auto it = remembered_.find(r.extension); it != remembered_.end() && !r.extension_mismatch &&
                                                     find_app(it->second) != nullptr) {
            r.app_id = it->second;
            r.remembered = true;
        } else if (const App* app = app_for(r.detection.kind)) {
            r.app_id = app->id;
        }
    }
    return r;
}

void Engine::remember(std::string_view extension, std::string_view app_id) {
    if (extension.empty() || find_app(app_id) == nullptr) return;
    remembered_[lower(extension)] = std::string(app_id);
}

void Engine::forget(std::string_view extension) { remembered_.erase(lower(extension)); }

LaunchPlan Engine::launch_plan(std::string_view app_id, const std::string& path) const {
    // Every ecosystem app ships as "filume-<id>" and takes the file as argument.
    return LaunchPlan{"filume-" + std::string(app_id), {path}};
}

}  // namespace filume::core
