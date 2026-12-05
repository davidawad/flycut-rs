# Clipboard transforms

Transforms are disabled by default. Enable `transforms.enabled` and opt into
copy and/or paste pipelines with `transforms.pipeline_on_copy` and
`transforms.pipeline_on_paste`. The ordered `copy_pipeline` and
`paste_pipeline` arrays hold transform names. A failed or invalid built-in
transform leaves its input unchanged.

Built-ins currently accept text entries: `lowercase`, `uppercase`, `title`, `trim`, `collapse_whitespace`,
`strip_formatting`, `url_clean`, `json_pretty`, `json_minify`,
`base64_encode`, `base64_decode`, `sort_lines`, and `dedupe_lines`. URL clean
removes common tracking query parameters (`utm_*`, `fbclid`, `gclid`,
`dclid`, `msclkid`, `igshid`, `mc_cid`, `mc_eid`, `ref_src`, and `ref_url`)
while retaining other query parameters and fragments.

Custom transforms are listed under `transforms.custom`. Each has a `name`, an
`executable`, optional `args`, an `enabled` switch (false by default), a
`timeout_ms`, and optional `regex`, `source_app`, `window_class`, `kinds`,
`mime`, and `failure_policy` filters. Put its name in a pipeline to run it.
An empty `kinds` list accepts every kind. MIME filters accept `*` globs such as
`image/*`. The executable receives a JSON envelope on stdin with `kind`,
`mime`, `uti`, `size`, `name`, `path`, and `text` fields. Binary payloads are
written to a temporary copy named by `path`; original files are copied before
the script receives them. A script returns `{"action":"keep"}` or
`{"action":"drop"}`. Text replacement uses
`{"action":"replace","text":"new text"}`. Binary replacement returns
`{"action":"replace","path":"/path/to/output","mime":"image/png"}`;
the output file is read with a 100 MiB size bound, while the JSON reply remains
limited to 1 MiB. Executables are
launched directly, without shell expansion, and are subject to `timeout_ms`.
`failure_policy` defaults to `fail_open`; `fail_closed` drops the entry when a
script fails or returns an invalid reply. Clipboard contents are not logged.

For example, a color-adjustment tool can target image captures and pastes:

```toml
[[transforms.custom]]
name = "warm_images"
executable = "./warm-image"
enabled = true
kinds = ["image"]
mime = "image/*"
```

For example, `warm-image.py` can use ImageMagick to write a transformed image
and return the replacement path:

```python
#!/usr/bin/env python3
import json
import subprocess
import sys
import tempfile
from pathlib import Path

entry = json.load(sys.stdin)
suffix = Path(entry.get("name") or "image.png").suffix or ".png"
with tempfile.NamedTemporaryFile(suffix=suffix, delete=False) as output:
    output_path = output.name
subprocess.run(
    ["magick", entry["path"], "-modulate", "100,100,112", output_path],
    check=True,
)
json.dump({"action": "replace", "path": output_path, "mime": entry["mime"]}, sys.stdout)
```

A sanitizer can target file and PDF paths using the same envelope:

```toml
[[transforms.custom]]
name = "sanitize_files"
executable = "./sanitize-file"
enabled = true
kinds = ["file", "pdf"]
failure_policy = "fail_closed"
```

This text-file sanitizer redacts an example credential pattern and returns new
bytes without modifying the source file:

```python
#!/usr/bin/env python3
import json
import re
import sys
import tempfile
from pathlib import Path

entry = json.load(sys.stdin)
content = Path(entry["path"]).read_text(encoding="utf-8")
content = re.sub(r"token_[A-Za-z0-9]+", "[REDACTED]", content)
with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", delete=False) as output:
    output.write(content)
    output_path = output.name
json.dump({"action": "replace", "path": output_path}, sys.stdout)
```

```toml
[transforms]
enabled = true
pipeline_on_copy = true
copy_pipeline = ["trim", "collapse_whitespace"]
```
