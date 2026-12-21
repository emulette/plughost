//! Starts the example: the plugin list, the sender and its server, with the session displays watched on the main
//! thread for as long as the server runs.

use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use axum::Router;
use clap::Parser;
use plughost::HostIdentity;
use plughost_remote_sender::{RemoteSender, SenderConfig, VirtualDisplay};

use crate::app::FolderApp;
use crate::args::Args;
use crate::catalog;
use crate::errors::ExampleError;
use crate::folder::Folder;
use crate::routes::{self, Example};
use crate::tls::{self, TlsListener};

/// This repository's root, where the helper, the test plugins and the receiver package are built.
fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn host() -> HostIdentity {
    HostIdentity::new(
        "plughost remote example",
        "plughost",
        env!("CARGO_PKG_VERSION"),
    )
}

/// How long the blocking work still running at the end, such as a render, is waited for.
const BLOCKING_WORK_ENDING: Duration = Duration::from_secs(2);

/// A management key no one guesses, which the page is given.
fn management_key() -> Result<String, ExampleError> {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|_| ExampleError::Random)?;
    Ok(hex::encode(key))
}

pub fn main() -> ExitCode {
    #[expect(
        clippy::disallowed_methods,
        reason = "the example logs to standard error"
    )]
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    match run(&Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "the example stopped");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &Args) -> Result<(), ExampleError> {
    let repository = repository();
    let receiver = repository.join("packages/plughost-remote-receiver");
    let built = receiver.join("dist/index.js");
    if !built.exists() {
        return Err(ExampleError::NoPage(built));
    }
    let folder = Folder::create(
        &args
            .folder
            .clone()
            .unwrap_or_else(|| repository.join("target/remote-example")),
    )?;
    let helper = args.helper.clone().unwrap_or_else(|| {
        repository.join("target/helper/PlughostHelper.app/Contents/MacOS/plughost-helper")
    });
    // Made first, on the main thread, and kept until the end: the sender takes it for a session display.
    let virtual_display = if args.virtual_display {
        Some(VirtualDisplay::new().map_err(ExampleError::Display)?)
    } else {
        None
    };
    // The certificate and the address fail before the plugin scan, which may take minutes.
    let tls = match (&args.cert, &args.key) {
        (Some(cert), Some(key)) => Some(tls::acceptor(cert, key)?),
        _ => None,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(ExampleError::Runtime)?;
    let listen = args.listen;
    if tls.is_none() && !listen.ip().is_loopback() {
        return Err(ExampleError::NotSecure(listen.to_string()));
    }
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind(listen))
        .map_err(|error| ExampleError::Listen(listen.to_string(), error))?;
    let mut plugin_folders = args.plugin_folders.clone();
    plugin_folders.push(repository.join("target/remote-example-plugins"));
    let plugins = catalog::plugins(
        &helper,
        &folder.scan_cache(),
        &host(),
        &plugin_folders,
        !args.no_installed,
        args.rescan,
    )?;
    let key = management_key()?;

    let mut config = SenderConfig::new(
        helper.clone(),
        host(),
        key.clone(),
        plugins.clone(),
        folder.files(),
    );
    config.ice = args.ice();
    config.bind = args.bind;
    config.displays.clone_from(&args.displays);
    if let Some(display) = &virtual_display {
        config.displays.push(display.id());
    }
    let sender = RemoteSender::new(
        config,
        Arc::new(FolderApp {
            folder: folder.clone(),
        }),
    )
    .map_err(ExampleError::Sender)?;
    let example = Arc::new(Example {
        folder,
        plugins,
        helper,
        host: host(),
        key,
        relay: args.relay,
        page: Path::new(env!("CARGO_MANIFEST_DIR")).join("page"),
        receiver: receiver.join("dist"),
        zod: receiver.join("node_modules/zod"),
    });
    let mut routes = routes::page(Arc::clone(&example))
        .merge(sender.management(routes::api(example)))
        .merge(sender.signaling());
    if tls.is_none() {
        routes = routes.layer(axum::middleware::from_fn(routes::named_locally));
    }
    let scheme = if tls.is_some() { "https" } else { "http" };
    tracing::info!("open {scheme}://{} in a browser", shown(listen));

    let stopped = Arc::new(AtomicBool::new(false));
    let server = {
        let stopped = Arc::clone(&stopped);
        thread::Builder::new()
            .name("server".to_owned())
            .spawn({
                let sender = sender.clone();
                move || {
                    let served = runtime.block_on(serve(listener, tls, routes, sender));
                    // A render still running would otherwise hold the example open after Ctrl-C.
                    runtime.shutdown_timeout(BLOCKING_WORK_ENDING);
                    stopped.store(true, Ordering::Relaxed);
                    served
                }
            })
            .map_err(ExampleError::ServerThread)?
    };
    sender
        .watch_displays(|| stopped.load(Ordering::Relaxed))
        .map_err(ExampleError::Sender)?;
    drop(virtual_display);
    match server.join() {
        Ok(served) => served.map_err(ExampleError::ServerEnded),
        Err(_) => Err(ExampleError::ServerPanicked),
    }
}

/// The address to open: localhost for the loopback and unspecified addresses, which the page needs as a secure
/// context over plain HTTP.
fn shown(listen: SocketAddr) -> String {
    if listen.ip().is_loopback() || listen.ip().is_unspecified() {
        format!("localhost:{}", listen.port())
    } else {
        listen.to_string()
    }
}

/// Serves until the server fails or Ctrl-C, meanwhile ending the sessions no one did anything in for the idle limit,
/// and at the end every session, which tells its viewers the example stopped.
async fn serve(
    listener: tokio::net::TcpListener,
    tls: Option<tokio_rustls::TlsAcceptor>,
    routes: Router,
    sender: RemoteSender,
) -> std::io::Result<()> {
    let sweeping = sender.clone();
    let sweep = tokio::spawn(async move { sweeping.sweep().await });
    let served = tokio::select! {
        served = async {
            match tls {
                Some(acceptor) => axum::serve(TlsListener::new(listener, acceptor)?, routes).await,
                None => axum::serve(listener, routes).await,
            }
        } => served,
        _ = tokio::signal::ctrl_c() => Ok(()),
    };
    sweep.abort();
    sender.close_all().await;
    tracing::info!("stopped");
    served
}
