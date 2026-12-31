use std::env;
fn main() {
    let target = env::var("TARGET").unwrap();
    if target.contains("apple-darwin") {
        assert_eq!(
            target, "aarch64-apple-darwin",
            "Mac builds are Apple Silicon only"
        );
        println!("cargo:rerun-if-changed=macOS/Bridge.m");
        cc::Build::new()
            .file("macOS/Bridge.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .flag("-mmacosx-version-min=13.0")
            .compile("panesbridge");
        for framework in [
            "AppKit",
            "Foundation",
            "ApplicationServices",
            "CoreGraphics",
            "QuartzCore",
            "CoreFoundation",
            "ServiceManagement",
            "Security",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
        println!("cargo:rustc-link-lib=objc");
    }
    slint_build::compile("ui/app.slint").unwrap();
}
