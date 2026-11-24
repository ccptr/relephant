fn main() {
    // C providers are compiled with -DRELEPHANT_BUILTIN, which makes
    // RELEPHANT_EXPORT_PROVIDER(id) define `relephant_builtin_<id>` instead of
    // the shared-object entry point.
    #[cfg(feature = "builtin-hello-c")]
    {
        println!("cargo:rerun-if-changed=../../providers/hello-c/hello.c");
        println!("cargo:rerun-if-changed=../../include/relephant/provider.h");
        cc::Build::new()
            .file("../../providers/hello-c/hello.c")
            .include("../../include")
            .define("RELEPHANT_BUILTIN", None)
            .flag("-std=c11")
            .warnings_into_errors(true)
            .compile("relephant_builtin_hello_c");
    }
}
