## MODIFIED Requirements

### Requirement: The configuration carries instructions for the model

The configuration SHALL accept an `instructions` key. It MAY appear more than once,
and the values SHALL be joined in file order with a single newline between them, so a
set of rules is written one rule a line. No other key SHALL accept a repeat, except
that an `instructions_file` key MAY appear once and SHALL hold a path to a UTF-8
text file holding the rules.

`instructions` and `instructions_file` MUST NOT both be set; the panel SHALL report
the line of the offending key and MUST NOT open. An `instructions_file` with an empty
path, or repeated, SHALL likewise be refused with its line. A path starting `~/`
SHALL resolve in `$HOME`; a relative path SHALL resolve beside the configuration
file; an absolute path SHALL be read as written.

The file's text SHALL be taken raw: `#`, quotes, backslashes, indentation and blank
lines are literal, and surrounding whitespace is trimmed before it is used. That
trimmed text is the instructions value. A path that cannot be read, or a `~/` with no
`$HOME`, SHALL be refused with the configuration file and the line of the
`instructions_file` key, naming the target path.

Whether written inline or read from the file, the instructions SHALL be sent as the
leading message of `messages`, with role `system`, on every request that panel makes
— the question and each follow-up alike — and they MUST NOT be sent anywhere else:
not in a header, not in an `argv`, not as a turn of the conversation. With neither
key present, the body SHALL be exactly the body the panel sent before these keys
existed.

Instructions whose text is empty or only whitespace SHALL be refused, and so SHALL a
total longer than 8000 characters; either is reported with the file and the line and
the panel MUST NOT open. For an inline value that file is the configuration file; for
`instructions_file` it is the instructions file, with line 1 for an empty file. The
instructions SHALL NOT be drawn in the panel.

#### Scenario: The rules lead every request

- **WHEN** the configuration sets `instructions` and the user asks a question and then a follow-up
- **THEN** both bodies begin with one `system` message holding those words, before the turns

#### Scenario: Several lines are one value

- **WHEN** `instructions` is written twice, the second line after the first
- **THEN** the `system` message holds the first line, a newline, and the second

#### Scenario: A file supplies the rules

- **WHEN** the configuration sets `instructions_file = "rules.md"` beside it and that file holds several lines with `#`, quotes and blank lines
- **THEN** the `system` message holds the file's trimmed text verbatim, and a follow-up carries it again

#### Scenario: Unset means unchanged

- **WHEN** the configuration has no `instructions` and no `instructions_file`
- **THEN** the body is the same bytes as without these keys, with no `system` message

#### Scenario: An empty value refuses to start

- **WHEN** the configuration has `instructions = ""` or only spaces
- **THEN** the panel writes one line naming the file and the line, and exits non-zero without opening

#### Scenario: Too long is refused, not cut

- **WHEN** the instructions add up to more than 8000 characters, inline or in the named file
- **THEN** the panel reports the file and the line of the value that crossed the limit and does not open

#### Scenario: Both keys refuse to start

- **WHEN** the configuration sets both `instructions` and `instructions_file`
- **THEN** the panel names the config file and the line of the offending key and does not open

#### Scenario: A file that cannot be read refuses to start

- **WHEN** `instructions_file` names a path that does not exist or cannot be read
- **THEN** the panel names the config file, the line of the key and the target path, and does not open

#### Scenario: The panel does not show them

- **WHEN** the instructions are set and an answer arrives
- **THEN** the transcript holds the model's words only, and no part of the instructions
