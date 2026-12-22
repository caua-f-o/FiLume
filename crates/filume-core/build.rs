//! Compila o núcleo C++ (../../core) e o vincula estaticamente.
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../core");
    let target = std::env::var("TARGET").unwrap();
    let windows = target.contains("windows");
    // qpdf + libjpeg-turbo + zlib estáticos (tools/build_deps.sh)
    let deps = root.join("third_party/deps").join(if windows { "windows" } else { "linux" });
    assert!(
        deps.join("lib/libqpdf.a").exists(),
        "faltam as bibliotecas do motor de compressão: rode tools/build_deps.sh <pasta>"
    );

    let sources = ["common", "filetype", "registry", "storage", "image", "pdf", "naps2", "deskew", "escl", "http", "winchrome", "winassoc", "print", "compress", "compress_fonts", "merge", "split", "protect", "redact", "compare", "edit", "edit_fonts", "extract", "clipboard", "video", "speech", "download", "ffapi", "vsplit", "vcompress", "vedit", "mconvert", "sandbox", "ai", "upscale", "matte", "faces", "scan", "scan_wia", "lexer"];
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .define("FL_VERSION", format!("\"{}\"", std::env::var("CARGO_PKG_VERSION").unwrap()).as_str())
        .include(root.join("include"))
        .include(root.join("third_party/stb"))
        .include(root.join("third_party/lexilla/include"))
        .include(root.join("third_party/lexilla/lexlib"))
        .include(root.join("third_party/pdfium"))
        .include(root.join("third_party/mpv"))
        // só os cabeçalhos: o whisper.cpp é carregado em tempo de execução (tools/build_whisper.sh)
        .include(root.join("third_party/whisper.cpp/include"))
        .include(root.join("third_party/whisper.cpp/ggml/include"))
        // só os cabeçalhos: o FFmpeg é carregado em tempo de execução (tools/build_ffmpeg.sh)
        .include(root.join("third_party/ffmpeg/include"))
        .include(deps.join("include"))
        .warnings(false)
        .opt_level(2);
    for s in sources {
        let p = root.join("src").join(format!("{s}.cpp"));
        println!("cargo:rerun-if-changed={}", p.display());
        build.file(p);
    }
    println!("cargo:rerun-if-changed={}", root.join("include/filume_core.h").display());
    println!("cargo:rerun-if-changed={}", root.join("src/common.hpp").display());
    for h in ["image_internal.hpp", "edit_internal.hpp", "agl.hpp", "base14.hpp", "edit_obj.inl", "edit_flow.inl", "edit_annot.inl", "codec.hpp"] {
        println!("cargo:rerun-if-changed={}", root.join("src").join(h).display());
    }

    // cores de código do FiTXT; só entra nos executáveis que usam fl_lex_*
    let lexilla = root.join("third_party/lexilla");
    println!("cargo:rerun-if-changed={}", lexilla.display());
    let compile_lexilla = || {
        let mut b = cc::Build::new();
        b.cpp(true).std("c++20").warnings(false).opt_level(2).cpp_link_stdlib(None);
        // Sci_Position.h usa intptr_t sem incluir o cabeçalho
        b.flag("-include").flag("cstdint");
        b.include(lexilla.join("include")).include(lexilla.join("lexlib"));
        for d in ["lexlib", "lexers"] {
            let mut v: Vec<_> = std::fs::read_dir(lexilla.join(d)).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "cxx")).collect();
            v.sort();
            b.files(v);
        }
        b.compile("lexilla");
    };

    let link_deps = || {
        println!("cargo:rustc-link-search=native={}", deps.join("lib").display());
        for l in ["qpdf", "harfbuzz", "jpeg", "z"] {
            println!("cargo:rustc-link-lib=static={l}");
        }
    };
    for l in ["libqpdf.a", "libharfbuzz.a"] {
        println!("cargo:rerun-if-changed={}", deps.join("lib").join(l).display());
    }

    if windows && target.contains("gnu") {
        // Runtime C++ estático: o executável não depende de DLLs do MinGW.
        build.cpp_link_stdlib(None);
        build.compile("filume_core");
        compile_lexilla();
        link_deps();
        let cxx = std::env::var("CXX_x86_64_pc_windows_gnu").unwrap_or_else(|_| "x86_64-w64-mingw32-g++".into());
        for lib in ["libstdc++.a", "libwinpthread.a"] {
            if let Ok(out) = Command::new(&cxx).arg(format!("-print-file-name={lib}")).output() {
                let p = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim().to_string());
                if let Some(dir) = p.parent() {
                    if p.is_absolute() {
                        println!("cargo:rustc-link-search=native={}", dir.display());
                    }
                }
            }
        }
        println!("cargo:rustc-link-lib=static=stdc++");
        println!("cargo:rustc-link-lib=static=winpthread");
        for l in ["windowscodecs", "ole32", "oleaut32", "shell32", "user32", "uuid", "dwmapi", "ws2_32", "advapi32", "winspool", "gdi32", "winhttp"] {
            println!("cargo:rustc-link-lib=dylib={l}");
        }
    } else if windows {
        build.compile("filume_core");
        compile_lexilla();
        link_deps();
        for l in ["windowscodecs", "ole32", "oleaut32", "shell32", "user32", "dwmapi", "ws2_32", "advapi32", "winspool", "gdi32", "winhttp"] {
            println!("cargo:rustc-link-lib=dylib={l}");
        }
    } else {
        build.compile("filume_core");
        compile_lexilla();
        link_deps();
        println!("cargo:rustc-link-lib=dylib=dl");
        println!("cargo:rustc-link-lib=dylib=pthread");
    }
}
