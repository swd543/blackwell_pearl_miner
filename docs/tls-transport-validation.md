# Selective TLS transport port (2026-11-29)

## Scope and security policy

TLS transport is selectively adapted from upstream
`f37121830ea6c8eba9d1031d90c71f0f0af33479` onto fork baseline `ba958ea`.
The port retains upstream's endpoint schemes, plain/TLS connection wrapper, explicit
rustls/ring provider, embedded Mozilla roots, TLS frame flushing and DNS-address retries.
It does **not** import pool failover/failback, keepalive, dead-connection detection,
pool-directed reconnect handling, parser/response-map retuning, Windows support or kernel
changes from the broader upstream history. The existing single-pool retry loop remains.

Fork-specific adaptations:

- Retain the existing string-based single-pool configuration/API, parsing before connect.
- Strict endpoint validation: no URI credentials, paths, query strings, fragments,
  malformed IPv6 brackets, zero/out-of-range ports or unsupported schemes.
- `--require-tls` rejects plaintext configuration before GPU initialization. It is set
  in the production launcher alongside the `stratum+ssl://` URL.
- Explicit handshake I/O loop with a total 10-second deadline and cancellation checks;
  silent or trickling peers cannot reset that handshake deadline. This is not a bound
  on DNS resolution or all TCP-address attempts; each TCP connect has its own timeout.
- Certificate chain, hostname and time validity checked by rustls/webpki before an
  authorization frame is constructed/sent. No insecure verifier or skip-check option.
- TLS failure never selects a plain connection or another pool. Reconnection reuses
  the configured TLS endpoint. Bare HOST:PORT / stratum+tcp remain explicit legacy
  modes only when --require-tls is absent, and the console labels them PLAINTEXT TCP.
- Authorized events report TLS state, protocol and cipher; formatted dashboard events
  identify certificate-verified TLS connections.

Crypto protocol support is TLS 1.2 and TLS 1.3, despite the historical `stratum+ssl://`
scheme name. There is no SSLv3 support. Root certificates are embedded in the binary
from webpki-roots; OS trust-store changes do not alter this trust policy. An accurate
system clock and root-store maintenance/rebuilds are important.

The existing K65536 default, chunked early stop, compact GPU Merkle sibling cache,
removed index buffers, official local share verification, dashboard/history and Linux
release workflow are unchanged. So are 250 W mining / 300 W yielded-or-stopped,
the below-78°C launcher start/retry gate, 88°C production cutoff, 60-second failure
retry and 30-second quiet-resume delay. The miner remains unprivileged; power changes
still use the trusted helper and /usr/bin/nvidia-smi.

## Dependencies

Added runtime dependencies, matching upstream's TLS approach:

- rustls 0.23 (locked 0.23.46), default features disabled, ring/std/tls12 enabled.
- webpki-roots 1.0 (locked 1.0.12).

Test-only: rcgen 0.13.2 generates fresh loopback certificates/keys in memory; no test
private key or custom certificate verifier is shipped in the production executable.
Cargo.lock adds the required dependency closure; existing package versions were not
updated or removed. No socket2 or new direct build dependency is needed for this scope.
Package/release version remains independent of upstream and is not bumped/tagged here.

TLS does not require OpenSSL at runtime. `ldd` still shows only the NVIDIA driver and
standard system libraries; no Python, vLLM or PyTorch runtime dependency was introduced.

## Official endpoint and certificate verification

