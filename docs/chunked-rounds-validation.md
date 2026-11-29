# Selective chunked-round port: local validation (2026-11-29)

This records the initial port, which retained K16384. The subsequent
[K-profile comparison](k-profile-comparison.md) validated and adopted the upstream K65536
background default. The initial measurements and binary hashes below remain historical.

## Scope and upstream provenance

Ported from upstream `f5ee8eb86d7a811d483956e92822a268eca4532e`
("Kernel 780: chunked rounds with early stop", upstream v0.3.0), onto fork baseline
`10432be`. This is not an upstream merge. TLS/failover, Windows support, kernel tuning
and FP8 testing from earlier upstream commits are not part of this change.

The device stop word, mapped host control/progress, per-slot completed-tile count,
chunked CUDA graphs and mining-loop early stop follow upstream. Fork adaptations:

- Fixed Linux kernel symbols instead of upstream's tuning-variant dispatcher.
- Retain the compact nonce-sibling Merkle cache and removed unused index buffers.
- Keep the existing K=16384 background/priority default; K=65536 stays explicit opt-in.
- Retain power restoration, 250 W mining / 300 W yield/exit policy, dashboard/history,
  LAN access controls and Linux distro release workflow.
- Saturate chunk-size multiplication rather than letting an extreme environment value
  overflow into an invalid tile stride.
- Request early stop in `Engine::drop` before synchronizing, so error/thermal cleanup
  also cancels queued chunks before mapped control memory is freed.
- Verify completed-chunk proofs in the upstream chunk self-test; add pipelined
  pre-stop/drain/resume/in-flight-drop regression coverage.

Production launcher and systemd configuration are unchanged: the below-78°C start/retry
rule, 88°C cutoff, 60-second failure retry and 30-second quiet-resume delay remain.
The below-78°C gate is a **startup/restart** gate, not a normal yield-resume gate.
No memory clock, fan, voltage or firmware setting was changed.

## Hardware and build

- RTX PRO 6000 Blackwell Max-Q Workstation Edition, 188 SMs, compute capability 12.0.
- NVIDIA driver 620.73.04; CUDA toolkit 13.5.37; Rust 1.98.1; Linux/Fedora x86_64.
- Separate candidate target directory: `target/chunked-validation`.
- Baseline executable SHA-256:
  `e10ab50c99c721d4f81aee59459870c43c05b31bb966779b17a20451b28972ff`.
- Final candidate executable SHA-256:
  `5cdf6b527fa8332de6f14c4ca0ce9222a0a7ffa9ce5050795cdf0fcfb177eda4`.

The CUDA toolkit was borrowed from the installed vLLM environment **for compilation
only**. The executable does not depend on Python/vLLM packages at runtime.
The four distro release jobs were preserved, not rerun locally as four distro builds.

## Correctness and resource acceptance

- Release build and CLI `--help` / `--version` smoke checks passed.
- Serial CPU suite: **19 passed**, two GPU-only tests skipped then run explicitly.
  Use `cargo test --release -- --test-threads=1`, matching CI's `RUST_TEST_THREADS=1`.
  A parallel run hit an inherited temporary-helper `ETXTBSY` race in the power tests;
  serial execution passed. No change to production helper invocation was needed.
- Baseline and candidate (both `BPM_CHUNK_WAVES=0` and default 16): identical results
  across **80 rounds, 1,970 hit IDs and 231 verified serialized-proof hashes**.
  This covers all five profiles, both certificate versions, ring reuse and job recapture.
- `--self-test`: proofs passed for 780/K65536, 780/K16384 and 448/K4096; 1- and 7-wave
  chunked rounds matched whole-round hit IDs. Partial rounds returned valid subsets.
- Pipelined early-stop regression passed at K16384/K65536, depths 2 and 4. Pre-stopped
  rounds counted zero work/hits; partially executed rounds counted fractional work;
  drained rings resumed full rounds; pending-graph destruction completed safely.
- Granular device-allocation measurements matched baseline for every tested profile,
  including the retained compact Merkle cache. Driver/context overhead is separate.

GPU correctness runs parked vLLM with a bounded automatic wake, stopped production BPM,
used 250 W, and applied an additional conservative 87°C external test stop. All completed
acceptance runs restored 300 W and reawakened vLLM.

## Live vLLM handover and power transitions

The baseline and candidate were each run against Kryptex with the same background
K16384 profile and 30-second quiet-resume delay. A local authenticated vLLM request
produced 512 completion tokens; it was not dependent on any mining hook.

| Measurement | Baseline | Candidate |
|---|---:|---:|
| Request submission to logged GPU pause | 288 ms | 72 ms |
| Detection to drained GPU (`drain_s`) | 124 ms | 16 ms |
| vLLM request duration | 4.42 s | 4.31 s |

A final candidate rebuild adding error-path cleanup repeated the live check:
**80 ms request-to-pause, 16 ms drain**, 2 accepted shares, zero rejected/stale.
Every live trial observed 300 W while yielded, reapplied 250 W on resume, and restored
300 W on intentional SIGTERM shutdown. The final candidate resumed about 30 seconds
after inference completed. These are a few request samples, not latency percentiles.

## Mining throughput / thermal limitations

A sustained warmup/A-B attempt stopped conservatively at **87.28°C during the baseline**,
before a candidate sample. Do not interpret it as a candidate thermal regression.
No thermal threshold was raised; the test was stopped and 300 W restored.

Replacement test: cooled-start **A-B-B-A**, four 45-second pool runs, 250 W, K16384,
16-wave candidate chunks, vLLM parked. Each run began below 60°C; peak across runs
was 81.58°C. Compare counted compute, not the noisy submitted-share estimate:

| | Baseline TMAC/s | Candidate TMAC/s |
|---|---:|---:|
| Samples | 310.60, 309.87 | 308.93, 308.83 |
| Mean | 310.24 | 308.88 |

Candidate was **0.44% lower** in these short cooled trials. This is a small throughput
cost for much faster handover, not a measured mining-speed improvement. It is not a
steady-state thermal benchmark, and does not establish long-duration cooling behavior.
K65536 throughput and live vLLM handover have not been locally benchmarked; do not
change the background default on the basis of upstream's different GPU results.

## Local evidence and rollback

Raw JSONL logs, temperature/power telemetry, fixture comparisons and bounded local test
runners are under `logs/chunked-rounds/` (git-ignored). Reproduce GPU correctness only on
an idle, thermally controlled Blackwell GPU:

```bash
cargo test --release -- --test-threads=1
cargo test --release engine::tests::gpu_ -- --ignored --nocapture --test-threads=1
./target/release/bpm --self-test
```

Those direct test commands do not themselves park vLLM or apply external thermal/power
controls; arrange those first. Compare fixture output against a build of `10432be`.

The original production executable is retained locally as
`logs/chunked-rounds/bpm-baseline`. To roll back: intentionally stop the user service,
copy that executable to a temporary file beside `target/release/bpm`, atomically rename
it over `bpm`, and restart only after the GPU is below 78°C. No launcher/config rollback
is needed. Verify the restored executable's SHA-256 against the baseline above.
