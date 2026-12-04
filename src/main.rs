use std::io::IsTerminal;
use std::path::PathBuf;

use clap::Parser;
use oriel::config::Config;
use oriel::event::{self, BackendKind, Options};
use oriel::geometry::{Scale, Size};
use oriel::settings::Settings;
use oriel::socket;
use oriel::state::DEFAULT_SIZE;
use tracing_subscriber::EnvFilter;

/// A Wayland compositor.
#[derive(Parser)]
#[command(
    version,
    after_help = "On a monitor, Ctrl+Alt+Backspace quits and Ctrl+Alt+F1..F12 switch to
another virtual terminal."
)]
struct Args {
    /// Where the output goes. The default is `nested` when WAYLAND_DISPLAY
    /// is set and `drm`, a monitor driven from a text console, otherwise.
    #[arg(long, value_enum)]
    backend: Option<BackendKind>,
    /// The size of each output in logical pixels, for the headless
    /// backend and for a nested window before the host resizes it.
    #[arg(long, value_name = "WIDTHxHEIGHT", value_parser = size, default_value_t = DEFAULT_SIZE)]
    size: Size,
    /// How many outputs there are, where they are made up: with the
    /// headless backend, and nested, where each is a window of its own.
    #[arg(long, value_name = "N", default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=8))]
    outputs: u32,
    /// How many physical pixels a logical pixel covers in each direction.
    /// Nested, the host decides; on a monitor the default depends on how
    /// dense its pixels are. This comes before what is decided for the
    /// output, and is not kept.
    /// It need not be a whole number: 1.5 is one too.
    #[arg(long, value_name = "N")]
    scale: Option<Scale>,
    /// The configuration file, as TOML: the cursor, keys and more. What
    /// it leaves out, and everything without one, is as it is built in;
    /// a file that is not there is as none, so that a session can name
    /// where the user's would be before there is one.
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    /// Where what is decided for each output is kept, as TOML: scale,
    /// rate, HDR and where it is among the others. It is read if it is
    /// there and written when something else is decided; without one,
    /// what is decided lasts as long as the compositor runs.
    #[arg(long, value_name = "FILE")]
    settings: Option<PathBuf>,
    /// The name of the Wayland socket in XDG_RUNTIME_DIR. The default is
    /// the first free `wayland-N`; a session that tells others of the
    /// name before the compositor is up chooses it itself.
    #[arg(long, value_name = "NAME")]
    socket: Option<String>,
    /// Stop after this many seconds, whatever happens.
    #[arg(long, value_name = "SECONDS")]
    exit_after: Option<u64>,
}

fn size(value: &str) -> Result<Size, String> {
    let size = value.split_once('x').and_then(|(w, h)| {
        let size = Size::new(w.parse().ok()?, h.parse().ok()?);
        (!size.is_empty()).then_some(size)
    });
    size.ok_or("expected WIDTHxHEIGHT, both above zero".to_owned())
}

impl Args {
    /// What to start with: what the command line says, then what the
    /// configuration says, then what is built in.
    fn options(self) -> Result<Options, String> {
        let args = self;
        let config = match &args.config {
            Some(path) if path.exists() => {
                Config::load(path).map_err(|err| format!("{}: {err}", path.display()))?
            }
            Some(path) => {
                eprintln!(
                    "oriel: {} is not there; what is built in counts",
                    path.display()
                );
                Config::default()
            }
            None => Config::default(),
        };
        let settings = match &args.settings {
            Some(path) => {
                Settings::load(path).map_err(|err| format!("{}: {err}", path.display()))?
            }
            None => Settings::default(),
        };
        Ok(Options {
            backend: args
                .backend
                .unwrap_or_else(|| match std::env::var_os("WAYLAND_DISPLAY") {
                    Some(_) => BackendKind::Nested,
                    None => BackendKind::Drm,
                }),
            size: args.size,
            outputs: args.outputs,
            exit_after: args.exit_after,
            config,
            settings: settings.with_scale(args.scale),
            display: None,
        })
    }
}

fn main() -> std::io::Result<()> {
    let mut args = Args::parse();
    let name = args.socket.take();
    let mut options = match args.options() {
        Ok(options) => options,
        Err(err) => {
            // Nothing is running yet that could go on without it.
            eprintln!("oriel: {err}");
            std::process::exit(2);
        }
    };
    let filter = EnvFilter::try_from_env("ORIEL_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        // Colours only for a terminal, not for the journal.
        .with_ansi(std::io::stderr().is_terminal())
        .init();

    let (listener, socket) = socket::bind(name.as_deref())?;
    tracing::info!("listening on {}", socket.path().display());
    // The socket name on stdout lets scripts pick it up as WAYLAND_DISPLAY.
    println!("{}", socket.name());
    options.display = Some(socket.name().to_string());

    // Everything runs on this thread, in one loop that owns the state.
    event::run(listener, options)
}
