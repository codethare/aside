# Proposal

## Why

Rules for the model are a document, and the config file's flat `key = "value"` lines
make a document hostile to write: a long paragraph has to sit on one physical line,
an editor that wraps it turns it into an error, `#` inside it is cut as a comment,
and a quote cannot appear at all. A reader keeps rules in a text file elsewhere and
should be able to point the panel at it.

## What Changes

- **A new configuration key, `instructions_file`.** It holds a path to a UTF-8 text
  file whose trimmed contents become the `instructions` sent to the model as the
  leading `system` message. `instructions` and `instructions_file` cannot both be
  set, and `instructions_file` may appear only once.
- A path starting `~/` resolves in `$HOME`, a relative path resolves beside
  `config.toml`, and an absolute path is read as written.
- The file's text is raw: `#`, quotes, indentation and blank lines are kept, and
  surrounding whitespace is trimmed. The 8000-character cap and the empty-value
  refusal still apply; content errors name the instructions file and the line, and a
  missing or unreadable file names the config file and the line of the key.
- The panel opens one more file, the one the reader names in the configuration. It
  is never written.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `provider-stream`: instructions may come from a file named by `instructions_file`
  instead of repeated `instructions` lines.

## Impact

- `src/provider.rs`: the key, its parse checks, path resolution, reading, and error
  reporting.
- `CLAUDE.md`: the "Nothing on disk" rule allows the instructions file the
  configuration names.
- `README.md`, `docs/aside.1`, `docs/live-checklist.md`.
- No new dependency.
