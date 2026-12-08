//! What the example serves besides the sender's management API and signaling endpoint: the page, which uses the
//! receiver package as it is built, and the example's own paths behind the management key, for the folder's files,
//! saved chains and renders.

use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Request, State};
use axum::http::uri::Authority;
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use plughost::HostIdentity;
use plughost_remote_sender::ListedPlugin;
use serde::Serialize;
use serde_json::{Value, json};

use crate::errors;
use crate::folder::{self, Folder, told};
use crate::render::{Renderer, SavedChain};

/// What the example's paths share.
pub struct Example {
    pub folder: Folder,
    pub plugins: Vec<ListedPlugin>,
    pub helper: PathBuf,
    pub host: HostIdentity,
    /// The management key, which the page is given.
    pub key: String,
    /// Whether the page connects only through TURN.
    pub relay: bool,
    /// The example's page.
    pub page: PathBuf,
    /// The receiver package's build.
    pub receiver: PathBuf,
    /// The receiver's zod, which its build imports.
    pub zod: PathBuf,
}

type Shared = Arc<Example>;

fn refused(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

fn not_a_name() -> Response {
    refused(StatusCode::BAD_REQUEST, errors::NOT_A_NAME)
}

/// Refuses a request that names the example other than as localhost or by an IP address. Over plain HTTP a page under
/// any other name could be a hostile site whose name it made point here (DNS rebinding), and its script could read
/// the management key from `/example/config`; over HTTPS the certificate's names keep such a page from connecting.
pub async fn named_locally(request: Request, next: Next) -> Response {
    let local = request
        .headers()
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .is_some_and(is_local_name);
    if local {
        next.run(request).await
    } else {
        refused(StatusCode::MISDIRECTED_REQUEST, errors::NOT_LOCAL_NAME)
    }
}

/// Whether the Host header `host` names localhost or an IP address, with or without a port.
fn is_local_name(host: &str) -> bool {
    host.parse::<Authority>().is_ok_and(|authority| {
        let name = authority.host();
        name == "localhost"
            || name
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
                .is_ok()
    })
}

/// The paths anyone who reaches the example opens: the page and what it loads, and the key it calls the API with.
pub fn page(example: Shared) -> Router {
    Router::new()
        .route("/", get(|State(example): State<Shared>| async move { file(&example.page, "index.html").await }))
        .route("/page/{*path}", get(|State(example): State<Shared>, UrlPath(path): UrlPath<String>| async move {
            file(&example.page, &path).await
        }))
        .route("/receiver/{*path}", get(|State(example): State<Shared>, UrlPath(path): UrlPath<String>| async move {
            file(&example.receiver, &path).await
        }))
        .route("/zod/{*path}", get(|State(example): State<Shared>, UrlPath(path): UrlPath<String>| async move {
            file(&example.zod, &path).await
        }))
        .route("/example/config", get(config))
        .with_state(example)
}

/// The example's own paths, which the sender serves behind its management key.
pub fn api(example: Shared) -> Router {
    Router::new()
        .route("/example/files", get(list))
        .route(
            "/example/files/{name}",
            put(upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/example/chains/{name}", put(save_chain))
        .route("/example/chains/{name}/render", post(render))
        .route("/example/renders/{chain}/{name}", get(download))
        .with_state(example)
}

/// The file at `path` under `root`, typed by its extension.
async fn file(root: &Path, path: &str) -> Response {
    let relative = Path::new(path);
    let plain = relative.components().all(|component| match component {
        Component::Normal(name) => name.to_str().is_some_and(folder::is_name),
        _ => false,
    });
    if !plain {
        return StatusCode::NOT_FOUND.into_response();
    }
    let kind = match relative
        .extension()
        .and_then(|extension| extension.to_str())
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    };
    match tokio::fs::read(root.join(relative)).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, kind)], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn config(State(example): State<Shared>) -> Json<Value> {
    Json(json!({ "key": example.key, "relay": example.relay }))
}

#[derive(Serialize)]
struct Listed {
    files: Vec<String>,
    chains: Vec<ListedChain>,
    renders: Vec<ListedRender>,
}

#[derive(Serialize)]
struct ListedChain {
    name: String,
    /// The chain as it was saved: the confirmation's answer.
    chain: Value,
}

#[derive(Serialize)]
struct ListedRender {
    chain: String,
    files: Vec<String>,
}

async fn list(State(example): State<Shared>) -> Response {
    let listed = tokio::task::spawn_blocking(move || -> std::io::Result<Listed> {
        let files = folder::wav_names(&example.folder.files())?;
        let mut chains = Vec::new();
        for name in folder::folder_names(&example.folder.chains())? {
            let saved = std::fs::read(example.folder.chain(&name).join("chain.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok());
            if let Some(chain) = saved {
                chains.push(ListedChain { name, chain });
            }
        }
        let mut renders = Vec::new();
        for chain in folder::folder_names(&example.folder.renders())? {
            let files = folder::wav_names(&example.folder.renders().join(&chain))?;
            renders.push(ListedRender { chain, files });
        }
        Ok(Listed {
            files,
            chains,
            renders,
        })
    })
    .await;
    match listed {
        Ok(Ok(listed)) => Json(listed).into_response(),
        Ok(Err(error)) => refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            told(errors::NOT_LISTED, &error),
        ),
        Err(error) => refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            told(errors::NOT_LISTED, &error),
        ),
    }
}

/// Puts an uploaded WAV file in the folder, in place of one of the same name.
async fn upload(
    State(example): State<Shared>,
    UrlPath(name): UrlPath<String>,
    body: Bytes,
) -> Response {
    if !folder::is_name(&name) {
        return not_a_name();
    }
    if !folder::is_wav(&name) || hound::WavReader::new(std::io::Cursor::new(&body[..])).is_err() {
        return refused(StatusCode::UNPROCESSABLE_ENTITY, errors::NOT_WAV);
    }
    match tokio::fs::write(example.folder.files().join(&name), &body).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            told(errors::NOT_WRITTEN, &error),
        ),
    }
}

