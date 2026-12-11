//! PearlHash pool miner for NVIDIA Blackwell GPUs (compute capability 12.0).
mod console;
mod cuda;
mod engine;
mod kernels;
mod miner;
mod nvml;
mod pool;
mod power;
mod priority;
mod proof;
mod protocol;
mod state;
mod tune;
mod web;
mod workers;

use anyhow::{bail, ensure, Result};
use clap::Parser;
use protocol::{Kernel, MiningJob, PoolJob, Profile};
use state::{DEFAULT_HISTORY_WINDOW_HOURS, MAX_HISTORY_WINDOW_HOURS};
use std::path::PathBuf;
use zk_pow::api::proof::IncompleteBlockHeader;

#[derive(Parser)]
#[command(name = "bpm", version, about = "PearlHash pool miner for NVIDIA Blackwell GPUs (compute capability 12.0)")]
struct Cli {
    /// Pearl Stratum endpoint: HOST:PORT, stratum+tcp://HOST:PORT, or stratum+ssl://HOST:PORT (TLS)
    #[arg(long)]
    pool: Option<String>,
    /// Require a TLS pool endpoint; reject plaintext configuration before starting the GPU
    #[arg(long)]
    require_tls: bool,
    /// Payout address or pool account
    #[arg(long)]
    wallet: Option<String>,
    #[arg(long, default_value = "worker")]
    worker: String,
    /// Run time limit in seconds (0 = unlimited)
    #[arg(long, default_value_t = 0.0)]
    seconds: f64,
    /// Kernel: 780 (default) or 448
    #[arg(long)]
    variant: Option<u32>,
    /// Common dimension K (kernel 780: 8192/16384/32768/65536; kernel 448: 4096)
    #[arg(long)]
    k: Option<usize>,
    /// Maximum hits collected per round
    #[arg(long, default_value_t = 64)]
    hit_capacity: usize,
    /// Stop after this many accepted shares (0 = never)
    #[arg(long, default_value_t = 0)]
    stop_after_shares: u64,
    /// Print events as JSON lines instead of the human-readable display
    #[arg(long)]
    json: bool,
    /// Rounds in flight on the GPU
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(2..=4))]
    depth: u8,
    /// Capacity of the proof and submit queues
    #[arg(long, default_value_t = 64)]
    queue_size: usize,
    /// Maximum unacknowledged pool submissions
    #[arg(long, default_value_t = 4)]
    max_inflight: usize,
    /// Script or binary with GPU priority (e.g. an inference server that stays in VRAM): while a
    /// process running it, or started by it, computes on the GPU, mining pauses. Repeatable.
    #[arg(long, value_name = "PATH")]
    priority: Vec<PathBuf>,
    /// Yield the GPU to every other process that computes on it (no --priority needed)
    #[arg(long)]
    background: bool,
    /// Quiet time of the priority programs before mining resumes
    #[arg(long, default_value_t = 10.0, value_name = "SECONDS")]
    priority_resume_delay: f64,
    /// SM utilisation of a priority process that counts as GPU use
    #[arg(long, default_value_t = 5, value_name = "PERCENT")]
    priority_util: u32,
    /// Round-time increase that, together with CPU activity of a priority process, counts as GPU use
    #[arg(long, default_value_t = 20.0, value_name = "PERCENT")]
    priority_slowdown: f64,
    /// Stop mining unless NVML reports exactly this power limit (W); not checked by default
    #[arg(long, value_name = "WATTS")]
    power_limit: Option<f64>,
    /// Stop mining at this GPU temperature (°C)
    #[arg(long, default_value_t = 85)]
    max_temp: u32,
    /// CUDA device ordinal
    #[arg(long, default_value_t = 0)]
    device: i32,
    /// JSONL event log (default: logs/bpm-<time>.jsonl in the working directory)
    #[arg(long)]
    log: Option<PathBuf>,
    /// In-memory temperature/hashrate trend retention in hours (default 36, max 168)
    #[arg(long, default_value_t = DEFAULT_HISTORY_WINDOW_HOURS, value_name = "HOURS")]
    history_window_hours: u32,
    /// Optional read-only HTTP stats bind (disabled by default; no authentication)
    #[arg(long, value_name = "IP:PORT")]
    web_listen: Option<String>,
    /// LAN CIDR allowed to access the stats page (repeatable; loopback is always allowed)
    #[arg(long, value_name = "CIDR", requires = "web_listen")]
    web_allow_net: Vec<String>,
    /// Trusted helper invoked with argument 300 on normal/error/first-signal shutdown
    #[arg(long, value_name = "SCRIPT")]
    restore_power_limit_script: Option<PathBuf>,
    /// Seconds between pool reconnect attempts
    #[arg(long, default_value_t = 5)]
    reconnect_seconds: u64,
    /// Offline self-test: mine a fixed job and verify proofs with the official verifier
    #[arg(long)]
    self_test: bool,
    /// Time all kernel 780 variants on this GPU, mine with the fastest and store the result
    #[arg(long, alias = "retune")]
    tune: bool,
    /// Ignore a stored tuning result and use the default kernel variant
    #[arg(long, conflicts_with_all = ["tune", "kernel_variant"])]
    no_tune: bool,
    /// Use this kernel variant (name from kernels/variants.txt) without tuning
    #[arg(long, value_name = "NAME", conflicts_with = "tune")]
    kernel_variant: Option<String>,
    /// Measuring time budget of --tune in seconds (default 40)
    #[arg(long, default_value_t = 40.0)]
    tune_seconds: f64,
    /// Run the kernel tuning (or show its stored result; with --tune always measure) and exit
    #[arg(long)]
    tune_only: bool,
}

