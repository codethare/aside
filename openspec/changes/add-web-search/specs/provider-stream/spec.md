# Spec Delta

## ADDED Requirements

### Requirement: A model may call the web search tool

When `EXA_API_KEY` is present and non-empty in the panel's environment, every
provider request SHALL declare one tool, `web_search`, taking a required string
`query`. When the key is absent or blank the request SHALL carry no tool, and
the panel SHALL make no search request.

A stream's `tool_calls` deltas SHALL be assembled into the calls the model asked
for: the first delta of a call names its id and function, later deltas extend its
arguments by index. A call whose arguments are not a JSON object with a string
`query` SHALL NOT be sent to the search service; its tool result SHALL say the
arguments were unusable.

#### Scenario: No key, no tool

- **WHEN** `EXA_API_KEY` is unset or empty and a question is sent
- **THEN** the request body declares no `tools` and no request reaches Exa

#### Scenario: The model asks for a search

- **WHEN** the model answers a question with `finish_reason` `tool_calls` naming `web_search` with arguments `{"query":"..."}`
- **THEN** the panel sends that query to Exa and the tool result is the hits as a JSON array

### Requirement: A search round continues the same answer

After a stream ends cleanly with `tool_calls`, the exchange SHALL NOT be over.
The panel SHALL append the assistant message carrying those calls and one `tool`
message per call, then request the provider again with the augmented messages and
the same declared tool. This SHALL repeat while the model keeps asking for
search, up to four `web_search` searches for one answer.

A call past the limit SHALL NOT reach Exa: its `tool` message SHALL tell the
model that the search limit for this answer is reached and that it should answer
from what it has. A stream that was truncated or failed SHALL NOT run the calls
it had begun to assemble.

The answer the reader sees is what streamed into the transcript across the
rounds; a question is complete once a round ends without tool calls.

#### Scenario: Search then answer

- **WHEN** the first round ends with `tool_calls` and the second round streams text and `[DONE]`
- **THEN** the transcript holds the text and the question ends as a complete answer

#### Scenario: The limit stops the fifth search

- **WHEN** a fifth `web_search` call arrives for one answer
- **THEN** the panel sends no Exa request for it, its tool result says the limit is reached, and the provider is still asked for a final answer

#### Scenario: A truncated stream with calls

- **WHEN** the stream ends without `[DONE]` after starting to emit `tool_calls`
- **THEN** the exchange is truncated as before and no search is sent

### Requirement: The Exa request

Each search SHALL be one `POST` to `https://api.exa.ai/search` with the key in
an `x-api-key` header, a JSON body `{"query": <query>, "numResults": 5,
"contents": {"text": {"maxCharacters": 1200}}}` and a bounded lifetime. The
response's `results` array SHALL be read for `title`, `url`, `publishedDate` and
`text`; hits without a `url` are dropped. The tool result SHALL be a JSON array
of objects `{title, url, publishedDate, text}` in the order Exa returned them.

#### Scenario: A hit is handed back

- **WHEN** Exa returns a result with a title, url, publishedDate and text
- **THEN** the tool result carries those four fields for it in a JSON array

### Requirement: A failed search does not fail the answer

A search that cannot be sent, or whose curl exits non-zero, or whose reply is
not the expected JSON, SHALL NOT fail the question: the tool result SHALL carry a
readable reason and the provider SHALL be asked to finish the answer without
that search's hits. No credential SHALL appear in the reason.

#### Scenario: The search key is rejected

- **WHEN** Exa answers HTTP 401 to a search
- **THEN** the tool result says the search service refused the key, naming `EXA_API_KEY`, the answer still finishes, and the key itself is not in any message or note
