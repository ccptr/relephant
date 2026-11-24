//! Providers linked into the server binary, selected by cargo features
//! (`builtin-<name>`). They are registered through the same `el_provider`
//! descriptor as shared-object providers.

use relephant_abi::el_provider;

pub type Entry = fn() -> *const el_provider;

#[cfg(feature = "builtin-hello-c")]
unsafe extern "C" {
    // providers/hello-c/hello.c compiled with -DRELEPHANT_BUILTIN (build.rs).
    fn relephant_builtin_hello_c() -> *const el_provider;
}

/// Entry points of all compiled-in providers.
pub fn entries() -> Vec<Entry> {
    #[allow(unused_mut)]
    let mut v: Vec<Entry> = Vec::new();
    #[cfg(feature = "builtin-desktopapplications")]
    v.push(|| desktopapplications::descriptor());
    #[cfg(feature = "builtin-runner")]
    v.push(|| runner::descriptor());
    #[cfg(feature = "builtin-echo")]
    v.push(|| echo::descriptor());
    #[cfg(feature = "builtin-ticker")]
    v.push(|| ticker::descriptor());
    #[cfg(feature = "builtin-hello-c")]
    v.push(|| unsafe { relephant_builtin_hello_c() });
    v
}
