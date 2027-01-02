Haze for Windows, ASIO build (experimental)

This build is distributed under GPL-3.0 (LICENSE-GPL-3.0.txt), because it includes the
Steinberg ASIO SDK under that licence. Source: https://github.com/wiktor-jozwiak/haze
ASIO is a trademark of Steinberg Media Technologies GmbH.

Setup
  1. Install your interface's ASIO driver (for a KATANA: BOSS's USB driver). Close Tone Studio and
     any DAW: most drivers serve one program at a time.
  2. Run haze.exe. In PC mode click "In:" and pick "ASIO: <driver>". The output follows it.
  3. The buffer comes from Haze's buffer setting, kept inside the driver's range. If the engine
     does not start, set the same size in the driver's control panel.

Please report
  interface and driver, sample rate, buffer, latency shown by Haze, crackles, which input carried
  the dry guitar (KATANA), and what happens after unplugging and replugging.
  https://github.com/wiktor-jozwiak/haze/issues
