# Build on the canvas

A patch is nodes joined by wires. A device node opens a radio. A channel node wired from its iq port decodes one signal. Outputs show, play or keep what comes out.

1. `overview` for what is there.
2. `search` scope device for the radio, scope decoder for the mode.
3. `describe` "decoder:nfm" or "node_type:scanner" for the settings.
4. One `edit_canvas` call for the whole patch:

```json
{"ops": [
  {"op": "add", "name": "radio", "kind": "device", "data": {"device": {"backend": "virtual", "key": "band"}}},
  {"op": "add", "name": "nfm", "kind": "channel", "type": "nfm", "label": "PMR 1",
   "channel": {"frequency_hz": 446006250}},
  {"op": "add", "name": "speaker", "kind": "speaker"},
  {"op": "add", "name": "log", "kind": "decoder_log"},
  {"op": "connect", "from": "radio", "to": "nfm"},
  {"op": "connect", "from": "nfm.audio", "to": "speaker"},
  {"op": "connect", "from": "nfm.events", "to": "log"}
]}
```

- Leave positions out: nodes land beside what they are wired to, clear of the rest.
- Use the device object from search as it is.
- `dry_run` checks a patch first.
- One radio, one device node. Many channels share it.
- `arrange` tidies a messy canvas. It moves the user's nodes, so ask or name only yours.
- `history` undo takes back what you did, never what others did.
