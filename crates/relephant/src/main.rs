use clap::{Parser, Subcommand};
use relephant::client::{self, Client, Event};
use relephant::{config, launch, proto, protocol, provider, server};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

#[derive(Parser)]
#[command(
    name = "relephant",
    version,
    about = "Data provider service for launchers"
)]
struct Cli {
    /// Use this directory as the only config directory.
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,
    /// Enable debug logging.
    #[arg(short, long, global = true)]
    debug: bool,
    /// Socket path (default: $RELEPHANT_SOCKET or $XDG_RUNTIME_DIR/relephant/relephant.sock).
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Query providers: "<providers>;<query>;<limit>[;exactsearch]".
    Query {
        spec: String,
        /// Keep listening for async item updates after the query finished.
        #[arg(long = "async")]
        keep_open: bool,
        #[arg(long)]
        json: bool,
    },
    /// Activate an item: "<provider>;<identifier>;<action>[;query[;arguments]]".
    Activate { spec: String },
    /// Show a provider's state and actions.
    State {
        provider: String,
        #[arg(long)]
        json: bool,
    },
    /// Ask subscribed frontends to open a menu.
    Menu { menu: String },
    /// Print notifications for a provider until interrupted.
    Subscribe {
        provider: String,
        /// Poll the query every N ms instead of waiting for provider events.
        #[arg(long, default_value_t = 0)]
        interval: i32,
        #[arg(long, default_value = "")]
        query: String,
    },
    /// List installed providers.
    #[command(alias = "l")]
    Listproviders,
    /// Manage the systemd user service.
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
}

#[derive(Subcommand)]
enum ServiceAction {
    Enable,
    Disable,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    let level = if cli.debug { "debug" } else { "info" };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(level))
        .format_timestamp_millis()
        .init();

    if let Some(dir) = &cli.config {
        config::set_explicit_dir(dir.clone());
    }
    let socket = cli.socket.clone().unwrap_or_else(protocol::socket_path);

    let result = match cli.command {
        None => serve(&socket),
        Some(cmd) => run_client(cmd, &socket),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("relephant: {e}");
            ExitCode::FAILURE
        }
    }
}

fn serve(socket: &std::path::Path) -> Result<(), String> {
    let start = std::time::Instant::now();
    let cfg = config::load();
    config::load_env_files(cfg.overload_local_env);
    launch::init(&cfg);
    run_before_load(&cfg);

    let shared = Arc::new(server::Shared::default());
    let server = server::Server::new(shared.clone());
    server.set_providers(provider::load_all(&cfg, shared));
    log::info!("startup took {:?}", start.elapsed());

    let sock = socket.to_path_buf();
    let mut signals = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
        signal_hook::consts::SIGQUIT,
    ])
    .map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        if signals.forever().next().is_some() {
            let _ = std::fs::remove_file(&sock);
            std::process::exit(0);
        }
    });

    server.listen(socket).map_err(|e| e.to_string())
}

fn run_before_load(cfg: &config::RelephantConfig) {
    for b in &cfg.before_load {
        loop {
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(&b.command)
                .output();
            match out {
                Ok(o) if o.status.success() => break,
                Ok(o) if b.must_succeed => {
                    log::error!(
                        "before_load {:?}: {}",
                        b.command,
                        String::from_utf8_lossy(&o.stderr)
                    );
                }
                Err(e) if b.must_succeed => log::error!("before_load {:?}: {e}", b.command),
                _ => break,
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
}

fn connect(socket: &std::path::Path) -> Result<Client, String> {
    Client::connect(socket).map_err(|e| format!("connect {}: {e}", socket.display()))
}

fn run_client(cmd: Cmd, socket: &std::path::Path) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    match cmd {
        Cmd::Query {
            spec,
            keep_open,
            json,
        } => {
            let req = client::parse_query(&spec)?;
            let mut c = connect(socket)?;
            c.send(protocol::REQ_QUERY, &req).map_err(io)?;
            while let Some(ev) = c.next(false).map_err(io)? {
                match ev {
                    Event::Item(r) | Event::AsyncItem(r) => {
                        if let Some(item) = r.item {
                            client::print_item(&item, json);
                        }
                    }
                    Event::QueryDone if !keep_open => break,
                    _ => {}
                }
            }
        }
        Cmd::Activate { spec } => {
            let req = client::parse_activate(&spec)?;
            connect(socket)?.activate(&req).map_err(io)?;
        }
        Cmd::State { provider, json } => {
            let st = connect(socket)?.state(&provider).map_err(io)?;
            let Some(st) = st else {
                return Err(format!("no state for {provider:?}"));
            };
            if json {
                println!("{}", serde_json::to_string(&st).unwrap_or_default());
            } else {
                println!("states:  {}", st.states.join(", "));
                println!("actions: {}", st.actions.join(", "));
            }
        }
        Cmd::Menu { menu } => {
            connect(socket)?
                .send(protocol::REQ_MENU, &proto::MenuRequest { menu })
                .map_err(io)?;
        }
        Cmd::Subscribe {
            provider,
            interval,
            query,
        } => {
            let mut c = connect(socket)?;
            c.send(
                protocol::REQ_SUBSCRIBE,
                &proto::SubscribeRequest {
                    interval,
                    provider,
                    query,
                },
            )
            .map_err(io)?;
            while let Some(ev) = c.next(true).map_err(io)? {
                if let Event::Changed(r) = ev {
                    println!("changed {}", r.value);
                }
            }
        }
        Cmd::Listproviders => {
            let cfg = config::load();
            for c in provider::filter(provider::discover(), &cfg) {
                println!("{}\t{}\t{}", c.name, c.name_pretty, c.origin);
            }
        }
        Cmd::Service { action } => service(action)?,
    }
    Ok(())
}

const SERVICE: &str = "[Unit]
Description=Relephant
After=graphical-session.target

[Service]
Type=simple
ExecStart=relephant
Restart=on-failure

[Install]
WantedBy=graphical-session.target
";

fn service(action: ServiceAction) -> Result<(), String> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or("cannot determine config dir")?;
    let file = base.join("systemd/user/relephant.service");
    let systemctl = |verb: &str| {
        std::process::Command::new("systemctl")
            .args(["--user", verb, "relephant.service"])
            .status()
            .map_err(|e| e.to_string())
    };
    match action {
        ServiceAction::Enable => {
            if !file.exists() {
                std::fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
                std::fs::write(&file, SERVICE).map_err(|e| e.to_string())?;
            }
            systemctl("enable")?;
        }
        ServiceAction::Disable => {
            systemctl("disable")?;
            std::fs::remove_file(&file).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
