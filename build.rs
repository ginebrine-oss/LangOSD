use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    for file in ["langosd.rc", "assets/app.ico", "langosd.manifest"] {
        println!("cargo:rerun-if-changed={file}");
    }
    println!("cargo:rerun-if-env-changed=RC");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // WCAG sRGB linearization for all 8-bit channel values. Compute once
    // here to keep the CRT power function out of the static executable.
    let srgb: [f64; 256] = std::array::from_fn(|i| {
        let c = i as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    fs::write(out.join("srgb.rs"), format!("{srgb:?}")).unwrap();

    let output = out.join("langosd.res");
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numeric = format!(
        "{}.{}.{}.0",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH")
    );
    fs::write(
        out.join("langosd.manifest"),
        include_str!("langosd.manifest").replace("@VERSION@", &numeric),
    )
    .unwrap();
    fs::write(
        out.join("langosd.rc"),
        include_str!("langosd.rc")
            .replace("@NUMBERS@", &numeric.replace('.', ","))
            .replace("@VERSION@", &version),
    )
    .unwrap();
    fs::create_dir_all(out.join("assets")).unwrap();
    fs::copy("assets/app.ico", out.join("assets/app.ico")).unwrap();
    let compiler = env::var_os("RC").map(PathBuf::from).unwrap_or_else(|| {
        let sdk =
            PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap()).join(r"Windows Kits\10\bin");
        let mut tools: Vec<_> = sdk
            .read_dir()
            .into_iter()
            .flatten()
            .flatten()
            .map(|dir| dir.path().join(r"x64\rc.exe"))
            .filter(|p| p.is_file())
            .collect();
        tools.sort();
        tools.pop().unwrap_or_else(|| "rc.exe".into())
    });
    let status = Command::new(compiler)
        .current_dir(&out)
        .args(["/nologo", "/fo"])
        .arg(&output)
        .arg("langosd.rc")
        .status()
        .expect("Windows SDK rc.exe is required");
    assert!(status.success(), "Resource compilation failed");
    println!("cargo:rustc-link-arg=/MANIFEST:NO");
    println!("cargo:rustc-link-arg={}", output.display());
}
