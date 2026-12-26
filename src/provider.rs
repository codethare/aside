//! Provider configuration, the request body, and the curl configuration that
//! carries both to the sandboxed child.
//!
//! The credential never reaches a command line: it is written into the curl
//! configuration, which the child reads from stdin.

use std::path::{Path, PathBuf};

pub const DEFAULT_BASE_URL: &str = "https://opencode.ai/zen/go/v1";
pub const DEFAULT_MODEL: &str = "deepseek/deepseek-v4.1-flash";
/// The only environment variable the panel reads for authentication.
pub const KEY_VAR: &str = "OPENCODE_API_KEY";
pub const MODEL_VAR: &str = "ASIDE_MODEL";
pub const BASE_URL_VAR: &str = "ASIDE_BASE_URL";
pub const PROXY_VAR: &str = "ASIDE_PROXY";

/// Timeouts, as curl flags. curl cannot tell "no first byte" from "stopped
/// mid-stream" — both exit 28 — so the panel distinguishes them by whether any
/// byte arrived (`sse::Outcome`).
pub const CONNECT_TIMEOUT_S: u32 = 10;
pub const SPEED_LIMIT: u32 = 1;
pub const SPEED_TIME_S: u32 = 30;
pub const MAX_TIME_S: u32 = 300;

/// How much room the reader's own constraints get: enough for several pages of rules, short
/// enough that a config file cannot quietly become the prompt. Past it the panel refuses
/// rather than cutting the last rule the reader wrote.
pub const INSTRUCTIONS_MAX: usize = 8000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub base_url: String,
    pub model: String,
    /// Where the request goes instead of direct: any scheme `curl` accepts
    /// (`http://`, `socks5h://`, …). `None` is a direct connection, and inside
    /// the sandbox it is the only way to use a proxy at all — `--clearenv`
    /// keeps `http_proxy` and friends out.
    pub proxy: Option<String>,
    /// The reader's own constraints on the model, from the `instructions` or `instructions_file` key: sent as
    /// the leading `system` message of every request, and never drawn.
    pub instructions: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            base_url: DEFAULT_BASE_URL.to_string(),
            model: DEFAULT_MODEL.to_string(),
            proxy: None,
            instructions: None,
        }
    }
}

/// A configuration file problem, with the line that caused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub path: PathBuf,
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}: {}", self.path.display(), self.line, self.message)
    }
}

/// Where the config file lives: `$XDG_CONFIG_HOME/aside/config.toml`, or
/// `~/.config/aside/config.toml`. Never written to.
pub fn config_path() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => PathBuf::from(std::env::var_os("HOME")?).join(".config"),
    };
    Some(base.join("aside").join("config.toml"))
}

/// Pick one value from the four sources, highest first. A source that is present
/// and non-empty replaces every lower one whole.
pub fn pick(
    flag: Option<&str>,
    env: Option<String>,
    file: Option<&[(String, String)]>,
    key: &str,
) -> Option<String> {
    flag.map(str::to_string)
        .or_else(|| env.filter(|v| !v.trim().is_empty()))
        .or_else(|| file?.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()))
}

/// The configuration file's entries, for a caller that needs more than the
/// provider's own keys. Absent file is an empty list, not an error.
pub fn entries() -> Result<Vec<(String, String)>, ConfigError> {
    match config_path() {
        Some(path) => read_config(&path),
        None => Ok(Vec::new()),
    }
}

/// Resolve the model, base URL and proxy: flag, then environment, then config
/// file, then the built-in default.
pub fn resolve(
    flag_model: Option<&str>,
    flag_base_url: Option<&str>,
    flag_proxy: Option<&str>,
    file: &[(String, String)],
) -> Result<Config, ConfigError> {
    let file = file.to_vec();
    let defaults = Config::default();
    Ok(Config {
        model: pick(
            flag_model,
            std::env::var(MODEL_VAR).ok(),
            Some(&file),
            "model",
        )
        .unwrap_or(defaults.model),
        base_url: pick(
            flag_base_url,
            std::env::var(BASE_URL_VAR).ok(),
            Some(&file),
            "base_url",
        )
        .unwrap_or(defaults.base_url),
        proxy: pick(
            flag_proxy,
            std::env::var(PROXY_VAR).ok(),
            Some(&file),
            "proxy",
        ),
        instructions: {
            // The one key that repeats: a rule a line, joined in the order they were
            // written. No flag and no environment variable, so the constraints live in
            // one place.
            let rules: Vec<&str> = file
                .iter()
                .filter(|(k, _)| k == "instructions")
                .map(|(_, v)| v.as_str())
                .collect();
            (!rules.is_empty()).then(|| rules.join("\n"))
        },
    })
}

/// The key, from the environment only. A config file can never hold one.
pub fn api_key() -> Option<String> {
    std::env::var(KEY_VAR).ok().filter(|k| !k.trim().is_empty())
}

