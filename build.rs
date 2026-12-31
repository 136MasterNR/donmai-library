fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    add_ons();
    // The icon Explorer and shortcuts show for the .exe.
    #[cfg(windows)]
    winresource::WindowsResource::new().set_icon("assets/icon.ico").compile().expect("embed icon");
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
