#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex},
};

use anyhow::Result;
use sdrmm_engine::Engine;
use sdrmm_plugins::PluginWatcher;
use url::Url;

use crate::exit::Exit;

mod browser;
mod dialog;
mod exit;
mod instance;
mod newer_db;
mod paths;
mod port;
mod reveal;
#[expect(
    clippy::transmute_ptr_to_ptr,
    reason = "the cef wrap macros transmute their callbacks"
)]
mod shell;
mod update;

fn main() -> ExitCode {
    #[cfg(feature = "soapy")]
    sdrmm_device_soapy::enable_isolated_probes();

    if let Err(error) = sdrmm_server::diagnostics::install_tracing() {
        eprintln!("logging is off: {error}");
    }
    let exit = run().unwrap_or_else(|error| {
        tracing::error!("{error:#}");
        dialog::fail(&format!("{error:#}"));
        Exit::Failed
    });
    exit.finish()
}

fn run() -> Result<Exit> {
    sdrmm_channels::builtin::install();
    sdrmm_array::builtin::install();
    let _library = shell::load()?;
    let data_dir = paths::data_dir()?;
    std::fs::create_dir_all(&data_dir)?;
    let Some(instance) = instance::claim(&data_dir, instance::PATIENCE)? else {
        shell::raise_running(&paths::cache_dir()?)?;
        return Ok(Exit::Quit);
    };
    let db = data_dir.join("sdrmm.db");
    if let Err(error @ sdrmm_server::StoreError::NewerSchema { .. }) =
        sdrmm_server::Store::check_schema(&db)
    {
        return Ok(newer_db::ask(&db, &error));
    }
    let runtime = tokio::runtime::Runtime::new()?;
    let recordings = data_dir.join("recordings");
    let registry = sdrmm_engine::registry(
        Some(recordings.clone()),
        1.0,
        sdrmm_engine::DevicePlugins::load(&data_dir.join("plugins")),
        Some(&data_dir),
    );
    let engine = Engine::with_registry(registry, Some(recordings));
    let _plugins = watch_plugins(&data_dir, &engine);
    let (url, stopper) =
        runtime.block_on(serve(db, Arc::clone(&engine), &data_dir.join("port")))?;
    update::spawn(runtime.handle());
    let start = shell::Start {
        url,
        runtime: runtime.handle().clone(),
    };
    let shown = shell::run(start, &paths::cache_dir()?, &instance);
    runtime.block_on(stopper.stop());
    engine.shutdown();
    update::install_downloaded();
    shown?;
    Ok(Exit::requested())
}

fn watch_plugins(data_dir: &Path, engine: &Arc<Engine>) -> Option<Mutex<PluginWatcher>> {
    let reopen = Arc::downgrade(engine);
    match PluginWatcher::start(&data_dir.join("plugins"), move |replaced| {
        if let Some(engine) = reopen.upgrade() {
            engine.plugins_reloaded(replaced);
        }
    }) {
        Ok(watcher) => Some(Mutex::new(watcher)),
        Err(error) => {
            tracing::error!(%error, "plugins are off");
            None
        }
    }
}

async fn serve(
    db: PathBuf,
    engine: Arc<Engine>,
    port_file: &Path,
) -> Result<(Url, sdrmm_server::Stopper)> {
    let config = sdrmm_server::Config {
        bind: SocketAddr::from((Ipv4Addr::LOCALHOST, port::pick(port_file))),
        db_path: Some(db),
        tls: None,
        options: sdrmm_server::ServerOptions {
            shell: Some(Arc::new(reveal::Shell)),
            ..sdrmm_server::ServerOptions::default()
        },
    };
    let handle = sdrmm_server::serve(config, engine).await?;
    port::remember(port_file, handle.local_addr.port());
    let url = Url::parse(&format!("http://{}", handle.local_addr))?;
    let stopper = handle.stopper();
    tokio::spawn(async move {
        if let Err(error) = handle.join().await {
            tracing::error!(%error, "embedded server exited");
            dialog::tell(format!("Server stopped: {error}")).await;
        }
    });
    Ok((url, stopper))
}
