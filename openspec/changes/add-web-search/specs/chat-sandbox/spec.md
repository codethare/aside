# Spec Delta

## ADDED Requirements

### Requirement: The search request is made from inside the same sandbox

Every request to the search service SHALL be made by `curl` running as a child of
`bwrap`, with the network and nothing else, exactly as the provider request is.
The Exa credential SHALL travel in the curl configuration on stdin and MUST NOT
appear in an argument, an error message, a note or the transcript. The panel
process itself MUST NOT open a connection to the search service, and when the
sandbox cannot be created the request MUST NOT run unsandboxed.

The credential SHALL be read from `EXA_API_KEY` in the environment only; the
configuration file MUST NOT hold it.

#### Scenario: Sandbox unavailable for a search

- **WHEN** `bwrap` cannot start the search's sandbox
- **THEN** no unsandboxed curl runs, the tool result and the note name the sandbox failure, and the answer still finishes

#### Scenario: The key stays out of the process table

- **WHEN** a search runs
- **THEN** the child's arguments are `bwrap ... /usr/bin/curl -N -K -` and the key is only on its stdin
