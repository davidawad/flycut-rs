use std::io::Read;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::path::PathBuf;

// The daemon drives the Linux desktop stack; elsewhere only the ctl client builds.
#[cfg(target_os = "linux")]
mod daemon;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod live_glue;
#[cfg(target_os = "macos")]
mod macos_daemon;

mod http_api;
mod mcp;
mod settings_app;

#[cfg(windows)]
mod windows_daemon;

#[cfg(target_os = "linux")]
use daemon::daemon;
#[cfg(target_os = "macos")]
use macos_daemon::daemon;

#[cfg(windows)]
use windows_daemon::daemon;

use flycut_core::service::CtlRequest;

/// Capability context for this platform's daemon and configuration.
pub(crate) fn service_context(
    config: &flycut_core::config::Config,
) -> flycut_core::registry::ServiceContext {
    flycut_core::registry::ServiceContext::from_config(
        config,
        flycut_core::registry::Platform::current(),
        // All three daemon backends expose the sequenced event log.
        cfg!(any(target_os = "linux", target_os = "macos", windows)),
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("daemon") => daemon(),
        Some("mcp") => mcp::run(),
        Some("settings") => settings_app::run(),
        Some("ctl") => {
            let action = args.next().unwrap_or_else(|| "help".to_owned());
            let rest: Vec<String> = args.collect();
            let registry = flycut_core::registry::Registry::builtin();
            let request = flycut_core::service::ctl_request(registry, &action, &rest, || {
                let mut text = String::new();
                std::io::stdin().read_to_string(&mut text).map(|_| text)
            })
            .inspect_err(|error| {
                let response = flycut_core::api::Response::error(None, error.clone());
                println!("{}", serde_json::to_value(response).unwrap_or_default());
            })?;
            match request {
                CtlRequest::Help(help) => println!("{help}"),
                CtlRequest::Control(request) => println!("{}", send_request(&request)?),
                // Print the typed result (as legacy ctl did), or the error envelope and fail.
                CtlRequest::Api(request) => {
                    let response = send_request(&serde_json::to_value(request)?)?;
                    let response: flycut_core::api::Response = serde_json::from_str(&response)?;
                    let failed = response.error.is_some();
                    let output = if failed {
                        serde_json::to_value(&response)?
                    } else {
                        response.result.unwrap_or_default()
                    };
                    println!("{output}");
                    if failed {
                        return Err(response.error.unwrap_or_default().into());
                    }
                }
            }
            Ok(())
        }
        Some("--version" | "-V") => {
            println!("flycut-rs {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => {
            eprintln!(
                "usage: flycut-rs daemon | settings | ctl <action> [--reverse] [N | KEY | ID] | ctl help | mcp | --version"
            );
            Ok(())
        }
    }
}

/// Log at `log.level` (default `info`) unless `RUST_LOG` is set. Entry text is never logged.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn init_logging(config: &flycut_core::config::LogConfig) {
    let rust_log = std::env::var("RUST_LOG").ok();
    let directive = config.directive(rust_log.as_deref());
    let filter = tracing_subscriber::EnvFilter::try_new(directive).unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(flycut_core::config::LogConfig::default().level)
    });
    let subscriber = tracing_subscriber::fmt().with_env_filter(filter).finish();
    let _ = tracing::subscriber::set_global_default(subscriber);
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn daemon() -> Result<(), Box<dyn std::error::Error>> {
    Err("daemon control socket is not implemented for this platform".into())
}

#[cfg(unix)]
fn send_request(request: &serde_json::Value) -> Result<String, Box<dyn std::error::Error>> {
    use std::os::unix::net::UnixStream;
    let socket = socket_path();
    let mut stream = UnixStream::connect(socket)?;
    writeln!(stream, "{request}")?;
    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response)?;
    Ok(response.trim().to_owned())
}

#[cfg(windows)]
fn send_request(request: &serde_json::Value) -> Result<String, Box<dyn std::error::Error>> {
    windows_daemon::send_request(request)
}

#[cfg(not(any(unix, windows)))]
fn send_request(_request: &serde_json::Value) -> Result<String, Box<dyn std::error::Error>> {
    Err("control socket is not implemented for this platform".into())
}