/// Self-test job: fixed header, block target (frequent hits at these dimensions).
pub(crate) fn test_job(profile: Profile) -> Result<MiningJob> {
    let nbits = 0x1c00ffff;
    let header = IncompleteBlockHeader { version: 0, prev_block: [0; 32], merkle_root: std::array::from_fn(|i| i as u8), timestamp: 1792738800, nbits };
    let raw = primitive_types::U256::from(nbits & 0x7fffff) << (8 * ((nbits >> 24) - 3));
    MiningJob::new(PoolJob { job_id: "self-test".into(), header: header.to_bytes().to_vec(), raw_target: raw, cert_version: 3 }, profile)
}

fn self_test(device: i32) -> Result<()> {
    self_test_proofs(device)?;
    // Every compiled variant of kernel 780 must report exactly the default's hits.
    let support = kernels::get()?;
    let profile = Profile::new(Kernel::K780, 65536)?;
    let m = tune::measure(profile, &support.k780_variants, 0.0, 3, 3, &|| false, &mut |_, _| {})?;
    let names = tune::variant_names();
    let bad: Vec<&str> = names.iter().zip(&m.valid).filter(|(_, ok)| !**ok).map(|(n, _)| n.as_str()).collect();
    ensure!(bad.is_empty(), "kernel 780 variants with wrong results: {}", bad.join(", "));
    println!("kernel 780: {} variants agree with the default ({} hits compared)", m.valid.len(), m.hits);
    println!("self-test passed");
    Ok(())
}

fn self_test_proofs(device: i32) -> Result<()> {
    let dev = cuda::Device::open(device)?;
    let info = dev.info()?;
    ensure!(info.capability == (12, 0), "the kernels are built for compute capability 12.0 (found {} with {}.{})", info.name, info.capability.0, info.capability.1);
    println!("{} ({} SMs, {} MiB)", info.name, info.sms, info.total >> 20);
    for p in [Profile::new(Kernel::K780, 65536)?, Profile::new(Kernel::K780, 16384)?, Profile::new(Kernel::K448, 4096)?] {
        let job = test_job(p)?;
        let mut e = engine::Engine::new(p, 2, 4096)?;
        let (heap, root_b) = e.set_job(&job, 0)?;
        let cache = proof::ProofCache::new(p, heap, job.key, root_b)?;
        let mut verified = 0;
        for _ in 0..2 {
            e.launch(0)?;
            let s = e.collect(0)?;
            for &g in s.groups.iter().take(3) {
                proof::verify(&job, &cache.proof(g, &s.signal, &s.root_a)?)?;
                verified += 1;
            }
        }
        ensure!(verified > 0, "kernel {} K={} produced no hits", p.variant(), p.k);
        println!("kernel {} K={}: {verified} proofs verified", p.variant(), p.k);
        if p.kernel == Kernel::K780 {
            chunk_test(p, &job)?;
        }
    }
    println!("proofs verified for every kernel profile");
    Ok(())
}

