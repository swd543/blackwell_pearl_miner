# K16384 versus K65536: local comparison (2026-11-29)

This records the K-default experiment before the later
[TLS transport port](tls-transport-validation.md). The dependency discussion and
executable hashes below refer to that earlier scope, not the current TLS-enabled build.

## Decision

Adopt upstream's **K65536 default for kernel 780 in background/priority mode**.
The user's condition was a measured benefit in thermal behavior, performance per watt,
or VRAM consumption. The qualifying benefit is **energy efficiency**, not cooling or
memory savings: about **0.78% more counted compute per measured GPU joule** in these tests.
The trade-offs are 12 MiB more steady process VRAM and a longer post-detection drain.
K16384 remains selectable with `--k 16384`.

Only the background-specific K selection is removed. The chunk protocol, compact
nonce-sibling cache, removed index buffers, Linux builds, dashboard/history and safety
policies remain intact. Power remains 250 W mining / 300 W yielded or stopped. The
production start/retry gate remains below 78°C and mining cutoff remains 88°C.
No fan, memory clock, voltage, driver or firmware settings were changed.

## Method

- Same pre-default-change `b0c0670` executable for both profiles, SHA-256
  `5cdf6b527fa8332de6f14c4ca0ce9222a0a7ffa9ce5050795cdf0fcfb177eda4`.
- RTX PRO 6000 Blackwell Max-Q Workstation Edition, 188 SMs, driver 620.73.04.
- Kernel 780, explicit K16384/K65536, 16-wave chunks, depth 2, 250 W cap,
  background mode, same Kryptex endpoint/worker, gzip proof negotiation verified.
- Twelve 70-second trials, six per profile. Initial order: A-B-B-A-B-A-A-B;
  confirmation order: A-B-B-A. A=16384, B=65536.
- Production service intentionally stopped. vLLM parked for each bounded benchmark
  batch and automatically reawakened afterward; no mining priority pauses occurred.
- Cooling before each trial to <=60°C; automatic fan policy left alone. The first
  confirmation A trial started colder (first active reading 56.52°C versus roughly
  60–63°C elsewhere), favoring the baseline's compute rate. All samples are included.
- An external conservative test stop at 87°C supplemented the miner's 88°C guard.
  All completed trials stayed below it; peak core temperature was 84.25°C.
- Counted compute from completed/partial tiles, not the noisy submitted-share rate.
- Integrated NVML total-energy counter, interpolated at the miner's active interval
  boundaries. Process VRAM sampled with NVIDIA-SMI after setup; global VRAM also logged.
  Work/power statistics include job changes and setup overhead during the measured interval.

A pilot harness initially mistook normal 300 W restoration at process exit for an
unexpected mid-mining transition. Both pilot miners had completed normally. The runner
was corrected to recognize a logged completion before accepting that exit transition;
the pilot is excluded from the twelve-trial dataset. Raw pilot evidence is retained.

## Results

| Metric | K16384 | K65536 |
|---|---:|---:|
| Trials / mining time | 6 / ~420 s | 6 / ~420 s |
| Mean counted compute | 307.76 TMAC/s | 310.11 TMAC/s |
| Compute per NVML-counter joule | 1.3390 TMAC/J | 1.3495 TMAC/J |
| Counter-derived mean GPU power | 229.83 W | 229.79 W |
| Steady process VRAM median | 576 MiB | 588 MiB |
| Core temperature, final 20 s mean | 83.02°C | 83.33°C |
| Highest sampled core temperature | 84.25°C | 84.22°C |
| Accepted / rejected / stale | 13 / 0 / 0 | 23 / 0 / 0 |

- Counted compute gain: **0.77%**.
- Total-work/total-energy efficiency gain: **0.78%**.
- All six adjacent paired efficiency differences favored K65536:
  +0.20%, +0.77%, +1.34%, +0.60%, +0.85%, +0.95%.
