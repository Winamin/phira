use crate::data::Data;
use miniquad::conf::RenderingBackend;
use prpr::config::Config;
use std::path::PathBuf;

/// Read the same data file that init_assets selects later, before a graphics
/// context exists. Launching through a shortcut can give us a different cwd.
pub(super) fn startup_config() -> Config {
    let root = std::env::current_exe()
        .ok()
        .and_then(|mut executable| {
            while executable.pop() {
                if executable.join("assets").exists() {
                    return Some(executable);
                }
            }
            None
        })
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::read_to_string(root.join("data/data.json"))
        .ok()
        .and_then(|json| serde_json::from_str::<Data>(&json).ok())
        .map(|data| data.config)
        .unwrap_or_default()
}

pub(super) fn backend(config: &Config) -> RenderingBackend {
    match std::env::var("PHIRA_RENDER_BACKEND").ok() {
        Some(value) if value.eq_ignore_ascii_case("opengl") => RenderingBackend::OpenGl,
        Some(value) if value.eq_ignore_ascii_case("vulkan") => RenderingBackend::Vulkan,
        _ if config.compatibility_rendering => RenderingBackend::OpenGl,
        _ => RenderingBackend::Vulkan,
    }
}