fn read_config(path: &Path) -> Result<Vec<(String, String)>, ConfigError> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        // Absence is not an error: the environment may carry everything.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(ConfigError {
                path: path.to_path_buf(),
                line: 1,
                message: format!("cannot read: {e}"),
            });
        }
    };
    let mut pairs = parse_config(&text).map_err(|(line, message)| ConfigError {
        path: path.to_path_buf(),
        line,
        message,
    })?;
    let Some(index) = pairs.iter().position(|(k, _)| k == "instructions_file") else {
        return Ok(pairs);
    };
    // parse_config is the judge of the syntax; the key's line is the one line that names
    // it, found the same way the parser reads a line.
    let line = text
        .lines()
        .enumerate()
        .find_map(|(i, raw)| {
            let (key, _) = config_content(raw).split_once('=')?;
            (key.trim() == "instructions_file").then_some(i + 1)
        })
        .unwrap_or(1);
    let target = resolve_instructions_path(
        &pairs[index].1,
        path.parent().unwrap_or_else(|| Path::new(".")),
        std::env::var_os("HOME").as_deref(),
    )
    .map_err(|message| ConfigError {
        path: path.to_path_buf(),
        line,
        message,
    })?;
    let raw = std::fs::read_to_string(&target).map_err(|e| ConfigError {
        path: path.to_path_buf(),
        line,
        message: format!("cannot read instructions file {}: {e}", target.display()),
    })?;
    // The file is raw text: only its surrounding whitespace is not part of the rules.
    // The file is raw text: only its surrounding whitespace is not part of the rules.
    // Leading whitespace still counts for line numbers: drop it but remember how many
    // lines it occupied.
    let trimmed = raw.trim_start();
    let line_offset = raw[..raw.len() - trimmed.len()].matches('\n').count();
    let content = trimmed.trim_end();
    if content.is_empty() {
        return Err(ConfigError {
            path: target,
            line: 1,
            message: "`instructions` must say something: an empty rule constrains nothing"
                .to_string(),
        });
    }
    let mut rules = 0usize;
    // Count the real string (a CRLF is two characters) while keeping its line numbers.
    for (i, segment) in content.split_inclusive('\n').enumerate() {
        rules += segment.chars().count();
        if rules > INSTRUCTIONS_MAX {
            return Err(ConfigError {
                path: target,
                line: line_offset + i + 1,
                message: format!(
                    "`instructions` is longer than {INSTRUCTIONS_MAX} characters: {rules} with this line"
                ),
            });
        }
    }
    pairs.remove(index);
    pairs.push(("instructions".to_string(), content.to_string()));
    Ok(pairs)
}

/// Resolve the path in `instructions_file`: `~/` in `$HOME`, a relative path beside the
/// config file, an absolute path as written. A relative path would otherwise depend on
/// the working directory the compositor started the panel in.
fn resolve_instructions_path(
    value: &str,
    config_dir: &Path,
    home: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, String> {
    if let Some(rest) = value.strip_prefix("~/") {
        let home =
            home.ok_or_else(|| format!("cannot expand `{value}`: HOME is not set for the panel"))?;
        return Ok(Path::new(home).join(rest));
    }
    let path = Path::new(value);
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(config_dir.join(path))
    }
}

/// One configuration line without its `#` comment and surrounding whitespace; blank
/// and comment lines come back empty.
fn config_content(raw: &str) -> &str {
    raw.split('#').next().unwrap_or("").trim()
}

/// Flat `key = "value"` lines with `#` comments. `model`, `base_url`, `proxy`,
/// `font_size`, `font_family`, `animations`, `instructions` and `instructions_file`
/// are the only known keys; anything else
/// is an error
/// rather than a silent shrug, so a typo cannot quietly change nothing. A size is
/// validated here, where its line number is known.
pub fn parse_config(text: &str) -> Result<Vec<(String, String)>, (usize, String)> {
    let mut out = Vec::new();
    // The joined length so far, so a file that writes too many rules is refused at the
    // line that crossed the cap rather than silently cut.
    let mut rules = 0usize;
    let mut rule_lines = 0usize;
    // Which of the two instructions keys has been seen, and where: they are mutually
    // exclusive and only `instructions` may repeat.
    let mut inline_line: Option<usize> = None;
    let mut file_line: Option<usize> = None;
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let s = config_content(raw);
        if s.is_empty() {
            continue;
        }
        let Some((key, value)) = s.split_once('=') else {
            return Err((line, format!("expected `key = \"value\"`: {raw:?}")));
        };
        let (key, value) = (key.trim(), value.trim());
        let value = match value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            Some(v) => v.to_string(),
            None => {
                return Err((line, format!("value of `{key}` must be quoted: {value:?}")));
            }
        };
        match key {
            "font_size" => {
                let size: f32 = value.parse().map_err(|_| {
                    (
                        line,
                        format!("`font_size` must be a number of pixels: {value:?}"),
                    )
                })?;
                let range = crate::font::SIZE_RANGE;
                if !range.contains(&(size as u32)) || size <= 0.0 {
                    return Err((
                        line,
                        format!(
                            "`font_size` must be between {} and {} pixels: {value:?}",
                            range.start(),
                            range.end()
                        ),
                    ));
                }
                out.push((key.to_string(), value));
            }
            "animations" => {
                if value != "true" && value != "false" {
                    return Err((
                        line,
                        format!("`animations` must be \"true\" or \"false\": {value:?}"),
                    ));
                }
                out.push((key.to_string(), value));
            }
            "instructions" => {
                if let Some(first) = file_line {
                    return Err((
                        line,
                        format!(
                            "`instructions` and `instructions_file` cannot both be set: `instructions_file` is on line {first}"
                        ),
                    ));
                }
                inline_line = inline_line.or(Some(line));
                if value.trim().is_empty() {
                    return Err((
                        line,
                        "`instructions` must say something: an empty rule constrains nothing"
                            .to_string(),
                    ));
                }
                rules += value.chars().count() + usize::from(rule_lines > 0);
                rule_lines += 1;
                if rules > INSTRUCTIONS_MAX {
                    return Err((
                        line,
                        format!(
                            "`instructions` is longer than {INSTRUCTIONS_MAX} characters: {rules} with this line"
                        ),
                    ));
                }
                out.push((key.to_string(), value));
            }
            "instructions_file" => {
                if value.trim().is_empty() {
                    return Err((
                        line,
                        "`instructions_file` must name a file: an empty path reads nothing"
                            .to_string(),
                    ));
                }
                if let Some(first) = file_line {
                    return Err((
                        line,
                        format!("`instructions_file` may appear only once: first on line {first}"),
                    ));
                }
                if let Some(inline) = inline_line {
                    return Err((
                        line,
                        format!(
                            "`instructions_file` and `instructions` cannot both be set: `instructions` is on line {inline}"
                        ),
                    ));
                }
                file_line = Some(line);
                out.push((key.to_string(), value));
            }
            "model" | "base_url" | "proxy" | "font_family" => {
                out.push((key.to_string(), value));
            }
            other => return Err((line, format!("unknown key `{other}`"))),
        }
    }
    Ok(out)
}

