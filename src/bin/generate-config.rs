use std::{fs, path::Path};

use flycut_core::config::Config;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let defaults = serde_json::to_value(Config::default())?;
    fs::write(
        root.join("config/defaults.json"),
        format!("{}\n", serde_json::to_string_pretty(&defaults)?),
    )?;
    fs::write(
        root.join("config/defaults.toml"),
        toml::to_string_pretty(&Config::default())?,
    )?;

    // One schema source: the registry generates it for validation and introspection.
    let schema = flycut_core::registry::config_schema();
    fs::write(
        root.join("config/schema.json"),
        format!("{}\n", serde_json::to_string_pretty(schema)?),
    )?;
    Ok(())
}
