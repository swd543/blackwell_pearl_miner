# blackwell_pearl_miner (bpm)

This is the `swd543` fork of [pushsoftnow/blackwell_pearl_miner](https://github.com/pushsoftnow/blackwell_pearl_miner), retaining the upstream repository name and Rust/CUDA implementation.

PearlHash pool miner for NVIDIA Blackwell GPUs with compute capability 12.0 (sm_120).
The host program is written in Rust; the mining kernels are CUDA C++.

Every share is checked with the official Pearl verifier (`zk-pow`) before it is submitted.

## Quickstart (Kryptex pool)

```bash
git clone --recursive https://github.com/swd543/blackwell_pearl_miner.git
cd blackwell_pearl_miner
cargo build --release
./target/release/bpm --pool stratum+ssl://prl-eu.kryptex.network:8048 --require-tls --wallet YOUR_KRYPTEX_ID --worker rig1
```

Replace `YOUR_KRYPTEX_ID` with your Kryptex account ID (it starts with `krx`) and `rig1` with
any worker name. Add `--background` if the GPU is shared with other programs (games, LLM
servers): mining then pauses whenever another process computes on the GPU.

No Kryptex account yet? Sign up here: **[kryptex.com](https://www.kryptex.com/?ref=973ba14d)**

> **Disclaimer:** This is a referral link. Using it is optional and has no impact on your
> mining: hashrate, shares and the miner itself are exactly the same with or without it, and
> your payouts are not reduced — Kryptex pays the referral bonus out of its own share.
> blackwell_pearl_miner is completely free and open source — there is **no dev fee**; 100 % of
> your hashrate goes to the pool and wallet you configure.

## Requirements

* Linux x86_64
* NVIDIA GPU with compute capability 12.0 and at least 2 GiB of free memory
* NVIDIA driver with CUDA 12.8 support or newer (provides `libcuda.so.1` and `libnvidia-ml.so.1`)
* CUDA Toolkit 12.8 or newer with `nvcc` (build only), and a host compiler supported by it
* Rust stable toolchain (`cargo`)

Tested on Ubuntu 24.04 with an RTX PRO 4500 Blackwell, driver 620.70, CUDA 13.4 and Rust 1.98.
Other compute capability 12.0 GPUs are expected to work but have not been tested.

## Build

```bash
git clone --recursive https://github.com/swd543/blackwell_pearl_miner.git
cd blackwell_pearl_miner
cargo build --release
```

If the repository was cloned without `--recursive`, run `git submodule update --init --recursive`.
The CUDA Toolkit is taken from `$CUDA_HOME` (or `$CUDA_PATH`, default `/usr/local/cuda`);
`$NVCC` overrides the compiler. The kernels are compiled into a library that is embedded in the
binary, so `target/release/bpm` is the only file needed at run time.

### CI release artifacts

Pushing a `v*` tag runs `.github/workflows/linux-release.yml` and attaches compiled Linux x86_64
tarballs for Fedora (rolling), Arch Linux (rolling), Debian 12, and Debian 13, plus SHA-256 files.
The archives contain `bpm` and the project notices; the NVIDIA driver is supplied by the host. The
workflow runs Rust tests and CLI smoke checks in each build environment. GPU self-tests require a
Blackwell GPU and are not run on GitHub-hosted runners. No Windows artifacts are produced.

## Usage

```bash
./target/release/bpm --self-test
./target/release/bpm --pool stratum+ssl://HOST:PORT --require-tls --wallet ADDRESS_OR_ACCOUNT --worker NAME
```

`--self-test` mines a fixed job offline and verifies the resulting proofs for every kernel profile.
It also checks kernel 780 chunked rounds against one-launch rounds and tests early stopping.

| Option | Meaning |
|---|---|
| `--pool URL` | `HOST:PORT`, `stratum+tcp://HOST:PORT`, or `stratum+ssl://HOST:PORT` (TLS) |
| `--require-tls` | Reject a plaintext endpoint before starting the GPU; recommended for production |
| `--wallet`, `--worker` | Credentials sent to the pool |
| `--seconds N` | Stop after N seconds (default: unlimited) |
| `--device N` | CUDA device ordinal (default 0) |
| `--variant 780\|448`, `--k K` | Kernel profile (default: kernel 780 with K = 65536) |
| `--power-limit W` | Require this GPU power limit while mining (not checked by default); with the helper, 250 W switches to 300 W while yielded |
| `--max-temp C` | Stop at this GPU temperature (default 85 °C) |
| `--log PATH` | JSONL event log (default `logs/bpm-<time>.jsonl`) |
| `--restore-power-limit-script PATH` | Run this trusted helper with `300` on exit and, for a 250 W mining limit, while yielded; reapply 250 W before resuming |
| `--web-listen IP:PORT` | Optional read-only HTTP dashboard and stats/history JSON endpoints; disabled by default |
| `--history-window-hours N` | In-memory GPU temperature/hashrate history, default 36 hours (1.5 days), range 1–168 |
| `--json` | Print events as JSON lines |
| `--priority PATH` | Yield the GPU to a program, see below |
| `--background` | Yield the GPU to every other program that computes on it |

`--help` lists all options. Stop the miner with Ctrl+C; it stops the rounds in flight (kernel 780:
after the running chunk) and waits for outstanding pool acknowledgements. A second Ctrl+C exits immediately.

For power-limit restoration, pass only a trusted local policy helper, for example
`--restore-power-limit-script ./scripts/power-limit.sh`. That helper allows only 250 W and 300 W
and invokes `/usr/bin/nvidia-smi` through the existing non-interactive sudo rule; the miner itself
never invokes `nvidia-smi`. When paired with `--power-limit 250`, BPM calls the helper with `300`
while yielded and reapplies `250` before resuming. It also restores `300` on normal/error shutdown
and the first SIGINT/SIGTERM, but cannot run after SIGKILL, power loss, or a forced second signal.
Keep an external cleanup backstop for those cases.

The HTTP endpoint is deliberately opt-in and unauthenticated. Loopback is always allowed; other
clients are denied unless explicitly listed with repeatable `--web-allow-net` CIDRs. The LAN
page uses port 52693 to match the previous portal. Example for these host LANs:

```bash
--web-listen 0.0.0.0:52693 \
--web-allow-net 192.168.50.0/24 \
--web-allow-net 192.168.68.0/24
```

Only list trusted local subnets, and keep the host firewall enabled; do not expose the page to a
public network. The dashboard includes a bounded tail of formatted miner events and GPU
temperature/power-limit readings. Temperature reuses the miner's existing 5-second safety-guard
sample; no extra GPU polling is added. The power tile is the configured limit, not actual draw; no
additional NVML power-usage query is made. Temperature samples and existing 30-second hashrate stats
are retained in bounded RAM rings and streamed initially/incrementally to the chart. The time
axis expands to available history, then caps at the configured window instead of compressing early
samples against an empty 36-hour span. The default 36-hour window uses about 1 MiB of ring storage.
No history is written to disk, so it starts fresh when the miner restarts. Event tailing reads at
most 128 KiB from the existing JSONL log when a stats request arrives, omits the startup row, and
returns only a small allowlist of formatted event
types.

### Encrypted pool connections (TLS)

Use `--pool stratum+ssl://prl-eu.kryptex.network:8048 --require-tls` for Kryptex Europe.
[Kryptex documents](https://pool.kryptex.com/en/articles/pearl-miners-en) port 8048 for SSL
on its Pearl pool hosts. Keep the hostname, not a hardcoded IP, for certificate validation.

TLS encrypts and integrity-protects authorization and submitted shares, and verifies the pool's
certificate chain, validity and hostname against embedded Mozilla roots using rustls/ring.
Authorization is sent only after verification. A failed handshake never falls back to plaintext;
reconnect retries the same configured endpoint. There is no insecure/skip-verification option.
`--require-tls` also prevents accidental plaintext configuration. TLS 1.2 and 1.3 are supported;
OpenSSL is not required. Keep the system clock accurate and update/rebuild the embedded
`webpki-roots` dependency as needed; changing the OS root store alone does not refresh it.

Bare `HOST:PORT` and `stratum+tcp://` remain explicit plaintext compatibility modes when
`--require-tls` is absent. Multiple pools, failover and pool-directed redirects are not implemented
by this selective TLS port. The LAN HTTP dashboard is unchanged and is **not encrypted by pool TLS**.
Network observers can still see the destination IP and traffic timing; the pool itself sees mining
messages. This does not protect a compromised host/pool or hide blockchain transactions.

### Kernel profiles

* **Kernel 780** (default) works on packed rank-128 noise factors and needs about 0.5 GiB of GPU
  memory. It uses K = 65536, including with `--priority` or `--background` (upstream default).
  Use `--k 16384` to opt into the shorter-K profile. Long-K proofs are only accepted by
  pools that negotiate gzip-compressed proofs.
  Rounds run as consecutive chunks of 16 SM waves. A host stop request lets remaining chunks
  return without mining when work becomes stale, a priority program needs the GPU, or on shutdown.
  Hits from completed chunks remain valid; counted work includes only tiles that ran.
  `BPM_CHUNK_WAVES=N` sets chunk size (default 16; 0 = one chunk per round).
  Each round, the K columns inside every 128-column block are reordered to avoid shared-memory bank conflicts
  in the operand rebuild (bit-identical results, about +1 % at a fixed power limit).
  Kernel 780 is also compiled in several placement variants (`kernels/variants.txt`);
  `--tune` times them on this GPU, mines with the fastest and caches the result, see
  [kernel tuning](#kernel-tuning). `--self-test` checks every variant reports the default's hits.
* **Kernel 448** works on dense prepared operands with K = 4096 and needs about 0.8 GiB. If the
  pool does not negotiate gzip proofs, the miner switches to this profile automatically.

The full keyed Merkle tree is allocated on the GPU only during job setup, then downloaded
for CPU proofs and freed. Rounds retain just the nonce leaf's sibling path (576–672 bytes
for kernel 780). Compared with retaining the full tree and unused unpacked index arrays,
the GPU regression measurement shows about 32 MiB less persistent device memory at
K = 16384, or 128 MiB at K = 65536 (CUDA memory reporting is granular). CPU proof-heap storage is unchanged and the full GPU tree is still needed at
setup peak; driver/context memory is additional.

### Sharing the GPU (`--priority`)

`--priority PATH` (repeatable) names a script or binary that has precedence on the GPU, for
example an inference server that keeps its model in GPU memory. While a process running that
file, or started by it, computes on the GPU, the miner pauses; it resumes after
`--priority-resume-delay` seconds without GPU activity (default 10).

GPU activity is detected when the miner's own rounds (kernel 780: the chunks of a round) slow down by more than
`--priority-slowdown` percent (default 20) while a priority process is using CPU time, or when
NVML reports at least `--priority-util` percent SM utilisation (default 5) for a priority
process. CPU load alone never pauses mining. No special privileges are required; processes of
other users are matched by their command line.

`--background` applies the same rules to every other process with a GPU context, without
naming it: the miner runs only while nobody else computes on the GPU. Processes that merely
hold GPU memory (an idle inference server, a desktop) do not pause mining. The three
`--priority-*` options tune this mode as well.

### Kernel tuning

Kernel 780 is compiled in several variants listed in [`kernels/variants.txt`](kernels/variants.txt):
placements of the operand stores/loads (`K780_P0..P7`, `K780_PL`, `K780_MID` knobs of
`kernels/kernel780.cu`) and ptxas optimisation levels. Which one is fastest depends on the GPU,
the CUDA toolkit that built it and the power limit; the defaults were measured best on an
RTX PRO 4500, so another Blackwell card may prefer a different variant.

Started with `--tune`, every variant is checked against the default (identical hits on the
fixed self-test job) and timed on this GPU, interleaved round by round so clock and temperature
drift hit all variants alike. The fastest valid variant is used and remembered per GPU, driver,
build, K and power limit in `$XDG_CACHE_HOME/bpm/tune.json` and reused on later starts as long
as those stay the same. `--tune` measures again, `--no-tune` ignores a stored result,
`--kernel-variant NAME` picks one without measuring, `--tune-seconds N` sets the measuring
budget (default 40) and `--tune-only` runs the tuning (or shows the stored result) and exits.
With `--priority` or `--background` the tuning is skipped while another process computes on the
GPU, so a shared-GPU measurement is never distorted. A variant replaces the default only when
it is faster beyond twice its measuring error and by at least 0.05 %.

[`tools/tune-wizard.py`](tools/tune-wizard.py) (optional, Linux) searches for new variants on
your GPU and writes a report under `tuning/results/`; upstream collects such reports so every
user's miner can pick them in its own tuning. See [docs/kernel-tuning-port.md](docs/kernel-tuning-port.md)
for the port scope and the measured result on this machine.

## Upstream integration

Chunked kernel 780 rounds are selectively ported from upstream
[`f5ee8eb`](https://github.com/pushsoftnow/blackwell_pearl_miner/commit/f5ee8eb86d7a811d483956e92822a268eca4532e).
The chunk/control protocol and mining loop follow upstream. This Linux-only fork keeps its
compact nonce-sibling cache and removed index buffers, dashboard/history, and 250 W mining /
300 W yielded-or-stopped power policy.
Background/priority mode also follows upstream's **K = 65536** default after local
[profile comparison](docs/k-profile-comparison.md): about 0.8% better measured compute per
joule at 250 W, with 12 MiB more process VRAM and no demonstrated thermal improvement.
Live vLLM handover and power transitions passed; `--k 16384` remains available.
The external production launcher's below-78°C start gate and configured 88°C cutoff are unchanged.

TLS transport is selectively adapted from upstream
[`f371218`](https://github.com/pushsoftnow/blackwell_pearl_miner/commit/f37121830ea6c8eba9d1031d90c71f0f0af33479),
without its failover, dead-connection or platform changes. The fork adds a strict production TLS
guard, URI validation, bounded/cancellable handshake and security tests. See
[transport validation](docs/tls-transport-validation.md) for scope and deployment evidence.

Kernel-780 variant tuning is selectively ported from upstream
[`fd42725`](https://github.com/pushsoftnow/blackwell_pearl_miner/commit/fd42725368988a4674278f2d8bfb3ea4f3cb4eb3),
without its Windows support, pool failover or the FP8 experimental kernel, and without
upstream's reverted Merkle/index changes (this fork keeps its compact sibling cache and no
index buffers). See [kernel tuning port](docs/kernel-tuning-port.md) for scope, the host
compiler fix and the measured result on this GPU.

## Tests

```bash
cargo test --release -- --test-threads=1
./target/release/bpm --self-test
```

Ignored GPU regression tests cover all five profiles, both certificate versions, ring-slot
reuse, job replacement, early stop/drain/resume and cleanup with work in flight:

```bash
cargo test --release engine::tests::gpu_ -- --ignored --nocapture --test-threads=1
```

Run GPU tests only on a trusted idle Blackwell GPU with coordinated power/thermal controls
and other GPU workloads parked. The regression test emits `GPU_FIXTURE` records containing
sorted hit IDs, roots and proof hashes for exact before/after comparison, plus `GPU_MEMORY`
measurements. It checks the 88°C cutoff but does not manage power limits or workload parking.

## License

ISC, see [LICENSE](LICENSE). Third-party components and their licenses are listed in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

This software is provided as is, without warranty. Mining puts sustained load on the GPU;
monitor temperature and power.
