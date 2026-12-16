# Test data

## `mk2_select_slot.trace`

A BOSS Tone Studio (BTS) session with a KATANA-100 MkII: connect, select A1, B2, A1, quit.
All patch data is masked; the converter `tools/bts_trace_to_fixture.py` does that.

Format, one message per line:

- `> <hex>`: host to amp. `< <hex>`: amp to host. Hex is upper-case, no spaces.
- `<dir> DT1 <addr 8 hex> len=<n> masked`: any DT1, in either direction, except the two kept below
  (patches and the amp's system settings are the user's own). Its data and checksum are removed; `n`
  is the data length in bytes. `addr` is the 4 wire address bytes. Only DT1s to the current patch
  number (`00 01 00 00`) and to editor mode (`7F 00 00 01`) stay in full, like RQ1s and the
  identity messages.
- `<dir> DT1 <addr 8 hex> len>=<n> masked`: the same, for a message BTS logged cut (see below);
  `n` is the number of data bytes visible before the cut, so the real length is at least `n`.
- `#` starts a comment.

## Recording a new trace

1. Quit Haze (only one program may hold the amp's MIDI port).
2. Record the session with a BOSS Tone Studio build that logs its MIDI bridge traffic as lines
   `[trace] -> $$midi_send ['<hex>']` (host to amp) and `[trace] <- midi.message ['<hex>']` (amp to
   host), each argument cut at 120 hex characters. This step is outside Haze. Do the steps in BTS,
   quit BTS, and save the log as `/tmp/bts.log`.
3. `python3 -I tools/bts_trace_to_fixture.py /tmp/bts.log > crates/katana-midi/tests/data/<name>.trace`
4. Check by eye: `grep -c masked <fixture>` is more than 0 and
   `grep -E '^[<>] F041000000003312' <fixture>` lists only addresses `00010000` and `7F000001`.
   Every raw line must be an MkII RQ1, a kept DT1 or an identity message:
   `grep -vE '^(#|[<>] DT1 )' <fixture> | grep -vE '^[<>] (F041[0-9A-F]{2}0000003311|F041[0-9A-F]{2}00000033120001|F041[0-9A-F]{2}00000033127F000001|F07E)'`
   prints nothing.

The raw log holds your own patches: keep it outside the repository and never commit it.
The converter reads only `[trace] -> $$midi_send [...]` (host to amp) and `[trace] <- midi.message [...]`
(amp to host) lines; non-SysEx messages are ignored. It fails closed: a SysEx is written raw only
if it is a complete MkII RQ1, the identity request or reply, or a MkII DT1 to `00 01 00 00` (exactly
2 data bytes) or `7F 00 00 01` (exactly 1). Every other MkII DT1 is masked. Anything else (other
SysEx, other headers, short or malformed messages, a kept DT1 of the wrong length) makes it exit with
an error that names the line number but shows no data. BTS cuts each traced argument to 120 hex
characters (60 bytes); a cut message has no trailing `F7`, and a cut message that is not a masked
DT1 is an error.
