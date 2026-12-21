# Design boards

These files are the V1 design boards, one screen a file. The web client must
mostly match them. The names and the data on the boards (Sam Ito, Billing,
Rook) are examples only.

- Each file is static HTML with design-canvas markup (`<x-dc>`, `{{theme}}`).
  Read the markup and the inline styles. The shared stylesheet is not here:
  use the tokens and classes in `web/src/styles` instead.
- `Reference.dc.html` lists the shared parts (buttons, pills, avatars).
- Phone boards end in `Phone`.

When a board and the code do not agree, the board wins, unless
`docs/decisions.md` says otherwise.
