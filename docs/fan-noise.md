# Fan noise and the per-mode quiet ceiling

## Inputs

- **rpm per boost level** (G15 5530, i9-13900HX, custom profile, measured 2026-12-20):

  | boost % | CPU fan rpm | GPU fan rpm |
  |---|---|---|
  | 0 | 2246 | 2540 |
  | 20 | 2633 | 2872 |
  | 40 | 3245 | 3425 |
  | 60 | 3848 | 3982 |
  | 80 | 4454 | 4503 |

  Roughly `rpm ≈ 2250 + 27.6·boost`, so ~5010 rpm at 100 %. In firmware
  balanced at idle the fans stop (0 rpm).
- **Noise of the same chassis** (Notebookcheck, G15 5530 i7/RTX 4060): idle 26.9 dB(A),
  Witcher 3: Quiet 37.6, Balanced 45.9, Performance 47.9 dB(A); "just under 50 dB(A)" at maximum.
  The RTX 4050 review: Ultra Performance 49–50 dB(A).
- **Fan law**: sound power rises ~50·log10(rpm ratio), about +15 dB per doubling of speed.
- **Comfort scale** (Notebookcheck): < 30 barely audible, ≤ 35 not disturbing (office ideal),
  ≤ 40 clearly audible, may disturb over time, ≤ 45 unpleasant in a quiet room but fine for games,
  > 50 loud.

## Estimate

Anchoring 100 % at 50 dB(A) and applying the fan law (`noise_db()` in `curve.rs`):

| boost % | ≈ dB(A) | feel |
|---|---|---|
| 0 (fans on) | 32.6 | barely there |
| 10 | 35.2 | not disturbing |
| 30 | 39.4 | audible, OK for daily use |
| 35 | 40.2 | upper edge of "doesn't bother you" |
| 60 | 44.6 | fine for games / headphones |
| 100 | 50 | loud |

An estimate (±2–3 dB): small blowers also have tonal whine the law ignores.

## Choice

Full-speed temperatures for the built-in modes. Each curve holds the ceiling
until 4 °C below that point, then rises to 100 %.

| Mode | Ceiling | ≈ dB | Full speed at | Idea |
|---|---|---|---|---|
| Silent | 10 % | 35 | 90 °C | night, lessons, films |
| Balanced | 30 % | 39 | 90 °C | quietest level that still cools |
| Gaming | 60 % | 45 | 75 °C | keep it cool; spins up from 50 °C. Under a game the CPU is usually above 75 °C, so expect full speed (≈50 dB) most of the time |
| Render / 3D | 35 % | 40 | 85 °C | long loads: reach the ceiling early (65 °C) and stay flat |
| Battery | 10 % | 35 | 90 °C | fans cost battery too |

Emergency full speed at 95 °C stays in every mode.

## Optional hold behaviours (off by default)

- **Steady:** going down needs the temperature 4 °C below the level that
  set the current speed, and the wait before going down is 300 s instead of 120 s.
  Stops the fan following small dips.
- **Predictive:** the CPU power when the fan last sped up is remembered (where package power is available).
  While the recorded power was above 15 W and the current power stays at least 75 % of it, the load is still there, so the temperature
  is treated as 10 °C hotter for the going-down decision (the dip is the fan catching up,
  the heat will come back). When the load ends the fan goes down 3× slower than usual
  (6× while the NVIDIA GPU is known to be awake on Linux).

Tested in `controller.rs` (`steady_ignores_small_dips`, `predictive_keeps_speed_while_load_lasts`).
See the [isolated dry-run command](../README.md#command-line) to try the controller with real sensors without changing hardware settings.

To refine: measure dB with a phone app at 30 cm for boost 0/30/60/100 and replace the anchor.
