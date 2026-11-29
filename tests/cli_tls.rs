//! CLI policy checks must fail before GPU initialization or any network authorization.
use std::process::Command;

#[test]
fn require_tls_rejects_plaintext_configuration_before_gpu_init() {
    for endpoint in ["127.0.0.1:7048", "stratum+tcp://127.0.0.1:7048", "tcp://localhost:7048"] {
        let out = Command::new(env!("CARGO_BIN_EXE_bpm"))
            .env("CUDA_VISIBLE_DEVICES", "")
            .args(["--pool", endpoint, "--require-tls", "--wallet", "probe-account"])
            .output().unwrap();
        assert!(!out.status.success());
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains("--require-tls requires stratum+ssl://"), "{error}");
    }
}

#[test]
fn require_tls_accepts_tls_configuration_before_gpu_init() {
    for endpoint in ["stratum+ssl://localhost:8048", "stratum+tls://localhost:8048"] {
        let out = Command::new(env!("CARGO_BIN_EXE_bpm"))
            .env("CUDA_VISIBLE_DEVICES", "")
            .args(["--pool", endpoint, "--require-tls"])
            .output().unwrap();
        assert!(!out.status.success());
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains("--wallet is required"), "{error}");
    }
}
