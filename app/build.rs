fn main() {
    // C++ core + the cxx adapter, compiled into this crate.
    let core_sources = ["../core/src/detect.cpp", "../core/src/engine.cpp"];
    let mut build = cxx_build::bridge("src/core_ffi.rs");
    build
        .file("cpp/bridge.cpp")
        .files(core_sources)
        .include("../core/include")
        .std("c++20")
        .flag_if_supported("/utf-8")
        .flag_if_supported("-Wall")
        .flag_if_supported("-Wextra");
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
}
