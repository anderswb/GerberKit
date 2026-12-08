fn main() {
    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        println!("cargo:rerun-if-changed=assets/gerberkit-icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/gerberkit-icon.ico");
        res.set("ProductName", "GerberKit");
        res.set(
            "FileDescription",
            "GerberKit — Native PCB CAM Viewer & Verification Workbench",
        );
        res.set("OriginalFilename", "gerberkit.exe");
        res.compile().expect("failed to compile Windows resources");
    }
}
