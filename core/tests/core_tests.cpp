// Minimal self-contained tests for the FiLume core (no framework needed).
#include "filume/core.hpp"

#include <cstdio>
#include <initializer_list>
#include <string>
#include <vector>

using namespace filume::core;

static int failures = 0;

#define CHECK(cond)                                                       \
    do {                                                                  \
        if (!(cond)) {                                                    \
            std::fprintf(stderr, "%s:%d: FAILED: %s\n", __FILE__, __LINE__, #cond); \
            ++failures;                                                   \
        }                                                                 \
    } while (0)

static std::vector<uint8_t> bytes(std::initializer_list<int> list) {
    std::vector<uint8_t> v;
    for (int b : list) v.push_back(static_cast<uint8_t>(b));
    return v;
}

static std::vector<uint8_t> text(std::string_view s) { return {s.begin(), s.end()}; }

static std::vector<uint8_t> ftyp(std::string_view brand) {
    auto v = bytes({0, 0, 0, 0x20});
    for (char c : std::string_view("ftyp")) v.push_back(static_cast<uint8_t>(c));
    for (char c : brand) v.push_back(static_cast<uint8_t>(c));
    return v;
}

int main() {
    Engine engine;
    const auto png = bytes({0x89, 'P', 'N', 'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D});
    const auto zip = bytes({'P', 'K', 3, 4, 20, 0, 0, 0});

    {  // Signature and extension agree.
        auto r = engine.resolve_bytes("foto.PNG", png, 1234);
        CHECK(r.extension == "png");
        CHECK(r.detection.kind == FileKind::Image);
        CHECK(r.detection.method == Method::Signature);
        CHECK(r.app_id == "imagens");
        CHECK(!r.extension_mismatch);
        CHECK(r.size_bytes == 1234);
    }
    {  // Content wins over a lying name, and the mismatch is flagged.
        auto r = engine.resolve_bytes("relatorio.pdf", png, 10);
        CHECK(r.detection.kind == FileKind::Image);
        CHECK(r.extension_mismatch);
        CHECK(r.app_id == "imagens");
    }
    {  // ZIP-based office formats keep their document identity.
        auto r = engine.resolve_bytes("contrato.docx", zip, 10);
        CHECK(r.detection.kind == FileKind::Document);
        CHECK(!r.extension_mismatch);
        CHECK(r.app_id == "documentos");
        auto z = engine.resolve_bytes("fotos.zip", zip, 10);
        CHECK(z.app_id == "compactados");
    }
    {  // Executables are never routed, even disguised.
        auto r = engine.resolve_bytes("ferias.jpg", bytes({'M', 'Z', 0x90, 0}), 10);
        CHECK(r.detection.kind == FileKind::Executable);
        CHECK(r.extension_mismatch);
        CHECK(r.app_id.empty());
        auto e = engine.resolve_bytes("tool", bytes({0x7F, 'E', 'L', 'F', 2, 1}), 10);
        CHECK(e.detection.kind == FileKind::Executable);
        CHECK(e.app_id.empty());
    }
    {  // RIFF and ISO-BMFF sub-types.
        auto webp = engine.resolve_bytes("a.webp", text("RIFF0000WEBPVP8 "), 1);
        CHECK(webp.detection.kind == FileKind::Image);
        CHECK(webp.detection.method == Method::Signature);
        CHECK(engine.resolve_bytes("a.wav", text("RIFF0000WAVEfmt "), 1).detection.kind == FileKind::Audio);
        CHECK(engine.resolve_bytes("a.m4a", ftyp("M4A "), 1).app_id == "audio");
        CHECK(engine.resolve_bytes("a.heic", ftyp("heic"), 1).app_id == "imagens");
        CHECK(engine.resolve_bytes("a.mp4", ftyp("isom"), 1).app_id == "video");
    }
    {  // Ogg/Matroska: the extension decides audio vs video.
        CHECK(engine.resolve_bytes("clip.ogv", text("OggS"), 1).app_id == "video");
        CHECK(engine.resolve_bytes("song.ogg", text("OggS"), 1).app_id == "audio");
        CHECK(engine.resolve_bytes("clip.webm", bytes({0x1A, 0x45, 0xDF, 0xA3}), 1).app_id == "video");
    }
    {  // Text: by extension, by heuristic, and binary disguised as text.
        CHECK(engine.resolve_bytes("main.rs", text("fn main() {}\n"), 1).app_id == "texto");
        auto heur = engine.resolve_bytes("LEIA-ME", text("Olá, mundo — ação!\n"), 1);
        CHECK(heur.detection.method == Method::TextHeuristic);
        CHECK(heur.app_id == "texto");
        auto bin = engine.resolve_bytes("notas.txt", bytes({0, 1, 2, 3, 0xFF}), 1);
        CHECK(bin.extension_mismatch);
        auto sh = engine.resolve_bytes("build.sh", text("#!/bin/sh\necho hi\n"), 1);
        CHECK(sh.detection.kind == FileKind::Text);
    }
    {  // Unknown content gets no app.
        auto r = engine.resolve_bytes("dados.bin", bytes({0, 0xFE, 0x13, 0x77}), 4);
        CHECK(r.detection.kind == FileKind::Unknown);
        CHECK(r.app_id.empty());
    }
    {  // Remembered choices apply only when the content matches the name.
        Engine e;
        e.remember("PNG", "texto");
        auto r = e.resolve_bytes("x.png", png, 1);
        CHECK(r.remembered);
        CHECK(r.app_id == "texto");
        auto lie = e.resolve_bytes("x.png", zip, 1);
        CHECK(!lie.remembered);
        e.forget("png");
        CHECK(!e.resolve_bytes("x.png", png, 1).remembered);
        e.remember("png", "nao-existe");
        CHECK(!e.resolve_bytes("x.png", png, 1).remembered);
    }
    {  // Missing file is reported, not thrown.
        auto r = engine.resolve("/caminho/que/nao/existe.png");
        CHECK(!r.error.empty());
        CHECK(r.app_id.empty());
    }
    {
        auto plan = engine.launch_plan("imagens", "/tmp/a.png");
        CHECK(plan.program == "filume-imagens");
        CHECK(plan.args.size() == 1 && plan.args[0] == "/tmp/a.png");
    }

    if (failures == 0) std::puts("filume core: all tests passed");
    return failures == 0 ? 0 : 1;
}
