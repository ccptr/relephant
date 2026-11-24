fn main() {
    // C providers are compiled with -DELEPHANT_BUILTIN, which makes
    // ELEPHANT_EXPORT_PROVIDER(id) define `elephant_builtin_<id>` instead of
    // the shared-object entry point.
    #[cfg(feature = "builtin-hello-c")]
    {
        println!("cargo:rerun-if-changed=../../providers/hello-c/hello.c");
        println!("cargo:rerun-if-changed=../../include/elephant/provider.h");
        cc::Build::new()
            .file("../../providers/hello-c/hello.c")
            .include("../../include")
            .define("ELEPHANT_BUILTIN", None)
            .flag("-std=c11")
            .warnings_into_errors(true)
            .compile("elephant_builtin_hello_c");
    }
}
