//! CLI command dispatch and rendering.
//!
//! Security note: `config` prints only *whether* a key is configured, never the
//! value. No command ever prints a secret.

use squeezeat_gateway::{init_tracing, serve, GatewayConfig};
use squeezeat_telemetry::{StatsSummary, Telemetry};
use std::process::ExitCode;

const BANNER: &str = "SqueezeAT\nMake Every Token Count.";

/// Parse argv (already stripped of the program name) and run the command.
pub async fn run(args: Vec<String>) -> ExitCode {
    let command = args.first().map(String::as_str).unwrap_or("help");
    match command {
        "start" => cmd_start().await,
        "stats" => cmd_stats(),
        "health" => cmd_health().await,
        "version" | "--version" | "-V" => cmd_version(),
        "config" => cmd_config(),
        "bench" => crate::bench::run(&args[1..]).await,
        "help" | "--help" | "-h" => {
            print_help();
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("unknown command: '{other}'\n");
            print_help();
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!("{BANNER}\n");
    println!("USAGE:");
    println!("    squeezeat <COMMAND>\n");
    println!("COMMANDS:");
    println!("    start      Start the local gateway (127.0.0.1:8080 by default)");
    println!("    stats      Show measured usage, cost and savings");
    println!("    health     Probe a running gateway's /health endpoint");
    println!("    version    Print the SqueezeAT version");
    println!("    config     Show effective configuration (secrets are never shown)");
    println!("    bench      Run the built-in benchmark (Direct vs SqueezeAT)");
    println!("    help       Show this help");
}

/// `squeezeat start`
async fn cmd_start() -> ExitCode {
    let config = GatewayConfig::from_env();
    init_tracing(&config.log_directive);

    println!("{BANNER}\n");
    match config.socket_addr() {
        Ok(addr) => println!("Starting gateway on http://{addr}"),
        Err(e) => {
            eprintln!("configuration error: {e}");
            return ExitCode::FAILURE;
        }
    }
    println!("Optimization mode: {}", config.optimization_mode.as_str());
    println!(
        "Providers configured: OpenAI={}  Anthropic={}",
        config.providers.openai_api_key.is_some(),
        config.providers.anthropic_api_key.is_some()
    );
    if config.is_public_bind() {
        println!(
            "\nWARNING: binding to a non-loopback host ({}). The proxy may be reachable from your network.",
            config.host
        );
    }
    println!("\nPress Ctrl-C to stop.\n");

    match serve(config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("failed to start gateway: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `squeezeat stats`
fn cmd_stats() -> ExitCode {
    let config = GatewayConfig::from_env();
    let telemetry = match Telemetry::open(&config.database_path) {
        Ok(t) => t,
        Err(_) => {
            eprintln!("could not open telemetry database");
            return ExitCode::FAILURE;
        }
    };
    let summary = match telemetry.summary() {
        Ok(s) => s,
        Err(_) => {
            eprintln!("could not read telemetry");
            return ExitCode::FAILURE;
        }
    };
    print_stats(&summary);
    ExitCode::SUCCESS
}

/// Render the stats table. Savings are only ever what was actually measured;
/// with no optimization the output shows `$0.00`.
fn print_stats(summary: &StatsSummary) {
    println!("{BANNER}\n");
    println!("{:<12}{:>10}{:>12}", "Provider", "Requests", "Cost");
    println!("{}", "─".repeat(34));
    for p in &summary.per_provider {
        println!(
            "{:<12}{:>10}{:>12}",
            p.provider.display_name(),
            p.requests,
            p.cost.as_usd_string()
        );
    }
    println!("{}", "─".repeat(34));
    println!(
        "{:<12}{:>10}{:>12}",
        "Total",
        summary.total_requests,
        summary.total_cost.as_usd_string()
    );
    println!();
    println!(
        "{:<24}{:>10}",
        "Estimated savings",
        summary.estimated_savings.as_usd_string()
    );
    println!(
        "{:<24}{:>9.1}%",
        "Savings rate",
        summary.savings_rate() * 100.0
    );
    println!(
        "{:<24}{:>9.1}%",
        "Cache hit rate",
        summary.cache_hit_rate() * 100.0
    );
}

/// `squeezeat health` — probe a locally running gateway.
async fn cmd_health() -> ExitCode {
    let config = GatewayConfig::from_env();
    let addr = match config.socket_addr() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("configuration error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let url = format!("http://{addr}/health");
    match reqwest::get(&url).await {
        Ok(resp) => {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if status.is_success() {
                println!("healthy: {body}");
                ExitCode::SUCCESS
            } else {
                eprintln!("unhealthy ({status}): {body}");
                ExitCode::FAILURE
            }
        }
        Err(_) => {
            eprintln!("could not reach gateway at {url}; is `squeezeat start` running?");
            ExitCode::FAILURE
        }
    }
}

/// `squeezeat version`
fn cmd_version() -> ExitCode {
    println!("squeezeat {}", env!("CARGO_PKG_VERSION"));
    ExitCode::SUCCESS
}

/// `squeezeat config` — never prints secret values, only whether they are set.
fn cmd_config() -> ExitCode {
    let config = GatewayConfig::from_env();
    println!("{BANNER}\n");
    println!("Effective configuration (secret values are never displayed):\n");
    println!("  SQUEEZEAT_HOST               {}", config.host);
    println!("  SQUEEZEAT_PORT               {}", config.port);
    println!(
        "  SQUEEZEAT_OPTIMIZATION_MODE  {}",
        config.optimization_mode.as_str()
    );
    println!("  SQUEEZEAT_DATABASE           {}", config.database_path);
    println!("  SQUEEZEAT_LOG                {}", config.log_directive);
    println!();
    println!(
        "  OPENAI_API_KEY               {}",
        set_or_unset(config.providers.openai_api_key.is_some())
    );
    println!(
        "  ANTHROPIC_API_KEY            {}",
        set_or_unset(config.providers.anthropic_api_key.is_some())
    );
    println!("  OPENAI_BASE_URL              {}", config.providers.openai_base_url);
    println!(
        "  ANTHROPIC_BASE_URL           {}",
        config.providers.anthropic_base_url
    );
    ExitCode::SUCCESS
}

fn set_or_unset(is_set: bool) -> &'static str {
    if is_set { "<set>" } else { "<unset>" }
}
