//! Web search behind the provider's `web_search` tool: one Exa request inside the
//! same sandbox as the provider request, its key on stdin like the provider's.

use crate::json::{self, Value};
use crate::provider;

pub const KEY_VAR: &str = "EXA_API_KEY";
/// The tool's name in every request the panel sends.
pub const TOOL: &str = "web_search";
/// How many searches one answer may run; the model is told when it runs out.
pub const MAX_CALLS: usize = 4;
/// Hits asked of the service per search.
pub const RESULTS: u32 = 5;
/// Characters of each hit's text handed back to the model.
pub const TEXT_CHARS: u32 = 1200;
/// How long the search service gets, whole request.
pub const MAX_TIME_S: u32 = 30;
const ENDPOINT: &str = "https://api.exa.ai/search";

/// The key from the environment only: a config file never holds one.
pub fn key() -> Option<String> {
    std::env::var(KEY_VAR).ok().filter(|k| !k.trim().is_empty())
}

/// What the search service is asked.
pub fn request_body(query: &str) -> Result<String, String> {
    Ok(format!(
        "{{\"query\":\"{}\",\"numResults\":{RESULTS},\"contents\":{{\"text\":{{\"maxCharacters\":{TEXT_CHARS}}}}}}}",
        provider::escape_json(query)?
    ))
}

/// The curl configuration for one search, read from stdin by the child.
pub fn curl_config(proxy: Option<&str>, key: &str, body: &str) -> String {
    let proxy = match proxy {
        Some(p) => format!("proxy = \"{}\"\n", provider::escape_curl_config(p)),
        None => String::new(),
    };
    format!(
        "url = \"{ENDPOINT}\"\n\
         {proxy}\
         request = \"POST\"\n\
         header = \"x-api-key: {}\"\n\
         header = \"content-type: application/json\"\n\
         user-agent = \"aside/{}\"\n\
         no-buffer\n\
         connect-timeout = {}\n\
         max-time = {MAX_TIME_S}\n\
         silent\n\
         show-error\n\
         fail-with-body\n\
         data-binary = \"{}\"\n",
        provider::escape_curl_config(key),
        env!("CARGO_PKG_VERSION"),
        provider::CONNECT_TIMEOUT_S,
        provider::escape_curl_config(body),
    )
}

/// One hit: what the model reads and what the sources block shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub published: String,
    pub text: String,
}

/// Read the service's reply. A hit without a url is not a source and is dropped.
pub fn parse(body: &str) -> Result<Vec<Hit>, String> {
    let doc = json::parse(body).ok_or("the search service sent something that is not JSON")?;
    let results = doc
        .get("results")
        .and_then(Value::as_array)
        .ok_or("the search reply held no results")?;
    let mut hits = Vec::with_capacity(results.len());
    for item in results {
        let Some(url) = item.str_field("url").filter(|u| !u.trim().is_empty()) else {
            continue;
        };
        hits.push(Hit {
            title: item.str_field("title").unwrap_or("").trim().to_string(),
            url: url.trim().to_string(),
            published: item.str_field("publishedDate").unwrap_or("").to_string(),
            text: item
                .str_field("text")
                .unwrap_or("")
                .chars()
                .take(TEXT_CHARS as usize)
                .collect(),
        });
    }
    Ok(hits)
}

/// The tool result the model reads: the hits as a JSON array.
pub fn tool_result(hits: &[Hit]) -> String {
    let mut out = String::from("[");
    for (i, hit) in hits.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"title\":\"{}\",\"url\":\"{}\",\"publishedDate\":\"{}\",\"text\":\"{}\"}}",
            escaped_field(&hit.title),
            escaped_field(&hit.url),
            escaped_field(&hit.published),
            escaped_field(&hit.text),
        ));
    }
    out.push(']');
    out
}

/// One hit's line in the sources block: `Title - URL`.
pub fn source_line(hit: &Hit) -> String {
    if hit.title.is_empty() {
        hit.url.clone()
    } else {
        format!("{} - {}", hit.title, hit.url)
    }
}

/// Drop any copy of the search key from a failure reason: a service may echo the
/// credential it was given, and it must not reach a note, a tool result or the
/// transcript.
pub fn redact(reason: String, key: &str) -> String {
    if key.is_empty() {
        reason
    } else {
        reason.replace(key, "[redacted]")
    }
}

/// A JSON string body for text that came from the service: control characters
/// are not allowed in a JSON string, so they become spaces rather than refuse the
/// whole result.
fn escaped_field(text: &str) -> String {
    let clean: String = text
        .chars()
        .map(|c| {
            if c.is_control() && !matches!(c, '\n' | '\r' | '\t') {
                ' '
            } else {
                c
            }
        })
        .collect();
    provider::escape_json(&clean).unwrap_or_default()
}

