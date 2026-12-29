#![recursion_limit = "256"]

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::Context;
use clap::Parser;
use sdrmm_engine::Engine;
use sdrmm_server::{Config, ServerOptions, serve, tls::Tls};

mod phone;
mod sign_in;
mod token;

#[derive(Parser, Debug)]
#[command(name = "sdrmm", version, about = "Software-defined radio server")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    /// Listen address
    #[arg(long, default_value = "127.0.0.1:8080")]
    bind: SocketAddr,
    /// Allow a separate dev frontend origin
    #[arg(long)]
    dev_cors: bool,
    /// SQLite database
    #[arg(long)]
    db: Option<PathBuf>,
    /// Recordings directory
    #[arg(long)]
    recordings_dir: Option<PathBuf>,
    /// WASM plugins directory
    #[arg(long, overrides_with = "plugins_dir")]
    plugins_dir: Option<PathBuf>,
    /// Replay speed of recordings, 1 is real time
    #[arg(long, hide = true, default_value_t = 1.0, value_parser = parse_playback_speed)]
    playback_speed: f64,
    /// Shared bearer token
    #[arg(long, env = "SDRMM_TOKEN", hide_env_values = true)]
    token: Option<String>,
    /// Run a network bind open, for a trusted LAN only
    #[arg(long, env = "SDRMM_NO_AUTH", value_parser = clap::builder::BoolishValueParser::new())]
    no_auth: bool,
    /// PEM certificate chain, with --tls-key
    #[arg(long, requires = "tls_key", conflicts_with = "tls_self_signed")]
    tls_cert: Option<PathBuf>,
    /// PEM private key, with --tls-cert
    #[arg(long, requires = "tls_cert", conflicts_with = "tls_self_signed")]
    tls_key: Option<PathBuf>,
    /// Serve HTTPS with a managed self-signed certificate
    #[arg(long)]
    tls_self_signed: bool,
    /// Extra names the self-signed certificate covers
    #[arg(
        long = "tls-name",
        env = "SDRMM_TLS_NAMES",
        value_delimiter = ',',
        conflicts_with = "tls_cert"
    )]
    tls_names: Vec<String>,
    /// Plain HTTP on a network bind, for a proxy in front
    #[arg(
        long,
        env = "SDRMM_NO_TLS",
        value_parser = clap::builder::BoolishValueParser::new(),
        conflicts_with_all = ["tls_cert", "tls_self_signed", "tls_names"]
    )]
    no_tls: bool,
    #[command(flatten)]
    sign_in: sign_in::SignInArgs,
    /// Print diagnostics and exit
    #[arg(long)]
    doctor: bool,
    /// Probe sample rates and exit
    #[arg(long)]
    doctor_rates: bool,
}

#[derive(clap::Subcommand, Debug)]
enum Command {
    #[command(about = "Show a QR code that pairs a phone")]
    Phone(phone::PhoneArgs),
    #[command(about = "Stream one radio flat out and count lost samples")]
    DeviceBench(DeviceBenchArgs),
}

#[derive(clap::Args, Debug)]
struct DeviceBenchArgs {
    /// The radio, as `backend:key` like the doctor lists it.
    device: String,
    /// How long to stream
    #[arg(long, default_value_t = 10.0)]
    seconds: f64,
}

impl Args {
    fn subcommand(&mut self) -> Option<Command> {
        let mut command = self.command.take()?;
        match &mut command {
            Command::Phone(phone) => phone.db = phone.db.take().or_else(|| self.db.take()),
            Command::DeviceBench(_) => {}
        }
        Some(command)
    }
}

fn resolve_db_path(cli: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let path = match cli {
        Some(path) => path,
        None => dirs::data_dir()
            .context("no platform data directory; pass --db")?
            .join("sdrmm")
            .join("sdrmm.db"),
    };
    std::path::absolute(&path).with_context(|| format!("cannot resolve {}", path.display()))
}

fn resolve_tls(args: &Args, db_path: &Path) -> anyhow::Result<Option<Tls>> {
    match (&args.tls_cert, &args.tls_key) {
        (Some(cert), Some(key)) => Ok(Some(Tls::Files {
            cert: cert.clone(),
            key: key.clone(),
        })),
        (None, None) if self_signs(args) => {
            let dir = db_path
                .parent()
                .context("no directory to keep the self-signed certificate in")?;
            Ok(Some(Tls::SelfSigned {
                dir: dir.to_path_buf(),
                names: args.tls_names.clone(),
            }))
        }
        (None, None) => Ok(None),
        _ => anyhow::bail!("--tls-cert and --tls-key must be given together"),
    }
}

