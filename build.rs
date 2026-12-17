fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/logo.ico");
    println!("cargo:rerun-if-env-changed=RUIC_RC");
    if std::env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-msvc") {
        if let Some(rc) = std::env::var_os("RUIC_RC") {
            let res =
                std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("app.res");
            let ok = std::process::Command::new(rc)
                .args(["/nologo", "/fo"])
                .arg(&res)
                .arg("assets/app.rc")
                .status()
                .expect("Windows SDK rc.exe");
            assert!(ok.success(), "Resource compilation failed");
            println!("cargo:rustc-link-arg={}", res.display());
        }
    }
    if std::env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-gnu") {
        let obj = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("app.o");
        let windres =
            std::env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
        let res = std::process::Command::new(windres)
            .args([
                "--preprocessor=cpp",
                "-O",
                "coff",
                "-i",
                "assets/app.rc",
                "-o",
            ])
            .arg(&obj)
            .status();
        if res.is_ok_and(|s| s.success()) {
            println!("cargo:rustc-link-arg={}", obj.display());
        } else {
            println!("cargo:warning=windres is unavailable, building without the icon");
        }
    }
}
