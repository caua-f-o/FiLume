fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    // C++ core + the cxx adapter, compiled into this crate.
    let core_sources = ["../core/src/detect.cpp", "../core/src/engine.cpp"];
    let mut build = cxx_build::bridge("src/core_ffi.rs");
    build
        .file("cpp/bridge.cpp")
        .files(core_sources)
        .include("../core/include")
        .std("c++20");
    if target_env == "msvc" {
        // Sources are UTF-8 (pt-BR strings); MSVC needs to be told.
        build.flag("/utf-8").flag("/W3").flag("/permissive-");
    } else {
        build.flag_if_supported("-Wall").flag_if_supported("-Wextra");
    }
    if target_os == "windows" && target_env == "gnu" {
        // MinGW builds: link the C++ runtime statically so filume.exe does not
        // need libstdc++-6.dll / libwinpthread-1.dll next to it.
        // (.cargo/config.toml stops cc from adding the dynamic one.) These go
        // last on the link line, after every object that needs them.
        build.cpp_link_stdlib(None);
        for arg in [
            "-Wl,-Bstatic", "-lstdc++", "-lgcc", "-lgcc_eh", "-lwinpthread", "-Wl,-Bdynamic",
            "-lmingwex", "-lmsvcrt", "-lkernel32",
        ] {
            println!("cargo:rustc-link-arg-bins={arg}");
        }
    }
    build.compile("filume_core");

    for path in core_sources
        .iter()
        .copied()
        .chain(["../core/include/filume/core.hpp", "cpp/bridge.hpp", "cpp/bridge.cpp", "src/core_ffi.rs"])
    {
        println!("cargo:rerun-if-changed={path}");
    }

    // Fluent is the visual language of this first version.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("failed to compile the Slint UI");

    // Windows is the target platform: embed the icon and version details in filume.exe.
    if target_os == "windows" {
        println!("cargo:rerun-if-changed=../assets/icon/filume.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../assets/icon/filume.ico")
            .set("ProductName", "FiLume")
            .set("FileDescription", "FiLume")
            .set("CompanyName", "FiLume")
            .set("LegalCopyright", "© FiLume")
            .set("OriginalFilename", "filume.exe")
            .set_language(0x0416); // pt-BR
        res.compile().expect("failed to embed the Windows resources");
    }
}
