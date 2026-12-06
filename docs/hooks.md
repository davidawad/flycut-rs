# Clipboard hooks

Hooks run as child processes with JSON on stdin and one JSON reply on stdout.
They are disabled unless an individual `hooks.rules[]` entry sets `enabled` to
`true`. Rules run in ascending `order`; each process is limited by
`timeout_ms`. `fail_open` keeps the current text after a process error, timeout,
or invalid reply. `fail_closed` drops a pre-copy or pre-paste operation.
Processes receive no shell expansion: use `executable` and `args` separately.

Hooks and custom transforms use the same top-level JSON envelope (hook protocol
version 1, kept for the compatibility window in [`api.md`](api.md#compatibility-window);
`crates/core/tests/fixtures/legacy_hooks.json` pins it):

```json
{"event":"pre_copy","kind":"text","mime":"text/plain","uti":null,"size":3,"name":null,"path":null,"text":"...","source_app":null,"window_class":null,"secret_hint":false}
```

The envelope includes `event`, `kind`, `mime`, `uti`, `size`, `name`, `path`,
`text`, `source_app`, `window_class`, and `secret_hint`. Fields without
applicable data are `null`; binary content is exposed through a bounded
temporary copy at `path`. Linux uses the focused window class for application
metadata, Windows uses the foreground window class, and macOS uses the
frontmost app bundle identifier for `source_app`. macOS does not provide a
window class. Adapters filter sensitive clipboard offers before history
capture. A reply is `{"action":"keep"}`,
`{"action":"replace","text":"new text"}`,
`{"action":"replace","path":"/path/to/output","mime":"image/png"}`,
or `{"action":"drop"}`. Pre-copy and pre-paste can replace or veto an item;
post hooks are notifications and cannot change a completed action.

Content filters are optional and conjunctive: `regex` matches text,
`mime` accepts `*` wildcards (for example `image/*`), `min_length` and `max_length` count Unicode characters,
`source_app` and `window_class` are case-insensitive substrings, and `secret_hint` selects the
platform's secret marker. A matching `content_match` rule runs with event name
`content_match` during copy handling. Image MIME and content references are
included when a platform capture path provides an image entry; source and
secret metadata depend on the adapter.

## Redact an AWS access key before capture

Save as `~/.config/flycut-rs/redact-aws.py` and make executable. It reads the
event from stdin and returns the transformed text without logging it:

```python
#!/usr/bin/env python3
import json, re, sys

event = json.load(sys.stdin)
text = re.sub(r"\bAKIA[0-9A-Z]{16}\b", "[REDACTED_AWS_KEY]", event["text"])
print(json.dumps({"action": "replace", "text": text}))
```

Configure the rule:

```toml
[[hooks.rules]]
name = "redact AWS keys"
event = "pre_copy"
executable = "/home/alice/.config/flycut-rs/redact-aws.py"
enabled = true
timeout_ms = 500
failure_policy = "fail_closed"
order = 10
regex = "\\bAKIA[0-9A-Z]{16}\\b"
```

The regex avoids starting the script for unrelated text. Replace the example
path with the account's actual home directory.

## Notify on URL copy

```toml
[[hooks.rules]]
name = "URL copied notification"
event = "content_match"
executable = "/home/alice/.config/flycut-rs/notify-url.sh"
enabled = true
timeout_ms = 1000
failure_policy = "fail_open"
regex = "https?://"
```

Save this as `~/.config/flycut-rs/notify-url.sh`, make it executable, and
adjust the executable path in the rule if needed:

```sh
#!/bin/sh
cat >/dev/null
notify-send "Flycut" "A URL was copied"
printf '{"action":"keep"}'
```

The notification intentionally omits the URL. Avoid printing clipboard text to
logs or notification history.

Hook input and output are never written to Flycut logs.
