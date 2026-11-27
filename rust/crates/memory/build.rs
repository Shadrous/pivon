fn main() {
    #[cfg(target_os = "macos")]
    {
        // Static `ort-sys` on macOS references `___isPlatformVersionAtLeast` from
        // clang's Darwin runtime library, which rustc omits under `-nodefaultlibs`.
        if let Ok(output) = std::process::Command::new("clang")
            .arg("--print-resource-dir")
            .output()
        {
            if output.status.success() {
                let resource_dir = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let darwin_lib = std::path::Path::new(&resource_dir)
                    .join("lib")
                    .join("darwin");
                if darwin_lib.join("libclang_rt.osx.a").is_file() {
                    println!("cargo:rustc-link-search=native={}", darwin_lib.display());
                    println!("cargo:rustc-link-lib=static=clang_rt.osx");
                }
            }
        }
    }
}
