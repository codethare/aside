# Web search through Exa

## Why

The model can only answer from what it has seen in training, and when an answer
depends on something recent the panel cannot confirm it. A two-finger gesture is
already there for resizing; what is missing is a way for the model to look
something up while it answers.

## What changes

When `EXA_API_KEY` is in the environment, every provider request declares one
function, `web_search`. When the model calls it, the panel runs that query
against Exa's search API inside the same sandbox as the provider request, hands
the hits back to the model as the tool result, and asks the model again — up to
four searches per answer. The answer streams as before.

The panel's own sources block sits under the answer, listing what it searched:
title and URL per hit, deduplicated, in the order they were found. It is the
panel's text, not the model's: the model is never asked to write URLs down. The
reader sees no extra chrome while a search runs; the bar's working light already
runs for the request. A search that fails is reported under the answer as its
own note and the model still finishes the answer without it. Nothing is written
to disk and nothing is cached: search results live in the transcript in memory
and die with the process.

Without `EXA_API_KEY` nothing changes: no tool is declared, no search is made.

## Impact

- `src/json.rs`: a small JSON reader for the two documents the new paths read.
- `src/search.rs`: the Exa request, its curl configuration, result parsing and
  the wording of its failures.
- `src/sse.rs`: tool-call deltas of a stream.
- `src/provider.rs`: `tools` in the request body and the `tool_calls`/`tool`
  messages of a follow-up round.
- `src/chat.rs`: the exchange makes another request round after a search, and
  carries the sources and notes.
- `src/main.rs`: reads `EXA_API_KEY` at startup and shows the notes under the
  answer.
