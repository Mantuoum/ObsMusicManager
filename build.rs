fn main() {
    // Embed the application icon (and version metadata) so the exe is a single portable file.
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/app.ico");
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/app.ico");
        res.set("ProductName", "Obs Music Manager");
        res.set(
            "FileDescription",
            "Obs Music Manager - OBS scene playlist player",
        );
        res.set("ProductVersion", env!("CARGO_PKG_VERSION"));
        if let Err(err) = res.compile() {
            eprintln!("warning: could not embed icon/version resource: {err}");
        }
    }
}
