fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // Icône intégrée à l'exe (Explorateur, barre des tâches) : uniquement pour Windows
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("FileDescription", "YTM Lite");
        res.set("ProductName", "YTM Lite");
        if let Err(e) = res.compile() {
            println!("cargo:warning=Icône non intégrée à l'exe : {e}");
        }
    }
}
