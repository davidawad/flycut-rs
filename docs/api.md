# Clipboard API v1

The local control socket accepts newline-delimited JSON. Each request is one JSON object with `version: 1`, a `method`, optional `params`, and optional correlation `id`. The response echoes `version` and `id`, and contains either `result` or `error`. Legacy `ctl` requests remain supported.

```json
{"version":1,"method":"history.list","params":{"limit":20},"id":"a1"}
```

The Unix socket is at `$XDG_RUNTIME_DIR/flycut-rs.sock` (or the system temporary directory if `XDG_RUNTIME_DIR` is unset). Its filesystem permissions are inherited from the user's runtime directory. The Windows daemon continues to use its named pipe. API errors are returned in the response envelope; malformed JSON may close the connection.

## Methods

All indices are zero-based, with index 0 the newest history item. Optional `limit` values are capped at 500. Entries contain `text`, `captured_at_ms`, `favorite`, and `image`; image entries include MIME type, dimensions, content hash, and payload size. `history.get` also includes the original image payload as base64 in `image_base64`. API responses never appear in daemon logs.

| Method | Parameters | Result |
| --- | --- | --- |
| `history.list` | `limit?: integer`, `favorites_only?: boolean` | `{entries: Entry[]}` |
| `history.search` | `query: string`, `limit?: integer` | `{entries: Entry[]}` matching text, case-insensitively |
| `history.get` | `index: integer` | `{entry: Entry, image_base64: string|null}` |
| `clipboard.get` | none | `{entry: Entry|null}` for the newest captured clipboard item |
| `clipboard.set` | `text: string` | `{copied: boolean}`; writes to the OS clipboard and captures history |
| `paste.entry` | `index: integer` | Platform paste result for the selected history entry |
| `history.delete` | `index: integer` | `{deleted: boolean}` |
| `history.favorite` | `index: integer`, `favorite?: boolean` | `{updated: boolean, favorite: boolean}`; omission toggles |
| `history.clear` | none | `{cleared: true}` |
| `stats.get` | none | Local aggregate usage counters and history totals; clipboard contents are never returned |
| `stats.reset` | none | `{reset: true}`; clears local aggregate usage counters |
| `events.subscribe` | none | Keeps the socket open; sends an initial acknowledgement then newline JSON `copy` / `paste` events with the affected index |

Example response:

```json
{"version":1,"id":"a1","result":{"entries":[]}}
```

## Request and method schemas

Every method uses this envelope: `Request = {version: 1, method: string, params?: object, id?: string|number|null}`. Success is `{version: 1, id?: value, result: object}`; errors are `{version: 1, id?: value, error: string}`. Unknown methods and invalid indices return an error.

| Method | Parameter schema | Result schema |
| --- | --- | --- |
| `history.list` | `{limit?: integer 0..500, favorites_only?: boolean}` | `{entries: Entry[]}` |
| `history.search` | `{query: string, limit?: integer 0..500}` | `{entries: Entry[]}` |
| `history.get` | `{index: integer >= 0}` | `{entry: Entry, image_base64: string|null}` |
| `clipboard.get` | `{}` | `{entry: Entry|null}` |
| `clipboard.set` | `{text: string}` | `{copied: boolean}` |
| `paste.entry` | `{index: integer >= 0}` | `{pasted: boolean, index: integer}` |
| `history.delete` | `{index: integer >= 0}` | `{deleted: boolean}` |
| `history.favorite` | `{index: integer >= 0, favorite?: boolean}` | `{updated: boolean, favorite: boolean}` |
| `history.clear` | `{}` | `{cleared: true}` |
| `stats.get` | `{}` | Daily copy/paste counters, item types, app rankings, history size, bezel depth and activation counts |
| `stats.reset` | `{}` | `{reset: true}` |
| `events.subscribe` | `{}` | `{subscribed: true}`, followed by event messages `{version: 1, event: "copy"|"paste", index: integer}` |

`Entry = {text: string, captured_at_ms: integer, favorite: boolean, image: Image|null}`. `Image = {hash: string, mime: string, width: integer, height: integer, size_bytes: integer}`.

## HTTP and WebSocket

The optional listener is controlled by `[api.http]` and is disabled by default. When enabled it must bind to a loopback address. `POST /v1` accepts the same request object as the control socket. `GET /v1/events` upgrades to a WebSocket and streams the same event objects as `events.subscribe`. When `bearer_token_file` is set, both routes require `Authorization: Bearer <token>`; an empty path disables token authentication. CORS headers are off by default and are only added when explicitly enabled.

```toml
[api.http]
enabled = false
bind = "127.0.0.1"
port = 8765
bearer_token_file = ""
cors = false
```

## MCP

Run `flycut-rs mcp` to serve MCP over stdio. The daemon must already be running. `mcp.enabled` gates the command and defaults to false. When `api.http.enabled` is also true, the same MCP server is available over Streamable HTTP at `/mcp`. `mcp.allow_write` defaults to false and gates `clipboard_set`, `paste_entry`, and `transform_apply`. `mcp.max_entries` bounds list/search/resource results. `mcp.redact_secrets` redacts likely bearer and API token values in returned text. The server exposes `history_list`, `history_search`, `clipboard_get`, `clipboard_set`, `paste_entry`, and `transform_apply`, plus the `flycut://history/recent` resource.

```toml
[mcp]
enabled = false
allow_write = false
max_entries = 100
redact_secrets = true
```

All listeners and MCP execution are opt-in. Clipboard contents are not logged.