/// Loopback is a secure context in every browser without a certificate. Any other address is
/// not, so it gets HTTPS unless `--no-tls` leaves that to a proxy in front.
fn self_signs(args: &Args) -> bool {
    !args.no_tls
        && (args.tls_self_signed || !args.tls_names.is_empty() || !args.bind.ip().is_loopback())
}

fn device_bench(bench: &DeviceBenchArgs, plugins_dir: &Path, db_path: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        bench.seconds.is_finite() && bench.seconds > 0.0,
        "--seconds must be a positive number"
    );
    let registry = sdrmm_engine::registry(
        None,
        1.0,
        sdrmm_engine::DevicePlugins::load(plugins_dir),
        db_path.parent(),
    );
    let report = sdrmm_engine::bench::bench_device(
        &registry,
        &bench.device,
        std::time::Duration::try_from_secs_f64(bench.seconds).context("--seconds is too long")?,
    )
    .with_context(|| format!("cannot bench {}", bench.device))?;
    print!("{}", report.render());
    anyhow::ensure!(report.failure.is_none(), "the radio failed while streaming");
    Ok(())
}

fn parse_playback_speed(raw: &str) -> Result<f64, String> {
    let speed: f64 = raw
        .parse()
        .map_err(|_| format!("`{raw}` is not a number"))?;
    if !speed.is_finite() || speed < 1.0 {
        return Err("playback speed must be finite and at least real time (1.0)".to_string());
    }
    Ok(speed)
}

fn resolve_recordings_dir(cli: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    resolve_data_dir(cli, "recordings", "--recordings-dir")
}

fn resolve_plugins_dir(cli: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    resolve_data_dir(cli, "plugins", "--plugins-dir")
}

fn resolve_data_dir(cli: Option<PathBuf>, name: &str, flag: &str) -> anyhow::Result<PathBuf> {
    let path = match cli {
        Some(path) => path,
        None => dirs::data_dir()
            .with_context(|| format!("no platform data directory; pass {flag}"))?
            .join("sdrmm")
            .join(name),
    };
    std::path::absolute(&path).with_context(|| format!("cannot resolve {}", path.display()))
}

