# Spec Delta

## ADDED Requirements

### Requirement: Sources under the answer

When an answer's exchange ran at least one search that returned hits, the panel
SHALL append its own note under the answer, after the answer is laid out: a
`Sources:` line and one line per hit, `Title - URL`, deduplicated by URL in the
order the searches returned them. The note SHALL be panel text, distinct from
the answer text, and SHALL NOT be sent back to the provider or counted as the
answer.

The block SHALL belong to the turn it was searched for: it is on screen with
that answer and the next question retires it as it retires the answer.

#### Scenario: An answer that searched twice

- **WHEN** one answer ran two searches whose hits overlap on one URL
- **THEN** the note lists each unique URL once, in search order, under `Sources:`

#### Scenario: The next question

- **WHEN** the reader asks a new question after a sourced answer
- **THEN** the previous sources note leaves the screen with the previous answer and stays out of the new request

### Requirement: A failed search is its own visible note

A search that failed SHALL be shown under the answer as a note naming the cause,
and MUST NOT be drawn as answer text. While a search is in flight the panel
SHALL NOT add chrome of its own: the bar's working light keeps running and the
answer continues when the search returns.

#### Scenario: Timeout during a search

- **WHEN** Exa does not answer within the request's lifetime
- **THEN** the note under the answer says the search failed, and the answer continues without those hits
