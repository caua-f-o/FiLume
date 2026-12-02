// FiLume core — file detection and app routing for the FiLume ecosystem.
//
// Pure C++20, no dependency on the Rust side. The Rust UI talks to it through
// the thin adapter in app/cpp/bridge.{hpp,cpp}, so this library can be built
// and tested on its own (see core/CMakeLists.txt).
#pragma once

#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace filume::core {

enum class FileKind : uint8_t {
    Document,
    Image,
    Audio,
    Video,
    Archive,
    Text,
    Executable,  // never routed to an app: shown as a warning
    Unknown,
};

// How the kind was established, strongest first.
enum class Method : uint8_t {
    Signature,      // magic bytes in the file header
    Extension,      // file name only
    TextHeuristic,  // content looks like UTF-8 text
    Unknown,
};

std::string_view kind_id(FileKind kind);
std::string_view kind_label(FileKind kind);  // user-facing, pt-BR
std::string_view method_label(Method method);

struct Detection {
    FileKind kind = FileKind::Unknown;
    std::string mime = "application/octet-stream";
    std::string label;  // e.g. "Imagem PNG"
    Method method = Method::Unknown;
};

// An app of the ecosystem. Names are placeholders until the final ones are set.
struct App {
    std::string id;
    std::string name;
    std::string tagline;
    uint32_t accent = 0;  // 0xRRGGBB
    std::vector<FileKind> kinds;
};

struct Resolution {
    std::string path;
    std::string file_name;
    std::string extension;  // lower-case, without the dot
    uint64_t size_bytes = 0;
    Detection detection;
    std::string app_id;              // empty when no app handles the file
    bool extension_mismatch = false; // name says one thing, content another
    bool remembered = false;         // the user chose "always open" for this extension
    std::string error;               // set when the file could not be read
};

struct LaunchPlan {
    std::string program;  // executable name, looked up by the caller
    std::vector<std::string> args;
};

// Header sniffing. Returns std::nullopt when no known signature matches.
std::optional<Detection> detect_signature(std::span<const uint8_t> header);
std::optional<Detection> detect_extension(std::string_view extension);
bool looks_like_text(std::span<const uint8_t> header);

class Engine {
public:
    // Bytes read from the start of a file for detection.
    static constexpr std::size_t kHeaderBytes = 4096;

    Engine();

    const std::vector<App>& apps() const { return apps_; }
    const App* find_app(std::string_view id) const;
    const App* app_for(FileKind kind) const;

    // Reads the header of `path` and decides which app should open it.
    Resolution resolve(const std::string& path) const;
    // Same decision from bytes already in memory (used by tests).
    Resolution resolve_bytes(std::string_view file_name, std::span<const uint8_t> header,
                             uint64_t size_bytes) const;

    // "Always open .ext with this app without asking".
    void remember(std::string_view extension, std::string_view app_id);
    void forget(std::string_view extension);

    LaunchPlan launch_plan(std::string_view app_id, const std::string& path) const;

private:
    std::vector<App> apps_;
    std::unordered_map<std::string, std::string> remembered_;
};

}  // namespace filume::core
