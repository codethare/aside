# Spec Delta

## ADDED Requirements

### Requirement: The panel's box resizes without resizing its text

The panel SHALL have a box size from 1.0 that scales **only** its width and the room
the replies are given. It MUST NOT change the text's size, the row height, the bar's
height, the padding, the gap between the cards, the corner radius or the shadow
margin. A bigger box SHALL therefore show more of the same text, and the transcript
SHALL be wrapped again at the new width.

The box size SHALL be reachable three ways: `Ctrl+Alt+minus` and `Ctrl+Alt+equal` or
`Ctrl+Alt+plus` in every mode; `Ctrl` with the wheel over the panel; and a two-finger
pinch with the pointer on the panel, which SHALL follow the gesture continuously.
`Ctrl+Alt+BackSpace` SHALL return the box to its design size. The wheel without
`Ctrl` SHALL keep its present meaning.

The box SHALL be clamped to a fixed range and to what the output can hold **in either
direction**: the width and the height SHALL stop together, at the first of the two
that would leave the output, so the box never grows wider while its height is pinned.
The size SHALL live only as long as the process.

#### Scenario: A bigger box shows more, not bigger

- **WHEN** the box is made bigger while an answer is on screen
- **THEN** the panel is wider and shows more rows, the text is the same size as before, and the lines wrap at the new width

#### Scenario: Every mode has the keys

- **WHEN** `Ctrl+Alt+plus` is pressed in typing, prefix or copy mode
- **THEN** the box grows, and nothing is typed and no copy-mode motion happens

#### Scenario: Back to the default

- **WHEN** `Ctrl+Alt+BackSpace` is pressed after any number of resizes
- **THEN** the box is the size it starts at

#### Scenario: The output is the limit

- **WHEN** the box is made bigger on an output that cannot hold it
- **THEN** it stops at the size that fits, and nothing is drawn outside the output


### Requirement: The pinch follows the fingers and never outruns the pointer

A two-finger pinch SHALL report the scale since its `begin` (the protocol's `update`
scale is absolute, not a step), and the box SHALL be that scale times the box size the
gesture began at. Updates SHALL be coalesced to one resize per frame, so a touchpad's
event rate does not rebuild the buffer per event. While the gesture is in flight the
whole surface SHALL take pointer input, the shadow margin and gap included, and take
the two cards back when the fingers lift. A shrinking pinch SHALL stop at the smallest
size whose surface still holds the pointer: the pointer does not move during a pinch,
and a surface that shrinks past it hands the rest of the gesture to the window below.

#### Scenario: A pinch does not compound its own updates

- **WHEN** the gesture sends two updates whose scale is 1.1 each
- **THEN** the box is 1.1 times the size the gesture began at, not 1.21

#### Scenario: The pinch shrinks past the pointer

- **WHEN** a shrinking pinch would leave the pointer outside the surface
- **THEN** the box stops at the size that still holds the pointer, and no window below takes the gesture
