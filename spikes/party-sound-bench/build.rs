fn main() {
    println!("cargo::rerun-if-env-changed=CHROMAPRINT_LIB");
    let lib =
        std::env::var("CHROMAPRINT_LIB").expect("CHROMAPRINT_LIB: folder of libchromaprint.a");
    println!("cargo::rustc-link-search=native={lib}");
    println!("cargo::rustc-link-lib=static=chromaprint");
    let cpp = if cfg!(target_os = "macos") {
        "c++"
    } else {
        "stdc++"
    };
    println!("cargo::rustc-link-lib={cpp}");
}
