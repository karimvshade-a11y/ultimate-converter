fn main() {
    // `tauri dev` watches src-tauri only, and cargo has no reason to rebuild
    // when just the frontend changed — so restarting the app can keep serving
    // the previous UI while the Rust side is up to date. Tracking the frontend
    // directory makes any JS/HTML/CSS edit force a rebuild.
    println!("cargo:rerun-if-changed=../src");

    tauri_build::build()
}
