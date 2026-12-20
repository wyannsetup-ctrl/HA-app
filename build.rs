fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winres::WindowsResource::new();
        resource
            .set_icon("assets/maisonflux.ico")
            .set("FileDescription", "MaisonFlux")
            .set("ProductName", "MaisonFlux")
            .compile()
            .expect("Windows application resources could not be compiled");
    }
}
