# Built-in clipboard plugins

Built-in plugins run in the daemon process and are disabled unless their own
`enabled` option is set. They run during `pre_copy` before user-configured hook
rules. Plugin failures preserve the copied entry.

Each plugin can restrict accepted entry kinds with its `kinds` string list.
An empty list uses that plugin's native kind.

## PDF unlock

`pdf-unlock` recognizes `application/pdf` entries with kind `pdf`. It first
tries an empty open password, which lets it remove owner-password permission
restrictions where no open password is set. It then tries `plugins.pdf_unlock.passwords`
in order. An optional `password_command` array contains an executable followed
by arguments; its standard output supplies additional candidates, one per line.
The command is run directly without a shell unless the configured executable
is a shell. Candidate values and PDF content are not logged.

The plugin uses the pure-Rust `lopdf` crate. If the file cannot be parsed,
password authentication fails, or the document remains encrypted, the original
PDF is passed through unchanged. Successful output is rewritten as an unencrypted
PDF. The plugin limits its input to 100 MiB.

```json
{
  "plugins": {
    "pdf_unlock": {
      "enabled": true,
      "passwords": ["candidate-one", "candidate-two"],
      "password_command": ["pass", "show", "work/pdf-passwords"]
    }
  }
}
```

The settings window exposes the enable toggle and newline-separated candidate
and command lists. Restart the daemon after saving plugin changes.

## Image tools

`strip_image_metadata` decodes and re-encodes copied images, removing EXIF, GPS,
and XMP data. `image_convert` can select an output format (`png`, `jpeg`,
`webp`, `bmp`, or `tiff`) and a maximum width or height. Both use the shared
in-process image codec and leave an image alone if decoding or encoding fails.

## Color conversion

`color_convert` converts recognized hex and `rgb()` color text to the configured
`hex`, `rgb`, `hsl`, or `oklch` notation. Its `palette` mode samples up to eight
distinct colors from an image and replaces that entry with a text list of hex
colors.

## Text cleanup

`url_clean` removes common tracking parameters such as `utm_*`, `fbclid`, and
`gclid`. `redact_secrets` masks common AWS access keys, GitHub and `sk-` tokens,
and values assigned to API key, access token, secret, or password labels.
These heuristics run only when enabled and should be treated as a convenience,
not an exhaustive secret detector.
