# Tasks

## 1. OpenSpec

- [x] 1.1 Proposal, design, spec delta and tasks written — verify: this change directory

## 2. Parsing

- [x] 2.1 `parse_config` accepts `instructions_file` once, refuses an empty path, a repeat, and either order of `instructions` + `instructions_file` at the offending line — verify: tests assert every refusal names its line and an accepted key is its own entry
- [x] 2.2 No other key gains a repeat exception — verify: two `model` lines still resolve to the first

## 3. Reading the file

- [x] 3.1 `read_config` resolves `~/`, relative and absolute paths, reads the file, trims surrounding whitespace, drops `instructions_file` and appends `instructions` — verify: a temp config with `instructions_file = "rules.md"` yields the file's trimmed text with `#` and quotes intact; the path helper covers `~/x`, `./x` (beside config) and `/abs/x`
- [x] 3.2 A missing or unreadable file is refused naming the config file and the key's line; an empty file is refused at line 1 of the instructions file; a file past 8000 characters is refused at the line that crosses it; exactly 8000 is accepted — verify: tests assert `ConfigError.path`, `line` and message
- [x] 3.3 The resulting `instructions` entry is sent as the leading `system` message — verify: existing request tests in `provider.rs`/`chat.rs` unchanged and passing

## 4. Docs and rule

- [x] 4.1 `CLAUDE.md` "Nothing on disk" allows the instructions file named in the configuration
- [x] 4.2 `README.md`, `docs/aside.1`, `docs/live-checklist.md` name `instructions_file`, the path rules, the mutual exclusion and the cap

## 5. Integration

- [x] 5.1 Run the gate — verify: `cargo test`, `cargo fmt --check`, `cargo clippy -- -D warnings`; the 3 font-metric tests that fail on a machine without the system faces are pre-existing
