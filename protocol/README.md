# Freefall protocol

`freefall-protocol.v1.json` is the contract between the app and the brain, as
JSON Schema (draft 2020-12). One WebSocket per session, on loopback. Each text
frame is one JSON envelope `{type, id, session, ts, data}` that validates
against the schema. Binary frames carry screenshots behind a 13-byte header
(`x-media`).

Compared with the macOS app's v1 file, the voice and Live events are gone and
the connection needs a token.

- `$defs/Envelope` lists the event types and the `data` shape of each.
- Every payload has `x-events`, `x-direction` and `examples`.
- `x-client-errors.replan` are errors the model gets told about so it can try
  something else. `x-client-errors.stop` end the task.
- Unknown fields are rejected, so a field added on one side only fails the tests.

Checked by `brain/tests/test_protocol.py` and `crates/core/tests/spec.rs`.
To change it: edit the schema with an example first, then the brain, then
`crates/core/src/protocol.rs`.
