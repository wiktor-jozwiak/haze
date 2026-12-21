#!/usr/bin/env python3
"""Convert a BOSS Tone Studio MIDI trace log into a masked test fixture.

Usage: python3 -I tools/bts_trace_to_fixture.py <log> > fixture.trace

Input lines (all others are ignored):
  [trace] -> $$midi_send ['<hex>', ...]    host to amp
  [trace] <- midi.message ['<hex>', ...]   amp to host
Non-SysEx messages are ignored. The converter fails closed: a SysEx is written raw
only if it is on this allowlist, and anything else is an error (naming the line
number, never the data):
  - a complete MkII RQ1 (F0 41 <dev> 00 00 00 33 11 ..., 18 bytes)
  - the identity request (F0 7E <dev> 06 01 F7) and reply (F0 7E <dev> 06 02 41 ..., 15 bytes)
  - a MkII DT1 to the current patch number (wire address 00 01 00 00, 2 data bytes) or to
    editor mode (7F 00 00 01, 1 data byte)
Every other MkII DT1, in both directions, is written without its data and checksum
(patches and the amp's system settings are the user's own). BTS cuts each traced
argument to 120 hex characters; a cut message has no trailing F7. A cut message
that is not a masked MkII DT1 is an error.
"""
import re
import sys

CUT_AT = 120
MK2 = bytes([0xF0, 0x41])
KEEP = {  # wire address -> exact data length
    bytes([0x00, 0x01, 0x00, 0x00]): 2,
    bytes([0x7F, 0x00, 0x00, 0x01]): 1,
}


def is_mk2(b, cmd):
    return len(b) >= 8 and b[:2] == MK2 and b[3:7] == bytes([0, 0, 0, 0x33]) and b[7] == cmd


def convert(path):
    out = []
    for lineno, line in enumerate(open(path, encoding="utf-8", errors="replace"), 1):
        if not line.startswith("[trace] "):
            continue
        rest = line[len("[trace] "):]
        if rest.startswith("-> $$midi_send "):
            arrow = ">"
        elif rest.startswith("<- midi.message "):
            arrow = "<"
        else:
            continue

        def bad(why):
            sys.exit(f"line {lineno}: {why}")

        for hexs in re.findall(r"'([0-9A-Fa-f]*)'", rest):
            hexs = hexs.upper()
            if not hexs.startswith("F0"):
                continue
            if len(hexs) % 2:
                bad("odd hex length")
            b = bytes.fromhex(hexs)
            cut = b[-1] != 0xF7
            if any(x > 0x7F for x in (b[1:] if cut else b[1:-1])):
                bad("malformed SysEx")
            if cut and len(hexs) != CUT_AT:
                bad("unterminated message of unexpected length")
            if is_mk2(b, 0x12) and len(b) >= 12:
                addr = b[8:12]
                if addr in KEEP:
                    if cut or len(b) != 12 + KEEP[addr] + 2:
                        bad("kept DT1 with unexpected length")
                    out.append(f"{arrow} {hexs}")
                elif cut:
                    # the last visible byte may be the checksum: count it out
                    out.append(f"{arrow} DT1 {addr.hex().upper()} len>={len(b) - 13} masked")
                elif len(b) < 15:
                    bad("DT1 without data")
                else:
                    out.append(f"{arrow} DT1 {addr.hex().upper()} len={len(b) - 14} masked")
            elif cut:
                bad("cut message that is not a masked DT1")
            elif is_mk2(b, 0x11) and len(b) == 18:
                out.append(f"{arrow} {hexs}")
            elif b[:2] == bytes([0xF0, 0x7E]) and b[3:5] == bytes([0x06, 0x01]) and len(b) == 6:
                out.append(f"{arrow} {hexs}")
            elif b[:2] == bytes([0xF0, 0x7E]) and b[3:6] == bytes([0x06, 0x02, 0x41]) and len(b) == 15:
                out.append(f"{arrow} {hexs}")
            else:
                bad("SysEx not on the allowlist")
    if not out:
        sys.exit("no SysEx message found in the log")
    return out


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: bts_trace_to_fixture.py <log>")
    lines = convert(sys.argv[1])
    print("# BOSS Tone Studio trace, patch data masked (tools/bts_trace_to_fixture.py)")
    for l in lines:
        print(l)


if __name__ == "__main__":
    main()