#[cfg(unix)]
pub(crate) fn subscribe_events(
    cursor: Option<String>,
) -> std::sync::mpsc::Receiver<serde_json::Value> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;
        let Ok(mut stream) = UnixStream::connect(socket_path()) else {
            return;
        };
        let params = cursor.map_or_else(
            || serde_json::json!({}),
            |cursor| serde_json::json!({"cursor": cursor}),
        );
        let request =
            serde_json::json!({"version": 1, "method": "events.subscribe", "params": params});
        if writeln!(stream, "{request}").is_err() {
            return;
        }
        // The first line is the typed subscribe reply (cursor or error); forward it too.
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Ok(event) = serde_json::from_str(&line) {
                        if sender.send(event).is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });
    receiver
}

#[cfg(windows)]
pub(crate) fn subscribe_events(
    _cursor: Option<String>,
) -> std::sync::mpsc::Receiver<serde_json::Value> {
    windows_daemon::subscribe_events()
}

#[cfg(unix)]
pub(crate) fn socket_path() -> PathBuf {
    socket_path_for(&runtime_dir())
}

#[cfg(unix)]
fn socket_path_for(runtime: &std::path::Path) -> PathBuf {
    let candidate = runtime.join("flycut-rs.sock");
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        if candidate.as_os_str().as_bytes().len() >= 104 {
            use std::os::unix::fs::MetadataExt;
            let identity = std::env::var_os("HOME")
                .and_then(|home| std::fs::metadata(home).ok())
                .map(|metadata| metadata.uid().to_string())
                .or_else(|| {
                    std::env::var("USER").ok().map(|user| {
                        user.chars()
                            .filter(char::is_ascii_alphanumeric)
                            .take(12)
                            .collect::<String>()
                    })
                })
                .filter(|identity| !identity.is_empty())
                .unwrap_or_else(|| "user".to_owned());
            return socket_path_with_limit(runtime, 104, &identity);
        }
    }
    candidate
}

#[cfg(any(target_os = "macos", test))]
fn socket_path_with_limit(runtime: &std::path::Path, capacity: usize, identity: &str) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let candidate = runtime.join("flycut-rs.sock");
    if candidate.as_os_str().as_bytes().len() < capacity {
        candidate
    } else {
        PathBuf::from(format!("/tmp/flycut-{identity}/flycut-rs.sock"))
    }
}

#[cfg(all(test, unix))]
mod socket_path_tests {
    use super::socket_path_with_limit;
    use std::path::Path;

    #[test]
    fn long_socket_runtime_uses_a_short_user_directory() {
        let runtime = Path::new("/tmp").join("x".repeat(128));
        let socket = socket_path_with_limit(&runtime, 104, "501");
        assert_eq!(socket, Path::new("/tmp/flycut-501/flycut-rs.sock"));
        assert!(socket.as_os_str().as_encoded_bytes().len() < 104);
    }
}

#[cfg(unix)]
pub(crate) fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from)
}
#[cfg(target_os = "linux")]
pub(crate) fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("flycut-rs")
}

