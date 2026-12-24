# Tasks

- [x] 1.1 `json.rs`: a small JSON reader (`Value`, `parse`, field accessors) with a
      depth limit, refusing malformed input
- [x] 1.2 Tests: nested objects and arrays, string escapes including `\u` and a
      surrogate pair, numbers, and refusal of malformed or too-deep input
- [x] 2.1 `sse.rs`: `Event::ToolCall(ToolDelta)` parsed from a chunk's
      `delta.tool_calls` array (index, id, name, arguments)
- [x] 2.2 Tests: first-delta id/name, arguments fragments across chunks, two calls
      in one chunk, and a chunk with no tool_calls yielding none
- [x] 3.1 `provider.rs`: `Call`, `Role::Tool`, `Turn` constructors, `tools` in the
      request body when enabled, assistant `tool_calls` and `tool` messages
- [x] 3.2 Tests: the tool is declared only when asked for; a tool round is sent with
      its calls and its tool result
- [x] 4.1 `search.rs`: `key`, `request_body`, `curl_config`, `parse`, `tool_result`,
      `sources`, `failure_message`
- [x] 4.2 Tests: the body asks for five hits and 1200 characters; the curl config
      carries `x-api-key` and the timeouts; parsing keeps four fields and drops
      hits without a url; an HTTP 401 names `EXA_API_KEY` and never the key
- [x] 5.1 `chat.rs`: split the stream into its own state, add the search phase and
      the round loop (echo the assistant calls, run up to 4 searches, limited calls
      get a "limit reached" tool result), collect sources and notes
- [x] 5.2 `main.rs`: `EXA_API_KEY` at startup into `Options`/`State`, pass it to
      `Request::start`, append the exchange's notes after the answer is laid out
- [x] 5.3 Tests: `plan` refuses a fifth call and unusable arguments without running
      them, the sources block deduplicates by URL in search order, a live test
      (behind `ASIDE_LIVE=1`) answers through a search round
- [x] 5.4 The working light stays up through a tool round after answer text has
      arrived (`Request::in_tool_round`, `light_head`) until the next text or the
      end; test: `the_light_stays_up_through_a_tool_round`
- [x] 6.1 Update `README.md` (EXA_API_KEY, the tool, the sources note)
- [x] 6.2 Gate: `cargo test`, `cargo fmt --check`,
      `cargo clippy --all-targets -- -D warnings`
