//! batond: the Baton background service. Run one on every machine.

use baton::config::Paths;
use baton::daemon::{self, Options};
use clap::Parser;
use std::sync::Arc;
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

#[derive(Parser)]
#[command(name = "batond", version, about = "Baton background service")]
struct Args {
    /// Use in-memory devices instead of real input/clipboard (for trying things out).
    #[arg(long)]
    fake: bool,
    /// More logging (-v debug, -vv trace).
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let paths = Paths::resolve();
    std::fs::create_dir_all(&paths.state_dir)?;

    let level = match args.verbose {
        0 => "info,quinn=warn,mdns_sd=warn",
        1 => "debug,quinn=info,mdns_sd=info",
        _ => "trace",
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level));
    let file = tracing_appender::rolling::never(&paths.state_dir, "batond.log");
    // Start each run with a fresh log so it never grows without bound.
    let _ = std::fs::write(paths.log_file(), b"");
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().with_target(false))
        .with(fmt::layer().with_ansi(false).with_writer(file))
        .init();

    let platform: Arc<dyn baton::platform::Platform> =
        if args.fake { Arc::new(baton::platform::fake::Fake::default()) } else { baton::platform::native() };

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let socket = paths.socket.clone();
    let exit = rt.block_on(async move {
        let opts = Options { paths, platform, listen: None, no_discovery: false };
        let run = tokio::spawn(daemon::run(opts));
        tokio::select! {
            r = run => {
                let exit = r??;
                // Let close frames reach peers before the process goes away.
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                anyhow::Ok(exit)
            }
            _ = shutdown_signal() => {
                tracing::info!("shutting down");
                // Ask the actor to stop cleanly: tells the remote to release keys, removes the socket.
                let _ = tokio::task::spawn_blocking(move || {
                    baton::ipc::request(&socket, &baton::ipc::Request::Shutdown)
                })
                .await;
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                Ok(daemon::Exit::Quit)
            }
        }
    })?;
    if exit == daemon::Exit::Restart {
        drop(rt);
        restart();
    }
    Ok(())
}

/// Replace this process with a fresh batond (same pid, same arguments). argv[0] is preferred
/// over current_exe() so a binary reinstalled in place is picked up.
fn restart() -> ! {
    use std::os::unix::process::CommandExt;
    let mut args = std::env::args_os();
    let exe = args.next().filter(|a| std::path::Path::new(a).is_absolute()).map(std::path::PathBuf::from);
    let exe = exe.or_else(|| std::env::current_exe().ok()).unwrap_or_else(|| "batond".into());
    let err = std::process::Command::new(&exe).args(args).exec();
    eprintln!("batond: restart failed: {err}");
    std::process::exit(1);
}

async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).expect("signal handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}
