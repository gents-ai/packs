//! `gents-desktopd` command line.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use desktop_core::protocol::{
    CheckStatus, DoctorRequest, DoctorResponse, StatusRequest, StatusResponse, StopRequest,
    StopResponse, WindowsRequest, WindowsResponse, paths,
};
use gents_desktopd::cli::{self, call};
use gents_desktopd::runtime::{DEFAULT_PORT, RuntimeDir};
use gents_desktopd::server::json_line;

/// Desktop-control daemon for the gents/hyprland pack.
#[derive(Debug, Parser)]
#[command(name = "gents-desktopd", version, about)]
struct Cli {
    /// Base runtime directory; files live in <DIR>/gents-desktop/.
    /// Defaults to $XDG_RUNTIME_DIR, else /run/user/<uid>.
    #[arg(
        long,
        global = true,
        env = "GENTS_DESKTOP_RUNTIME_DIR",
        value_name = "DIR"
    )]
    runtime_dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Run the daemon (normally under systemd --user).
    Run {
        /// Loopback port to listen on.
        #[arg(long, env = "GENTS_DESKTOP_PORT", default_value_t = DEFAULT_PORT)]
        port: u16,
        /// Directory for recordings instead of $XDG_VIDEOS_DIR/gents/.
        #[arg(long, env = "GENTS_DESKTOP_VIDEOS_DIR", value_name = "DIR")]
        videos_dir: Option<PathBuf>,
        /// Directory for screenshots instead of $XDG_PICTURES_DIR/gents/.
        #[arg(long, env = "GENTS_DESKTOP_PICTURES_DIR", value_name = "DIR")]
        pictures_dir: Option<PathBuf>,
    },
    /// gents service shim: verify the daemon, print {url, token, protocol, version}, wait for SIGTERM.
    Attach {
        /// Port the pack was granted; must match the daemon's.
        #[arg(long, env = "GENTS_DESKTOP_PORT", default_value_t = DEFAULT_PORT)]
        port: u16,
    },
    /// Show what the daemon is doing.
    Status {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stop in-flight agent work (bumps the stop generation).
    Stop {
        /// Print JSON.
        #[arg(long)]
        json: bool,
        /// Reason recorded in the daemon log.
        #[arg(long)]
        reason: Option<String>,
    },
    /// Check the environment (exit status 1 when a check fails).
    Doctor {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// List monitors, workspaces and windows.
    Windows {
        /// Print JSON.
        #[arg(long)]
        json: bool,
        /// Only windows on this workspace.
        #[arg(long)]
        workspace: Option<String>,
    },
}

fn init_logging() {
    let level = match std::env::var("GENTS_DESKTOP_LOG").as_deref() {
        Ok("trace") => tracing::Level::TRACE,
        Ok("debug") => tracing::Level::DEBUG,
        Ok("warn") => tracing::Level::WARN,
        Ok("error") => tracing::Level::ERROR,
        _ => tracing::Level::INFO,
    };
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_target(false)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .init();
}

fn print(json: bool, value: &impl serde::Serialize, human: String) {
    if json {
        println!("{}", json_line(value));
    } else {
        print!("{human}");
    }
}

async fn main_inner(args: Cli) -> anyhow::Result<ExitCode> {
    let rt = RuntimeDir::resolve(args.runtime_dir.as_deref());
    match args.cmd {
        Cmd::Run {
            port,
            videos_dir,
            pictures_dir,
        } => {
            let dirs = cli::SaveDirs {
                videos: videos_dir,
                pictures: pictures_dir,
            };
            cli::run(&rt, port, dirs).await?
        }
        Cmd::Attach { port } => cli::attach(&rt, port).await?,
        Cmd::Status { json } => {
            let s: StatusResponse = call(&rt, paths::STATUS, &StatusRequest {}).await?;
            print(json, &s, cli::format_status(&s));
        }
        Cmd::Stop { json, reason } => {
            let s: StopResponse = call(&rt, paths::STOP, &StopRequest { reason }).await?;
            print(json, &s, cli::format_stop(&s));
        }
        Cmd::Doctor { json } => {
            let d: DoctorResponse = call(&rt, paths::DOCTOR, &DoctorRequest {}).await?;
            print(json, &d, cli::format_doctor(&d));
            if d.checks.iter().any(|c| c.status == CheckStatus::Fail) {
                return Ok(ExitCode::FAILURE);
            }
        }
        Cmd::Windows { json, workspace } => {
            let w: WindowsResponse =
                call(&rt, paths::WINDOWS, &WindowsRequest { workspace }).await?;
            print(json, &w, cli::format_windows(&w));
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let args = Cli::parse();
    init_logging();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("gents-desktopd: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(main_inner(args)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("gents-desktopd: {e:#}");
            ExitCode::FAILURE
        }
    }
}
