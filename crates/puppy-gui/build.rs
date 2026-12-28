fn main() {
    let config = slint_build::CompilerConfiguration::new().with_edition((1, 19));
    if let Err(e) = slint_build::compile_with_config("ui/main.slint", config) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
