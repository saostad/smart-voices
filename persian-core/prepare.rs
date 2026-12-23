// Compiled by the desktop and mobile Cargo packages. CI, local builds and
// release archives all receive the same model and core identity.
pub fn prepare(root: &str) {
    use std::env;
    use std::process::Command;
    for input in [
        "src/pocket",
        "src/lang.rs",
        "src/latin_fa.rs",
        "src/tiny_ava.rs",
        "src/pokka.rs",
        "src/persian.rs",
        "assets/ge2pe",
        "assets/latin_fa.tsv",
        "assets/persian",
        "training/persian",
        "persian-core/src",
        "persian-core/Cargo.lock",
        "persian-core/Cargo.toml",
        "persian-core/android.sh",
        "persian-core/build.rs",
        "persian-core/bundle.py",
        "persian-core/prepare.rs",
    ] {
        println!("cargo:rerun-if-changed={root}/{input}");
    }
    let python = if cfg!(windows) { "python" } else { "python3" };
    let result = Command::new(python)
        .current_dir(root)
        .args(["persian-core/bundle.py", "cargo"])
        .arg(env::var_os("OUT_DIR").expect("Cargo output directory"))
        .status()
        .expect("Install Python 3 to prepare the shared Persian model");
    assert!(result.success(), "Persian model preparation failed");
}
