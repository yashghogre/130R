# Ticket 08: halved-step convergence on the Monza session

Scope: the production headless session (`one30r_core::Session`) on the shipped
Monza track pack (`data/tracks/monza.json`), Advanced scheme, calibration X,
seed 130. This is the same 500 Hz tick (2 ms) with `N` tyre-force substeps per
tick; halving the internal step means doubling `N`.

The scripted keyboard driver in `crates/one30r-core/tests/session.rs` uses only
canonical actions: pure-pursuit steering along 55% of the pack racing line and
the pack speed profile scaled to 76% with a 12 m/s² braking backward pass. It
starts from rest on the start/finish line, drives one lap, stays on track at
every substep count and never resets.

Measured (all values are lap time in milliseconds, from the `last_lap_ms`
snapshot field; off-track ticks were 0 in every row):

| Substeps | Internal step | Lap time | Change from previous halving |
|---:|---:|---:|---:|
| 1 | 2.0000 ms | 116,130 ms | — |
| 2 | 1.0000 ms | 114,956 ms | −1,174 ms |
| 4 | 0.5000 ms | 114,682 ms | −274 ms |
| 8 | 0.2500 ms | 114,548 ms | −134 ms |
| 16 | 0.1250 ms | 114,482 ms | −66 ms |
| 32 | 0.0625 ms | 114,476 ms | −6 ms |

The change shrinks as the step halves: 1,174 → 274 → 134 → 66 ms, then a 6 ms
tick-level wobble at 0.125 → 0.0625 ms. At the production 4 substeps (0.5 ms)
the lap is 134 ms (0.12%) from the 8-substep value and 206 ms (0.18%) from the
32-substep value. The default stays at 4 substeps per tick (`DEFAULT_SUBSTEPS`),
as recommended by Spike 2 (`docs/spikes/02-car-feel.md` §2.2 and §3.1).

Reproduce the 1–8 rows:

```sh
cargo test -p one30r-core --test session monza_step_halving -- --nocapture
```

The 16 and 32 rows were spot-checked in a release run of the same scripted
driver loop.

**Caveat:** this is a closed-loop keyboard lap, so below 0.5 ms the remaining
small changes mix integration error with the 2 ms controller and tick
quantisation; the table shows convergence, not a bit-exact limit.
