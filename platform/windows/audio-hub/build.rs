fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .flag_if_supported("/EHsc")
        .file("src/wasapi.cpp")
        .file("src/opus.cpp")
        .compile("capyio_wasapi");
    for lib in [
        "ole32",
        "mmdevapi",
        "cfgmgr32",
        "propsys",
        "uuid",
        "mfplat",
        "mfuuid",
        "runtimeobject",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
    println!("cargo:rerun-if-changed=src/wasapi.cpp");
    println!("cargo:rerun-if-changed=src/opus.cpp");
}
