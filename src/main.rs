use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use tokio::sync::watch;
use veilmesh::{
    config::{self, Config, Interface, Signal},
    device::Platform,
    mesh::Mesh,
};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[arg(short, long, global = true, default_value = "veilmesh.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(Subcommand)]
enum Command {
    /// Start the mesh (default)
    Run,
    /// Create a fresh room configuration, or join using another node's config
    Init {
        #[arg(long, default_value = "10.100.0.2/24")]
        address: ipnet::IpNet,
        #[arg(long, conflicts_with = "join")]
        url: Option<String>,
        /// Copy only the signal settings from this file
        #[arg(long)]
        join: Option<PathBuf>,
        /// Start immediately after creating the file
        #[arg(long)]
        run: bool,
    },
    /// Generate a P-384 node private key
    Keygen {
        /// Generate a 256-bit room key instead
        #[arg(long)]
        room: bool,
    },
    /// Validate TOML settings
    Check,
}
fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "veilmesh=info".into()),
        )
        .with_target(false)
        .init();
    let args = Cli::parse();
    match args.command.unwrap_or(Command::Run) {
        Command::Keygen { room: false } => println!("{}", config::new_identity()?),
        Command::Keygen { room: true } => println!("{}", config::encode(&config::random::<32>()?)),
        Command::Init {
            address,
            url,
            join,
            run,
        } => {
            let signal = if let Some(source) = join {
                Config::parse(&std::fs::read_to_string(source)?)?.signal
            } else {
                Signal::new_room(url)?
            };
            let cfg = Config {
                signal,
                interface: Interface::new(address),
            };
            let data = toml::to_string_pretty(&cfg)?;
            Config::parse(&data)?;
            config::write_new(&args.config, data.as_bytes())?;
            println!("Created {}", args.config.display());
            if run {
                return run_mesh(&args.config);
            }
        }
        Command::Check => {
            Config::parse(&std::fs::read_to_string(args.config)?)?;
            println!("OK");
        }
        Command::Run => return run_mesh(&args.config),
    }
    Ok(())
}
fn run_mesh(path: &Path) -> Result<()> {
    let cfg = Config::load(path)?;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(async {
            let mesh = Mesh::open(cfg, Platform::Desktop)?;
            let (stop, rx) = watch::channel(false);
            #[cfg(unix)]
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            tokio::spawn(async move {
                #[cfg(unix)]
                tokio::select! {_=tokio::signal::ctrl_c()=>(),_=term.recv()=>()}
                #[cfg(not(unix))]
                let _ = tokio::signal::ctrl_c().await;
                stop.send_replace(true);
            });
            mesh.run(rx).await
        })
}
