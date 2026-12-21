//! The two things a sender serves, which the application binds where it wants:
//!
//! - The management API, which only the application's own server calls, with the management key as a bearer token:
//!   the plugins sessions may load, the session displays, the permissions macOS gives, sessions, a session's chain
//!   (its slots, stereo start and slots turned off), shown editor, the confirmation that stores the chain's states,
//!   and a viewer's session token with its ICE servers. The application adds its own paths, which take the same key.
//! - The signaling endpoint viewers post their WebRTC offer to, with a session token as a bearer token, which admits
//!   that one offer. The viewer's page may be on another name, so the endpoint answers the configured origins across
//!   origins.

use std::time::Duration;

use axum::extract::{FromRequest, FromRequestParts, Path, Request, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use plughost::remote::Rect;
use plughost::{FailureKind, Layout, PluginId};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tower_http::cors::CorsLayer;

use crate::api::{
    ChainBody, ConfirmedBody, DisplaysBody, OpenedBody, PluginsBody, ProblemBody, ProblemCode,
    RefusedBody, SessionBody, SessionsBody, SlotBody, StoredBody,
};
use crate::app::{Problem, ProblemKind};
use crate::connection::Description;
use crate::errors::{self, ChangeError, OpenError, SignalError};
use crate::protocol::Ending;
use crate::remote_sender::RemoteSender;
use crate::session::{RemoteSession, Slot, View};

/// What a missing state or plugin answers when a session opens.
const ABSENT_AT_OPEN: StatusCode = StatusCode::NOT_FOUND;
/// What it answers on a session's paths, where 404 means the session has ended.
const ABSENT_IN_SESSION: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

type Shared = State<RemoteSender>;

fn problem(status: StatusCode, message: &str) -> Response {
    (status, Json(ProblemBody::new(message))).into_response()
}

/// A JSON body, refused as a problem: 400 for JSON that does not parse, 415 without `Content-Type:
/// application/json`, 422 for a missing, unknown or mistyped field.
struct Body<T>(T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(request, state)
            .await
            .map(|Json(body)| Self(body))
            .map_err(|refused| problem(refused.status(), &refused.body_text()))
    }
}

/// A path's numbers, refused as a problem: 400 for one that is not a number.
struct Numbers<T>(T);

impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for Numbers<T> {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Path::<T>::from_request_parts(parts, state)
            .await
            .map(|Path(numbers)| Self(numbers))
            .map_err(|refused| problem(refused.status(), &refused.body_text()))
    }
}

/// The answer to a session that did not start: the problem, with the code the application tells it by.
fn not_started(status: StatusCode, message: &str) -> Response {
    let body = ProblemBody {
        code: Some(ProblemCode::StartFailed),
        ..ProblemBody::new(message)
    };
    (status, Json(body)).into_response()
}

/// The answer to what the application could not do; what is not there answers `absent`.
fn app_problem(failed: &Problem, absent: StatusCode) -> Response {
    let status = match failed.kind {
        ProblemKind::Missing => absent,
        ProblemKind::Taken => StatusCode::CONFLICT,
        ProblemKind::Invalid => StatusCode::BAD_REQUEST,
        ProblemKind::Unprocessable => StatusCode::UNPROCESSABLE_ENTITY,
        ProblemKind::Unavailable => StatusCode::BAD_GATEWAY,
        ProblemKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    };
    problem(status, &failed.message)
}

/// On a session's paths, the application's own included, what is not there answers 422: 404 means the session ended.
impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        app_problem(&self, ABSENT_IN_SESSION)
    }
}

/// The bearer token a request carries.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
}

/// Lets a management request through only with the management key as its bearer token.
async fn authorize(State(sender): Shared, request: Request, next: Next) -> Response {
    let admitted = bearer(request.headers()).is_some_and(|key| sender.admits(key));
    if admitted {
        next.run(request).await
    } else {
        problem(StatusCode::UNAUTHORIZED, errors::UNAUTHORIZED)
    }
}

