fn main() {
    #[cfg(windows)]
    {
        let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
        if target_os == "windows" {
            let mut res = winresource::WindowsResource::new();
            let ico_path = std::path::Path::new("assets/framevault.ico");
            if ico_path.exists() {
                res.set_icon("assets/framevault.ico");
            }
            let manifest_path = std::path::Path::new("assets/framevault.manifest");
            if manifest_path.exists() {
                res.set_manifest_file("assets/framevault.manifest");
            }
            res.set("ProductName", "FrameVault");
            res.set(
                "FileDescription",
                "FrameVault — Capture Everything. Keep Every Moment.",
            );
            res.set(
                "LegalCopyright",
                "Copyright (c) 2026 FrameVault Contributors (MIT License)",
            );
            res.set("OriginalFilename", "framevault.exe");
            if let Err(err) = res.compile() {
                println!("cargo:warning=winresource failed: {err}");
            }
        }
    }
    println!("cargo:rerun-if-changed=assets/framevault.ico");
    println!("cargo:rerun-if-changed=assets/framevault.manifest");
}