fn main() -> ExitCode {
    #[cfg(feature = "soapy")]
    sdrmm_device_soapy::enable_isolated_probes();

    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Makes `dir` for its owner alone, and leaves one that exists as it is.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

fn run(mut args: Args) -> anyhow::Result<()> {
    match args.subcommand() {
        Some(Command::Phone(phone)) => return phone::run(phone),
        Some(Command::DeviceBench(bench)) => {
            return device_bench(
                &bench,
                &resolve_plugins_dir(args.plugins_dir.take())?,
                &resolve_db_path(args.db.take())?,
            );
        }
        None => {}
    }
    sdrmm_server::diagnostics::install_tracing()?;
    sdrmm_channels::builtin::install();
    sdrmm_array::builtin::install();
    let db_path = resolve_db_path(args.db.take())?;
    let recordings_dir = resolve_recordings_dir(args.recordings_dir.take())?;
    let plugins_dir = resolve_plugins_dir(args.plugins_dir.take())?;
    if args.doctor {
        print!(
            "{}",
            sdrmm_server::doctor::render(&sdrmm_server::doctor::collect(
                Some(&db_path),
                Some(&recordings_dir),
                Some(&plugins_dir),
            ))
        );
        return Ok(());
    }
    if args.doctor_rates {
        let registry = sdrmm_engine::registry(
            None,
            1.0,
            sdrmm_engine::DevicePlugins::load(&plugins_dir),
            db_path.parent(),
        );
        print!(
            "{}",
            sdrmm_server::doctor::render(&sdrmm_server::doctor::rate_report(&registry))
        );
        return Ok(());
    }
    let tls = resolve_tls(&args, &db_path)?;
    if let Some(parent) = db_path.parent() {
        create_private_dir(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let data_dir = db_path.parent().unwrap_or(Path::new("."));
    let token = token::resolve(
        args.bind,
        args.token.take(),
        args.no_auth,
        tls.is_some(),
        data_dir,
    )?;
    let engine = Engine::with_registry(
        sdrmm_engine::registry(
            Some(recordings_dir.clone()),
            args.playback_speed,
            sdrmm_engine::DevicePlugins::load(&plugins_dir),
            Some(data_dir),
        ),
        Some(recordings_dir),
    );
    let reopen = std::sync::Arc::downgrade(&engine);
    let _plugins = sdrmm_plugins::PluginWatcher::start(&plugins_dir, move |replaced| {
        if let Some(engine) = reopen.upgrade() {
            engine.plugins_reloaded(replaced);
        }
    })
    .map_err(|error| tracing::error!(%error, "plugins are off"))
    .ok();
    let config = Config {
        bind: args.bind,
        db_path: Some(db_path),
        tls,
        options: ServerOptions {
            dev_cors: args.dev_cors,
            token,
            oidc: std::mem::take(&mut args.sign_in).options()?,
            shell: None,
        },
    };
    serve_until_stopped(config, &engine)
}

#[tokio::main]
async fn serve_until_stopped(
    config: Config,
    engine: &std::sync::Arc<Engine>,
) -> anyhow::Result<()> {
    let handle = serve(config, engine.clone())
        .await
        .context("failed to start server")?;
    tracing::info!(url = %format!("{}://{}", handle.scheme, handle.local_addr), "SDRmm ready");

    let stopper = handle.stopper();
    let mut served = Box::pin(handle.join());
    let ended = tokio::select! {
        res = &mut served => res.context("server task failed"),
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("shutting down");
            Ok(())
        }
        () = terminated() => {
            tracing::info!("terminated, shutting down");
            Ok(())
        }
    };
    stopper.stop().await;
    drop(served);
    engine.shutdown();
    ended
}

#[cfg(unix)]
async fn terminated() {
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut term) => {
            term.recv().await;
        }
        Err(error) => {
            tracing::warn!(%error, "cannot watch for SIGTERM, radios may be left streaming");
            std::future::pending::<()>().await;
        }
    }
}

