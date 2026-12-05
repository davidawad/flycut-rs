# Settings and usage statistics

DECIDED: use `eframe`/`egui` for the separate settings process -- it provides a Rust-native window on Linux Wayland/X11, macOS, and Windows, with one shared implementation and no web server or remote service.

`flycut-rs settings` opens a standalone native window. Setting rows are projected from `flycut_core::config::KEYS`; defaults and the JSON schema continue to come from the same typed key table. Search covers key paths and their descriptions. Each changed row offers reset-to-default. Saving deserializes the complete edited document as `Config` before writing it. A daemon restart applies changed runtime configuration.

The `plugins` settings section includes opt-in built-in clipboard tools. See [`plugins.md`](../plugins.md) for PDF unlock setup and password candidate configuration.

The Settings tab follows light/dark egui visuals and the configured appearance. Its preview shows a representative bezel surface. The Statistics tab requests data from the daemon API, exports the aggregate JSON to the local data directory, and can reset the local counters. It does not expose clipboard payloads.

Statistics collection is disabled by default (`stats.enabled=false`). When enabled, the daemon stores daily counters, application names, and SHA-256 entry digests in `stats.json` under Flycut's local data directory. It never stores clipboard text or sends statistics over a network. `stats.retention_days` bounds retained day buckets. The optional JSON API is the only settings-to-daemon connection; it remains disabled by default.

The About tab includes the GPL-3.0-or-later copyright line. The settings process is suitable for Omarchy themes through its OS light/dark appearance and shared settings surface tokens. Platform-specific accent integration remains owned by each OS adapter.
