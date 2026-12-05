# Prior art: clipboard history tools

## PDF decryption libraries (reviewed 2026-12-04)

| Candidate | Coverage | Decision |
|---|---|---|
| [lopdf](https://docs.rs/lopdf/latest/lopdf/) | Pure-Rust PDF parser/writer; supports encrypted document loading with passwords and removal by saving the decrypted document. | Selected for the in-process `pdf-unlock` plugin. It has explicit user/owner password authentication and does not require an external executable. |
| [pdf](https://docs.rs/pdf/latest/pdf/) | Pure-Rust PDF reader focused on parsing and extraction. | Not selected because the plugin must rewrite and save a decrypted PDF, not only read it. |

The plugin first tries the empty user password so owner-permission-only PDFs can be rewritten without a password, then tries configured candidates. Failed authentication preserves the original bytes. `lopdf` documents some PDF encryption algorithm limitations; unsupported files therefore remain unchanged.

Reviewed 2026-12-03. This is a focused comparison of Rust clipboard managers and adjacent Wayland tools found through crates.io searches for `clipboard history`, `cliphist`, `clipcat`, `ringboard`, and `CopyQ-like`, followed by checks of their project pages. Maintenance describes visible repository activity at review time; it is not a forecast.

| Candidate | Coverage | License | Maintenance | Decision |
|---|---|---|---|---|
| [Clipcat](https://github.com/xrelkd/clipcat) | Rust daemon and CLI, text and images, X11 and experimental Wayland, snippets, picker frontends | GPL-3.0 | Active repository with frequent recent commits and releases | Closest Rust all-purpose alternative; Flycut differentiates through hold-to-cycle bezel navigation and paste-on-release. |
| [Ringboard](https://github.com/SUPERCILEX/clipboard-history) | Rust client/server, persistent arbitrary data and images, search, Linux X11 and Wayland, GUI/TUI clients | Apache-2.0 | Active; crates.io core releases and repository updates during 2026 | Strong composable Linux manager; its selectable history UI does not center on the same modifier-held cycle interaction. |
| [Clipvault](https://github.com/Rolv-Apneseth/clipvault) | Rust Wayland history, text and arbitrary binary data, external pickers, filters and retention limits | AGPL-3.0 | Active; version 1.3.0 and repository updates in 2026 | Useful cliphist-style Wayland tool; no equivalent cross-platform bezel workflow. |
| [cliphist](https://github.com/sentriz/cliphist) | Go Wayland history for text and images, recalled through external pickers | GPL-3.0 | Established project with ongoing maintenance | Reference point for simple pipe-based Wayland history, not a Rust or cross-platform GUI competitor. |
| CopyQ-like desktop managers (for example [CopyQ](https://github.com/hluk/CopyQ)) | Broad history, search, editing, actions, and scripting across desktop platforms | GPL-3.0 | Mature project with ongoing releases | Broad feature set; Flycut favors quick one-at-a-time cycling and paste on release over an expansive history editor. |

**Conclusion:** clipboard history and image support are well-covered. Flycut's distinct behavior is a focused bezel that advances one clip while a modifier chord is held and pastes on release, paired with a shared renderer and platform adapters.

Sources: [Clipcat project](https://github.com/xrelkd/clipcat), [Ringboard project](https://github.com/SUPERCILEX/clipboard-history) and [Ringboard core on crates.io](https://crates.io/crates/clipboard-history-core), [Clipvault project](https://github.com/Rolv-Apneseth/clipvault) and [Clipvault on crates.io](https://crates.io/crates/clipvault), [cliphist project](https://github.com/sentriz/cliphist), [CopyQ project](https://github.com/hluk/CopyQ).
