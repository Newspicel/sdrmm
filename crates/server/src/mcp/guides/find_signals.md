# Find out what is on the air

1. `find_signals` with a device node and a range. The radio leaves its frequency meanwhile and goes back after. Decoders on it pause.
2. Each signal comes with level, width, band plan name and a likely decoder.
3. Short transmissions are easy to miss: raise `dwell_ms`, sweep again and compare.
4. `spectrum` with `image` for a closer look at one signal.
5. Add a channel with the likely decoder at that frequency, then `listen` or `query_log`.

To keep watching instead of looking once:
- spectrum_monitor node, wired from the radio, into a decoder_log: decodes everything in view. With `start_hz` and `stop_hz` it sweeps a band wider than the radio.
- atlas node, wired from the monitor's events and into a decoder_log: remembers every signal. In mode "watch" it logs what is new, gone, back or changed. `control` action "atlas" with "clear", {"know":{"id":...}} or {"forget":{"id":...}}.
- scanner node, wired from the radio and its control port into one channel: steps through a list and stops on activity. Set `data.settings` with ranges or frequencies, then `control` action "scan" with "start".

`query_log` with `group_by` frequency shows which frequencies are busy.
