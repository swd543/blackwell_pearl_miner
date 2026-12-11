# Kernel 780 tuning port (2026-12-11)

## Scope

Selectively ported upstream's kernel-780 variant tuning from
`fd42725368988a4674278f2d8bfb3ea4f3cb4eb3` onto fork baseline `ee6643f`.
The fork keeps its single-pool API, TLS transport, power helper, dashboard/history,
priority/background yielding, compact nonce-sibling cache and Linux release workflow.

**Ported:**

- `kernels/kernel780.cu` placement knobs (`K780_P0..P7`, `K780_PL`, `K780_MID`) and
  per-variant namespaces/launch symbols (`K780_NS`, `K780_LAUNCH`).
- `kernels/variants.txt` (7 variants: `u6` default, `u6-O2`, `u6-O3`, `y5m1`, `w5q21`,
  `u10`, `p1b51`), `build.rs` multi-variant compilation and the generated variant table,
  `src/kernels.rs` per-variant symbol loading plus `library_hash()`/`select()`/`selected()`,
  `src/engine.rs` `time_k780()` and selected-variant launch, `src/cuda.rs` timed events and
  `driver_version()`, `src/tune.rs` (cache, interleaved measurement, `choose()`), and the
  `--tune`, `--no-tune`, `--kernel-variant`, `--tune-seconds`, `--tune-only` flags.
- `tools/tune-wizard.py` and `tuning/README.md` (upstream's optional search wizard).
- `--self-test` now also checks that every compiled variant reports exactly the default's hits.

**Deliberately not ported:** Windows support (`platform.rs`, `priority_stub.rs`, DLL exports),
pool failover/redirect handling, the FP8 experimental kernel (`f780`, `--test-fp8`), and
upstream's reverted Merkle/index changes — upstream went back to keeping the full Merkle tree
on GPU and re-adding index buffers, which would undo the fork's `10432be` memory savings.
The fork's `support.cu`, `proof.rs` and `engine.rs` operand layout are unchanged.

## Host compiler

nvcc 13.5 rejects GNU host compilers newer than it supports. `build.rs` now honours
`CCBIN`/`MINER_NVCC_CCBIN`/`CXX`/`CC` and passes `-ccbin`; the Linux release script prefers
an older supported g++ (14/13/12/11) when present. This avoids `-allow-unsupported-compiler`
and keeps the build reproducible across the four distro targets.

## Fork-specific tuning integration

`src/miner.rs` calls `tune::choose()` after the NVML guard starts and the capability check
passes, before any GPU work. The measurement is skipped when `--priority`/`--background`
is active and another process is computing on the GPU (the same busy check upstream uses),
so the production background profile is never distorted by a measurement. The tuning cache
key is GPU name, driver version, embedded-library hash, K and power limit, stored in
`$XDG_CACHE_HOME/bpm/tune.json` (or `~/.cache/bpm/tune.json`).

Tuning uses `crate::test_job` (made `pub(crate)`) — the same fixed self-test job the
self-test and chunk tests use — so the comparison job is identical for every variant.

## Validation

- `cargo build --locked --release` and `cargo test --locked --release -- --test-threads=1`
  pass: **29 unit tests + 2 CLI integration tests**, 3 ignored (2 GPU regressions, live TLS).
- `--tune-only --k 65536` on the production GPU (RTX PRO 6000 Blackwell Max-Q, driver
  620.73.04, 300 W): all 7 variants valid, 30 paired rounds, best **`w5q21` at +0.195%**
  over the default `u6` (220.57 ms vs 220.65 ms per round), significant beyond 2× the
  measuring error. `u6-O2`/`u6-O3` were dropped after the first round (>50% slower).
- The gain is small but real and machine-specific: upstream's defaults were measured best
  on an RTX PRO 4500, and this card's fastest placement differs.

## Production decision

The measured benefit (+0.195%) is below the fork's usual adoption bar for a default change,
and the tuning runs only when explicitly requested or when a cached result exists for this
exact GPU/driver/build/K/power-limit. Production keeps the default variant (`u6`) unless
`--tune` is added to the launcher; the cache is per-build, so a rebuild invalidates it and
falls back to the default. No production behavior changes without an explicit `--tune`.
