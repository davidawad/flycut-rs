# Clipboard format coverage

This matrix records checked-in fixtures and the code path currently exercised for each representation. Platform-native capture and paste checks require the owning desktop session.

| Kind / format | Fixture | Automated coverage | State |
| --- | --- | --- | --- |
| PNG image | [`tiny.png`](../tests/fixtures/tiny.png) | `crates/core/tests/image_store.rs`; `crates/linux/tests/clipboard.rs` | image bytes retained; PNG thumbnail path |
| JPEG, TIFF, BMP, GIF, WebP, AVIF, ICO | generated image buffers | `crates/linux/tests/clipboard.rs` | decoder/offer coverage varies by installed codec |
| HEIC/HEIF, JXL | none | codec-dependent decoder path | requires platform codec coverage |
| SVG | [`sample.svg`](../tests/fixtures/sample.svg) | `crates/linux/tests/clipboard.rs` | renderer path |
| PDF | [`sample.pdf`](../tests/fixtures/sample.pdf) | Linux thumbnailer integration | desktop thumbnailer required |
| HTML and RTF | [`sample.html`](../tests/fixtures/sample.html), [`sample.rtf`](../tests/fixtures/sample.rtf) | fixture presence only | native rich-paste adapter coverage pending |
| Plain text | [`sample.txt`](../tests/fixtures/sample.txt) | `crates/core/tests/history.rs` | text history coverage |
| Files and folders | generated temporary files | `crates/core/tests/file_store.rs`; Linux file preview tests | path references and bounded snapshots covered |
| DOCX, XLSX, PPTX, Pages, Numbers, video, audio | none | Linux thumbnailer matching tests | fixture and GUI paste coverage pending |

The file-store tests verify that copied file payloads can be snapshotted below a caller-provided byte limit, while larger payloads remain path references. `StoragePolicy::Reference` avoids copying file contents entirely. Snapshot policy and limits are supplied by the caller so each content kind can own its configuration.

## Manual desktop checks

On macOS, copy each fixture in Finder or its associated application, open the Flycut bezel, and confirm the preview and metadata. Paste image fixtures into an image editor, HTML/RTF into a rich-text editor, and file fixtures into Finder. Repeat for the configured native clipboard representations on Linux and Windows.