#[cfg(target_os = "macos")]
pub(crate) fn data_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("Library/Application Support/flycut-rs")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn load_history() -> Result<flycut_core::history::History, Box<dyn std::error::Error>> {
    let path = data_dir().join("history.json");
    if !path.exists() {
        return Ok(flycut_core::history::History::new());
    }
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn persist_history(
    history: &flycut_core::history::History,
) -> Result<(), Box<dyn std::error::Error>> {
    let directory = data_dir();
    std::fs::create_dir_all(&directory)?;
    std::fs::write(directory.join("history.json"), serde_json::to_vec(history)?)?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn load_stats() -> Result<flycut_core::stats::StatsStore, Box<dyn std::error::Error>> {
    let path = data_dir().join("stats.json");
    if !path.exists() {
        return Ok(flycut_core::stats::StatsStore::default());
    }
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn persist_stats(
    stats: &flycut_core::stats::StatsStore,
) -> Result<(), Box<dyn std::error::Error>> {
    let directory = data_dir();
    std::fs::create_dir_all(&directory)?;
    std::fs::write(directory.join("stats.json"), serde_json::to_vec(stats)?)?;
    Ok(())
}

/// Migrate a configuration document in memory. The file on disk is left as
/// written; `flycut-rs ctl config-migrate` prints the migrated document.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn migrate_config(
    raw: &serde_json::Value,
    path: &std::path::Path,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let migration = flycut_core::migrate::migrate_config(raw).map_err(|error| {
        let fields: Vec<String> = error
            .fields
            .iter()
            .map(|field| format!("{}: {}", field.path, field.message))
            .collect();
        format!(
            "{}: {} ({})",
            path.display(),
            error.message,
            fields.join("; ")
        )
    })?;
    for change in &migration.changes {
        tracing::info!(
            path = change.path,
            code = change.code,
            from = migration.from_version,
            to = migration.to_version,
            "configuration migrated"
        );
    }
    Ok(migration.config)
}

/// Read `config.json`; a missing file is the defaults, an unreadable one is an error.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn load_config() -> Result<flycut_core::config::Config, Box<dyn std::error::Error>> {
    #[cfg(target_os = "linux")]
    let path = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(std::env::temp_dir)
        .join("flycut-rs/config.json");
    #[cfg(target_os = "macos")]
    let path = std::env::var_os("HOME")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("Library/Application Support/flycut-rs/config.json");
    match std::fs::read(&path) {
        Ok(bytes) => {
            let raw: serde_json::Value = serde_json::from_slice(&bytes)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let mut raw = migrate_config(&raw, &path)?;
            #[cfg(target_os = "linux")]
            {
                let terminal_font = terminal_font_family();
                flycut_core::config::expand_omarchy_preset_with_opacity(
                    &mut raw,
                    hyprland_option("decoration:rounding"),
                    hyprland_option("general:border_size"),
                    terminal_font.as_deref(),
                    hyprland_float_option("decoration:active_opacity"),
                );
            }
            let mut config: flycut_core::config::Config = serde_json::from_value(raw)?;
            #[cfg(target_os = "linux")]
            if let Some(home) = std::env::var_os("HOME") {
                let theme_exists = flycut_linux::omarchy_theme_dir(&PathBuf::from(home)).is_dir();
                flycut_core::config::update_preset_recommendation(&mut config, theme_exists);
            }
            Ok(config)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut config = flycut_core::config::Config::default();
            #[cfg(target_os = "linux")]
            if let Some(home) = std::env::var_os("HOME") {
                let theme_exists = flycut_linux::omarchy_theme_dir(&PathBuf::from(home)).is_dir();
                flycut_core::config::update_preset_recommendation(&mut config, theme_exists);
            }
            Ok(config)
        }
        Err(error) => Err(format!("{}: {error}", path.display()).into()),
    }
}

#[cfg(target_os = "linux")]
fn hyprland_option(name: &str) -> Option<u64> {
    let output = std::process::Command::new("hyprctl")
        .args(["-j", "getoption", name])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    value.get("int").and_then(serde_json::Value::as_u64)
}

#[cfg(target_os = "linux")]
fn hyprland_float_option(name: &str) -> Option<f64> {
    let output = std::process::Command::new("hyprctl")
        .args(["-j", "getoption", name])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    value.get("float").and_then(serde_json::Value::as_f64)
}

#[cfg(target_os = "linux")]
fn terminal_font_family() -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let configs = [
        (home.join(".config/alacritty/alacritty.toml"), "family"),
        (home.join(".config/ghostty/config"), "font-family"),
        (home.join(".config/kitty/kitty.conf"), "font_family"),
    ];
    for (path, key) in configs {
        let Ok(contents) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in contents.lines().map(str::trim) {
            let line = line.split('#').next().unwrap_or(line).trim();
            let Some((name, value)) = line
                .split_once('=')
                .or_else(|| line.split_once(char::is_whitespace))
            else {
                continue;
            };
            if name.trim() == key {
                let family = value.trim().trim_matches(['"', '\'']);
                if !family.is_empty() {
                    return Some(family.to_owned());
                }
            }
        }
    }
    None
}