[Kryptex's Pearl miners documentation](https://pool.kryptex.com/en/articles/pearl-miners-en)
lists `prl-eu.kryptex.network:7048` and explicitly documents SSL on port **8048** on the
same hosts. Use the hostname for SNI and certificate verification, not the old hardcoded IP.

All three IPv4 addresses resolved during preflight completed certificate-valid TLS 1.3
with the hostname `prl-eu.kryptex.network`: 5.9.61.241, 23.88.2.85, 57.129.97.254.
The certificate SAN includes `*.kryptex.network`; its observed validity was
2026-03-08 through 2027-04-05, issued by Sectigo. This is an observation, not certificate
pinning: normal valid certificate rotation remains supported.

An explicit live Rust test then authenticated and received a documented job using
**the production rustls/Mozilla-root configuration**, not just the system's SSL stack:
TLSv1.3 / TLS13_AES_256_GCM_SHA384, gzip-v2 negotiation succeeded.

## Validation

`cargo test --locked --release -- --test-threads=1`:

- **29 unit tests passed** (19 existing tests plus 10 new transport/security tests).
- **2 CLI integration tests passed**, checking TLS-only policy and TLS URI acceptance
  before GPU initialization, with CUDA_VISIBLE_DEVICES empty.
- Three explicit-only unit tests remain ignored in the default run: the two unchanged
  GPU regression tests and the live external-pool TLS-auth test. The live-auth test was
  run separately and passed. The two GPU regressions were not rerun for this transport-only
  change; actual GPU shares below were locally verified and accepted by the real pool.

Security/transport coverage includes:

- TLS 1.2 and 1.3 verified connections.
- Unknown issuer, expired certificate and wrong hostname rejected before the test server
  can decrypt any authorization bytes.
- Plaintext peer rejected as TLS failure, with no fallback connection or plaintext auth.
- Silent-peer timeout, cancellation, and a trickled incomplete record bounded by the
  total handshake deadline.
- Fragmented encrypted records/Stratum frames, gzip proof framing and acknowledgement.
- Explicit plain TCP compatibility and malformed URI rejection.

Release build and CLI smoke checks passed. Candidate executable SHA-256:
`366f1d7a8be14346f058965fe386cac486158945a29f7b60df089422835254fb`.

### Real encrypted mining and vLLM test

A bounded isolated candidate run used the TLS endpoint plus --require-tls, the normal
K65536 background profile, 250 W mining, 88°C miner cutoff and an extra conservative
87°C external test stop. vLLM stayed awake for the real priority test; no GPU parking
was needed for this coexistence test or the CPU-only TLS tests.

Results over approximately 65 seconds:

- **2 accepted shares, 0 rejected, 0 stale**, official local proof verification passed.
- All authorization events reported verified TLS 1.3 and gzip proof compression.
- Own-process socket evidence showed a connection to **5.9.61.241:8048**, no 7048 connection.
- Local dashboard served a certificate-verified TLS connection event.
- A 512-token vLLM request caused automatic yield without a hook: request-to-pause
  131 ms, post-detection drain 56 ms. Mining resumed after the 30-second quiet delay.
- 300 W observed while yielded; 250 W reapplied before resume; SIGTERM exit restored 300 W.
- Highest sampled core temperature 66.97°C. This short, interrupted cold run is not
  a steady-state thermal or TLS-performance benchmark.

Raw logs, the endpoint certificate preflight, build results and bounded live runner
are under `logs/tls-port/20261129/` locally (git-ignored).

## Production configuration and recovery

The production command now uses a single pool:

```text
--pool stratum+ssl://prl-eu.kryptex.network:8048 --require-tls
```

The service is still `blackwell-pearl-miner.service`; the launcher is still
`~/.local/bin/bpm-production-start`. Wallet/account and worker are unchanged. The
systemd unit and its safety/backstop policy are unchanged. No plaintext failover is
configured. Certificate/connect failures may cause retries; they do not permit a
plaintext connection. The dashboard's HTTP/LAN access policy is unchanged.

The previous plaintext-only executable and launcher are retained locally as
`logs/tls-port/20261129/bpm-before-tls` and `launcher-before-tls` for recovery/reference.
They are **not** an automatic rollback path: restoring both would deliberately re-enable
plaintext mining. If TLS deployment fails, leave the service stopped at 300 W and repair
TLS or get explicit owner approval before using plaintext. Prefer a known-good TLS-capable
binary for future rollback. Startup/restart must still pass the below-78°C gate.

## Protection boundaries

TLS protects authorization and share traffic against network-path eavesdropping and
undetected alteration, subject to the certificate trust model. It does not hide the
pool IP, visible SNI hostname or traffic timing, protect a compromised host/pool/CA, encrypt local logs or the
LAN HTTP dashboard, or hide public blockchain transactions. The pool necessarily sees
the configured payout account and mining messages. No wallet private key is required
or transmitted by this miner.
