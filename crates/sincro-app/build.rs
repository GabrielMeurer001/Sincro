fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=assets/eclipse.ico");
    tauri_winres::WindowsResource::new()
        .set_icon("assets/eclipse.ico")
        .compile_for(&["sincro"])
}
