#[path = "../windows-icon.rs"]
mod windows_icon;

fn main() {
    windows_icon::compile();
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new()
            .with_debug_info(true)
            .with_bundled_translations("lang")
            .with_default_translation_context(slint_build::DefaultTranslationContext::None),
    )
    .expect("compile ui");
}