/// One function call the model asked for: the id the tool message answers, the
/// function's name, and its arguments as the JSON text the model wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// One conversation turn, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub role: Role,
    pub text: String,
    /// The tool calls an assistant turn asked for; empty for every other turn.
    pub calls: Vec<Call>,
    /// For a tool turn: the call it answers.
    pub answers: Option<String>,
}

impl Turn {
    pub fn user(text: impl Into<String>) -> Turn {
        Turn {
            role: Role::User,
            text: text.into(),
            calls: Vec::new(),
            answers: None,
        }
    }

    pub fn assistant(text: impl Into<String>) -> Turn {
        Turn {
            role: Role::Assistant,
            text: text.into(),
            calls: Vec::new(),
            answers: None,
        }
    }

    /// An assistant turn that asked for tools: the calls the model wants run.
    pub fn asked(calls: Vec<Call>) -> Turn {
        Turn {
            role: Role::Assistant,
            text: String::new(),
            calls,
            answers: None,
        }
    }

    /// A tool turn: the result for the call `id`, as the model reads it.
    pub fn answered(id: &str, text: impl Into<String>) -> Turn {
        Turn {
            role: Role::Tool,
            text: text.into(),
            calls: Vec::new(),
            answers: Some(id.to_string()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    /// A tool result, answering one call of the assistant turn before it.
    Tool,
}

impl Role {
    fn wire(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

/// The tool the model may call when a search key is configured. Its arguments
/// are a JSON object with one required string.
const SEARCH_TOOL: &str = "\"tools\":[{\"type\":\"function\",\"function\":{\"name\":\"web_search\",\"description\":\"Search the public web for current information. Returns the top results with their titles, URLs, publication dates and extracted page text.\",\"parameters\":{\"type\":\"object\",\"properties\":{\"query\":{\"type\":\"string\",\"description\":\"The search query.\"}},\"required\":[\"query\"]}}}]";

/// The OpenAI-compatible request body: the reader's constraints, then this run's
/// turns in order, the search tool when `web_search` is set, streamed.
pub fn request_body(
    turns: &[Turn],
    model: &str,
    instructions: Option<&str>,
    web_search: bool,
) -> Result<String, String> {
    let mut body = String::with_capacity(256);
    body.push_str("{\"model\":\"");
    body.push_str(&escape_json(model)?);
    body.push_str("\",\"messages\":[");
    // The constraints lead every request, so a follow-up is under the same rules as the
    // question that started the exchange.
    let mut sep = "";
    if let Some(instructions) = instructions {
        body.push_str("{\"role\":\"system\",\"content\":\"");
        body.push_str(&escape_json(instructions)?);
        body.push_str("\"}");
        sep = ",";
    }
    for turn in turns {
        body.push_str(sep);
        sep = ",";
        match turn.role {
            Role::Tool => {
                body.push_str("{\"role\":\"");
                body.push_str(turn.role.wire());
                body.push_str("\",\"tool_call_id\":\"");
                body.push_str(&escape_json(turn.answers.as_deref().unwrap_or(""))?);
                body.push_str("\",\"content\":\"");
                body.push_str(&escape_json(&turn.text)?);
                body.push_str("\"}");
            }
            Role::User | Role::Assistant => {
                body.push_str("{\"role\":\"");
                body.push_str(turn.role.wire());
                body.push_str("\",\"content\":\"");
                body.push_str(&escape_json(&turn.text)?);
                body.push('"');
                if !turn.calls.is_empty() {
                    body.push_str(",\"tool_calls\":[");
                    for (i, call) in turn.calls.iter().enumerate() {
                        if i > 0 {
                            body.push(',');
                        }
                        body.push_str("{\"id\":\"");
                        body.push_str(&escape_json(&call.id)?);
                        body.push_str("\",\"type\":\"function\",\"function\":{\"name\":\"");
                        body.push_str(&escape_json(&call.name)?);
                        body.push_str("\",\"arguments\":\"");
                        body.push_str(&escape_json(&call.arguments)?);
                        body.push_str("\"}}");
                    }
                    body.push(']');
                }
                body.push('}');
            }
        }
    }
    body.push(']');
    if web_search {
        body.push(',');
        body.push_str(SEARCH_TOOL);
    }
    body.push_str(",\"stream\":true}");
    Ok(body)
}

/// Escape for a JSON string, refusing control characters rather than inventing
/// escapes for them: a question carrying one is not something the panel should
/// hand to a provider.
pub fn escape_json(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                return Err(format!("control character U+{:04X} refused", c as u32));
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Escape for a curl configuration value. This runs *after* JSON escaping, so it
/// escapes only what curl's own parser reads: a backslash and a double quote.
pub fn escape_curl_config(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// One routing key per panel process. opencode routes and caches per
/// `x-opencode-session`, and a panel is one conversation from summon to exit, so
/// the value is made once and reused for every turn; the next summon is a new
/// conversation with a new key. Two numbers the process already has, joined: no
/// dependency, no file, and nothing about the question.
pub fn session_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("aside-{:x}-{:x}", std::process::id(), nanos)
    })
}
/// The curl configuration the child reads on stdin: where to go, how to
/// authenticate, how long to wait, and the body. `-K -` keeps every one of these
/// out of the process table.
pub fn curl_config(config: &Config, key: &str, body: &str) -> String {
    let url = format!("{}/chat/completions", config.base_url.trim_end_matches('/'));
    let proxy = match &config.proxy {
        Some(p) => format!("proxy = \"{}\"\n", escape_curl_config(p)),
        None => String::new(),
    };
    format!(
        "url = \"{}\"\n\
         {proxy}\
         request = \"POST\"\n\
         header = \"Authorization: Bearer {}\"\n\
         header = \"x-opencode-session: {}\"\n\
         header = \"content-type: application/json\"\n\
         user-agent = \"aside/{}\"\n\
         no-buffer\n\
         connect-timeout = {CONNECT_TIMEOUT_S}\n\
         speed-limit = {SPEED_LIMIT}\n\
         speed-time = {SPEED_TIME_S}\n\
         max-time = {MAX_TIME_S}\n\
         silent\n\
         show-error\n\
         fail-with-body\n\
         data-binary = \"{}\"\n",
        escape_curl_config(&url),
        escape_curl_config(key),
        escape_curl_config(session_id()),
        env!("CARGO_PKG_VERSION"),
        escape_curl_config(body),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_source_beats_the_one_below_it() {
        let file = vec![("model".to_string(), "file-model".to_string())];
        let env = Some("env-model".to_string());
        assert_eq!(
            pick(Some("flag-model"), env.clone(), Some(&file), "model").as_deref(),
            Some("flag-model")
        );
        assert_eq!(
            pick(None, env.clone(), Some(&file), "model").as_deref(),
            Some("env-model")
        );
        assert_eq!(
            pick(None, None, Some(&file), "model").as_deref(),
            Some("file-model")
        );
        assert_eq!(pick(None, None, Some(&file), "base_url"), None);
        // An empty environment variable is not a choice.
        assert_eq!(
            pick(None, Some("  ".to_string()), Some(&file), "model").as_deref(),
            Some("file-model")
        );
    }

    #[test]
    fn the_defaults_are_the_documented_ones() {
        let c = Config::default();
        assert_eq!(c.model, "deepseek/deepseek-v4.1-flash");
        assert_eq!(c.base_url, "https://opencode.ai/zen/go/v1");
        assert_eq!(c.proxy, None, "a bare machine goes direct");
        assert_eq!(KEY_VAR, "OPENCODE_API_KEY");
        assert_eq!(PROXY_VAR, "ASIDE_PROXY");
    }

    #[test]
    fn every_request_carries_one_routing_key() {
        // The provider routes and caches per `x-opencode-session`, so a panel's turns
        // have to share one value: two configurations from one process are one
        // conversation.
        let a = curl_config(&Config::default(), "k", "{}");
        let b = curl_config(&Config::default(), "k", "{}");
        let id = session_id();
        assert_eq!(a, b, "one process, one routing key");
        assert_eq!(id, session_id(), "made once, not per request");
        assert!(
            id.starts_with("aside-") && id.len() > 7,
            "an id, not a word: {id:?}"
        );
        assert!(
            a.contains(&format!("header = \"x-opencode-session: {id}\"\n")),
            "no routing key in: {a}"
        );
    }

    #[test]
    fn config_parses_flat_keys_comments_and_blank_lines() {
        let parsed = parse_config(
            "# what to ask\nmodel = \"deepseek/deepseek-v4-flash\"\n\nbase_url = \"https://x/v1\" # trailing\nproxy = \"socks5h://127.0.0.1:1080\"\n",
        )
        .expect("parses");
        assert_eq!(
            parsed,
            vec![
                (
                    "model".to_string(),
                    "deepseek/deepseek-v4-flash".to_string()
                ),
                ("base_url".to_string(), "https://x/v1".to_string()),
                ("proxy".to_string(), "socks5h://127.0.0.1:1080".to_string()),
            ]
        );
    }

    /// The font keys live in the same file, and a size that is not a size is a
    /// configuration error with its line — the panel must not open at a size nobody
    /// asked for.
    #[test]
    fn the_font_keys_are_read_and_a_bad_size_is_refused() {
        let ok = parse_config("font_size = \"28\"\nfont_family = \"DejaVu Sans Mono\"\n")
            .expect("valid");
        assert_eq!(
            ok,
            [
                ("font_size".to_string(), "28".to_string()),
                ("font_family".to_string(), "DejaVu Sans Mono".to_string())
            ]
        );
        // The range is inclusive at both ends, and fractions are sizes too.
        for good in ["8", "72", "13.5"] {
            assert!(
                parse_config(&format!("font_size = \"{good}\"")).is_ok(),
                "{good} is a size"
            );
        }
        for bad in ["huge", "2", "73", "-4", ""] {
            let err = parse_config(&format!("font_size = \"{bad}\"")).expect_err(bad);
            assert_eq!(err.0, 1, "the line is named");
            assert!(err.1.contains("font_size"), "the key is named: {}", err.1);
        }
    }

    #[test]
    fn the_animation_key_takes_two_values_and_nothing_else() {
        for good in ["true", "false"] {
            assert!(
                parse_config(&format!("animations = \"{good}\"")).is_ok(),
                "{good} is a setting"
            );
        }
        let (line, message) = parse_config("animations = \"sometimes\"").expect_err("must fail");
        assert_eq!(line, 1, "the line is named");
        assert!(message.contains("animations"), "{message}");
        assert!(
            message.contains("false"),
            "both values are named: {message}"
        );
    }

    #[test]
    fn a_malformed_line_names_its_line_number() {
        let text = "model = \"a\"\nbase_url = https://x\n";
        let (line, message) = parse_config(text).expect_err("must fail");
        assert_eq!(line, 2, "the second line is the bad one: {message}");
    }

    #[test]
    fn an_unknown_key_is_refused_not_ignored() {
        let (line, message) = parse_config("api_key = \"secret\"\n").expect_err("must fail");
        assert_eq!(line, 1);
        assert!(message.contains("unknown key"), "{message}");
    }

    #[test]
    fn json_escaping_covers_quotes_backslashes_newlines_and_cjk() {
        assert_eq!(escape_json("a\"b").unwrap(), "a\\\"b");
        assert_eq!(escape_json("a\\b").unwrap(), "a\\\\b");
        assert_eq!(escape_json("a\nb").unwrap(), "a\\nb");
        assert_eq!(escape_json("折行").unwrap(), "折行");
        assert!(
            escape_json("bell\u{7}").is_err(),
            "control characters refused"
        );
    }

    #[test]
    fn curl_config_escaping_only_escapes_curl_metacharacters() {
        // One backslash from the JSON layer becomes two for curl, which reads
        // one back through: the body arrives unchanged.
        assert_eq!(escape_curl_config("a\\nb"), "a\\\\nb");
        assert_eq!(escape_curl_config("say \"hi\""), "say \\\"hi\\\"");
    }

    #[test]
    fn the_proxy_line_appears_only_when_one_is_configured() {
        let direct = curl_config(&Config::default(), "k", "{}");
        assert!(
            !direct.contains("proxy"),
            "a direct request carries no proxy line: {direct}"
        );
        let proxied = Config {
            proxy: Some("socks5h://127.0.0.1:1080".to_string()),
            ..Config::default()
        };
        let text = curl_config(&proxied, "k", "{}");
        // Its own line, between the URL and the request: a formatting slip here
        // would silently hand curl a broken configuration.
        assert!(
            text.contains(
                "url = \"https://opencode.ai/zen/go/v1/chat/completions\"\n\
                 proxy = \"socks5h://127.0.0.1:1080\"\n\
                 request = \"POST\"\n"
            ),
            "{text}"
        );
        // The value goes through the same escaping as the URL and the key.
        let odd = Config {
            proxy: Some("http://p/\"x\"".to_string()),
            ..Config::default()
        };
        assert!(curl_config(&odd, "k", "{}").contains("proxy = \"http://p/\\\"x\\\"\"\n"));
    }

    #[test]
    fn the_body_carries_the_turns_in_order_and_streams() {
        let turns = vec![
            Turn::user("why"),
            Turn::assistant("because"),
            Turn::user("and 折行?"),
        ];
        // No instructions: this is the body the panel sent before the key existed,
        // byte for byte.
        let body = request_body(&turns, DEFAULT_MODEL, None, false).expect("escapes");
        assert_eq!(
            body,
            "{\"model\":\"deepseek/deepseek-v4.1-flash\",\"messages\":[{\"role\":\"user\",\"content\":\"why\"},{\"role\":\"assistant\",\"content\":\"because\"},{\"role\":\"user\",\"content\":\"and 折行?\"}],\"stream\":true}"
        );
    }

    /// The reader's own constraints lead every request, as one system message before
    /// the conversation, so a follow-up is under them too.
    #[test]
    fn the_instructions_lead_the_request_as_a_system_message() {
        let turns = vec![Turn::user("why")];
        let body =
            request_body(&turns, "m", Some("Be brief.\nNo preamble."), false).expect("escapes");
        assert_eq!(
            body,
            "{\"model\":\"m\",\"messages\":[{\"role\":\"system\",\"content\":\"Be brief.\\nNo preamble.\"},{\"role\":\"user\",\"content\":\"why\"}],\"stream\":true}"
        );
        // A quote is escaped like any other text, and no raw newline reaches the body.
        let quoted = request_body(&turns, "m", Some("say \"hi\""), false).expect("escapes");
        assert!(quoted.contains("say \\\"hi\\\""), "{quoted}");
        assert!(!quoted.contains('\n'), "{quoted}");
    }

    /// A rule a line: the key repeats, and `resolve` joins the values in file order.
    #[test]
    fn the_instructions_key_takes_one_rule_a_line() {
        let one = parse_config("instructions = \"Answer in Chinese.\"\n").expect("a rule");
        assert_eq!(
            one,
            vec![("instructions".to_string(), "Answer in Chinese.".to_string())]
        );
        let two = parse_config("instructions = \"Be brief.\"\ninstructions = \"No preamble.\"\n")
            .expect("two rules");
        assert_eq!(
            two,
            vec![
                ("instructions".to_string(), "Be brief.".to_string()),
                ("instructions".to_string(), "No preamble.".to_string()),
            ],
            "each line is its own entry, in file order"
        );
    }

    /// An empty rule constrains nothing and must not look as if it was applied.
    #[test]
    fn an_empty_instruction_is_refused_at_its_line() {
        for text in [
            "model = \"m\"\ninstructions = \"\"\n",
            "instructions = \"   \"\n",
        ] {
            let (line, message) = parse_config(text).expect_err("empty rules say nothing");
            assert_eq!(
                line,
                text.lines().count(),
                "the empty line is the one named: {message}"
            );
            assert!(message.contains("instructions"), "{message}");
        }
    }

    /// Past the cap the panel refuses rather than cutting the last rule the reader wrote.
    #[test]
    fn instructions_past_the_cap_are_refused_at_the_line_that_crosses_it() {
        let first = "a".repeat(INSTRUCTIONS_MAX - 10);
        let text = format!(
            "instructions = \"{first}\"\ninstructions = \"{}\"\n",
            "b".repeat(20)
        );
        let (line, message) = parse_config(&text).expect_err("past the cap");
        assert_eq!(line, 2, "the line that crossed the cap: {message}");
        assert!(message.contains("8000"), "{message}");
        // Exactly at the cap is allowed: the limit is a limit, not a guess.
        let at = "a".repeat(INSTRUCTIONS_MAX);
        assert!(parse_config(&format!("instructions = \"{at}\"\n")).is_ok());
    }

    #[test]
    fn resolve_joins_the_instruction_lines_and_leaves_other_keys_alone() {
        let file = vec![
            ("instructions".to_string(), "Be brief.".to_string()),
            ("model".to_string(), "first".to_string()),
            ("instructions".to_string(), "No preamble.".to_string()),
            ("model".to_string(), "second".to_string()),
        ];
        let config =
            resolve(Some("m"), Some("https://x"), Some("socks5h://p"), &file).expect("resolves");
        assert_eq!(
            config.instructions.as_deref(),
            Some("Be brief.\nNo preamble."),
            "one value, one rule a line"
        );
        // No other key starts accepting a repeat: a second `model` is still ignored.
        assert_eq!(
            pick(None, None, Some(&file), "model").as_deref(),
            Some("first")
        );
        // Unset is no instructions at all, not an empty string.
        let none =
            resolve(Some("m"), Some("https://x"), Some("socks5h://p"), &[]).expect("resolves");
        assert_eq!(none.instructions, None);
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("aside-config-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    /// Rules kept in a file bypass the config's quoting and comment syntax entirely.
    #[test]
    fn instructions_file_is_one_quoted_path() {
        let one = parse_config("instructions_file = \"rules.md\"\n").expect("a path");
        assert_eq!(
            one,
            vec![("instructions_file".to_string(), "rules.md".to_string())]
        );
        for text in [
            "instructions_file = \"\"\n",
            "instructions_file = \"   \"\n",
        ] {
            let (line, message) = parse_config(text).expect_err("empty path");
            assert_eq!(line, 1, "{message}");
            assert!(message.contains("instructions_file"), "{message}");
        }
        let twice = "instructions_file = \"a.md\"\ninstructions_file = \"b.md\"\n";
        let (line, message) = parse_config(twice).expect_err("one path only");
        assert_eq!(line, 2, "the second path: {message}");
        assert!(message.contains("instructions_file"), "{message}");
    }

    /// One source of rules: inline lines or a file, never both, and the error names the
    /// key that came second.
    #[test]
    fn instructions_and_instructions_file_refuse_each_other() {
        for (text, line) in [
            (
                "instructions = \"Be brief.\"\ninstructions_file = \"rules.md\"\n",
                2,
            ),
            (
                "instructions_file = \"rules.md\"\ninstructions = \"Be brief.\"\n",
                2,
            ),
        ] {
            let (got, message) = parse_config(text).expect_err("both keys");
            assert_eq!(got, line, "{message}");
            assert!(
                message.contains("instructions_file") && message.contains("instructions"),
                "{message}"
            );
        }
    }

    #[test]
    fn read_config_replaces_instructions_file_with_its_text() {
        let dir = temp_dir("read");
        let rules_path = dir.join("rules.md");
        let abs = rules_path.to_string_lossy().replace('\\', "/");
        std::fs::write(
            dir.join("config.toml"),
            format!("instructions_file = \"{abs}\"\n"),
        )
        .expect("config");
        let rules = "# Rules\n\nAnswer \"plainly\": keep # signs.\n";
        std::fs::write(&rules_path, rules).expect("rules");
        let pairs = read_config(&dir.join("config.toml")).expect("reads");
        assert_eq!(
            pairs,
            vec![(
                "instructions".to_string(),
                "# Rules\n\nAnswer \"plainly\": keep # signs.".to_string()
            )],
            "the file's trimmed text becomes the instructions, no instructions_file entry"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_config_finds_a_relative_instructions_file_beside_the_config() {
        let dir = temp_dir("relative");
        std::fs::write(
            dir.join("config.toml"),
            "instructions_file = \"rules.md\"\n",
        )
        .expect("config");
        std::fs::write(dir.join("rules.md"), "Be brief.").expect("rules");
        let pairs = read_config(&dir.join("config.toml")).expect("reads");
        assert_eq!(
            pairs,
            vec![("instructions".to_string(), "Be brief.".to_string())]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn instructions_file_paths_resolve_next_to_the_config_in_home_or_as_written() {
        let home = std::path::Path::new("/home/reader");
        let beside = std::path::Path::new("/conf/aside");
        assert_eq!(
            resolve_instructions_path("rules.md", beside, Some(home.as_os_str())),
            Ok(std::path::PathBuf::from("/conf/aside/rules.md"))
        );
        assert_eq!(
            resolve_instructions_path("~/rules.md", beside, Some(home.as_os_str())),
            Ok(std::path::PathBuf::from("/home/reader/rules.md"))
        );
        assert_eq!(
            resolve_instructions_path("/etc/rules.md", beside, Some(home.as_os_str())),
            Ok(std::path::PathBuf::from("/etc/rules.md"))
        );
        let message = resolve_instructions_path("~/rules.md", beside, None)
            .expect_err("no HOME to expand ~ in");
        assert!(message.contains("HOME"), "{message}");
    }

    #[test]
    fn instructions_file_errors_name_the_file_and_the_line() {
        let dir = temp_dir("errors");
        let config = dir.join("config.toml");
        std::fs::write(
            &config,
            "model = \"m\"\ninstructions_file = \"missing.md\"\n",
        )
        .expect("config");
        let e = read_config(&config).expect_err("missing file");
        assert_eq!(e.path, config, "the config file names the key");
        assert_eq!(e.line, 2);
        assert!(e.message.contains("missing.md"), "{}", e.message);

        std::fs::write(&config, "instructions_file = \"empty.md\"\n").expect("config");
        std::fs::write(dir.join("empty.md"), "  \n").expect("empty");
        let e = read_config(&config).expect_err("empty file");
        assert_eq!(e.path, dir.join("empty.md"));
        assert_eq!(e.line, 1);
        assert!(e.message.contains("instructions"), "{}", e.message);

        std::fs::write(&config, "instructions_file = \"long.md\"\n").expect("config");
        let first = "a".repeat(INSTRUCTIONS_MAX - 10);
        std::fs::write(
            dir.join("long.md"),
            format!("{first}\n{}\n", "b".repeat(20)),
        )
        .expect("long");
        let e = read_config(&config).expect_err("over the cap");
        assert_eq!(e.path, dir.join("long.md"));
        assert_eq!(e.line, 2, "the line that crossed it: {}", e.message);
        assert!(e.message.contains("8000"), "{}", e.message);

        std::fs::write(&config, "instructions_file = \"at.md\"\n").expect("config");
        std::fs::write(dir.join("at.md"), "a".repeat(INSTRUCTIONS_MAX)).expect("at cap");
        let pairs = read_config(&config).expect("exactly at the cap");
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].0, "instructions");
        assert_eq!(pairs[0].1.chars().count(), INSTRUCTIONS_MAX);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The cap counts the real string (CRLF is two characters) and names the physical
    /// line in the file, even when leading blank lines were trimmed.
    #[test]
    fn instructions_file_cap_counts_crlf_and_reports_physical_lines() {
        let dir = temp_dir("crlf");
        let config = dir.join("config.toml");
        std::fs::write(&config, "instructions_file = \"rules.md\"\n").expect("config");

        // 7998 + CRLF + 1 = 8001 characters, though stripping CRLF would suggest 8000.
        let over = format!("{}\r\nb", "a".repeat(INSTRUCTIONS_MAX - 2));
        std::fs::write(dir.join("rules.md"), &over).expect("rules");
        let e = read_config(&config).expect_err("over the cap despite CRLF");
        assert_eq!(e.path, dir.join("rules.md"));
        assert_eq!(e.line, 2, "the CRLF line: {}", e.message);

        // Leading blank lines are trimmed from the rules but still count as lines.
        let first = "a".repeat(INSTRUCTIONS_MAX - 10);
        std::fs::write(
            dir.join("rules.md"),
            format!("\n\n{first}\n{}\n", "b".repeat(20)),
        )
        .expect("rules");
        let e = read_config(&config).expect_err("over the cap after blank lines");
        assert_eq!(e.path, dir.join("rules.md"));
        assert_eq!(e.line, 4, "physical line 4, not line 2: {}", e.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_curl_config_holds_the_credential_and_the_timeouts() {
        let config = Config::default();
        let text = curl_config(&config, "user_secret", "{\"a\":1}");
        assert!(text.contains("Authorization: Bearer user_secret"));
        assert!(text.contains("url = \"https://opencode.ai/zen/go/v1/chat/completions\""));
        assert!(text.contains("data-binary = \"{\\\"a\\\":1}\""));
        assert!(text.contains(&format!("connect-timeout = {CONNECT_TIMEOUT_S}")));
        assert!(text.contains(&format!("speed-time = {SPEED_TIME_S}")));
        assert!(text.contains(&format!("max-time = {MAX_TIME_S}")));
        assert!(
            text.contains("no-buffer"),
            "the stream must not be buffered"
        );
        // The endpoint asks clients to name themselves rather than arrive looking like
        // a bare HTTP library.
        assert!(
            text.contains(&format!(
                "user-agent = \"aside/{}\"",
                env!("CARGO_PKG_VERSION")
            )),
            "{text}"
        );
    }

    #[test]
    fn a_64_kib_question_round_trips_through_both_escaping_layers() {
        let question: String = "折行 \"why\" \\ x\n".repeat(4000);
        assert!(question.len() > 64 * 1024);
        let body = request_body(&[Turn::user(question.clone())], DEFAULT_MODEL, None, false)
            .expect("escapes");
        let text = curl_config(&Config::default(), "k", &body);
        // The curl layer escapes exactly the JSON layer's backslashes and quotes.
        let escaped = escape_curl_config(&body);
        assert!(text.contains(&format!("data-binary = \"{escaped}\"")));
        assert_eq!(
            escaped.matches("\\\\\"").count(),
            body.matches("\\\"").count()
        );
    }

    #[test]
    fn the_search_tool_is_declared_only_when_asked_for() {
        let turns = vec![Turn::user("what is new?")];
        let without = request_body(&turns, "m", None, false).expect("escapes");
        assert!(!without.contains("\"tools\""), "{without}");
        let with = request_body(&turns, "m", None, true).expect("escapes");
        let doc = crate::json::parse(&with).expect("the body is JSON");
        let tool = doc
            .get("tools")
            .and_then(|t| t.as_array())
            .and_then(|t| t.first())
            .expect("one declared tool");
        assert_eq!(tool.str_field("type"), Some("function"));
        let function = tool.get("function").expect("function");
        assert_eq!(function.str_field("name"), Some("web_search"));
        let required = function
            .get("parameters")
            .and_then(|p| p.get("required"))
            .and_then(|r| r.as_array())
            .and_then(|r| r.first())
            .and_then(|r| r.as_str());
        assert_eq!(required, Some("query"));
    }

    #[test]
    fn a_tool_round_is_sent_with_its_calls_and_their_results() {
        let turns = vec![
            Turn::user("who won?"),
            Turn::asked(vec![Call {
                id: "call_1".to_string(),
                name: "web_search".to_string(),
                arguments: "{\"query\":\"final score\"}".to_string(),
            }]),
            Turn::answered("call_1", "[{\"title\":\"t\"}]"),
        ];
        let body = request_body(&turns, "m", None, true).expect("escapes");
        let doc = crate::json::parse(&body).expect("the body is JSON");
        let messages = doc
            .get("messages")
            .and_then(|m| m.as_array())
            .expect("messages");
        assert_eq!(messages.len(), 3, "{body}");
        let assistant = &messages[1];
        assert_eq!(assistant.str_field("role"), Some("assistant"));
        assert_eq!(assistant.str_field("content"), Some(""));
        let call = assistant
            .get("tool_calls")
            .and_then(|c| c.as_array())
            .and_then(|c| c.first())
            .expect("the call the model asked for");
        assert_eq!(call.str_field("id"), Some("call_1"));
        assert_eq!(call.str_field("type"), Some("function"));
        let function = call.get("function").expect("function");
        assert_eq!(function.str_field("name"), Some("web_search"));
        assert_eq!(
            function.str_field("arguments"),
            Some("{\"query\":\"final score\"}")
        );
        let tool = &messages[2];
        assert_eq!(tool.str_field("role"), Some("tool"));
        assert_eq!(tool.str_field("tool_call_id"), Some("call_1"));
        assert_eq!(tool.str_field("content"), Some("[{\"title\":\"t\"}]"));
    }
}
