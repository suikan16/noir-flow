use std::{env, fs, path::PathBuf, process::Command};
fn main() {
    slint_build::compile("../../ui/app.slint").expect("valid Noir Flow UI");
    println!("cargo:rerun-if-changed=../../ui/app-icon.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let sdk = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:/Program Files (x86)/Windows Kits/10"));
    let mut compilers = fs::read_dir(sdk.join("bin"))
        .expect("Windows SDK required")
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("x64/rc.exe"))
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    compilers.sort();
    let compiler = compilers
        .last()
        .expect("Windows SDK resource compiler required");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let icon = fs::canonicalize("../../ui/app-icon.ico")
        .unwrap()
        .to_string_lossy()
        .replace('\\', "\\\\");
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = [
        "CARGO_PKG_VERSION_MAJOR",
        "CARGO_PKG_VERSION_MINOR",
        "CARGO_PKG_VERSION_PATCH",
    ]
    .map(|key| {
        env::var(key)
            .unwrap()
            .parse::<u16>()
            .expect("version component fits Windows VERSIONINFO")
    });
    let source = format!(
        r#"
1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILETYPE 1
BEGIN
 BLOCK "StringFileInfo" BEGIN BLOCK "040904B0" BEGIN
  VALUE "CompanyName", "Noir Flow"
  VALUE "FileDescription", "Noir Flow"
  VALUE "InternalName", "Noir Flow"
  VALUE "OriginalFilename", "Noir Flow.exe"
  VALUE "ProductName", "Noir Flow"
  VALUE "FileVersion", "{version}"
  VALUE "ProductVersion", "{version}"
 END END
 BLOCK "VarFileInfo" BEGIN VALUE "Translation", 0x409, 1200 END
END
"#,
        major = numbers[0],
        minor = numbers[1],
        patch = numbers[2]
    );
    let rc = out.join("noir-flow.rc");
    let res = out.join("noir-flow.res");
    fs::write(&rc, source).unwrap();
    assert!(
        Command::new(compiler)
            .arg("/nologo")
            .arg("/fo")
            .arg(&res)
            .arg(&rc)
            .status()
            .expect("run resource compiler")
            .success()
    );
    println!("cargo:rustc-link-arg-bin=noir-ui={}", res.display());
}