/// Kernel 780 in chunks of 1 and 7 waves finds exactly the hits of one launch per round (same nonce),
/// and a stop request ends a round early with a subset of them.
fn chunk_test(p: Profile, job: &MiningJob) -> Result<()> {
    let round = |waves: usize, stop_after: Option<u32>| -> Result<(Vec<u32>, f64)> {
        let mut e = engine::Engine::with_chunks(p, 2, 65536, waves)?;
        let (heap, root_b) = e.set_job(job, 7)?;
        let cache = proof::ProofCache::new(p, heap, job.key, root_b)?;
        let start = e.progress();
        e.launch(0)?;
        if let Some(n) = stop_after {
            while e.progress().wrapping_sub(start) < n && !e.ready(0)? {
                std::thread::yield_now();
            }
            e.stop(true);
        }
        let s = e.collect(0)?;
        e.stop(false);
        ensure!(s.overflow == 0, "chunk self-test hit capacity exceeded");
        // Validate completed-chunk proofs as well as the hit-ID subset.
        for &group in s.groups.iter().take(3) {
            proof::verify(job, &cache.proof(group, &s.signal, &s.root_a)?)?;
        }
        let mut g = s.groups;
        g.sort_unstable();
        Ok((g, s.done))
    };
    let (whole, d0) = round(0, None)?;
    for waves in [1, 7] {
        let (g, d) = round(waves, None)?;
        ensure!(g == whole && d == 1.0 && d0 == 1.0, "K={}: {waves}-wave chunks differ from one launch ({} vs {} hits, done {d})", p.k, g.len(), whole.len());
    }
    let (part, d) = round(7, Some(2))?;
    ensure!(d > 0.0 && d < 1.0 && part.iter().all(|x| whole.binary_search(x).is_ok()), "K={}: stopped round wrong (done {d})", p.k);
    println!("kernel 780 K={}: chunked rounds agree ({} hits); stop after 2 chunks ran {:.1} % of the round", p.k, whole.len(), d * 100.0);
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    ensure!(!cli.tune || !cli.no_tune, "--tune and --no-tune conflict");
    ensure!(cli.tune_seconds >= 0.0, "--tune-seconds must not be negative");
    if cli.self_test {
        return self_test(cli.device);
    }
    if cli.tune_only {
        return tune_only(cli.device, cli.k.unwrap_or(65536), &tune::Options {
            tune: cli.tune,
            if_missing: true,
            disabled: cli.no_tune,
            force: cli.kernel_variant.clone(),
            seconds: cli.tune_seconds,
            progress: true,
        });
    }
    let kernel = match cli.variant {
        None | Some(780) => Kernel::K780,
        Some(448) => Kernel::K448,
        Some(v) => bail!("unsupported --variant {v} (780 or 448)"),
    };
    let default_profile = cli.variant.is_none() && cli.k.is_none();
    let k = cli.k.unwrap_or(match kernel {
        Kernel::K448 => 4096,
        Kernel::K780 => 65536,
    });
    let profile = Profile::new(kernel, k)?;
    let Some(pool) = cli.pool else { bail!("--pool HOST:PORT is required (or use --self-test)") };
    let endpoint = pool::Endpoint::parse(&pool)?;
    ensure!(!cli.require_tls || endpoint.tls, "--require-tls requires stratum+ssl://HOST:PORT (no plaintext fallback)");
    let Some(wallet) = cli.wallet else { bail!("--wallet is required") };
    ensure!((1.0..=1000.0).contains(&cli.priority_slowdown), "--priority-slowdown must be 1..1000 percent");
    ensure!(cli.hit_capacity >= 1 && (1..=1024).contains(&cli.queue_size) && (1..=16).contains(&cli.max_inflight), "invalid --hit-capacity, --queue-size or --max-inflight");
    ensure!((1..=MAX_HISTORY_WINDOW_HOURS).contains(&cli.history_window_hours), "--history-window-hours must be 1..={MAX_HISTORY_WINDOW_HOURS}");
    let log_path = cli.log.unwrap_or_else(|| PathBuf::from(format!("logs/bpm-{}.jsonl", stamp())));
    let code = miner::run(miner::MineArgs {
        pool,
        wallet,
        worker: cli.worker,
        seconds: cli.seconds,
        profile,
        default_profile,
        hit_capacity: cli.hit_capacity,
        stop_after: cli.stop_after_shares,
        json: cli.json,
        depth: cli.depth as usize,
        queue_size: cli.queue_size,
        max_inflight: cli.max_inflight,
        web_listen: cli.web_listen,
        web_allow_net: cli.web_allow_net,
        restore_power_limit_script: cli.restore_power_limit_script,
        history_window_hours: cli.history_window_hours,
        priority: cli.priority,
        background: cli.background,
        priority_resume_delay: cli.priority_resume_delay,
        priority_util: cli.priority_util,
        priority_slowdown: cli.priority_slowdown,
        power_limit: cli.power_limit,
        max_temp: cli.max_temp,
        device: cli.device,
        log_path,
        nonce_start: None,
        reconnect_seconds: cli.reconnect_seconds,
        tune: tune::Options {
            tune: cli.tune,
            if_missing: false,
            disabled: cli.no_tune,
            force: cli.kernel_variant.clone(),
            seconds: cli.tune_seconds,
            progress: false,
        },
    })?;
    std::process::exit(code);
}

/// --tune-only: tuning (or the stored result), then exit.
fn tune_only(device: i32, k: usize, opts: &tune::Options) -> Result<()> {
    let dev = cuda::Device::open(device)?;
    let info = dev.info()?;
    ensure!(info.capability == (12, 0), "the kernels are built for compute capability 12.0 (found {} with {}.{})", info.name, info.capability.0, info.capability.1);
    let profile = Profile::new(Kernel::K780, k)?;
    tune::choose(&info.name, profile, None, opts, false, &|| false, &|event, row| println!("{event} {}", serde_json::to_string(&row).unwrap_or_default()))?;
    println!("tune_only passed");
    Ok(())
}

fn stamp() -> String {
    let t = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}
