//! SqueezeAT CLI entry point.
//!
//! ```text
//! squeezeat start     Start the local gateway (127.0.0.1:8080 by default)
//! squeezeat stats     Show measured usage / cost / savings
//! squeezeat health    Probe a running gateway's /health endpoint
//! squeezeat version   Print the version
//! squeezeat config    Show effective config (secret values are NEVER shown)
//! squeezeat bench      Run the built-in benchmark (Direct vs SqueezeAT)
//! ```

mod bench;
mod cli;
mod dotenv;

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    // Convenience for local dev: load a `.env` file if present. Real shell
    // environment variables always take precedence, and values are never
    // logged. Runs before any config is read.
    dotenv::load_default();

    let args: Vec<String> = std::env::args().skip(1).collect();
    cli::run(args).await
}

