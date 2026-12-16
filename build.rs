use std::{env, path::PathBuf, process::Command};

fn main() {
    for file in ["langosd.rc", "assets/app.ico", "langosd.manifest"] {
        println!("cargo:rerun-if-changed={file}");
    }
    println!("cargo:rerun-if-env-changed=RC");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("langosd.res");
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
        .args(["/nologo", "/fo"])
        .arg(&output)
        .arg("langosd.rc")
        .status()
        .expect("Windows SDK rc.exe is required");
    assert!(status.success(), "Resource compilation failed");
    println!("cargo:rustc-link-arg=/MANIFEST:NO");
    println!("cargo:rustc-link-arg={}", output.display());
}
