# Design

## Context

`provider::read_config` reads `$XDG_CONFIG_HOME/aside/config.toml` (or
`~/.config/aside/config.toml`) and hands the parsed `(key, value)` pairs to
`resolve`, which joins every `instructions` pair with a newline into
`Config::instructions`. `request_body` sends it as the leading `system` message.
The flat parser requires `key = "value"` on one physical line, strips `#` before it
looks at quotes, and has no escape syntax; a long prose value therefore breaks on
any line wrapping or `#`.

## Goals / Non-Goals

- Let the reader keep the rules in a plain text file and name it in the config, with
  no quoting, escaping or comment syntax over the text itself.
- Non-Goals: editing or previewing the file in the panel, watching it for changes
  (the config is read once at startup), per-turn or per-mode instructions, `~user`
  expansion, environment-variable expansion in the path.

## Decisions

**1. `read_config` resolves the file into an `instructions` entry, and nothing
downstream changes.** `parse_config` accepts `instructions_file`, refuses an empty
path, a repeat, and any use beside `instructions`. `read_config` then resolves and
reads the named file, validates its contents, drops the `instructions_file` entry
and appends `("instructions", text)`, so `resolve`, `Config` and `request_body` keep
the behavior they already had. *Alternative rejected:* reading the file inside
`resolve` — that would pull filesystem and environment access into a pure function
that tests call without a config path.

**2. The file is raw text, trimmed at both ends.** `#` is not a comment inside it,
quotes and backslashes are literal, and line breaks and indentation survive. Only
surrounding whitespace (typically the final newline) is trimmed before the empty
check and the 8000-character count. *Alternative rejected:* reusing the config line
syntax in the file — that is the format hell this change removes.

**3. Paths: `~/` against `$HOME`, relative beside `config.toml`, absolute as
written.** A relative path resolved against the working directory would change with
how the compositor started `aside`; beside the config file is the predictable place.
A `~/` with no `$HOME` is an error naming the config line. *Alternative rejected:*
requiring absolute paths only — it makes the config non-portable between machines.

**4. Two error locations, each where the mistake is.** A missing or unreadable file
(or `~/` with no `$HOME`) is reported against the config file and the line of
`instructions_file`, naming the target path. An empty file, or one longer than the
cap, is reported against the instructions file and the line that crossed the cap
(line 1 for an empty file), matching how inline `instructions` errors are reported.
Both exit non-zero without opening the panel.

**5. Mutual exclusion with `instructions`, refused at parse time.** One source of
rules is legible; merging inline rules with a file would make order and precedence a
new rule. The error names the line of the second key. *Alternative rejected:*
appending the file after the inline lines — ambiguous ordering nobody needs.

**6. Repeat of `instructions_file` is refused.** Unlike `instructions`, a second
path is not a second rule; silently reading the first would hide a typo. Other keys
keep their existing first-wins behavior.