- Mean paired gain: +0.79%; descriptive paired Student-t 95% interval:
  approximately **+0.39% to +1.18%**, assuming independent paired observations.
  This is within-test uncertainty, not a guarantee for future workloads or conditions.
  Confirmation trials were added after inspecting the initial eight results, so treat
  this interval as exploratory rather than a pre-registered significance test.

### Important limitations

These are short cooled-start trials, **not thermal equilibrium**. The unequal first
confirmation start also affects pooled temperature means. There is no demonstrated
cooling benefit, and VRAM increases by 12 MiB (~2.1%). Memory temperature is not exposed
by this GPU/driver, so nothing here establishes a VRAM-temperature or longevity benefit.
Both profiles used the same reported load memory clock (13,365 MHz); no clock setting
was changed.

NVML's total-energy counter implied roughly 230 W, while sampled `power.draw` was
roughly 249 W at the 250 W cap. The absolute telemetry discrepancy is unresolved;
do not treat either as calibrated wall-plug energy. Relative efficiency is calculated
using the same counter/method for both profiles; sampled draw was also very similar.
The small gain is consistent across pairs, but environmental drift, counter behavior,
finite trial size and pool/job cadence remain possible sources of bias.

Longer K also raises setup memory: the temporary full Merkle tree is 128 MiB instead
of 32 MiB (+96 MiB) before being reduced to the sibling chain, and the CPU proof heap
scales with K. The steady process-VRAM numbers are not a high-frequency setup-peak
measurement. Kernel support remains Blackwell-specific.

## Live vLLM priority checks

With vLLM awake, three 512-token requests per profile exercised automatic GPU-activity
detection, draining, 300 W yield, 30-second quiet wait, and 250 W resume. No vLLM hook
was used. The same prompt and generation parameters were used for both profiles.

| Measurement | K16384 | K65536 |
|---|---:|---:|
| Request-to-pause samples | 86, 62, 187 ms | 100, 150, 135 ms |
| Mean request-to-pause | 112 ms | 128 ms |
| Mean detection-to-drain | 15 ms | 57 ms |
| Mean 512-token request duration | 4.275 s | 4.293 s |
| Accepted / rejected / stale | 1 / 0 / 0 | 1 / 0 / 0 |

K65536 drains about 42 ms more slowly after detection. Overall sampled request-to-pause
latency increased about 16 ms on average, while request duration changed about 0.4%.
That small sampled inference impact is accepted for this configuration; it is not a
latency-percentile guarantee, and large-prefill/game-start latency was not benchmarked.
All six requests paused/resumed correctly and exit restored 300 W.

## Dependencies, release metadata and evidence

The rebuilt default-change executable has SHA-256
`731dc42766762b68d868f95fe7687967749e68a70846be6ca9134391db915d55`.
`cargo metadata --locked` and the serial release suite passed (19 passed; two GPU tests
run explicitly afterward). GPU self-tests, ring stop/resume/drop checks and baseline
fixture equivalence again passed: 80 rounds, 1,970 hit IDs, 231 verified proof hashes,
for both one-chunk and default-chunk modes.

No Cargo dependency update is required. Upstream `f5ee8eb` changes only its own package
version (0.2.0 -> 0.3.0) in Cargo.toml/Cargo.lock, not dependency versions. Earlier
upstream rustls/socket2/webpki-roots/build dependency additions belong to features not
ported here. Keep our manifest and lockfile together rather than importing unneeded
packages. Fork release versioning is independent of upstream; no version/tag bump or
new release is implied by this default change.

Raw logs, scripts, telemetry and summaries are local under
`logs/k-profile-ab/20261129/` (git-ignored): `matched-v2/`, `confirmation/`,
`combined-summary.json`, and `handover/`. The prior chunk-port four-distro CI run
[46254167126](https://github.com/swd543/blackwell_pearl_miner/actions/runs/46254167126)
passed for Fedora, Arch, Debian 12 and Debian 13.

Rollback options: use `--k 16384` when launching, or restore the previous executable
saved locally as `logs/k-profile-ab/20261129/bpm-before-default` after stopping the user
service. Restart only below 78°C. No service/launcher changes are required when restoring
that executable, because it retains the old background default.
