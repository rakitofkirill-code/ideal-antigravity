fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(target_os = "windows")]
    embed_windows_resources();
}

#[cfg(target_os = "windows")]
fn embed_windows_resources() {
    use std::path::Path;
    use std::process::Command;

    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "gnu" {
        stage_webview2_loader_dll_for_gnu();
    }
    let icon_path = Path::new("assets/app.ico");

    // On MSVC, rc.exe is available from Windows SDK.
    // On GNU, winresource needs windres/llvm-windres in PATH; if unavailable
    // (e.g. default rust-mingw installation without standalone MSYS2 windres),
    // skip PE resource compilation cleanly so `cargo build` succeeds out of the box.
    let has_resource_compiler = if target_env == "msvc" {
        true
    } else {
        ["windres", "x86_64-w64-mingw32-windres", "llvm-windres"]
            .iter()
            .any(|tool| {
                Command::new(tool)
                    .arg("--version")
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
            })
    };

    if !has_resource_compiler {
        println!(
            "cargo:warning=Skipping Windows PE icon/manifest embedding on `{target_env}` (no windres in PATH); binary builds cleanly without C toolchain."
        );
        return;
    }

    let mut res = winresource::WindowsResource::new();
    if icon_path.exists() {
        res.set_icon("assets/app.ico");
    }
    res.set("ProductName", "Ideal Antigravity");
    res.set(
        "FileDescription",
        "Fast Native Rust + WebView2 Host for Antigravity",
    );
    res.set("LegalCopyright", "MIT License");
    res.set_manifest(
        r#"
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>
"#,
    );

    if let Err(err) = res.compile() {
        println!("cargo:warning=Windows resource embedding skipped due to error: {err}");
    }
}

/// On `x86_64-pc-windows-gnu`, `webview2-com-sys` dynamically imports `WebView2Loader.dll`.
/// Locate the DLL built by `webview2-com-sys` and copy it next to the target binary directory
/// so launching `ideal-antigravity.exe` works immediately without `STATUS_DLL_NOT_FOUND`.
#[cfg(target_os = "windows")]
fn stage_webview2_loader_dll_for_gnu() {
    use std::fs;
    use std::path::PathBuf;

    let Ok(out_dir) = std::env::var("OUT_DIR").map(PathBuf::from) else {
        return;
    };
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => return,
    };

    // Walk up from OUT_DIR (`.../<profile>/build/<crate>/out`) to `<profile>`
    let Some(profile_dir) = out_dir.ancestors().nth(3) else {
        return;
    };
    let build_dir = profile_dir.join("build");
    let Ok(entries) = fs::read_dir(&build_dir) else {
        return;
    };

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("webview2-com-sys") {
            let direct = entry
                .path()
                .join("out")
                .join(arch)
                .join("WebView2Loader.dll");
            let candidate = if direct.is_file() {
                Some(direct)
            } else {
                // Cargo may nest hash subdirs under build/webview2-com-sys/<hash>/out/<arch>/
                fs::read_dir(entry.path()).ok().and_then(|rd| {
                    rd.flatten()
                        .map(|sub| sub.path().join("out").join(arch).join("WebView2Loader.dll"))
                        .find(|p| p.is_file())
                })
            };
            if let Some(src) = candidate {
                let dst = profile_dir.join("WebView2Loader.dll");
                let _ = fs::copy(&src, &dst);
                return;
            }
        }
    }
}
