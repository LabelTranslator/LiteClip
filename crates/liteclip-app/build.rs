fn main() {
    #[cfg(windows)]
    {
        let ico = std::path::Path::new("../../assets/LiteClip.ico");
        if ico.exists() {
            println!("cargo:rerun-if-changed=../../assets/LiteClip.ico");
            let mut res = winresource::WindowsResource::new();
            res.set_icon("../../assets/LiteClip.ico");
            res.set("ProductName", "LiteClip");
            res.set("FileDescription", "LiteClip - Fast Game Clipper, Squads & Voice");
            let _ = res.compile();
        }
    }
}