async fn list_plugins(State(sender): Shared) -> Response {
    Json(PluginsBody {
        plugins: &sender.config().plugins,
    })
    .into_response()
}

async fn list_displays(State(sender): Shared) -> Json<DisplaysBody> {
    Json(DisplaysBody {
        displays: sender.displays(),
    })
}

async fn permissions(State(sender): Shared) -> Response {
    Json(sender.preflight()).into_response()
}

/// A plugin to load into a slot.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct ChainPlugin {
    #[cfg_attr(test, schemars(schema_with = "crate::schema::plugin_id"))]
    plugin: PluginId,
    /// Where the state it starts in is, as the application names it; its own initial state without one.
    state: Option<Value>,
}

/// A slot of the chain a session opens with.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenSlot {
    #[serde(flatten)]
    plugin: ChainPlugin,
    /// Whether it starts off.
    bypass: bool,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct OpenChain {
    /// The plugins the session starts with, in order.
    slots: Vec<OpenSlot>,
    /// The slot whose plugin turns a mono chain stereo, counted from 0.
    stereo_from: Option<usize>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct OpenSession {
    chain: OpenChain,
    /// What the application's preview is opened with.
    #[serde(flatten)]
    preview: Map<String, Value>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct SetStereoFrom {
    slot: Option<usize>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct SetBypass {
    bypass: bool,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct InsertSlot {
    /// Where the plugin goes; the chain's length appends it.
    slot: usize,
    #[serde(flatten)]
    plugin: ChainPlugin,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveSlot {
    to: usize,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct ShowEditor {
    slot: usize,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct Confirm {
    /// Where each slot's state goes, in slot order, as the application names it.
    states: Vec<Value>,
}

/// The chain as the management API tells it: each slot's plugin, whether it is off and the main input and output it
/// is prepared with (none while the chain is not prepared), the shown editor or that none is, whether the preview runs,
/// the stereo start, and what a plugin refused when the chain could not be prepared for the preview.
pub fn chain(view: &View) -> ChainBody {
    let plugins = view
        .plugins
        .iter()
        .enumerate()
        .map(|(slot, plugin)| {
            let input = view
                .layout
                .as_ref()
                .and_then(|layout| layout.input_of(slot))
                .map(Layout::name);
            let output = view
                .layout
                .as_ref()
                .and_then(|layout| layout.outputs.get(slot))
                .map(|layout| layout.name());
            SlotBody {
                plugin: plugin.id.clone(),
                name: plugin.title.clone(),
                bypass: plugin.bypass,
                input,
                output,
            }
        })
        .collect();
    ChainBody {
        plugins,
        shown: view.shown,
        no_editor: view.no_editor,
        audio: view.audio,
        stereo_from: view.stereo_from,
        refused: view.refused.map(|refusal| RefusedBody {
            slot: refusal.slot,
            input: refusal.input.name(),
            output: refusal.output.name(),
        }),
    }
}

/// The answer to a chain that was not changed or saved. A refused layout names the slot, counted from 0, and the
/// main input and output it refused.
pub fn change_problem(session: u64, error: &ChangeError) -> Response {
    tracing::warn!(session, %error, "{}", errors::CHAIN_NOT_CHANGED);
    let status = match error {
        ChangeError::Ended => StatusCode::NOT_FOUND,
        ChangeError::Full => StatusCode::CONFLICT,
        ChangeError::Layout(refusal, _) => {
            let body = ProblemBody {
                slot: Some(refusal.slot),
                input: Some(refusal.input.name()),
                output: Some(refusal.output.name()),
                ..ProblemBody::new(&error.to_string())
            };
            return (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response();
        }
        ChangeError::Channels(_) => StatusCode::UNPROCESSABLE_ENTITY,
        ChangeError::NoSlot => StatusCode::BAD_REQUEST,
        ChangeError::Thread(_) => StatusCode::INTERNAL_SERVER_ERROR,
        ChangeError::Audio => StatusCode::UNPROCESSABLE_ENTITY,
        ChangeError::Plugin(error) if error.kind() == FailureKind::InvalidInput => {
            StatusCode::BAD_REQUEST
        }
        ChangeError::Plugin(_) => StatusCode::BAD_GATEWAY,
    };
    problem(status, &error.to_string())
}

/// The answer to a session that did not open.
fn not_opened(error: &OpenError) -> Response {
    match error {
        OpenError::ChainSize | OpenError::NoSlot => {
            problem(StatusCode::BAD_REQUEST, &error.to_string())
        }
        OpenError::NoDisplays | OpenError::NoRoom => {
            problem(StatusCode::CONFLICT, &error.to_string())
        }
        OpenError::Start(_) => not_started(StatusCode::BAD_GATEWAY, &error.to_string()),
        OpenError::Stopped => not_started(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string()),
    }
}

/// The answer to a token not given or an offer not answered.
fn not_signaled(error: &SignalError) -> Response {
    let status = match error {
        SignalError::BadToken => StatusCode::UNAUTHORIZED,
        SignalError::NoSession => StatusCode::NOT_FOUND,
        SignalError::NotOffer => StatusCode::BAD_REQUEST,
        SignalError::Ice(_) | SignalError::Rtc(_) => {
            tracing::warn!(%error, "{}", errors::VIEWER_NOT_CONNECTED);
            StatusCode::BAD_GATEWAY
        }
        SignalError::Random => {
            tracing::warn!(%error, "{}", errors::VIEWER_NOT_CONNECTED);
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    problem(status, &error.to_string())
}

/// Why a plugin could not be made ready for a slot.
enum SlotError {
    NotListed,
    State(Problem),
}

/// The answer to a plugin not made ready for a slot; what is not there answers `absent`.
fn not_ready(error: &SlotError, absent: StatusCode) -> Response {
    match error {
        SlotError::NotListed => problem(absent, errors::NO_PLUGIN),
        SlotError::State(failed) => app_problem(failed, absent),
    }
}

/// The plugin to load into a slot, in the state the application keeps where `plugin.state` says, off when `bypass`.
async fn slot(
    sender: &RemoteSender,
    plugin: &ChainPlugin,
    bypass: bool,
) -> Result<Slot, SlotError> {
    let listed = sender
        .config()
        .plugins
        .iter()
        .find(|listed| listed.plugin == plugin.plugin)
        .ok_or(SlotError::NotListed)?;
    let state = match &plugin.state {
        Some(reference) => Some(
            sender
                .app()
                .load_state(reference)
                .await
                .map_err(SlotError::State)?,
        ),
        None => None,
    };
    Ok(Slot {
        id: plugin.plugin.clone(),
        plugin: listed.reference.clone(),
        title: listed.title(),
        state,
        bypass,
    })
}

/// Opens a session: loads the chain and opens the application's preview, stopped. A chain a plugin refuses to be
/// prepared with for the preview's first file opens without the preview, with what it refused in the answer. The
/// answer also tells how long the session lives without anything a person did.
async fn open_session(State(sender): Shared, Body(open): Body<OpenSession>) -> Response {
    let stereo_from = open.chain.stereo_from;
    if let Err(error) = sender.fits(open.chain.slots.len(), stereo_from) {
        return not_opened(&error);
    }
    let mut slots = Vec::with_capacity(open.chain.slots.len());
    for open_slot in &open.chain.slots {
        match slot(&sender, &open_slot.plugin, open_slot.bypass).await {
            Ok(loaded) => slots.push(loaded),
            Err(error) => return not_ready(&error, ABSENT_AT_OPEN),
        }
    }
    let preview = match sender.app().open_preview(&open.preview).await {
        Ok(preview) => preview,
        Err(failed) => return app_problem(&failed, ABSENT_AT_OPEN),
    };
    match sender.open(slots, stereo_from, preview).await {
        Ok(session) => Json(opened(&session, &sender)).into_response(),
        Err(error) => not_opened(&error),
    }
}

/// The answer to an opened session: its chain, its number, the size of its region, and how long it lives without
/// anything a person did.
fn opened(session: &RemoteSession, sender: &RemoteSender) -> OpenedBody {
    opened_body(
        session.id,
        &session.view(),
        session.region(),
        sender.config().idle_limit,
    )
}

fn opened_body(session: u64, view: &View, region: Rect, idle_limit: Duration) -> OpenedBody {
    OpenedBody {
        chain: chain(view),
        session,
        width: region.width,
        height: region.height,
        idle_limit_ms: u64::try_from(idle_limit.as_millis()).unwrap_or(u64::MAX),
    }
}

async fn list_sessions(State(sender): Shared) -> Json<SessionsBody> {
    Json(SessionsBody {
        sessions: sender
            .sessions()
            .iter()
            .map(|session| SessionBody {
                chain: chain(&session.view()),
                session: session.id,
                uptime: session.started.elapsed().as_secs(),
            })
            .collect(),
    })
}

async fn close_session(State(sender): Shared, Numbers(id): Numbers<u64>) -> Response {
    if sender.close(id, &Ending::Closed) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        problem(StatusCode::NOT_FOUND, errors::NO_SESSION)
    }
}

/// The answer to a chain change: the chain as it then stands.
fn changed(session: u64, change: Result<View, ChangeError>) -> Response {
    match change {
        Ok(view) => Json(chain(&view)).into_response(),
        Err(error) => change_problem(session, &error),
    }
}

/// The answer on a session's paths when the session is not running.
pub fn no_session() -> Response {
    problem(StatusCode::NOT_FOUND, errors::NO_SESSION)
}

/// Loads a plugin, on, into a new slot and shows its editor.
async fn insert_slot(
    State(sender): Shared,
    Numbers(id): Numbers<u64>,
    Body(insert): Body<InsertSlot>,
) -> Response {
    let Some(session) = sender.session(id) else {
        return no_session();
    };
    match slot(&sender, &insert.plugin, false).await {
        Ok(loaded) => changed(id, session.insert(insert.slot, loaded).await),
        Err(error) => not_ready(&error, ABSENT_IN_SESSION),
    }
}

/// Loads a plugin, on, in place of a slot's and shows its editor.
async fn replace_slot(
    State(sender): Shared,
    Numbers((id, index)): Numbers<(u64, usize)>,
    Body(plugin): Body<ChainPlugin>,
) -> Response {
    let Some(session) = sender.session(id) else {
        return no_session();
    };
    match slot(&sender, &plugin, false).await {
        Ok(loaded) => changed(id, session.replace(index, loaded).await),
        Err(error) => not_ready(&error, ABSENT_IN_SESSION),
    }
}

async fn remove_slot(
    State(sender): Shared,
    Numbers((id, index)): Numbers<(u64, usize)>,
) -> Response {
    match sender.session(id) {
        Some(session) => changed(id, session.remove(index).await),
        None => no_session(),
    }
}

async fn move_slot(
    State(sender): Shared,
    Numbers((id, index)): Numbers<(u64, usize)>,
    Body(moved): Body<MoveSlot>,
) -> Response {
    match sender.session(id) {
        Some(session) => changed(id, session.move_slot(index, moved.to).await),
        None => no_session(),
    }
}

/// Shows another slot's editor in place of the one shown.
async fn show_editor(
    State(sender): Shared,
    Numbers(id): Numbers<u64>,
    Body(show): Body<ShowEditor>,
) -> Response {
    match sender.session(id) {
        Some(session) => changed(id, session.show(show.slot).await),
        None => no_session(),
    }
}

/// Makes a slot the stereo start, or leaves the chain without one.
async fn set_stereo_from(
    State(sender): Shared,
    Numbers(id): Numbers<u64>,
    Body(stereo_from): Body<SetStereoFrom>,
) -> Response {
    match sender.session(id) {
        Some(session) => changed(id, session.stereo_from(stereo_from.slot).await),
        None => no_session(),
    }
}

/// Turns a slot's plugin off or on.
async fn set_bypass(
    State(sender): Shared,
    Numbers((id, index)): Numbers<(u64, usize)>,
    Body(bypass): Body<SetBypass>,
) -> Response {
    match sender.session(id) {
        Some(session) => changed(id, session.bypass(index, bypass.bypass).await),
        None => no_session(),
    }
}

/// Saves every slot's state and has the application keep each where the confirmation says. Every state is saved
/// before any is kept, so a plugin that cannot save keeps nothing; a state the application does not keep ends the
/// confirmation there, and those kept before it stay kept. Answers with each state's plugin, size, SHA-256 and
/// whether its slot is off, and the stereo start: the chain as it was heard.
async fn confirm(
    State(sender): Shared,
    Numbers(id): Numbers<u64>,
    Body(confirm): Body<Confirm>,
) -> Response {
    let Some(session) = sender.session(id) else {
        return no_session();
    };
    let saved = match session.save().await {
        Ok(saved) => saved,
        Err(error) => return change_problem(id, &error),
    };
    if saved.states.len() != confirm.states.len() {
        return problem(StatusCode::BAD_REQUEST, errors::STATES_COUNT);
    }
    let mut stored = Vec::with_capacity(saved.states.len());
    for (state, reference) in saved.states.iter().zip(&confirm.states) {
        if let Err(failed) = sender.app().store_state(reference, &state.state).await {
            tracing::warn!(session = id, error = %failed, "{}", errors::STATE_NOT_STORED);
            return app_problem(&failed, ABSENT_IN_SESSION);
        }
        stored.push(StoredBody {
            plugin: state.plugin.clone(),
            bytes: state.state.len(),
            sha256: hex::encode(Sha256::digest(&state.state)),
            bypass: state.bypass,
        });
    }
    tracing::info!(session = id, states = stored.len(), "session confirmed");
    Json(ConfirmedBody {
        states: stored,
        stereo_from: saved.stereo_from,
    })
    .into_response()
}

/// A token for one viewer of the session, with the ICE servers the viewer connects through.
async fn issue_token(State(sender): Shared, Numbers(id): Numbers<u64>) -> Response {
    match sender.issue_token(id).await {
        Ok(admission) => Json(admission).into_response(),
        Err(error) => not_signaled(&error),
    }
}

/// Answers a viewer's offer, made with its candidates gathered, with an answer that holds this side's.
async fn offer(
    State(sender): Shared,
    headers: HeaderMap,
    Body(offer): Body<Description>,
) -> Response {
    let Some(token) = bearer(&headers) else {
        return not_signaled(&SignalError::BadToken);
    };
    match sender.answer(token, &offer).await {
        Ok(answer) => Json(answer).into_response(),
        Err(error) => not_signaled(&error),
    }
}

impl RemoteSender {
    /// The management API, with `app_routes`, the application's own paths, behind the same management key.
    pub fn management(&self, app_routes: Router) -> Router {
        Router::new()
            .route("/plugins", get(list_plugins))
            .route("/displays", get(list_displays))
            .route("/permissions", get(permissions))
            .route("/sessions", get(list_sessions).post(open_session))
            .route("/sessions/{id}", delete(close_session))
            .route("/sessions/{id}/slots", post(insert_slot))
            .route(
                "/sessions/{id}/slots/{slot}",
                put(replace_slot).delete(remove_slot),
            )
            .route("/sessions/{id}/slots/{slot}/move", post(move_slot))
            .route("/sessions/{id}/slots/{slot}/bypass", put(set_bypass))
            .route("/sessions/{id}/stereo-from", put(set_stereo_from))
            .route("/sessions/{id}/editor", post(show_editor))
            .route("/sessions/{id}/confirm", post(confirm))
            .route("/sessions/{id}/token", post(issue_token))
            .with_state(self.clone())
            .merge(app_routes)
            .layer(middleware::from_fn_with_state(self.clone(), authorize))
    }

    /// The signaling endpoint, `POST /rtc`, answering the configured viewer origins across origins. A viewer posts to
    /// it at the URL the application serves it under.
    pub fn signaling(&self) -> Router {
        Router::new()
            .route("/rtc", post(offer))
            .layer(signaling_cors(self.origins()))
            .with_state(self.clone())
    }
}

/// What the signaling endpoint lets `origins` send: a JSON offer with its token as a bearer token.
fn signaling_cors(origins: Vec<HeaderValue>) -> CorsLayer {
    CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([Method::POST])
        .allow_headers([AUTHORIZATION, CONTENT_TYPE])
}

#[cfg(test)]
mod tests {
    use plughost::ChainLayout;
    use plughost::remote::EditorId;

    use serde_json::json;

    use super::*;
    use crate::contract;
    use crate::errors::Refusal;
    use crate::session::Plugin;

    const CLASS: &str = "0123456789ABCDEF0123456789ABCDEF";

    fn plugin(title: &str, bypass: bool) -> Plugin {
        Plugin {
            id: serde_json::from_value(json!({ "format": "vst3", "class_id": CLASS }))
                .expect("a plugin ID"),
            title: title.to_owned(),
            bypass,
        }
    }

    #[test]
    fn an_open_names_the_chain_and_leaves_the_rest_to_the_application() {
        let body = json!({
            "chain": {
                "slots": [{
                    "plugin": { "format": "vst3", "class_id": CLASS },
                    "state": { "bucket": "presets", "key": "states/a" },
                    "bypass": true,
                }],
                "stereoFrom": 0,
            },
            "target": [],
        });

        let open: OpenSession = serde_json::from_value(body).expect("an open");

        assert!(open.chain.slots[0].bypass);
        assert_eq!(
            open.chain.slots[0].plugin.state,
            Some(json!({ "bucket": "presets", "key": "states/a" }))
        );
        assert_eq!(open.chain.stereo_from, Some(0));
        assert_eq!(open.preview.get("target"), Some(&json!([])));
        assert!(!open.preview.contains_key("chain"));
    }

    #[test]
    fn the_chain_tells_each_slots_layout_its_bypass_and_the_stereo_start() {
        let view = View {
            plugins: vec![
                plugin("FabFilter Pro-Q 4", true),
                plugin("Valhalla VintageVerb", false),
            ],
            shown: 1,
            editor: EditorId(7),
            no_editor: false,
            audio: true,
            stereo_from: Some(1),
            layout: Some(ChainLayout::widened(Layout::Mono, 2, 1, Layout::Stereo)),
            refused: None,
        };

        let told = crate::contract::json(&chain(&view));

        contract::assert_matches(&contract::management("chainResponse"), &told);
        assert_eq!(told["stereoFrom"], json!(1));
        assert_eq!(told["refused"], Value::Null);
        assert_eq!(told.get("noEditor"), None);
        assert_eq!(told["plugins"][0]["bypass"], json!(true));
        assert_eq!(
            (&told["plugins"][0]["input"], &told["plugins"][0]["output"]),
            (&json!("mono"), &json!("mono"))
        );
        assert_eq!(
            (&told["plugins"][1]["input"], &told["plugins"][1]["output"]),
            (&json!("mono"), &json!("stereo"))
        );
    }

    #[test]
    fn a_slot_inserted_before_the_chain_is_prepared_again_tells_no_layout() {
        let view = View {
            plugins: vec![
                plugin("FabFilter Pro-Q 4", false),
                plugin("Valhalla VintageVerb", false),
            ],
            shown: 1,
            editor: EditorId(7),
            no_editor: false,
            audio: false,
            stereo_from: None,
            layout: Some(ChainLayout::uniform(Layout::Stereo, 1)),
            refused: None,
        };

        let told = crate::contract::json(&chain(&view));

        assert_eq!(
            (&told["plugins"][0]["input"], &told["plugins"][0]["output"]),
            (&json!("stereo"), &json!("stereo"))
        );
        assert_eq!(
            (&told["plugins"][1]["input"], &told["plugins"][1]["output"]),
            (&Value::Null, &Value::Null)
        );
    }

    #[test]
    fn a_chain_that_shows_no_editor_tells_it() {
        let view = View {
            plugins: vec![plugin("FabFilter Pro-Q 4", false)],
            shown: 0,
            editor: EditorId(7),
            no_editor: true,
            audio: true,
            stereo_from: None,
            layout: Some(ChainLayout::uniform(Layout::Stereo, 1)),
            refused: None,
        };

        let told = crate::contract::json(&chain(&view));

        contract::assert_matches(&contract::management("chainResponse"), &told);
        assert_eq!(told["shown"], json!(0));
        assert_eq!(told["noEditor"], json!(true));
    }

    #[test]
    fn a_chain_not_prepared_tells_what_was_refused() {
        let view = View {
            plugins: vec![plugin("FabFilter Pro-Q 4", false)],
            shown: 0,
            editor: EditorId(7),
            no_editor: false,
            audio: false,
            stereo_from: Some(0),
            layout: None,
            refused: Some(Refusal {
                slot: 0,
                input: plughost::Layout::Mono,
                output: plughost::Layout::Stereo,
            }),
        };

        let told = crate::contract::json(&chain(&view));

        contract::assert_matches(&contract::management("chainResponse"), &told);
        assert_eq!(told["plugins"][0]["input"], Value::Null);
        assert_eq!(
            told["refused"],
            json!({ "slot": 0, "input": "mono", "output": "stereo" })
        );
    }

    #[test]
    fn an_opened_session_tells_the_contract_its_region_and_idle_limit() {
        let view = View {
            plugins: vec![plugin("FabFilter Pro-Q 4", false)],
            shown: 0,
            editor: EditorId(7),
            no_editor: false,
            audio: true,
            stereo_from: None,
            layout: Some(ChainLayout::uniform(Layout::Mono, 1)),
            refused: None,
        };

        let told = crate::contract::json(&opened_body(
            3,
            &view,
            Rect::new(0.0, 0.0, 1280.0, 720.0),
            Duration::from_secs(300),
        ));

        contract::assert_matches(&contract::management("openResponse"), &told);
        assert_eq!(told["session"], json!(3));
        assert_eq!(
            (&told["width"], &told["height"]),
            (&json!(1280.0), &json!(720.0))
        );
        assert_eq!(told["idleLimitMs"], json!(300_000));
    }

    #[tokio::test]
    async fn a_viewer_page_may_send_its_offer_with_a_bearer_token() {
        const PAGE: &str = "https://viewer.example";
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a loopback port");
        let address = listener.local_addr().expect("its address");
        let signaling = Router::new()
            .route("/rtc", post(|| async {}))
            .layer(signaling_cors(vec![HeaderValue::from_static(PAGE)]));
        tokio::spawn(async move { axum::serve(listener, signaling).await });

        let preflight = reqwest::Client::new()
            .request(Method::OPTIONS, format!("http://{address}/rtc"))
            .header("origin", PAGE)
            .header("access-control-request-method", "POST")
            .header(
                "access-control-request-headers",
                "authorization,content-type",
            )
            .send()
            .await
            .expect("an answer");

        let allowed = preflight
            .headers()
            .get("access-control-allow-headers")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert!(allowed.contains("authorization"), "{allowed}");
        assert!(allowed.contains("content-type"), "{allowed}");
        assert_eq!(
            preflight.headers().get("access-control-allow-origin"),
            Some(&HeaderValue::from_static(PAGE))
        );
    }

    #[tokio::test]
    async fn a_session_that_did_not_start_is_refused_with_the_contracts_code() {
        let response = not_started(StatusCode::BAD_GATEWAY, "the helper did not start");

        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("the body");
        let told: Value = serde_json::from_slice(&body).expect("a JSON body");
        contract::assert_matches(&contract::management("problem"), &told);
        assert_eq!(told["code"], "START_FAILED");
        assert_eq!(told["error"], "the helper did not start");
    }
}