/// What a failed search is reported as, for the note and the tool result alike.
/// Redact it with `redact` before it leaves the exchange: the service's words may
/// echo the key it was given.
pub fn failure_message(exit: Option<i32>, stderr: &str, body: &str, via_proxy: bool) -> String {
    if crate::sandbox::is_sandbox_failure(stderr) {
        return crate::sandbox::sandbox_error(stderr);
    }
    match exit {
        Some(22) => {
            let status = crate::chat::http_status(stderr);
            let detail = exa_message(body);
            let hint = match status {
                Some(401) | Some(403) => format!(" (check {KEY_VAR})"),
                _ => String::new(),
            };
            match (status, detail) {
                (Some(code), Some(msg)) => {
                    format!("the search service refused the request ({code}): {msg}{hint}")
                }
                (Some(code), None) => {
                    format!("the search service refused the request ({code}){hint}")
                }
                (None, Some(msg)) => format!("the search service refused the request: {msg}{hint}"),
                (None, None) => "the search service refused the request".to_string(),
            }
        }
        Some(28) => format!("the search service sent nothing within {MAX_TIME_S}s"),
        Some(6) => "the search service's host name could not be resolved".to_string(),
        Some(7) if via_proxy => format!(
            "the search request through the proxy failed: {}",
            crate::chat::curl_words(stderr, "the search request failed")
        ),
        Some(7) => "the search service could not be reached".to_string(),
        Some(35) | Some(60) => "the search service's certificate could not be verified".to_string(),
        _ => format!(
            "the search request failed: {}",
            crate::chat::curl_words(stderr, "the search request failed")
        ),
    }
}

/// The service's own `error` text, if its body carried one.
fn exa_message(body: &str) -> Option<String> {
    let doc = json::parse(body)?;
    let message = doc
        .str_field("error")
        .or_else(|| doc.str_field("message"))?;
    (!message.trim().is_empty()).then(|| message.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_asks_for_five_hits_with_bounded_text() {
        let body = request_body("wayland layer shell").expect("body");
        assert_eq!(
            body,
            r#"{"query":"wayland layer shell","numResults":5,"contents":{"text":{"maxCharacters":1200}}}"#
        );
    }

    #[test]
    fn the_curl_config_carries_the_key_header_and_the_timeout() {
        let config = curl_config(None, "exa_test_key", "{}");
        assert!(
            config.contains(&format!("url = \"{ENDPOINT}\"")),
            "{config}"
        );
        assert!(
            config.contains("header = \"x-api-key: exa_test_key\""),
            "{config}"
        );
        assert!(
            config.contains(&format!("max-time = {MAX_TIME_S}")),
            "{config}"
        );
        assert!(config.contains("fail-with-body"), "{config}");
        assert!(
            !config.contains("proxy = "),
            "no proxy unless one is configured"
        );
        let proxied = curl_config(Some("socks5h://p.example:1080"), "k", "{}");
        assert!(
            proxied.contains("proxy = \"socks5h://p.example:1080\""),
            "{proxied}"
        );
    }

    #[test]
    fn a_hit_keeps_its_four_fields_and_a_hit_without_a_url_is_dropped() {
        let body = r#"{"requestId":"r","results":[
            {"id":"https://a.example/x","title":"A page","url":"https://a.example/x","publishedDate":"2023-05-13T00:00:00.000Z","author":"someone","text":"the words"},
            {"title":"No url here","text":"dropped"},
            {"title":"","url":"https://b.example/y","text":""}
        ]}"#;
        let hits = parse(body).expect("parsed");
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert_eq!(hits[0].title, "A page");
        assert_eq!(hits[0].url, "https://a.example/x");
        assert_eq!(hits[0].published, "2023-05-13T00:00:00.000Z");
        assert_eq!(hits[0].text, "the words");
        assert_eq!(hits[1].url, "https://b.example/y");
        assert_eq!(source_line(&hits[0]), "A page - https://a.example/x");
        assert_eq!(source_line(&hits[1]), "https://b.example/y");
    }

    #[test]
    fn a_reply_that_is_not_results_is_refused() {
        assert!(parse("not json").is_err());
        assert!(parse(r#"{"error":{"message":"nope"}}"#).is_err());
    }

    #[test]
    fn the_tool_result_is_a_json_array_of_the_hits() {
        let hits = vec![Hit {
            title: "A \"quoted\" title".to_string(),
            url: "https://a.example/x".to_string(),
            published: "2024-01-01".to_string(),
            text: "line one\nline \"two\"".to_string(),
        }];
        let text = tool_result(&hits);
        let doc = json::parse(&text).expect("the tool result is JSON");
        let arr = doc.as_array().expect("an array");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0].str_field("title"), Some("A \"quoted\" title"));
        assert_eq!(arr[0].str_field("url"), Some("https://a.example/x"));
        assert_eq!(arr[0].str_field("publishedDate"), Some("2024-01-01"));
        assert_eq!(arr[0].str_field("text"), Some("line one\nline \"two\""));
    }

    #[test]
    fn a_refused_key_is_named_as_the_environment_variable_never_printed() {
        let secret = "exa_secret_value_123";
        // A service may echo the key it was given in its error text; the reason the
        // panel shows must have it redacted.
        let msg = redact(
            failure_message(
                Some(22),
                "curl: (22) The requested URL returned error: 401\n",
                r#"{"error":"rejected key exa_secret_value_123"}"#,
                false,
            ),
            secret,
        );
        assert!(msg.contains("401"), "{msg}");
        assert!(msg.contains("rejected"), "{msg}");
        assert!(msg.contains(KEY_VAR), "the fix must be named: {msg}");
        assert!(!msg.contains(secret), "the key must never appear: {msg}");
    }

    #[test]
    fn a_search_sandbox_failure_names_the_sandbox() {
        let msg = failure_message(
            Some(1),
            "bwrap: Creating new namespace failed: Operation not permitted\n",
            "",
            false,
        );
        assert!(msg.contains("bwrap"), "{msg}");
    }
}
