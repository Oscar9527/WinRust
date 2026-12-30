fn main() {
    // Development builds can still run with just the Rust toolchain.
    // The distribution script builds, verifies and embeds the reader first.
    println!("cargo:rerun-if-env-changed=WINRUST_BUNDLE_CPU");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("cpu-sensor.bin");
    if std::env::var("WINRUST_BUNDLE_CPU").as_deref() == Ok("1") {
        let file = "../../target/cpu-sensor/WinRust.CpuSensor.exe";
        println!("cargo:rerun-if-changed={file}");
        assert!(std::fs::copy(file, out).expect("build the CPU sensor before packaging the Dock") > 0);
    } else {
        std::fs::write(out, []).unwrap();
    }
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.ico");
    embed_resource::compile("app.rc", embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
