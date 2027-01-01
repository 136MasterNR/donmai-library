fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    add_ons();
    delay_load_directml();
    // The icon Explorer and shortcuts show for the .exe.
    #[cfg(windows)]
    winresource::WindowsResource::new().set_icon("assets/icon.ico").compile().expect("embed icon");
}

/// ONNX Runtime is linked with its DirectML provider, which the app never turns on. Delay-loading keeps Windows
/// from asking for DirectML.dll at start-up, so it does not have to be shipped.
fn delay_load_directml() {
    let var = |name| std::env::var(name).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") != "windows" || var("CARGO_CFG_TARGET_ENV") != "msvc" { return; }
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:DirectML.dll");
    println!("cargo:rustc-link-lib=delayimp");
}

/// Every folder of src/addons that has a mod.rs is an add-on that is installed. Each one turns on a
/// `addon_<folder>` cfg, which is what the app's code that refers to the add-on is compiled under, so taking
/// the folder away leaves a build without it.
fn add_ons() {
    // Watching the folder notices an add-on being added or taken out.
    println!("cargo:rerun-if-changed=src/addons");
    // Known to the compiler whether or not the folder is there. Add a line for a new add-on.
    println!("cargo:rustc-check-cfg=cfg(addon_pixiv)");
    println!("cargo:rustc-check-cfg=cfg(addon_nhentai)");
    println!("cargo:rustc-check-cfg=cfg(addon_pawchive)");
    println!("cargo:rustc-check-cfg=cfg(addon_mangadex)");
    let Ok(dir) = std::fs::read_dir("src/addons") else { return };
    for entry in dir.flatten() {
        let path = entry.path();
        if !path.join("mod.rs").is_file() { continue; }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
        println!("cargo:rustc-check-cfg=cfg(addon_{name})");
        println!("cargo:rustc-cfg=addon_{name}");
    }
}
