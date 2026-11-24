use clap::{Parser, Subcommand};
use relephant::client::{self, Client, Event};
use relephant::{config, launch, proto, protocol, provider, server, service};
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
    /// Without either, the server also listens on Go elephant's socket.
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
    /// Install or remove the systemd user service.
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
}

#[derive(Subcommand)]
enum ServiceAction {
    /// Write ~/.config/systemd/user/relephant.service for this binary, then
    /// `systemctl --user daemon-reload` and `enable --now` it.
    #[command(alias = "enable")]
    Install,
    /// `systemctl --user disable --now` the unit and remove that file.
    #[command(alias = "disable")]
    Uninstall,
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
    // Go elephant's socket is served too, unless a socket was chosen
    // explicitly: then that one is the only one.
    let explicit = cli.socket.is_some() || std::env::var_os("RELEPHANT_SOCKET").is_some();
    let socket = cli.socket.clone().unwrap_or_else(protocol::socket_path);

    let result = match cli.command {
        None => serve(&socket, (!explicit).then(protocol::elephant_socket_path)),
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

fn serve(socket: &std::path::Path, elephant_socket: Option<PathBuf>) -> Result<(), String> {
    let start = std::time::Instant::now();
    let cfg = config::load();
    config::load_env_files(cfg.overload_local_env);
    launch::init(&cfg);
    run_before_load(&cfg);

    let shared = Arc::new(server::Shared::default());
    let server = server::Server::new(shared.clone());
    server.set_providers(provider::load_all(&cfg, shared));
    log::info!("startup took {:?}", start.elapsed());

    let mut sockets = vec![server::Bound::new(socket).map_err(|e| e.to_string())?];
    if let Some(path) = elephant_socket {
        match server::Bound::new(&path) {
            Ok(b) => sockets.push(b),
            Err(e) => log::warn!("not serving elephant's socket: {e}"),
        }
    }
    let sockets = Arc::new(sockets);

    let mut signals = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
        signal_hook::consts::SIGQUIT,
    ])
    .map_err(|e| e.to_string())?;
    let to_remove = sockets.clone();
    std::thread::spawn(move || {
        if signals.forever().next().is_some() {
            to_remove.iter().for_each(server::Bound::remove);
            std::process::exit(0);
        }
    });

    let listeners: Vec<_> = sockets
        .iter()
        .map(|b| {
            log::info!("listening on {}", b.path.display());
            let listener = b.listener.try_clone().map_err(|e| e.to_string())?;
            let server = server.clone();
            Ok(std::thread::spawn(move || server.serve(listener)))
        })
        .collect::<Result<_, String>>()?;
    for l in listeners {
        let _ = l.join();
    }
    Ok(())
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

fn service(action: ServiceAction) -> Result<(), String> {
    let file = service::unit_path()?;
    match action {
        ServiceAction::Install => {
            let exe = std::env::current_exe().map_err(|e| format!("current executable: {e}"))?;
            service::install(&file, &exe, &mut service::systemctl)
        }
        ServiceAction::Uninstall => service::uninstall(&file, &mut service::systemctl),
    }
}