/// Keeps a chain whose slots' states the management API's confirmation stored, as that confirmation answered.
async fn save_chain(
    State(example): State<Shared>,
    UrlPath(name): UrlPath<String>,
    Json(chain): Json<Value>,
) -> Response {
    if !folder::is_name(&name) {
        return not_a_name();
    }
    if let Err(error) = serde_json::from_value::<SavedChain>(chain.clone()) {
        return refused(
            StatusCode::UNPROCESSABLE_ENTITY,
            told(errors::BAD_CHAIN, &error),
        );
    }
    let folder = example.folder.chain(&name);
    let written = match tokio::fs::create_dir_all(&folder).await {
        Ok(()) => tokio::fs::write(folder.join("chain.json"), chain.to_string()).await,
        Err(error) => Err(error),
    };
    match written {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            told(errors::NOT_WRITTEN, &error),
        ),
    }
}

/// Renders every WAV file of the folder through the chain saved as `name`.
async fn render(State(example): State<Shared>, UrlPath(name): UrlPath<String>) -> Response {
    if !folder::is_name(&name) {
        return not_a_name();
    }
    let rendered = tokio::task::spawn_blocking(move || {
        let renderer = Renderer {
            helper: &example.helper,
            host: &example.host,
            plugins: &example.plugins,
        };
        renderer.render(
            &example.folder.chain(&name),
            &example.folder.files(),
            &example.folder.renders().join(&name),
        )
    })
    .await;
    match rendered {
        Ok(Ok(rendered)) => Json(rendered).into_response(),
        Ok(Err(error)) => refused(StatusCode::UNPROCESSABLE_ENTITY, error),
        Err(error) => refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            told(errors::RENDER_STOPPED, &error),
        ),
    }
}

/// A rendered file, to save.
async fn download(
    State(example): State<Shared>,
    UrlPath((chain, name)): UrlPath<(String, String)>,
) -> Response {
    if !folder::is_name(&chain) || !folder::is_name(&name) {
        return not_a_name();
    }
    match tokio::fs::read(example.folder.renders().join(&chain).join(&name)).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, "audio/wav")], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_localhost_and_ip_addresses_are_local_names() {
        for host in [
            "localhost:8480",
            "localhost",
            "127.0.0.1:8480",
            "[::1]:8480",
            "192.168.0.7:8480",
        ] {
            assert!(is_local_name(host), "{host}");
        }
        for host in ["evil.example:8480", "localhost.evil.example", "", "a b"] {
            assert!(!is_local_name(host), "{host}");
        }
    }
}
