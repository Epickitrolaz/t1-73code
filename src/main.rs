//! t1.73code — a memory-frugal T3 Code environment server.

mod acp_server;
mod app;
mod cli;
mod cloudflared;
mod config;
mod harness;
mod httpclient;
mod server;
mod service;
mod tunnel;
mod types;
mod util;

use clap::Parser;

fn main() {
    // musl's allocator and glibc's arenas both balloon RSS with many threads.
    // Two arenas is plenty for this workload.
    std::env::set_var("MALLOC_ARENA_MAX", "2");

    let cli = cli::Cli::parse();

    let filter = std::env::var("T3_LOG")
        .ok()
        .or_else(|| std::env::var("RUST_LOG").ok())
        .unwrap_or_else(|| "warn,t1_73code=info".to_string());
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
        .with_writer(std::io::stderr)
        .with_target(false)
        .without_time()
        .try_init();

    let total_mb = util::total_memory_mb();
    // Keep the runtime tiny on constrained hosts. A Pi Zero 2 W reports
    // 416–512 MiB; two worker threads would only add scheduling overhead.
    let workers = if total_mb > 0 && total_mb < 900 {
        1
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get().min(2))
            .unwrap_or(1)
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .max_blocking_threads(4)
        .thread_stack_size(192 * 1024)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("t3: cannot start runtime: {e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = runtime.block_on(cli::run(cli)) {
        eprintln!("t3: {e:#}");
        std::process::exit(1);
    }
}