#[cfg(not(unix))]
async fn terminated() {
    std::future::pending::<()>().await;
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_new_data_directory_is_for_its_owner_alone() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("dir");
        let made = dir.path().join("a/sdrmm");
        create_private_dir(&made).expect("create");
        create_private_dir(&made).expect("again");
        let mode = std::fs::metadata(&made).expect("made").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn default_db_path_is_absolute_and_in_the_data_dir() {
        let path = resolve_db_path(None).expect("resolve");
        assert!(path.is_absolute(), "{}", path.display());
        assert!(
            path.ends_with("sdrmm/sdrmm.db"),
            "unexpected default {}",
            path.display()
        );
    }

    #[test]
    fn db_flag_overrides_and_is_made_absolute() {
        let path = resolve_db_path(Some(PathBuf::from("custom.db"))).expect("resolve");
        assert!(path.is_absolute(), "{}", path.display());
        assert!(path.ends_with("custom.db"), "{}", path.display());

        let explicit = std::env::temp_dir().join("elsewhere").join("x.db");
        let path = resolve_db_path(Some(explicit.clone())).expect("resolve");
        assert_eq!(path, explicit);
    }

    #[test]
    fn default_recordings_dir_is_absolute_and_in_the_data_dir() {
        let path = resolve_recordings_dir(None).expect("resolve");
        assert!(path.is_absolute(), "{}", path.display());
        assert!(
            path.ends_with("sdrmm/recordings"),
            "unexpected default {}",
            path.display()
        );
    }

    #[test]
    fn a_later_plugins_dir_replaces_the_one_the_image_sets() {
        let image = ["sdrmm", "--plugins-dir", "/data/plugins"];
        let args = Args::try_parse_from(image.into_iter().chain(["--plugins-dir", "/mine"]))
            .expect("parse");
        assert_eq!(args.plugins_dir, Some(PathBuf::from("/mine")));
    }

    #[test]
    fn playback_speed_accepts_real_time_and_faster() {
        assert_eq!(parse_playback_speed("1").expect("parse"), 1.0);
        assert_eq!(parse_playback_speed("20.5").expect("parse"), 20.5);
    }

    #[test]
    fn playback_speed_rejects_slower_than_real_time_and_nonsense() {
        for raw in ["0.5", "0", "-2", "inf", "nan", "fast"] {
            assert!(parse_playback_speed(raw).is_err(), "accepted {raw}");
        }
    }

    #[test]
    fn every_flag_says_what_it_does() {
        Args::command().help_expected(true).debug_assert();
    }

    #[test]
    fn playback_speed_defaults_to_real_time() {
        let args = Args::parse_from(["sdrmm"]);
        assert_eq!(args.playback_speed, 1.0);
    }

    #[test]
    fn loopback_stays_on_plain_http() {
        let args = Args::parse_from(["sdrmm"]);
        assert_eq!(
            resolve_tls(&args, Path::new("/data/sdrmm.db")).expect("resolve"),
            None
        );
    }

    #[test]
    fn a_network_bind_serves_https_with_a_self_signed_certificate() {
        let args = Args::parse_from(["sdrmm", "--bind", "0.0.0.0:8080"]);
        assert_eq!(
            resolve_tls(&args, Path::new("/data/sdrmm.db")).expect("resolve"),
            Some(Tls::SelfSigned {
                dir: PathBuf::from("/data"),
                names: Vec::new(),
            })
        );
    }

    #[test]
    fn no_tls_leaves_a_network_bind_on_plain_http() {
        let args = Args::parse_from(["sdrmm", "--bind", "0.0.0.0:8080", "--no-tls"]);
        assert_eq!(
            resolve_tls(&args, Path::new("/data/sdrmm.db")).expect("resolve"),
            None
        );
    }

    #[test]
    fn no_tls_contradicts_every_way_of_asking_for_a_certificate() {
        for asked in [
            vec!["sdrmm", "--no-tls", "--tls-self-signed"],
            vec!["sdrmm", "--no-tls", "--tls-name", "radio.example"],
            vec![
                "sdrmm",
                "--no-tls",
                "--tls-cert",
                "a.pem",
                "--tls-key",
                "a.key",
            ],
        ] {
            assert!(Args::try_parse_from(&asked).is_err(), "accepted {asked:?}");
        }
    }

    #[test]
    fn a_certificate_pair_is_taken_as_given() {
        let args = Args::parse_from(["sdrmm", "--tls-cert", "a.pem", "--tls-key", "a.key"]);
        assert_eq!(
            resolve_tls(&args, Path::new("/data/sdrmm.db")).expect("resolve"),
            Some(Tls::Files {
                cert: PathBuf::from("a.pem"),
                key: PathBuf::from("a.key"),
            })
        );
    }

    #[test]
    fn self_signed_material_is_kept_beside_the_database() {
        let args = Args::parse_from(["sdrmm", "--tls-self-signed"]);
        assert_eq!(
            resolve_tls(&args, Path::new("/data/sdrmm.db")).expect("resolve"),
            Some(Tls::SelfSigned {
                dir: PathBuf::from("/data"),
                names: Vec::new(),
            })
        );
    }

    #[test]
    fn the_names_a_self_signed_certificate_must_cover_are_carried_through() {
        let args = Args::parse_from([
            "sdrmm",
            "--tls-self-signed",
            "--tls-name",
            "radio.example,192.0.2.10",
            "--tls-name",
            "nas.local",
        ]);
        assert_eq!(
            resolve_tls(&args, Path::new("/data/sdrmm.db")).expect("resolve"),
            Some(Tls::SelfSigned {
                dir: PathBuf::from("/data"),
                names: vec![
                    "radio.example".to_owned(),
                    "192.0.2.10".to_owned(),
                    "nas.local".to_owned(),
                ],
            })
        );
    }

    #[test]
    fn a_name_asks_for_a_self_signed_certificate() {
        let args = Args::parse_from(["sdrmm", "--tls-name", "radio.example"]);
        assert_eq!(
            resolve_tls(&args, Path::new("/data/sdrmm.db")).expect("resolve"),
            Some(Tls::SelfSigned {
                dir: PathBuf::from("/data"),
                names: vec!["radio.example".to_owned()],
            })
        );
        assert!(
            Args::try_parse_from([
                "sdrmm",
                "--tls-name",
                "radio.example",
                "--tls-cert",
                "a.pem",
                "--tls-key",
                "a.key",
            ])
            .is_err(),
            "a name was accepted beside a certificate that already has its own"
        );
    }

    #[test]
    fn half_a_certificate_pair_is_rejected() {
        for half in [
            vec!["sdrmm", "--tls-cert", "a.pem"],
            vec!["sdrmm", "--tls-key", "a.key"],
        ] {
            assert!(Args::try_parse_from(&half).is_err(), "accepted {half:?}");
        }
    }

    #[test]
    fn a_certificate_and_a_self_signed_one_cannot_both_be_asked_for() {
        assert!(
            Args::try_parse_from([
                "sdrmm",
                "--tls-self-signed",
                "--tls-cert",
                "a.pem",
                "--tls-key",
                "a.key",
            ])
            .is_err()
        );
    }

    #[test]
    fn the_bind_default_stays_on_this_machine() {
        let args = Args::parse_from(["sdrmm"]);
        assert_eq!(
            args.bind,
            "127.0.0.1:8080".parse::<SocketAddr>().expect("addr")
        );
    }

    #[test]
    fn no_auth_is_off_by_default() {
        assert!(!Args::parse_from(["sdrmm"]).no_auth);
        assert!(Args::parse_from(["sdrmm", "--no-auth"]).no_auth);
    }

    #[test]
    fn the_server_flags_still_parse_without_a_subcommand() {
        let args = Args::try_parse_from(["sdrmm", "--bind", "127.0.0.1:1"]).expect("parse");
        assert!(args.command.is_none());
        assert_eq!(
            args.bind,
            "127.0.0.1:1".parse::<SocketAddr>().expect("addr")
        );
    }

    #[test]
    fn phone_parses_its_flags() {
        let args = Args::try_parse_from(["sdrmm", "phone", "--db", "x", "--name", "y", "--plain"])
            .expect("parse");
        let Some(Command::Phone(phone)) = args.command else {
            panic!("no phone command");
        };
        assert_eq!(phone.db, Some(PathBuf::from("x")));
        assert_eq!(phone.name.as_deref(), Some("y"));
        assert!(phone.plain);
        let bare = Args::try_parse_from(["sdrmm", "phone"]).expect("parse");
        let Some(Command::Phone(bare)) = bare.command else {
            panic!("no phone command");
        };
        assert_eq!((bare.db, bare.name, bare.plain), (None, None, false));
    }

    fn phone_db(args: &mut Args) -> Option<PathBuf> {
        match args.subcommand() {
            Some(Command::Phone(phone)) => phone.db,
            _ => None,
        }
    }

    #[test]
    fn phone_reads_the_server_db_flag() {
        let mut args = Args::try_parse_from(["sdrmm", "--db", "x", "phone"]).expect("parse");
        assert_eq!(phone_db(&mut args), Some(PathBuf::from("x")));
        let mut own =
            Args::try_parse_from(["sdrmm", "--db", "x", "phone", "--db", "y"]).expect("parse");
        assert_eq!(phone_db(&mut own), Some(PathBuf::from("y")));
        let mut server = Args::try_parse_from(["sdrmm", "--db", "x"]).expect("parse");
        assert!(server.subcommand().is_none());
        assert_eq!(server.db, Some(PathBuf::from("x")));
    }

    #[test]
    fn routing_flags_are_gone() {
        for flag in [
            "--routing-key",
            "--routing-url",
            "--routing-backend",
            "--remote-app",
        ] {
            assert!(
                Args::try_parse_from(["sdrmm", flag, "x"]).is_err(),
                "accepted {flag}"
            );
        }
        assert!(Args::try_parse_from(["sdrmm", "pair"]).is_err());
    }

    #[test]
    fn recordings_dir_flag_overrides_and_is_made_absolute() {
        let path = resolve_recordings_dir(Some(PathBuf::from("recs"))).expect("resolve");
        assert!(path.is_absolute(), "{}", path.display());
        assert!(path.ends_with("recs"), "{}", path.display());

        let explicit = std::env::temp_dir().join("elsewhere").join("recs");
        let path = resolve_recordings_dir(Some(explicit.clone())).expect("resolve");
        assert_eq!(path, explicit);
    }
}
