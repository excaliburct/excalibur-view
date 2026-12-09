//! The API.
//!
//! Every route here is documented in [`crate::openapi`], and a test checks that
//! the two agree, so the published description of this server cannot drift
//! away from what it actually does.

use std::fmt::Write as _; // WHAT: write! into a String. WHY: text is written straight in, with no string made only to be copied
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hub::update::{Channel, Release, UpdateOffer};
use hub::{ // WHAT: each shape from hub this file uses, by name. WHY: a new name in hub can't quietly shadow one here, as a glob let it
    ChangeNotice, Chest, Claimed, DrawingSet, Health, Join, MarkupPage, NewMarkup, Problem, Role, Session, Setup, Sheet, // WHAT: the request and answer shapes. WHY: as above
    SignIn, Takeoff, User, API_ROOT, API_VERSION, // WHAT: and the API's version and root. WHY: as above
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;

use crate::auth::{self, Who};
use crate::quantities::{self, SheetScale, Stored};
use crate::store::{int, is_digest, Store}; // WHAT: the store, its digest check and its whole-number conversions. WHY: SQLite keeps every integer signed
use crate::{Config, VERSION};

/// What a client sent with a request whose handler has no use for it. Reading
/// it anyway keeps the connection open for the next request: a body left
/// unread makes the server close the connection, and a Mac reports that to
/// the program that asked as "Invalid argument".
type Unused = axum::body::Bytes;

pub struct Server {
    pub store: Store,
    pub config: Config,
    /// When the publisher's feed was last looked at, and the one look allowed
    /// at a time.
    pub updates: crate::updates::Watch,
    /// How many wrong guesses this server has sat through, and from whom.
    /// Empty on every start, which is deliberate -- see `patience`.
    pub patience: crate::patience::Patience,
    /// The shop's own tunnel, when they have turned one on.
    pub tunnel: crate::tunnel::Tunnel,
    /// Change notices waiting to go (`crate::notices`).
    pub notices: crate::notices::Pending,
    /// Each plugin's manifest, by the plugin file's digest, read once.
    pub manifests: std::sync::Mutex<std::collections::HashMap<String, Option<plugin_api::Manifest>>>,
    /// When each key last had a refusal written to the audit log, by the
    /// key's id. In memory, like `patience`: a refused key writes at most one
    /// line a minute, so a misused key cannot fill the log.
    pub key_refusals_logged: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    /// The port this server's HTTPS listens on, once it does (`crate::tls`).
    pub secure_port: std::sync::OnceLock<u16>, // WHAT: set once HTTPS is bound. WHY: /health never offers a port that isn't answering, and each server says its own
    /// The pin of this server's HTTPS certificate, once it has one.
    pub pin: std::sync::OnceLock<String>, // WHAT: the 8714 certificate's SPKI SHA-256. WHY: device requests are bound to it (crate::devices)
    /// Signatures already seen inside the ±300 s window (`crate::devices`).
    pub replays: crate::devices::Replays, // WHAT: the replay cache. WHY: a signed request is accepted once
    /// When this process started, in Unix seconds: a signature dated before it
    /// is refused, so a restart's empty replay cache opens no window.
    pub started: i64, // WHAT: the start time. WHY: security review L3
    /// The Citadel cell, as its supervisor last saw it (`crate::cell`).
    pub cell: crate::cell::Watch, // WHAT: the cell's state. WHY: /api/v1/office reports it
    /// The limits on the update download for computers nobody signed in on.
    pub downloads: crate::download::Limits, // WHAT: the places and per-address counts. WHY: security review M2: an open route that streams a build can't be used to hold the server
    /// When each old seat (person and address) last had a grace line written.
    pub grace_lines: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>, // WHAT: the six-hour memory, one to a server. WHY: it was one for the whole process, so a second server in the process (every test) saw the first's lines as already written and its own was silently lost
}

impl Server {
    pub fn new(store: Store, config: Config) -> Server {
        let server = Server {
            store,
            config,
            updates: crate::updates::Watch::default(),
            patience: crate::patience::Patience::default(),
            tunnel: crate::tunnel::Tunnel::default(),
            manifests: std::sync::Mutex::default(), // WHAT: no plugin manifests read yet. WHY: each is read once, when first asked for
            notices: crate::notices::Pending::default(), // WHAT: no notices waiting. WHY: empty on every start
            key_refusals_logged: std::sync::Mutex::default(), // WHAT: no refusals written yet. WHY: empty on every start, as patience is.
            secure_port: std::sync::OnceLock::default(), // WHAT: no HTTPS yet. WHY: set by run::serve once it listens
            pin: std::sync::OnceLock::default(), // WHAT: no certificate yet. WHY: set by run::serve with HTTPS
            replays: crate::devices::Replays::default(), // WHAT: nothing seen yet. WHY: empty on every start; a signature older than five minutes is refused by its time anyway
            started: hub::device::unix_now(), // WHAT: now. WHY: nothing signed before this start is taken
            cell: crate::cell::Watch::default(), // WHAT: no cell yet. WHY: started by run::serve when the licence and the files allow
            downloads: crate::download::Limits::default(), // WHAT: all places free, nobody counted. WHY: empty on every start
            grace_lines: std::sync::Mutex::default(), // WHAT: no grace line written yet. WHY: empty on every start, as key_refusals_logged is
        };
        crate::license::begin(&server);
        crate::devices::begin(&server); // WHAT: when the device list began and until when it can be claimed, noted once. WHY: guard 2 and guard 8 read them
        crate::cloud::begin(&server); // WHAT: in the cloud, a join code that never runs out given a week, and open joining closed. WHY: the internet is outside (crate::cloud)
        server
    }
}

pub type Shared = Arc<Server>;

// ---- saying no politely ---------------------------------------------------

/// A failure, as the wire sees it. Built through the constructors below so
/// every message is a sentence somebody can act on rather than a status code.
pub struct Denied(StatusCode, Problem);

impl IntoResponse for Denied {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

impl Denied {
    /// Any status, with its problem. For the device list's own answers.
    pub(crate) fn new(status: StatusCode, problem: Problem) -> Denied {
        Denied(status, problem) // WHAT: as given. WHY: 401 device_unknown, 409 last_admin and the rest
    }

    pub(crate) fn unauthorised() -> Denied {
        Denied(
            StatusCode::UNAUTHORIZED,
            Problem::new("unauthorised", "Sign in first."),
        )
    }

    pub(crate) fn forbidden(what: &str) -> Denied {
        Denied(
            StatusCode::FORBIDDEN,
            Problem::new(
                "forbidden",
                format!("Your account is not allowed to {what}. An administrator can change that."),
            ),
        )
    }

    /// A key asked for something its purpose does not cover. Not the
    /// account's fault and not an administrator's to change: the key is the
    /// wrong kind for the job, so it says so.
    pub(crate) fn not_with_this_key(what: &str) -> Denied {
        Denied(
            StatusCode::FORBIDDEN, // WHAT: 403. WHY: the key is known and good; this one thing is outside what it was made for.
            Problem::new("key_not_allowed", format!("A key cannot {what}. {KEY_LIMITS}")), // WHAT: a stable short name and a sentence. WHY: the program on the other end can tell this apart from a missing account power.
        )
    }

    pub(crate) fn missing(what: &str) -> Denied {
        Denied(
            StatusCode::NOT_FOUND,
            Problem::new("not_found", format!("No such {what} on this server.")),
        )
    }

    /// The office's trial is over and there is no license. Never a 401: a
    /// program that signs its person out on a 401 must not do so over this.
    pub(crate) fn license_needed(message: impl Into<String>) -> Denied {
        Denied(StatusCode::FORBIDDEN, Problem::new("license_needed", message))
    }

    pub(crate) fn license_users(message: impl Into<String>) -> Denied {
        Denied(StatusCode::FORBIDDEN, Problem::new("license_users", message))
    }

    /// Already done, and final: a sign-off signed or withdrawn before.
    pub(crate) fn taken(message: impl Into<String>) -> Denied {
        Denied(StatusCode::CONFLICT, Problem::new("conflict", message)) // WHAT: 409. WHY: the request was fine; the thing has moved on.
    }

    pub(crate) fn wrong(message: impl Into<String>) -> Denied {
        Denied(
            StatusCode::BAD_REQUEST,
            Problem::new("bad_request", message),
        )
    }

    /// Something went wrong inside. The caller is told plainly, and the detail
    /// goes to the log rather than to them.
    pub(crate) fn broke(context: &str, error: impl std::fmt::Display) -> Denied {
        tracing::error!("{context}: {error}");
        Denied(
            StatusCode::INTERNAL_SERVER_ERROR,
            Problem::new(
                "server_error",
                format!("The server could not {context}. Nothing was changed."),
            ),
        )
    }
}

pub(crate) type Answer<T> = Result<T, Denied>;

// ---- who is asking --------------------------------------------------------

pub(crate) fn bearer(headers: &HeaderMap) -> Option<String> { // WHAT: crate-wide now. WHY: the device gate reads an old seat's session during the upgrade grace
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))
        .map(|t| t.trim().to_string())
}

/// [`caller`] for a door open to seats that can't sign: a session is
/// looked up without being kept alive.
fn caller_still(server: &Server, headers: &HeaderMap) -> Answer<Who> {
    let token = bearer(headers).ok_or_else(Denied::unauthorised)?; // WHAT: the token. WHY: none, nobody
    let now = now(); // WHAT: the time. WHY: a session past its end is nobody
    let found = server
        .store
        .with(|db| if token.starts_with(auth::KEY_PREFIX) { auth::whose_key(db, &token, &[auth::purpose::INTEGRATION, auth::purpose::SYNC], &now) } else { auth::whose_still(db, &token, &now) })
        .map_err(|e| Denied::broke("check who you are", e))?; // WHAT: the person, the session left exactly as it was. WHY: security review H2e
    found.ok_or_else(Denied::unauthorised)
}

pub(crate) fn caller(server: &Server, headers: &HeaderMap) -> Answer<Who> {
    // WHAT: a session, an integration key or a sync key. WHY: the sync key's narrower list is held by `keys_keep_to_their_purpose` before any route runs.
    caller_as(server, headers, &[auth::purpose::INTEGRATION, auth::purpose::SYNC])
}

/// What every key refusal ends with: what keys are for.
const KEY_LIMITS: &str = "Keys are for programs. Running the server — people, roles, keys, \
                          remote access, updates, plugins, tool chests, the license and the \
                          audit log — takes an administrator signed in with their password.";

/// Who is asking: a signed-in person, or a key of one of `purposes` acting as
/// the person who made it.
fn caller_as(server: &Server, headers: &HeaderMap, purposes: &[&str]) -> Answer<Who> {
    let token = bearer(headers).ok_or_else(Denied::unauthorised)?;
    let now = now();
    let found = server
        .store
        .with(|db| {
            if token.starts_with(auth::KEY_PREFIX) {
                auth::whose_key(db, &token, purposes, &now)
            } else {
                auth::whose(db, &token, &now)
            }
        })
        .map_err(|e| Denied::broke("check who you are", e))?;
    found.ok_or_else(Denied::unauthorised)
}

/// A person signed in with a password, not a program with a key. Keys are
/// made by people; a key cannot make another key.
fn person(server: &Server, headers: &HeaderMap) -> Answer<Who> {
    if bearer(headers).is_some_and(|t| t.starts_with(auth::KEY_PREFIX)) {
        return Err(Denied::forbidden("make or list keys with a key; sign in as a person"));
    }
    caller(server, headers)
}

pub(crate) fn writer(server: &Server, headers: &HeaderMap) -> Answer<Who> {
    let who = caller(server, headers)?;
    if !who.role.may_write() {
        return Err(Denied::forbidden("change drawings"));
    }
    sharing(server)?;
    Ok(who)
}

/// Someone in the office, for reading what only the office's detailers use (CAD's and Archetype's drawings and jobs).
pub(crate) fn office(server: &Server, headers: &HeaderMap) -> Answer<Who> {
    let who = caller(server, headers)?; // WHAT: whoever is signed in, or a program's key. WHY: asked first, so a stranger is told 401
    if !crate::folders::is_office(&who) {
        return Err(Denied::forbidden("open the office's drawings")); // WHAT: a viewer (shop or field) turned away. WHY: CAD and Archetype are the office's tools, with no manifest or folder rule to narrow them
    }
    Ok(who) // WHAT: the office's person. WHY: they may read
}

/// New work can be shared through the server: always, unless an Office trial
/// has ended with no license. Reading and exporting are never behind this.
pub(crate) fn sharing(server: &Server) -> Answer<()> {
    crate::license::sharing(server).map_err(Denied::license_needed)
}

pub(crate) fn administrator(server: &Server, headers: &HeaderMap) -> Answer<Who> {
    let who = caller(server, headers)?;
    if who.key.is_some() {
        // WHAT: no key of any purpose administers, whoever made it. WHY: a program's stolen key must never be able to add people, change roles or open the server to the internet.
        return Err(Denied::not_with_this_key("administer this server"));
    }
    if !who.role.may_administer() {
        return Err(Denied::forbidden("administer this server"));
    }
    Ok(who)
}

/// Everything a `sync` key may ask for, as the router names the routes. It is
/// the whole of what a program needs to keep its own projects in step:
///
/// - `GET /me` — whose key it is and what kind, checked when it connects;
/// - `POST /projects` — the project for its reference, made or found, renamed
///   and moved to its place;
/// - `POST /projects/:id/archive` — put away, or brought back;
/// - `POST /sets` — a drawing put up into one of its projects;
/// - `GET /projects/:id/stamp` — whether anything changed, without pulling;
/// - `GET /projects/:id/markuplist` — the markups, to read the takeoff back;
/// - `POST /files` — a file that isn't a drawing put in one of its folders;
/// - `POST /projects/:id/folders` — its folders made, and who sees each;
/// - `POST /sets/:id/folder`, `POST /files/:id/folder` — a move followed.
/// - `PUT`/`GET /projects/:id/tablet` — what its jobs' tablets show;
/// - `GET`/`POST /projects/:id/crew` — who is on its projects, by sign-in
///   (Fabwire's key only, never the last person off).
///
/// Every other route refuses a sync key before it runs, whoever made the key.
/// Adding a route here is giving every sync key in every office a new power,
/// so it is a change made on purpose, with a test.
pub const SYNC_ROUTES: &[(&str, &str)] = &[
    ("GET", "/me"), // WHAT: who the key is. WHY: a program checks its key is a sync key before trusting it.
    ("POST", "/projects"), // WHAT: make or find a project by its reference. WHY: how a program files its own records here.
    ("POST", "/projects/:id/archive"), // WHAT: put a project away or bring it back. WHY: a deleted or restored record follows here.
    ("POST", "/sets"), // WHAT: upload a drawing. WHY: the program's drawings go up into its projects.
    ("GET", "/projects/:id/stamp"), // WHAT: the project's change stamp. WHY: a cheap "did anything change?" before a pull.
    ("GET", "/projects/:id/markuplist"), // WHAT: the project's markups. WHY: the takeoff read back into the program.
    ("POST", "/files"), // WHAT: a file that isn't a PDF put in one of its projects' folders. WHY: the program mirrors the job's whole folder.
    ("POST", "/projects/:id/folders"), // WHAT: its projects' folders made, and who sees each. WHY: empty folders show, and the office's papers stay the office's.
    ("POST", "/sets/:id/folder"), // WHAT: a drawing set moved to another folder. WHY: a move in the company files is followed.
    ("POST", "/files/:id/folder"), // WHAT: a file moved to another folder. WHY: likewise.
    ("POST", "/sets/:id/signoffs"), // WHAT: sign-offs asked for on one of its sets. WHY: the program's travelers and tickets are signed on View.
    ("GET", "/sets/:id/signoffs"), // WHAT: a set's sign-offs. WHY: the program checks what it asked for.
    ("GET", "/signoffs"), // WHAT: sign-offs changed since it last looked, on its own sets. WHY: the signatures read back. (Signing is never on this list: only a person signs.)
    ("GET", "/signoffs/:id/signature.png"), // WHAT: a signature's picture. WHY: printed on the program's own form.
    ("POST", "/signoffs/:id/withdraw"), // WHAT: a line taken back, unsigned. WHY: a station no longer needed.
    ("PUT", "/projects/:id/tablet"), // WHAT: a job's tablet manifest set. WHY: the program decides what its jobs' tablets show; the route refuses anything but a sync key.
    ("GET", "/projects/:id/tablet"), // WHAT: the manifest read back as kept. WHY: the program checks what it sent.
    ("GET", "/projects/:id/crew"), // WHAT: who is on one of its projects, by sign-in. WHY: the program keeps who sees each job on the iPads (crate::crew); the route refuses anything but Fabwire's key
    ("POST", "/projects/:id/crew"), // WHAT: a sign-in put on or taken off one of its projects. WHY: likewise; never the last person, so a program only narrows who sees a job
];

/// Holds every key to what it was made for, before any route runs. A `sync`
/// key reaches `SYNC_ROUTES` and nothing else. Sessions and other keys pass
/// straight through to the route's own checks.
async fn keys_keep_to_their_purpose(
    State(server): State<Shared>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let token = bearer(request.headers()); // WHAT: the bearer token, if any. WHY: only a key can be a sync key.
    let Some(token) = token.filter(|t| t.starts_with(auth::KEY_PREFIX)) else {
        return next.run(request).await; // WHAT: no key: a session, or nobody. WHY: the route's own checks decide those, as always.
    };
    let now = now(); // WHAT: the time, once. WHY: a key past its end is looked up as no key.
    let purpose = server.store.with(|db| auth::purpose_of(db, &token, &now)); // WHAT: what this key was made for, if it is live. WHY: decides whether the list applies.
    let auth::KeyFound { purpose, maker, id } = match purpose {
        Ok(Some(found)) => found, // WHAT: the purpose, whose key it is and its id. WHY: the purpose decides; the maker and id go on the audit line.
        Ok(None) => return next.run(request).await, // WHAT: no such key, or one run out. WHY: the route refuses it as nobody, exactly as a key that never existed.
        Err(e) => return Denied::broke("check that key", e).into_response(), // WHAT: a database failure. WHY: refused, never waved through.
    };
    if purpose != auth::purpose::SYNC {
        return next.run(request).await; // WHAT: not a sync key. WHY: assistant and integration keys keep the checks they always had.
    }
    let path = request
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|m| m.as_str().to_string()) // WHAT: the route as the router names it (`/projects/:id/stamp`). WHY: compared with the list, never with the raw address, so an id cannot dress one route up as another.
        .unwrap_or_default();
    let path = path.strip_prefix(API_ROOT).unwrap_or(&path).to_string(); // WHAT: without `/api/v1`. WHY: the list names routes the way the router does inside the API.
    let method = request.method().as_str().to_string(); // WHAT: GET, POST... WHY: a route is its method and its path together.
    if SYNC_ROUTES.iter().any(|(m, p)| *m == method && *p == path) {
        return next.run(request).await; // WHAT: on the list. WHY: the route's own checks still apply (writer, project gate).
    }
    // WHAT: refused before the route runs, and written to the audit log at most once a minute per key. WHY: a sync key asking for anything else is either a bug or somebody misusing it, worth a line, but not a way to fill the log.
    if refusal_worth_a_line(&server, &id) {
        record(
            &server,
            &crate::audit::Entry::new(crate::audit::action::KEY_REFUSED, &maker) // WHAT: under the email of whoever made the key. WHY: so the line says whose key strayed.
                .about(format!("{method} {path}"))
                .saying(auth::purpose::SYNC.to_string()),
        );
    }
    let read_whole = axum::body::to_bytes(request.into_body(), REFUSAL_READS_UP_TO).await.is_ok(); // WHAT: the rest of what the program sent, read and thrown away, up to a small limit. WHY: an answer sent while the request's body is still unread makes the server close the connection with data waiting, and the system then resets it; on a Mac the reset can arrive before the program has read the refusal, so it saw a 403 with an empty body.
    let mut refused = Denied::not_with_this_key(&format!("{method} {path} with a sync key: it is for keeping a program's own projects in step")).into_response(); // WHAT: the refusal, as before. WHY: the same words and the same 403 every route gives a sync key.
    if !read_whole {
        refused.headers_mut().insert(header::CONNECTION, header::HeaderValue::from_static("close")); // WHAT: says the connection ends after this answer. WHY: a body too big to read is never read; the program is told plainly not to send another request on this connection.
    }
    refused // WHAT: the refusal. WHY: sent whole, with the request read first.
}

/// Writes a line in the server's log for every request a door turned away
/// with 403: the route as the router names it, never the address asked
/// for, its query or its body, and where it came from. Only 403s: those
/// come from somebody signed in or holding a key, so a stranger can't fill
/// the log with them the way they could with 401s.
async fn refusals_logged(State(server): State<Shared>, request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let method = request.method().clone(); // WHAT: GET, POST... WHY: half of which door.
    let route = request
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|m| m.as_str().to_string())
        .unwrap_or_default(); // WHAT: the route's pattern (`/sets/:id/file`). WHY: names the door without anything the caller typed.
    let from = seen_from(request.headers()); // WHAT: the caller's address, as `where_from` found it. WHY: one machine or forty.
    let answer = next.run(request).await; // WHAT: the route's answer. WHY: logged only when it was a refusal.
    if answer.status() == StatusCode::FORBIDDEN && refusal_worth_a_line(&server, &format!("403 {from}")) { // WHAT: at most a line a minute an address. WHY: some refusals need no credential, so a stranger could write lines without end (audit, 2026-11-11)
        tracing::warn!("refused {method} {route} from {}", if from.is_empty() { "an unknown address" } else { from.as_str() }); // WHAT: one line. WHY: an administrator reading the log sees who tried which door.
    }
    answer
}

/// How much of a refused request's body is read before the refusal goes. A
/// sync key's ordinary mistakes are small JSON bodies; a big upload sent to
/// the wrong route is not read at all, and the connection is closed instead.
const REFUSAL_READS_UP_TO: usize = 64 * 1024; // WHAT: 64 KiB. WHY: far more than any JSON a program sends by mistake, far less than an upload worth reading for nothing.

/// The most a route that takes JSON, or nothing, reads of a body. The routes
/// that take a whole file are given the upload limit instead (see `router`).
pub const SMALL_BODY: usize = 1024 * 1024; // WHAT: 1 MiB. WHY: far more than any sign-in, setting or form; small enough that nobody can make the server hold much by sending it.

/// The most a route that takes a large JSON body or a plugin's input reads:
/// a batch of markups, a whole job's folders, a plugin's sheets. Read only
/// once the caller has been let in (see [`body_once_let_in`]).
pub const MIDDLING_BODY: usize = 64 * 1024 * 1024; // WHAT: 64 MiB. WHY: a whole set's markups or text comes in well under it; it is read only after the gate, never for a stranger.

/// Reads a small body whole before any door looks at the request: one that
/// says it is no bigger than [`REFUSAL_READS_UP_TO`]. A door that refuses
/// before its route reads the body then answers a request already read, so
/// the answer is never lost to a reset on a Mac. Bigger bodies (uploads) are
/// left to their routes, read only after the gate, as before.
/// How long a small body read before the doors may take to arrive whole.
pub const SMALL_BODY_WITHIN: std::time::Duration = std::time::Duration::from_secs(10); // WHAT: ten seconds for at most 64 KiB. WHY: a declared small body must arrive within 10 s, so a trickling stranger can't hold a slot

async fn small_bodies_read_first(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let declared = request.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<usize>().ok()); // WHAT: the length the request says its body has. WHY: only a small one is read here
    let Some(length) = declared.filter(|n| *n > 0 && *n <= REFUSAL_READS_UP_TO) else {
        return next.run(request).await; // WHAT: no body, a big one, or one of unsaid length. WHY: left to the route, as before
    };
    let (parts, body) = request.into_parts(); // WHAT: the request and its body apart. WHY: the body is read now
    let Some(bytes) = tokio::time::timeout(SMALL_BODY_WITHIN, axum::body::to_bytes(body, length)).await.ok().and_then(Result::ok) else { // WHAT: read whole, within 10 s. WHY: a declared small body must arrive within 10 s, so a trickling stranger can't hold a slot
        let mut refused = Denied::wrong("The request's body didn't arrive whole.").into_response(); // WHAT: 400. WHY: it was shorter or longer than it said, stopped arriving (the idle limit), or took longer than SMALL_BODY_WITHIN
        refused.headers_mut().insert(header::CONNECTION, header::HeaderValue::from_static("close")); // WHAT: the connection ends here. WHY: what is left of it can't be trusted
        return refused;
    };
    next.run(axum::extract::Request::from_parts(parts, Body::from(bytes))).await // WHAT: the request, its body already read. WHY: every door and route reads it as before
}

/// A refusal for a caller whose body has not been read: a little of it is
/// read and thrown away first, as `keys_keep_to_their_purpose` does, and the
/// connection is closed after the answer when there was more than that.
pub(crate) async fn turned_away(body: Body, denied: Denied) -> Response {
    let read_whole = axum::body::to_bytes(body, REFUSAL_READS_UP_TO).await.is_ok(); // WHAT: up to 64 KiB of the body, thrown away. WHY: an answer sent with the body unread can be lost to a reset on a Mac.
    let mut refused = denied.into_response(); // WHAT: the refusal. WHY: the same words the route always gave.
    if !read_whole {
        refused.headers_mut().insert(header::CONNECTION, header::HeaderValue::from_static("close")); // WHAT: says the connection ends here. WHY: the rest of a big body is never read for somebody turned away.
    }
    refused
}

/// WHAT: a turn to read a large body; four at a time across the server. WHY: a
/// few signed-in writers sending big uploads at once could hold gigabytes and
/// stop the server (audit, 2026-11-11). Held for the whole request, so what was
/// read stays counted until it is done with; a fifth waits its turn.
pub(crate) async fn big_turn() -> Option<tokio::sync::SemaphorePermit<'static>> {
    static TURNS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new(); // WHAT: one limit for the whole server. WHY: as above
    TURNS.get_or_init(|| tokio::sync::Semaphore::new(4)).acquire().await.ok() // WHAT: a turn, waited for. WHY: never refused, only queued
}

/// The body of a request whose caller has already been let in, up to `limit`
/// bytes; past it, a plain 413.
pub(crate) async fn body_once_let_in(body: Body, limit: usize) -> Answer<axum::body::Bytes> {
    axum::body::to_bytes(body, limit).await.map_err(|_| {
        Denied(
            StatusCode::PAYLOAD_TOO_LARGE, // WHAT: 413. WHY: the body was bigger than this route takes.
            Problem::new("too_large", format!("That is more than this server takes in one request ({} MiB).", limit / (1024 * 1024))), // WHAT: the limit in words. WHY: whoever sent it can see what to change.
        )
    })
}

/// JSON read from a body once its caller has been let in.
pub(crate) async fn json_once_let_in<T: serde::de::DeserializeOwned>(body: Body, limit: usize) -> Answer<T> {
    let bytes = body_once_let_in(body, limit).await?; // WHAT: the body, within its limit. WHY: read only after the gate.
    serde_json::from_slice(&bytes).map_err(|e| Denied::wrong(format!("That is not the JSON this route takes: {e}"))) // WHAT: parsed, or a plain refusal. WHY: as the Json extractor refused before.
}

/// How long a key's refusals go unwritten after one is written.
const KEY_REFUSAL_QUIET: std::time::Duration = std::time::Duration::from_secs(60); // WHAT: one minute. WHY: enough to see a key straying, never enough lines to fill the disk.

/// Whether a refusal of key `id` should be written now: the first one, then
/// at most one a minute. Notes the time when it says yes.
pub(crate) fn refusal_worth_a_line(server: &Server, id: &str) -> bool { // WHAT: crate-wide now. WHY: the device gate writes its refusals the same way
    let Ok(mut logged) = server.key_refusals_logged.lock() else {
        return true; // WHAT: the lock is poisoned. WHY: writing the line is the safe way round; losing it is not.
    };
    let at = std::time::Instant::now(); // WHAT: now. WHY: compared with the last line written.
    if logged.get(id).is_some_and(|last| at.duration_since(*last) < KEY_REFUSAL_QUIET) {
        return false; // WHAT: one written less than a minute ago. WHY: this is the flood the limit is for.
    }
    if logged.len() >= 4096 {
        logged.retain(|_, last| at.duration_since(*last) < KEY_REFUSAL_QUIET); // WHAT: forget the quiet ones. WHY: the map stays small; only live keys ever reach it anyway.
    }
    logged.insert(id.to_string(), at); // WHAT: this line's time. WHY: the next minute's refusals are quiet.
    true
}

#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into())
}

#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn fresh_id(prefix: &str) -> String {
    let mut bytes = [0u8; 12];
    rand::Rng::fill(&mut rand::thread_rng(), &mut bytes);
    format!("{prefix}_{}", crate::store::hex(&bytes))
}

// ---- the routes -----------------------------------------------------------

#[allow(clippy::too_many_lines)] // WHAT: the route table in one function. WHY: one line per route; split, a route would have to be looked for in two places
pub fn router(server: Shared) -> Router {
    let limit = usize::try_from(server.config.largest_upload).unwrap_or(usize::MAX); // WHAT: the largest drawing or file the office takes. WHY: only the routes that take a whole file are given it.
    let uploads = DefaultBodyLimit::max(limit); // WHAT: the upload limit, as a layer. WHY: put on each upload route below, and nowhere else.
    let api = Router::new()
        .route("/health", get(health))
        .route("/openapi.json", get(openapi))
        .route("/auth/token", post(sign_in))
        .route("/setup", post(claim))
        .route("/join", post(join))
        .route("/admin/joining", get(read_joining).post(change_joining))
        .route("/admin/invites", get(list_invites).post(make_invite))
        .route("/admin/invites/:code", axum::routing::delete(drop_invite))
        .route("/me", get(me))
        .route("/me/password", post(change_password))
        .route("/signout", post(sign_out))
        .route("/me/keys", get(list_keys).post(make_key))
        .route("/keys/:id/revoke", post(revoke_key))
        .route("/sets/:id/markuplist", get(set_markuplist))
        .route("/projects/:id/markuplist", get(project_markuplist))
        .route("/admin/updates", get(read_updates).post(change_updates))
        .route("/admin/fleet", get(read_fleet).post(change_fleet))
        .route("/admin/remote", get(read_remote).post(change_remote).delete(turn_remote_off))
        .route("/projects", get(crate::projects::list).post(crate::projects::create))
        .route("/projects/:id", get(crate::projects::one))
        .route(
            "/projects/:id/people",
            get(crate::projects::who_is_on).post(crate::projects::change_who_is_on),
        )
        .route("/projects/:id/archive", post(crate::projects::archive))
        .route("/projects/:id/place", post(crate::projects::place))
        .route("/projects/:id/stamp", get(crate::projects::stamp))
        .route("/projects/:id/sets", get(sets_of))
        .route("/sets", post(upload_set).layer(uploads)) // WHAT: a drawing set, up to the upload limit. WHY: a stamped structural package is hundreds of megabytes; nothing else needs that much.
        .route("/sets/:id", get(one_set))
        .route("/sets/:id/file", get(set_file))
        .route("/sets/:id/sheets", get(sheets_of))
        .route("/sets/:id/scale", post(set_sheet_scale)) // WHAT: a sheet's scale set or cleared. WHY: the scale a person sets in the viewer is the office's, not one seat's
        .route("/sets/:id/markups", get(markups_of).post(add_markups))
        .route("/sets/:id/copy", post(copy_set))
        .route("/sets/:id/takeoff", get(takeoff_of))
        .route("/sets/:id/takeoff.csv", get(takeoff_csv))
        .route("/people", get(people).post(add_person))
        .route("/people/:id/role", post(change_role))
        .route("/people/:id/remove", post(remove_person))
        .route("/chests", get(chests).post(upload_chest).layer(uploads)) // WHAT: a tool chest file. WHY: the same limit as any upload.
        .route("/chests/:id/file", get(chest_file))
        .route("/plugins", get(plugins).post(add_plugin))
        .route("/plugins/:id/file", get(plugin_file))
        .route("/plugins/:id/run", post(run_plugin))
        .route("/plugins/:id/remove", post(remove_plugin))
        .route("/notices", get(list_notices).post(add_notice))
        .route("/notices/:id/test", post(test_notice))
        .route("/notices/:id/remove", post(remove_notice))
        .route("/license", get(read_license).post(add_license))
        .route("/office", get(crate::office::read)) // WHAT: the parts this Office Server runs. WHY: the Manager and the program show what an office has
        .route("/office/identity", get(crate::devices::identity)) // WHAT: the office certificate, when one is stored. WHY: an app marks the server verified by it (§2.4)
        .route("/devices/request", post(crate::devices::request)) // WHAT: a computer asks to be let in. WHY: codeless linking (docs/OFFICE-ENROLLMENT.md §3)
        .route("/devices/me", get(crate::devices::me)) // WHAT: how this computer stands. WHY: the waiting screen asks every 5 s
        .route("/devices", get(crate::devices::list)) // WHAT: every computer, newest waiting first. WHY: an admin's Computers list
        .route("/devices/:id/approve", post(crate::devices::approve)) // WHAT: let one in. WHY: §3
        .route("/devices/:id/refuse", post(crate::devices::refuse)) // WHAT: turn one down. WHY: §3
        .route("/devices/:id/remove", post(crate::devices::remove)) // WHAT: take one off. WHY: §3
        .route("/devices/:id/admin", post(crate::devices::make_admin)) // WHAT: make or unmake an admin. WHY: §3
        .route("/admin/citadel/forget-pin", post(crate::citadel::forget_pin)) // WHAT: Citadel Server's pin forgotten. WHY: after a reinstall, an administrator lets the next look keep the new one
        .route("/archetype/jobs", get(crate::archetype::list_jobs).post(crate::archetype::create_job)) // WHAT: Archetype's jobs, and a new one. WHY: the archetype part; 404 unless licensed; bodies are read after the checks
        .route("/archetype/jobs/:id", get(crate::archetype::one_job)) // WHAT: one job. WHY: who has it, its revision
        .route("/archetype/jobs/:id/files", get(crate::archetype::job_files)) // WHAT: a check-in's files. WHY: opened on any computer
        .route("/archetype/jobs/:id/history", get(crate::archetype::job_history)) // WHAT: who did what. WHY: every check-in kept
        .route("/archetype/jobs/:id/checkout", post(crate::archetype::check_out)) // WHAT: taken to work on. WHY: one person, one computer
        .route("/archetype/jobs/:id/checkin", post(crate::archetype::check_in)) // WHAT: work handed back. WHY: a new revision, never over another
        .route("/archetype/jobs/:id/release", post(crate::archetype::release)) // WHAT: given back. WHY: without checking anything in
        .route("/archetype/jobs/:id/takeback", post(crate::archetype::take_back)) // WHAT: taken back by an administrator. WHY: somebody went home with it
        .route("/archetype/files/missing", post(crate::archetype::missing_files)) // WHAT: which files a check-in must send. WHY: only those travel
        .route("/archetype/files/:digest", axum::routing::put(crate::archetype::put_file).get(crate::archetype::get_file)) // WHAT: a job's file, sent and fetched. WHY: only files sent to Archetype are handed out here
        .route("/cad/drawings", get(crate::cad::list).post(crate::cad::create)) // WHAT: the office's CAD drawings, and a new one. WHY: the cad part; 404 unless licensed; the body is read by the handler, after its checks, capped at CAD's 256 MB
        .route("/cad/drawings/:id", get(crate::cad::one)) // WHAT: one CAD drawing. WHY: who has it out, its version
        .route("/cad/drawings/:id/file", get(crate::cad::file).put(crate::cad::save)) // WHAT: its bytes, and a new version. WHY: opened and saved by Excalibur CAD; the body is read after the checks
        .route("/cad/drawings/:id/lock", post(crate::cad::lock).delete(crate::cad::unlock)) // WHAT: checked out and back in. WHY: one person changes a drawing at a time
        .route("/cad/drawings/:id/versions", get(crate::cad::versions)) // WHAT: every version. WHY: nothing is ever lost
        .route("/cad/drawings/:id/restore", post(crate::cad::restore)) // WHAT: an old version brought back. WHY: as a new version, the others kept
        .route("/cad/drawings/:id/archive", post(crate::cad::archive)) // WHAT: hidden, every version kept. WHY: administrators tidy the list without deleting anything
        .route("/audit", get(read_audit))
        .route("/audit.csv", get(audit_csv))
        .route("/admin/pin", post(set_pin))
        .route("/admin/releases", post(upload_release).layer(uploads)) // WHAT: an installer. WHY: the same limit as any upload.
        .route("/admin/releases/:version/ready", post(release_ready))
        .route("/update/latest", get(update_latest))
        .route("/update/:version/download", get(update_download))
        .route("/groups", get(crate::folders::groups).post(crate::folders::make_group)) // WHAT: groups of people. WHY: a folder can be given to groups.
        .route("/groups/:id/people", post(crate::folders::change_group)) // WHAT: somebody put in a group or taken out. WHY: that decides the folders they see.
        .route("/projects/:id/folders", get(crate::folders::folders_of).post(crate::folders::make_folders)) // WHAT: a project's folders, and who sees each. WHY: empty folders show, and each says who sees it.
        .route("/projects/:id/files", get(crate::folders::files_of)) // WHAT: a project's files that aren't drawings. WHY: listed in their folders.
        .route("/files", post(crate::folders::upload_file).layer(uploads)) // WHAT: a file of any kind put in a folder. WHY: a job's folder holds more than PDFs.
        .route("/files/:id/file", get(crate::folders::file_bytes)) // WHAT: a file's bytes. WHY: opened with its own program.
        .route("/files/:id/folder", post(crate::folders::move_file)) // WHAT: a file moved. WHY: follows a move in the company files.
        .route("/sets/:id/signoffs", get(crate::signoffs::of_set).post(crate::signoffs::ask)) // WHAT: a set's sign-offs, and asking for them. WHY: the shop signs travelers and tickets on View.
        .route("/signoffs", get(crate::signoffs::changes)) // WHAT: sign-offs changed since. WHY: the asker reads the signatures back.
        .route("/signoffs/:id/sign", post(crate::signoffs::sign)) // WHAT: a person signs a line. WHY: the signature itself.
        .route("/signoffs/:id/withdraw", post(crate::signoffs::withdraw)) // WHAT: a line taken back. WHY: not needed any more.
        .route("/signoffs/:id/signature.png", get(crate::signoffs::picture)) // WHAT: a signature as a picture. WHY: printed on the form.
        .route("/projects/:id/crew", get(crate::crew::who).post(crate::crew::change)) // WHAT: a job's crew kept by its program. WHY: Fabwire sets who sees each job on the iPads; /people is administrators' and by View's own ids
        .route("/projects/:id/tablet", get(crate::tablet::one).put(crate::tablet::put)) // WHAT: a job's tablet manifest, read by a tablet and set by Fabwire. WHY: shop and field are served only what the office put on their tablets (docs/TABLET-MANIFEST.md)
        .route("/tablet", get(crate::tablet::jobs)) // WHAT: the caller's tablet jobs. WHY: the tablet's job list
        .route("/sets/:id/folder", post(crate::folders::move_set)) // WHAT: a drawing set moved, with its issues. WHY: likewise.
        // WHAT: every matched route first checks that a key keeps to its purpose. WHY: one gate in front of all of them, so a new route is closed to sync keys unless it is put on SYNC_ROUTES on purpose.
        .route_layer(axum::middleware::from_fn_with_state(server.clone(), crate::devices::gate)) // WHAT: every matched route held to its door: an approved device's signature, before View's own checks. WHY: §4 and §5; inside the key check, so a sync key off its list is refused as before
        .route_layer(axum::middleware::from_fn_with_state(server.clone(), keys_keep_to_their_purpose))
        .route_layer(axum::middleware::from_fn_with_state(server.clone(), refusals_logged)) // WHAT: every 403 written in the server's log. WHY: somebody signed in walking the API for doors they may not open left no trace.
        // WHAT: every other route takes at most a small body. WHY: a JSON extractor reads the whole body before the handler asks who is calling, so a large limit everywhere let anybody, signed in or not, make the server hold hundreds of megabytes per request.
        .layer(DefaultBodyLimit::max(SMALL_BODY))
        // Who is connected, for the Fleet's board. Sees every API request,
        // records the signed-in ones, refuses nothing (crate::presence).
        .layer(axum::middleware::from_fn_with_state(
            server.clone(),
            crate::presence::seen,
        ))
        .layer(axum::middleware::from_fn_with_state(server.clone(), where_from)) // WHAT: the caller's address worked out once, first. WHY: every count of wrong tries and every log line uses it, and no caller can write it.
        .with_state(server.clone());

    // The product's API, and beside it the small maintenance surface the
    // Excalibur Fleet watches a shop's server through. Separate on purpose:
    // one is documented, versioned and for customers to build against; the
    // other is key-gated, undocumented in the OpenAPI description, and absent
    // altogether until somebody sets a key.
    Router::new()
        .nest(API_ROOT, api)
        .merge(crate::fleet::router(server.clone()))
        // Where an assistant asks about the quantities. Same token as the
        // API, and read-only: see the note at the top of `crate::mcp`.
        .merge(crate::mcp::router(server.clone()).route_layer(axum::middleware::from_fn_with_state(server.clone(), crate::devices::gate))) // WHAT: the assistant's door held by the device gate too. WHY: security review H1: a session from anywhere read the takeoffs here with no device; an assistant's own key still passes, as a key does
        .layer(axum::middleware::from_fn_with_state(server.clone(), origin_checked)) // WHAT: a browser page from anywhere else refused. WHY: DNS rebinding let a web page someone in the office opened claim an unclaimed server or join an open one (audit, 2026-11-11)
        .layer(axum::middleware::from_fn(marked)) // WHAT: every answer marked not to be kept, sniffed or framed. WHY: the API said none of it, so a proxy or a browser was left to guess.
        .layer(axum::middleware::from_fn(small_bodies_read_first)) // WHAT: a small body read whole before any door looks at it. WHY: a refusal sent with the body unread is lost to a reset on a Mac
        .layer(axum::middleware::from_fn_with_state(server, crate::cloud::https_only)) // WHAT: in the cloud, only a request the web front passed on over HTTPS, outermost. WHY: nothing that skipped HTTPS is read at all (crate::cloud); elsewhere it passes everything on
}

/// Refuses a request a web browser sent from a page that isn't on the
/// office's list (`HYPERVIEW_ALLOW_ORIGINS`). Browsers always say where a
/// page came from (`Origin`) on anything but a plain read; the seats, Fleet
/// and the tunnel's connector send no such header, so they are unaffected.
async fn origin_checked(
    State(server): State<Shared>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if let Some(origin) = request.headers().get(header::ORIGIN) {
        let named = origin.to_str().unwrap_or_default().trim_end_matches('/'); // WHAT: the page's origin, as sent. WHY: compared with the list
        if !server.config.allow_origins.iter().any(|allowed| allowed.trim_end_matches('/') == named) {
            return Denied(StatusCode::FORBIDDEN, Problem::new("forbidden", "Requests from web pages are not accepted here.")).into_response(); // WHAT: refused before any route. WHY: a page can't act as somebody in the office
        }
    }
    next.run(request).await
}

/// What every answer says about itself, unless its route already said:
/// not to be kept by a cache or proxy (it is somebody's drawings, or their
/// session), not to be read as anything but what it says it is, and never
/// shown inside another page or run as one.
const MARKS: &[(&str, &str)] = &[
    ("cache-control", "no-store"), // WHAT: keep no copy. WHY: a 'Cache Everything' rule in Cloudflare, or a proxy on a hotel network, would otherwise hand one person's answer to the next.
    ("x-content-type-options", "nosniff"), // WHAT: don't guess the kind. WHY: a file somebody put up must never be read as a page.
    ("content-security-policy", "default-src 'none'; frame-ancestors 'none'; sandbox"), // WHAT: nothing loads, nothing runs, nothing frames it. WHY: no answer of this server is a web page.
    ("x-frame-options", "DENY"), // WHAT: never inside a frame. WHY: the same, for browsers that read only this.
    ("referrer-policy", "no-referrer"), // WHAT: no address passed on. WHY: an address with an id in it stays here.
];

/// Adds [`MARKS`] to an answer that doesn't already carry them.
pub async fn marked(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let mut answer = next.run(request).await; // WHAT: the route's own answer. WHY: marked on its way out.
    for (name, value) in MARKS {
        if !answer.headers().contains_key(*name) {
            answer.headers_mut().insert(*name, header::HeaderValue::from_static(value)); // WHAT: added. WHY: a route that set its own keeps it.
        }
    }
    answer
}

/// Every path this server serves, for the test that keeps the description
/// honest. Kept beside the router above so they are changed together.
pub const ROUTES: &[(&str, &str)] = &[
    ("GET", "/health"),
    ("GET", "/openapi.json"),
    ("POST", "/auth/token"),
    ("POST", "/setup"),
    ("POST", "/join"),
    ("GET", "/admin/joining"),
    ("POST", "/admin/joining"),
    ("GET", "/me"),
    ("POST", "/me/password"),
    ("POST", "/signout"),
    ("GET", "/me/keys"),
    ("POST", "/me/keys"),
    ("POST", "/keys/{id}/revoke"),
    ("GET", "/sets/{id}/markuplist"),
    ("GET", "/projects/{id}/markuplist"),
    ("GET", "/admin/updates"),
    ("POST", "/admin/updates"),
    ("GET", "/admin/fleet"),
    ("POST", "/admin/fleet"),
    ("GET", "/admin/invites"), // WHAT: the invitations. WHY: audit: described, so the openapi and the role and key tests cover it
    ("POST", "/admin/invites"), // WHAT: one made. WHY: likewise
    ("DELETE", "/admin/invites/{code}"), // WHAT: one thrown away. WHY: likewise
    ("GET", "/admin/remote"), // WHAT: reaching the office from outside. WHY: likewise
    ("POST", "/admin/remote"), // WHAT: turned on. WHY: likewise
    ("DELETE", "/admin/remote"), // WHAT: turned off. WHY: likewise
    ("GET", "/projects"),
    ("POST", "/projects"),
    ("GET", "/projects/{id}"),
    ("POST", "/projects/{id}/archive"),
    ("POST", "/projects/{id}/place"),
    ("GET", "/projects/{id}/stamp"),
    ("GET", "/projects/{id}/sets"),
    ("POST", "/sets"),
    ("GET", "/sets/{id}"),
    ("GET", "/sets/{id}/file"),
    ("POST", "/sets/{id}/copy"),
    ("GET", "/sets/{id}/sheets"),
    ("GET", "/sets/{id}/markups"),
    ("POST", "/sets/{id}/markups"),
    ("POST", "/sets/{id}/scale"), // WHAT: a sheet's scale set or cleared. WHY: listed with every route served
    ("GET", "/sets/{id}/takeoff"),
    ("GET", "/sets/{id}/takeoff.csv"),
    ("GET", "/people"),
    ("POST", "/people"),
    ("POST", "/people/{id}/role"),
    ("POST", "/people/{id}/remove"),
    ("GET", "/projects/{id}/people"), // WHAT: who is on a project. WHY: likewise
    ("POST", "/projects/{id}/people"), // WHAT: put on or taken off. WHY: likewise
    ("GET", "/chests"),
    ("POST", "/chests"),
    ("GET", "/notices"),
    ("POST", "/notices"),
    ("POST", "/notices/{id}/test"),
    ("POST", "/notices/{id}/remove"),
    ("GET", "/license"),
    ("POST", "/license"),
    ("GET", "/office"), // WHAT: the Office Server's parts. WHY: described, so the test holds the two together
    ("GET", "/office/identity"), // WHAT: the office certificate. WHY: likewise
    ("POST", "/devices/request"), // WHAT: a computer asks to be let in. WHY: likewise
    ("GET", "/devices/me"), // WHAT: how it stands. WHY: likewise
    ("GET", "/devices"), // WHAT: the list. WHY: likewise
    ("POST", "/devices/{id}/approve"), // WHAT: approve. WHY: likewise
    ("POST", "/devices/{id}/refuse"), // WHAT: refuse. WHY: likewise
    ("POST", "/devices/{id}/remove"), // WHAT: remove. WHY: likewise
    ("POST", "/devices/{id}/admin"), // WHAT: admin on or off. WHY: likewise
    ("POST", "/admin/citadel/forget-pin"), // WHAT: Citadel's pin forgotten. WHY: likewise
    ("GET", "/archetype/jobs"), // WHAT: Archetype's jobs. WHY: likewise
    ("POST", "/archetype/jobs"), // WHAT: a new one. WHY: likewise
    ("GET", "/archetype/jobs/{id}"), // WHAT: one. WHY: likewise
    ("GET", "/archetype/jobs/{id}/files"), // WHAT: its files. WHY: likewise
    ("GET", "/archetype/jobs/{id}/history"), // WHAT: its history. WHY: likewise
    ("POST", "/archetype/jobs/{id}/checkout"), // WHAT: checked out. WHY: likewise
    ("POST", "/archetype/jobs/{id}/checkin"), // WHAT: checked in. WHY: likewise
    ("POST", "/archetype/jobs/{id}/release"), // WHAT: given back. WHY: likewise
    ("POST", "/archetype/jobs/{id}/takeback"), // WHAT: taken back. WHY: likewise
    ("POST", "/archetype/files/missing"), // WHAT: files to send. WHY: likewise
    ("PUT", "/archetype/files/{digest}"), // WHAT: a file sent. WHY: likewise
    ("GET", "/archetype/files/{digest}"), // WHAT: a file fetched. WHY: likewise
    ("GET", "/cad/drawings"), // WHAT: CAD drawings. WHY: likewise
    ("POST", "/cad/drawings"), // WHAT: a new CAD drawing. WHY: likewise
    ("GET", "/cad/drawings/{id}"), // WHAT: one. WHY: likewise
    ("GET", "/cad/drawings/{id}/file"), // WHAT: its bytes. WHY: likewise
    ("PUT", "/cad/drawings/{id}/file"), // WHAT: a new version. WHY: likewise
    ("POST", "/cad/drawings/{id}/lock"), // WHAT: checked out. WHY: likewise
    ("DELETE", "/cad/drawings/{id}/lock"), // WHAT: checked in. WHY: likewise
    ("GET", "/cad/drawings/{id}/versions"), // WHAT: its versions. WHY: likewise
    ("POST", "/cad/drawings/{id}/restore"), // WHAT: one brought back. WHY: likewise
    ("POST", "/cad/drawings/{id}/archive"), // WHAT: hidden. WHY: likewise
    ("GET", "/audit"),
    ("GET", "/audit.csv"),
    ("POST", "/admin/pin"),
    ("POST", "/admin/releases"),
    ("POST", "/admin/releases/{version}/ready"),
    ("GET", "/chests/{id}/file"),
    ("GET", "/plugins"),
    ("POST", "/plugins"),
    ("GET", "/plugins/{id}/file"),
    ("POST", "/plugins/{id}/run"),
    ("POST", "/plugins/{id}/remove"),
    ("GET", "/update/latest"),
    ("GET", "/update/{version}/download"),
    ("GET", "/groups"), // WHAT: every group. WHY: described, so the test holds the two together.
    ("POST", "/groups"), // WHAT: a group made. WHY: likewise.
    ("POST", "/groups/{id}/people"), // WHAT: who is in a group. WHY: likewise.
    ("GET", "/projects/{id}/folders"), // WHAT: a project's folders. WHY: likewise.
    ("POST", "/projects/{id}/folders"), // WHAT: folders made, and who sees them. WHY: likewise.
    ("GET", "/projects/{id}/files"), // WHAT: a project's files. WHY: likewise.
    ("POST", "/files"), // WHAT: a file put up. WHY: likewise.
    ("GET", "/files/{id}/file"), // WHAT: a file's bytes. WHY: likewise.
    ("POST", "/files/{id}/folder"), // WHAT: a file moved. WHY: likewise.
    ("POST", "/sets/{id}/folder"), // WHAT: a set moved. WHY: likewise.
    ("GET", "/sets/{id}/signoffs"), // WHAT: a set's sign-offs. WHY: the shop signs travelers and tickets on View.
    ("POST", "/sets/{id}/signoffs"), // WHAT: sign-offs asked for. WHY: likewise.
    ("GET", "/signoffs"), // WHAT: sign-offs changed since. WHY: the signatures read back.
    ("POST", "/signoffs/{id}/sign"), // WHAT: a person signs. WHY: the signature itself.
    ("POST", "/signoffs/{id}/withdraw"), // WHAT: a line taken back. WHY: no longer needed.
    ("GET", "/signoffs/{id}/signature.png"), // WHAT: a signature's picture. WHY: printed on the form.
    ("GET", "/projects/{id}/tablet"), // WHAT: a job's tablet manifest as the caller's tablet shows it. WHY: docs/TABLET-MANIFEST.md
    ("PUT", "/projects/{id}/tablet"), // WHAT: a job's tablet manifest set, by Fabwire's sync key only. WHY: likewise
    ("GET", "/projects/{id}/crew"), // WHAT: who is on a project, by sign-in, for Fabwire's key. WHY: described, so the openapi and the door tests cover it
    ("POST", "/projects/{id}/crew"), // WHAT: a sign-in put on or taken off, by Fabwire's key. WHY: likewise
    ("GET", "/tablet"), // WHAT: the caller's tablet jobs. WHY: likewise
];

// ---- is it there ----------------------------------------------------------

async fn health(State(server): State<Shared>, headers: HeaderMap) -> Json<Health> {
    // Claimed unless the server can prove otherwise. If the database cannot be
    // read, the honest answer is not "help yourself" — a client that is told a
    // server is unclaimed offers to take it over.
    let claimed = server.config.in_the_cloud() || !server.store.is_empty().unwrap_or(false); // WHAT: always claimed in the cloud. WHY: a cloud server is set up by Excalibur with an administrator's invitation, never claimed over the internet
    Json(Health {
        ok: true,
        api_version: API_VERSION,
        version: VERSION.to_string(),
        name: installation_name(&server),
        claimed,
        joining: if claimed { joining_for(how_joining(&server).0, from_outside(&headers)) } else { String::new() }, // WHAT: said as this caller is treated. WHY: "open" told strangers on the internet there was a door
        // Only when it has been checked from the outside. Handing a seat an
        // address that does not answer is worse than handing it nothing: it
        // would try the broken one in a truck and conclude the server is
        // down.
        reachable_at: match server.tunnel.state_now() {
            crate::tunnel::State::On { address } => Some(address),
            _ => None,
        },
        secure_port: server.secure_port.get().copied(), // WHAT: this server's HTTPS port, once it is listening. WHY: a seat moves there; never claimed before it listens
        product: "excalibur-office".into(), // WHAT: what this server is. WHY: Archetype's seats find their jobs under its archetype part
    })
}

async fn openapi(State(server): State<Shared>) -> Json<serde_json::Value> {
    Json(crate::openapi::document(&installation_name(&server)))
}

/// What this installation is called. Whoever set the server up named it, and
/// that beats whatever the machine it runs on was started with — the person who
/// typed "Example Steel" should see "Example Steel", not "Hyperview".
pub fn installation_name(server: &Server) -> String {
    server
        .store
        .setting(settings::COMPANY)
        .ok()
        .flatten()
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| server.config.name.clone())
}

/// Where the answers to "who set this up and how do people get in" are kept.
pub mod settings {
    pub const COMPANY: &str = "company";
    pub const JOINING: &str = "joining";
    pub const JOIN_CODE: &str = "join_code";
    pub const JOIN_ROLE: &str = "join_role";
    /// When the join code stops working, as an RFC 3339 date and time.
    /// Empty means never, which is what every server did before this and
    /// what an administrator has to choose on purpose from now on.
    pub const JOIN_UNTIL: &str = "join_until";
    /// This installation's own name for itself, made once and kept. Not a
    /// secret and not a key: it exists so that one server heard twice on a
    /// network is recognised as one server.
    pub const INSTALLATION: &str = "installation";
}

/// This installation's id, made on first use and kept from then on.
pub fn installation_id(server: &Server) -> String {
    if let Ok(Some(id)) = server.store.setting(settings::INSTALLATION) {
        if !id.trim().is_empty() {
            return id;
        }
    }
    let fresh = fresh_id("inst");
    let _ = server.store.set_setting(settings::INSTALLATION, &fresh);
    fresh
}

/// How many days a change asked for, if it asked.
fn days_of(body: &ChangeJoining) -> Option<u32> {
    body.days.filter(|d| *d > 0)
}

/// A date that many days from now, as the settings store it.
pub(crate) fn in_days(days: u32) -> String {
    let days = days.min(auth::LONGEST_KEY_DAYS); // WHAT: at most ten years. WHY: a huge number overflowed the date and ended the request (audit, 2026-11-11)
    let when = time::OffsetDateTime::now_utc() + time::Duration::days(i64::from(days));
    when.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// Whether the join code has run out, and when it does.
///
/// A join code is one server-wide secret that names nobody and is not used
/// up. That was defensible while the only way to type it was to be standing
/// in the building; with a public address it is the weakest thing about the
/// server, because one code shared in one group chat in 2026 still works in
/// 2028. So it can now be given a date, and after that date it is simply not
/// a code any more.
///
/// Empty means never, which is what every existing server has. They are not
/// broken by this and nothing changes under them.
pub fn join_runs_out(server: &Server) -> Option<String> {
    server
        .store
        .setting(settings::JOIN_UNTIL)
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
}

/// True when the code has a date on it and that date has gone by.
pub fn join_has_run_out(server: &Server) -> bool {
    let Some(until) = join_runs_out(server) else {
        return false;
    };
    ran_out(&until, &crate::audit::now())
}

/// Kept apart from the clock so it can be tested without waiting a day.
fn ran_out(until: &str, now: &str) -> bool {
    // Both are RFC 3339 in UTC, which compares correctly as text. A date
    // nobody can parse is treated as run out rather than as forever: the
    // safe way round for a secret that lets somebody in.
    match (until.trim(), now.trim()) {
        ("", _) => false,
        (until, now) if until.len() < 10 => {
            let _ = now;
            true
        }
        (until, now) => until < now,
    }
}

/// How people get accounts, and the code if there is one.
fn how_joining(server: &Server) -> (String, String, String) {
    let how = server
        .store
        .setting(settings::JOINING)
        .ok()
        .flatten()
        .unwrap_or_else(|| "closed".into());
    let code = server
        .store
        .setting(settings::JOIN_CODE)
        .ok()
        .flatten()
        .unwrap_or_default();
    let role = server
        .store
        .setting(settings::JOIN_ROLE)
        .ok()
        .flatten()
        .unwrap_or_else(|| "estimator".into());
    (how, code, role)
}

// ---- signing in -----------------------------------------------------------

#[allow(clippy::too_many_lines)] // WHAT: one request's checks in one function. WHY: they run in this order and each leans on the one before; split, the gate a reviewer must read in order would be scattered
async fn sign_in(
    State(server): State<Shared>,
    headers: HeaderMap,
    grace: Option<axum::Extension<crate::devices::Grace>>, // WHAT: how the gate let this sign-in past during the upgrade grace, if it did. WHY: then only an account older than the device list may sign in
    Json(body): Json<SignIn>,
) -> Answer<Json<Session>> {
    let email = body.email.trim().to_lowercase();
    let from = seen_from(&headers);
    if email.chars().count() > 254 || email.chars().any(char::is_control) {
        return Err(Denied(
            StatusCode::UNAUTHORIZED,
            Problem::new("unauthorised", "That email address and password do not match."),
        )); // WHAT: refused before anything is kept or written. WHY: no account has such an address, and a megabyte one a try filled the audit log (audit, 2026-11-11)
    }

    // The account is looked up first (one indexed read, no password check),
    // so that a real account's count can be kept for good. Counted against
    // the account and against the address, because each catches what the
    // other misses: one address working through a list of people, and one
    // account guessed at from a hundred addresses.
    let session = server
        .store
        .with(|db| {
            let found: Option<(String, String, String, String)> = db
                .query_row(
                    "SELECT id, name, password, role FROM people WHERE lower(email) = ?1",
                    params![email],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            Ok(found) // WHAT: the account, if there is one. WHY: decides whether its count is kept for good.
        })
        .map_err(|e| Denied::broke("look you up", e))?;

    let counted = crate::patience::counted_as(&from); // WHAT: the address as it is counted: an IPv6 caller by its /64. WHY: a new address from the same /64 is the same caller.
    // WHAT: the account counted apart for tries from the internet. WHY: a stranger's wrong guesses through the tunnel made the account wait on the office network too, so anybody who knew an administrator's address could lock them out (audit, 2026-11-11)
    let account = if from_outside(&headers) { format!("{email}\u{1}outside") } else { email.clone() };
    let real: &[&str] = if session.is_some() { &[account.as_str()] } else { &[] }; // WHAT: the account, when there is one. WHY: a real account's count is never forgotten to make room.
    // WHAT: asked and counted in one step: this try is counted as wrong before it is checked, and a right password clears it below. WHY: asked and counted apart, a burst sent together was all asked before any was counted.
    if let Err(owed) = server
        .patience
        .begin_keeping(crate::patience::SIGNING_IN, &[account.as_str(), counted.as_str()], real)
    {
        if refusal_worth_a_line(&server, &format!("wait:{counted}")) {
            record(
                &server,
                &crate::audit::Entry::new(crate::audit::action::SIGN_IN_REFUSED, &email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
                    .saying("too many wrong tries")
                    .from(from.clone()),
            ); // WHAT: written once a minute an address. WHY: every refused try wrote a line, so the limit didn't slow the log
        }
        return Err(Denied(
            StatusCode::TOO_MANY_REQUESTS,
            Problem::new("too_many", crate::patience::refusal(owed)), // WHAT: the wait, in words. WHY: said to whoever is told to wait.
        ));
    }

    // The same answer whether the address is unknown or the password is wrong.
    // Telling somebody which one they got right is telling them half of it.
    let Some((id, name, stored, role)) = session else {
        // Somebody trying addresses is exactly what an administrator wants to
        // see in the log, and it was the one refusal that went unrecorded.
        record(
            &server,
            &crate::audit::Entry::new(crate::audit::action::SIGN_IN_REFUSED, &email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
                .saying("no account with that address")
                .from(from.clone()),
        );
        // Counted even though there is no such account (by `begin`, above):
        // somebody working through a list of addresses is the case this is
        // for. And checked against a password all the same, so the answer
        // takes as long as a wrong password does: an answer that came back
        // at once said which addresses have no account.
        let _ = auth::password_matches_in_turn(&body.password, auth::no_such_account()).await; // WHAT: a password check that can never pass. WHY: the time it takes is the same as a real one, so timing tells nobody whether the account exists.
        return Err(Denied(
            StatusCode::UNAUTHORIZED,
            Problem::new("unauthorised", "That email address and password do not match."),
        ));
    };
    if !auth::password_matches_in_turn(&body.password, &stored).await {
        record(
            &server,
            &crate::audit::Entry::new(crate::audit::action::SIGN_IN_REFUSED, &email) // WHAT: the address as checked. WHY: the raw one could be padded out
                .by(&id)
                .saying("the password did not match")
                .from(from.clone()),
        );
        // WHAT: nothing more to count. WHY: `begin` counted this try already.
        return Err(Denied(
            StatusCode::UNAUTHORIZED,
            Problem::new("unauthorised", "That email address and password do not match."),
        ));
    }

    if let Some(axum::Extension(grace)) = &grace {
        crate::devices::signed_in_in_grace(&server, grace, &id, &email, &role, &from)?; // WHAT: the grace's own rule, and a waiting computer approved. WHY: docs/OFFICE-ENROLLMENT.md §3a
    }

    // Right. Whatever was held against them goes.
    server.patience.right(&account); // WHAT: the account's count, as it was counted here. WHY: the same name `begin` used
    server.patience.right(&counted); // WHAT: the address's count, as it was counted. WHY: the same name `begin` used.

    let (token, hashed) = auth::new_token();
    let issued = time::OffsetDateTime::now_utc();
    let expires = issued + time::Duration::days(auth::SESSION_DAYS);
    let format = &time::format_description::well_known::Rfc3339;
    let (issued_text, expires_text) = (
        issued.format(format).unwrap_or_default(),
        expires.format(format).unwrap_or_default(),
    );
    server
        .store
        .with(|db| {
            db.execute(
                "INSERT INTO sessions (token, person, issued, expires) VALUES (?1, ?2, ?3, ?4)",
                params![hashed, id, issued_text, expires_text],
            )?;
            Ok(())
        })
        .map_err(|e| Denied::broke("start a session", e))?;

    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::SIGNED_IN, &body.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&id)
            .from(seen_from(&headers)),
    );

    Ok(Json(Session {
        token,
        expires_in: (auth::SESSION_DAYS * 24 * 60 * 60) as u64,
        user: User {
            id,
            name,
            email,
            role: auth::role_from(&role),
        },
        api_version: API_VERSION,
    }))
}

/// `GET /me`: the person, and — when the request came with a key — which key
/// and what it may do, so a program can refuse to run on a key with more
/// power than it needs.
#[derive(serde::Serialize)]
struct Me {
    #[serde(flatten)]
    user: User, // WHAT: id, name, email and role, as before. WHY: every program already reads these; they stay where they were.
    may_administer: bool, // WHAT: whether this token can run the server. WHY: a program checks it and refuses a token that can; a key never can.
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<MeKey>, // WHAT: the key acting, absent for a signed-in person. WHY: so a program can see it holds the kind of key it asked for.
}

/// The key a request came with, as `/me` describes it. Never the key itself.
#[derive(serde::Serialize)]
struct MeKey {
    id: String, // WHAT: the key's id. WHY: the one to find in the list and take back.
    name: String, // WHAT: what it was called. WHY: how a person recognises it.
    purpose: String, // WHAT: assistant, integration or sync. WHY: what it was made to do.
    #[serde(skip_serializing_if = "Option::is_none")]
    expires: Option<String>, // WHAT: when it stops working, if ever. WHY: so a program can warn before it does.
}

async fn me(State(server): State<Shared>, headers: HeaderMap) -> Answer<Json<Me>> {
    let who = caller(&server, &headers)?; // WHAT: whoever is asking, by session or by key. WHY: /me answers both.
    let may_administer = who.key.is_none() && who.role.may_administer(); // WHAT: true only for a signed-in administrator. WHY: the same rule `administrator()` applies.
    let key = who.key.clone().map(|k| MeKey { id: k.id, name: k.name, purpose: k.purpose, expires: k.expires }); // WHAT: the key's description. WHY: never the secret, only what it is.
    Ok(Json(Me { user: who.as_user(), may_administer, key })) // WHAT: the answer. WHY: a superset of what /me always said.
}

async fn change_password(
    State(server): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<hub::ChangePassword>,
) -> Answer<Json<serde_json::Value>> {
    if bearer(&headers).is_some_and(|t| t.starts_with(auth::KEY_PREFIX)) {
        // WHAT: any key refused before anything is weighed. WHY: changing a password is a person's, signed in; a stolen key must not be a way to guess or change its maker's password.
        return Err(Denied::not_with_this_key("change a password"));
    }
    let who = caller(&server, &headers)?; // WHAT: the signed-in person. WHY: only a session gets this far.
    let email = who.email.trim().to_lowercase(); // WHAT: the account, spelt the way sign-in counts it. WHY: wrong tries here and at sign-in add up against the same account.
    let from = crate::patience::counted_as(&seen_from(&headers)); // WHAT: where the request came from, as it is counted. WHY: counted too, as sign-in does.
    check_password(&body.new)?; // WHAT: the new password's length checked first. WHY: a short one is refused without counting as a guess at the current one.
    if let Err(owed) = server.patience.begin_keeping(crate::patience::SIGNING_IN, &[email.as_str(), from.as_str()], &[email.as_str()]) {
        // WHAT: too many wrong current passwords lately: refused before the password is checked; otherwise this try is counted until it proves right. WHY: the same limit as sign-in, so this door is no faster for guessing, even in a burst.
        return Err(Denied(StatusCode::TOO_MANY_REQUESTS, Problem::new("too_many", crate::patience::refusal(owed)))); // WHAT: refused, saying how long to wait. WHY: the sentence is handed over as it is made
    }
    let stored: String = server
        .store
        .with(|db| {
            Ok(db.query_row(
                "SELECT password FROM people WHERE id = ?1",
                params![who.id],
                |r| r.get(0),
            )?)
        })
        .map_err(|e| Denied::broke("look you up", e))?;
    if !auth::password_matches_in_turn(&body.current, &stored).await {
        // WHAT: nothing more to count. WHY: `begin` counted this try against the account and the address already.
        return Err(Denied(
            StatusCode::UNAUTHORIZED,
            Problem::new("unauthorised", "That is not your current password."),
        ));
    }
    server.patience.right(&email); // WHAT: the right password clears the account's count. WHY: as a right sign-in does.
    server.patience.right(&from); // WHAT: and the address's. WHY: likewise.
    let hashed = auth::hash_password_in_turn(&body.new).await.map_err(|e| Denied::broke("keep that password", e))?;
    // Every other place this person is signed in stops working: changing a
    // password is very often what somebody does because they think somebody
    // else has it.
    let keep = bearer(&headers).map(|t| auth::token_hash(&t)).unwrap_or_default();
    server
        .store
        .with(|db| {
            db.execute(
                "UPDATE people SET password = ?1 WHERE id = ?2",
                params![hashed, who.id],
            )?;
            db.execute(
                "DELETE FROM sessions WHERE person = ?1 AND token != ?2",
                params![who.id, keep],
            )?;
            Ok(())
        })
        .map_err(|e| Denied::broke("change that password", e))?;
    tracing::info!("{} changed their password", who.email);
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::CHANGED_PASSWORD, &who.email).by(&who.id), // WHAT: the audit line, lent to the log. WHY: written there, not kept
    );
    Ok(Json(serde_json::json!({ "changed": true })))
}

fn update_settings(server: &Server) -> hub::UpdateSettings {
    use crate::updates::settings;
    let setting = |key: &str| server.store.setting(key).ok().flatten();
    let offering = server
        .store
        .with(|db| {
            // Every platform, not just this server's own: what the office is
            // offering is a version, and the Mac seats in it are offered the
            // same one as the Windows seats.
            let mut statement =
                db.prepare("SELECT DISTINCT version FROM releases WHERE ready = 1")?;
            let all = statement
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(all)
        })
        .unwrap_or_default()
        .into_iter()
        .max_by(|a, b| hub::update::compare(a, b));
    hub::UpdateSettings {
        running: crate::VERSION.to_string(),
        channel: match crate::updates::office_channel(server) {
            Channel::Preview => "early".into(),
            Channel::Stable => "stable".into(),
        },
        checked: setting(settings::CHECKED),
        note: setting(settings::NOTE),
        offering,
    }
}

async fn read_updates(
    State(server): State<Shared>,
    headers: HeaderMap,
) -> Answer<Json<hub::UpdateSettings>> {
    administrator(&server, &headers)?;
    Ok(Json(update_settings(&server)))
}

#[derive(Deserialize)]
pub struct ChangeUpdates {
    pub channel: String,
}

async fn change_updates(
    State(server): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<ChangeUpdates>,
) -> Answer<Json<hub::UpdateSettings>> {
    let who = administrator(&server, &headers)?;
    let channel = match body.channel.trim() {
        "stable" => "stable",
        "early" | "preview" => "preview",
        other => {
            return Err(Denied::wrong(format!(
                "'{other}' is not a way of getting updates. Use 'stable' or 'early'."
            )))
        }
    };
    server
        .store
        .set_setting(crate::updates::settings::CHANNEL, channel)
        .map_err(|e| Denied::broke("change how this server updates", e))?;
    tracing::info!("{} set updates to {channel}", who.email);
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::CHANGED_SETTING, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about("update channel")
            .saying(channel),
    );
    Ok(Json(update_settings(&server)))
}

async fn read_fleet(
    State(server): State<Shared>,
    headers: HeaderMap,
) -> Answer<Json<hub::FleetAccess>> {
    administrator(&server, &headers)?;
    Ok(Json(hub::FleetAccess {
        on: crate::fleet::fleet_is_on(&server),
        key: None,
    }))
}

fn remote_now(server: &Server) -> hub::Remote {
    use crate::tunnel::State;
    let state = server.tunnel.state_now();
    let said = state.in_words();
    let hostname = crate::tunnel::held(&server.store).map(|(_, host)| host);
    hub::Remote {
        off: matches!(state, State::Off),
        sealed: matches!(state, State::Sealed),
        starting: matches!(state, State::Starting),
        on: matches!(state, State::On { .. }),
        hostname,
        said,
    }
}

async fn read_remote(State(server): State<Shared>, headers: HeaderMap) -> Answer<Json<hub::Remote>> {
    administrator(&server, &headers)?;
    Ok(Json(remote_now(&server)))
}

#[derive(Deserialize)]
pub struct ChangeRemote {
    pub token: String,
    pub hostname: String,
}

async fn change_remote(
    State(server): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<ChangeRemote>,
) -> Answer<Json<hub::Remote>> {
    let who = administrator(&server, &headers)?;
    if server.config.in_the_cloud() {
        return Err(Denied::wrong("This server is in Excalibur's cloud and already has its own web address, so it needs no tunnel.")); // WHAT: refused before anything is kept. WHY: a cloud server is reached at its own address; a tunnel would be a second door nobody watches
    }
    // A sealed server refuses before anything is stored, so a token never
    // even lands on disk somewhere it could not be used.
    if hub::sealed::is_sealed() {
        return Err(Denied::wrong(
            "This server is sealed, so it makes no outward connections at all \u{2014} including this one. That is what the Sealed edition is.",
        ));
    }
    let token = crate::tunnel::a_token(&body.token).map_err(Denied::wrong)?; // WHAT: the token, or a bad request saying why. WHY: checked before it is kept
    let hostname =
        crate::tunnel::a_hostname(&body.hostname).map_err(Denied::wrong)?; // WHAT: the hostname, likewise. WHY: the same
    crate::tunnel::remember(&server.store, &token, &hostname)
        .map_err(|e| Denied::broke("keep the tunnel settings", e))?;
    // Whatever was running before belongs to the old token.
    server.tunnel.stop();
    crate::tunnel::start(&server.tunnel, &server.config.data, token, hostname.clone());
    // Recorded without the token. An audit line is read by people and kept
    // forever; the secret is not part of what happened.
    let _ = server.store.audit(
        &crate::audit::Entry::new("remote_access_on", &who.email)
            .by(&who.id)
            .about(hostname.clone()),
    );
    tracing::info!("{} turned remote access on at {hostname}", who.email);
    Ok(Json(remote_now(&server)))
}

async fn turn_remote_off(
    State(server): State<Shared>,
    headers: HeaderMap,
    _sent: Unused,
) -> Answer<Json<hub::Remote>> {
    let who = administrator(&server, &headers)?;
    server.tunnel.stop();
    crate::tunnel::forget(&server.store)
        .map_err(|e| Denied::broke("forget the tunnel settings", e))?;
    let _ = server.store.audit(
        &crate::audit::Entry::new("remote_access_off", &who.email).by(&who.id),
    );
    tracing::info!("{} turned remote access off", who.email);
    Ok(Json(remote_now(&server)))
}

#[derive(Deserialize)]
pub struct ChangeFleet {
    pub on: bool,
}

async fn change_fleet(
    State(server): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<ChangeFleet>,
) -> Answer<Json<hub::FleetAccess>> {
    let who = administrator(&server, &headers)?;
    let key = crate::fleet::set_fleet_access(&server, body.on)
        .map_err(|e| Denied::broke("change the Fleet's access", e))?;
    tracing::info!(
        "{} {} Excalibur Fleet's access",
        who.email,
        if body.on { "turned on" } else { "turned off" }
    );
    Ok(Json(hub::FleetAccess { on: body.on, key }))
}

// ---- projects -------------------------------------------------------------

// ---- drawing sets ---------------------------------------------------------

/// The columns a drawing set is read from, in the order [`set_from_row`]
/// takes them.
pub(crate) const SET_COLUMNS: &str = "id, project, name, filename, digest, bytes, sheets, uploaded, \
                                      uploaded_by, revision, supersedes, superseded_by, folder";

pub(crate) fn set_from_row(r: &rusqlite::Row) -> rusqlite::Result<DrawingSet> {
    Ok(DrawingSet {
        id: r.get(0)?,
        project: r.get(1)?,
        name: r.get(2)?,
        filename: r.get(3)?,
        digest: r.get(4)?,
        bytes: int::unsigned(r.get(5)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
        sheets: int::index(r.get(6)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
        uploaded: r.get(7)?,
        uploaded_by: r.get(8)?,
        revision: int::unsigned(r.get(9)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
        supersedes: r.get(10)?,
        superseded_by: r.get(11)?,
        already_here: false,
        carried_forward: 0,
        carry_note: None,
        folder: r.get(12)?,
    })
}

/// The one gate for a project and everything hanging off it.
///
/// Every route that reaches a project, a set, a sheet, a markup or a takeoff
/// goes through this or through [`may_reach_set`]. The rule lives in the
/// store so a listing and a direct fetch can never disagree -- and the answer
/// when somebody may not is the same "not found" they would get for a project
/// that does not exist, so nobody learns a job exists by being refused it.
pub(crate) fn may_reach_project(server: &Server, who: &Who, project: &str) -> Answer<()> {
    if who.is_key(auth::purpose::SYNC) {
        return sync_may_reach(server, project); // WHAT: a sync key's own, narrower rule. WHY: it keeps a program's own projects in step and has no business with anybody else's.
    }
    let allowed = server
        .store
        .may_see(project, &who.id, who.role == Role::Admin)
        .map_err(|e| Denied::broke("check who is on that project", e))?;
    if allowed {
        Ok(())
    } else {
        Err(Denied::missing("project"))
    }
}

/// A sync key reaches a project only when a program filed it under a
/// reference (`fabwire:bid:2630`): the projects programs keep in step, never a
/// job somebody made by hand. Its maker is an administrator, so this is always
/// less than they could reach themselves. Refused as "not found", the same as
/// every other refusal of a project.
fn sync_may_reach(server: &Server, project: &str) -> Answer<()> {
    let filed = server
        .store
        .with(|db| {
            Ok(db
                .query_row(
                    "SELECT reference IS NOT NULL FROM projects WHERE id = ?1", // WHAT: whether the project carries a program's reference. WHY: that is what marks it as a program's to keep in step.
                    params![project],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?)
        })
        .map_err(|e| Denied::broke("check that project", e))?; // WHAT: a database failure said plainly. WHY: never read as "allowed".
    match filed {
        Some(true) => Ok(()), // WHAT: a program's project. WHY: exactly what a sync key is for.
        _ => Err(Denied::missing("project")), // WHAT: missing, or made by hand. WHY: indistinguishable from outside, so nobody learns a job exists.
    }
}

/// The same, for anything named by a drawing set: the set's own project
/// decides.
pub(crate) fn may_reach_set(server: &Server, who: &Who, set: &str) -> Answer<()> {
    let project = server
        .store
        .with(|db| {
            Ok(db
                .query_row(
                    "SELECT project, folder, superseded_by IS NOT NULL FROM sets WHERE id = ?1", // WHAT: the set's project, its folder and whether it was replaced. WHY: all three decide who may reach it.
                    params![set],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, bool>(2)?)),
                )
                .optional()?)
        })
        .map_err(|e| Denied::broke("find that drawing set", e))?;
    match project {
        // A set nobody can find is refused the same way as one somebody may
        // not have, so the two are indistinguishable from outside.
        None => Err(Denied::missing("drawing set")),
        Some((project, folder, superseded)) => {
            may_reach_project(server, who, &project)?; // WHAT: the project's gate, as before. WHY: a job they are not on is not there for them.
            if crate::folders::sight(server, &project, who)?.sees_set(folder.as_deref(), set, superseded) { Ok(()) } else { Err(Denied::missing("drawing set")) } // WHAT: the folder's gate and the job's tablet manifest. WHY: a tablet account is served only the manifest's current sets, on top of the folder rules (docs/TABLET-MANIFEST.md §5).
        }
    }
}

pub(crate) fn read_set(db: &Connection, id: &str) -> rusqlite::Result<Option<DrawingSet>> {
    db.query_row(
        &format!("SELECT {SET_COLUMNS} FROM sets WHERE id = ?1"),
        params![id],
        set_from_row,
    )
    .optional()
}

#[derive(Deserialize, Default)]
pub struct Everything { // WHAT: `?all=1`. WHY: used by the files listing as well.
    /// Include what is normally left off: archived projects, superseded sets.
    #[serde(default, deserialize_with = "said_yes")]
    pub all: bool,
}

async fn sets_of(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(project): Path<String>,
    Query(everything): Query<Everything>,
) -> Answer<Json<Vec<DrawingSet>>> {
    let who = caller(&server, &headers)?;
    may_reach_project(&server, &who, &project)?;
    let list = server
        .store
        .with(|db| {
            // A drawing issued again replaces the one before it on the list.
            // The one before is still there, with its markups, for anybody who
            // asks for everything.
            let mut statement = db.prepare(&format!(
                "SELECT {SET_COLUMNS} FROM sets
                 WHERE project = ?1 AND (?2 OR superseded_by IS NULL)
                 ORDER BY uploaded DESC"
            ))?;
            let rows = statement
                .query_map(params![project, everything.all], set_from_row)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .map_err(|e| Denied::broke("list the drawing sets", e))?;
    let sight = crate::folders::sight(&server, &project, &who)?; // WHAT: which of the project's folders this person sees. WHY: a set in a folder they may not see is left off the list.
    Ok(Json(list.into_iter().filter(|s| sight.sees_set(s.folder.as_deref(), &s.id, s.superseded_by.is_some())).collect())) // WHAT: only the sets they may see, the tablet manifest counted. WHY: the list and a direct fetch must agree.
}

async fn one_set(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer<Json<DrawingSet>> {
    let who = caller(&server, &headers)?;
    may_reach_set(&server, &who, &id)?;
    let found = server
        .store
        .with(|db| Ok(read_set(db, &id)?))
        .map_err(|e| Denied::broke("read that drawing set", e))?;
    found.map(Json).ok_or_else(|| Denied::missing("drawing set"))
}

#[allow(clippy::too_many_lines)] // WHAT: one request's checks in one function. WHY: they run in this order and each leans on the one before; split, the gate a reviewer must read in order would be scattered
async fn upload_set(
    State(server): State<Shared>,
    headers: HeaderMap,
    mut form: Multipart,
) -> Answer<Json<DrawingSet>> {
    let who = writer(&server, &headers)?;
    let mut project = String::new();
    let mut name = String::new();
    let mut filename = String::new();
    let mut bytes: Vec<u8> = Vec::new();
    let mut carry = false;
    let mut folder = String::new();

    while let Some(field) = form
        .next_field()
        .await
        .map_err(|e| Denied::wrong(format!("That upload was malformed: {e}")))?
    {
        match field.name().unwrap_or("") {
            "project" => project = field.text().await.unwrap_or_default(),
            "name" => name = field.text().await.unwrap_or_default(),
            "folder" => folder = field.text().await.unwrap_or_default(),
            "carry_forward" => {
                let said = field.text().await.unwrap_or_default();
                carry = matches!(said.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes");
            }
            "file" => {
                filename = field.file_name().unwrap_or("drawing.pdf").to_string();
                bytes = field
                    .bytes()
                    .await
                    .map_err(|e| Denied::wrong(format!("That file did not arrive whole: {e}")))?
                    .to_vec();
            }
            _ => {}
        }
    }

    if bytes.is_empty() {
        return Err(Denied::wrong("No file came with that upload."));
    }
    if !bytes.starts_with(b"%PDF") {
        return Err(Denied::wrong(
            "That is not a PDF. Excalibur View holds drawing sets as PDFs, because the PDF is the \
             file of record.",
        ));
    }
    let folder = crate::projects::folders(&folder, "A drawing's folder").map_err(Denied::wrong)?;
    let known = server
        .store
        .with(|db| {
            Ok(db
                .query_row(
                    "SELECT 1 FROM projects WHERE id = ?1",
                    params![project],
                    |_| Ok(()),
                )
                .optional()?
                .is_some())
        })
        .map_err(|e| Denied::broke("check that project", e))?;
    if !known {
        return Err(Denied::missing("project"));
    }
    // WHAT: the same project gate every other route uses. WHY: putting a drawing into a job you may not see was the one door this check was missing.
    may_reach_project(&server, &who, &project)?;

    // Read the sheets out of the drawing now, so a client that only wants the
    // list does not have to download sixty megabytes to get it.
    let reading = bytes.clone(); // WHAT: a copy for the reading thread. WHY: the bytes are stored below as well.
    let sheets = tokio::task::spawn_blocking(move || sheets_in(reading))
        .await
        .map_err(|e| Denied::broke("read that drawing's sheets", e))?; // WHAT: read off the threads that answer requests. WHY: a slow or hostile file then holds up one reading thread, not the whole server.

    let digest = server
        .store
        .put_blob(&bytes)
        .map_err(|e| Denied::broke("store that drawing", e))?;

    let name = if name.trim().is_empty() {
        filename.clone()
    } else {
        name.trim().to_string()
    };
    let mut set = DrawingSet {
        id: fresh_id("set"),
        project,
        name,
        filename,
        digest,
        bytes: bytes.len() as u64,
        sheets: sheets.len(),
        uploaded: now(),
        uploaded_by: who.name.clone(),
        revision: 0,
        supersedes: None,
        superseded_by: None,
        already_here: false,
        carried_forward: 0,
        carry_note: None,
        folder,
    };

    let settled = server
        .store
        .with(|db| {
            // One step: a set half-recorded — sheets without the set, or a
            // new issue that has not yet replaced the old — is never visible.
            let tx = db.unchecked_transaction()?;
            let db: &Connection = &tx;
            // The same drawing, byte for byte, already in this project: that
            // one is the answer. A push that is retried, or run twice from two
            // screens, does not leave two copies of every sheet behind.
            if let Some(mut there) = crate::projects::same_drawing(db, &set.project, &set.digest)? {
                there.already_here = true;
                return Ok(there);
            }
            if let Some(folder) = &set.folder {
                crate::folders::make_folder(db, &set.project, folder, &who, who.is_key(crate::auth::purpose::SYNC))?; // WHAT: the drawing's folder written down, in the same step, before the issue it replaces is looked for. WHY: a program's new folder is the office's until it says; without its row a drawing sent first would be everybody's.
            }
            // The same drawing issued again: it takes the old one's place.
            let before =
                crate::projects::issued_before(db, &set.project, &set.name, set.folder.as_deref())?;
            set.supersedes = before.as_ref().map(|b| b.id.clone());
            // The issue before it named its folder first: the new one keeps
            // that spelling, so a folder doesn't show twice for its case. One
            // sent before folders were takes the new one's.
            if let Some(folder) = before.as_ref().and_then(|b| b.folder.clone()) {
                set.folder = Some(folder);
            }
            db.execute(
                "INSERT INTO sets (id, project, name, filename, digest, bytes, sheets,
                                   uploaded, uploaded_by, revision, supersedes, folder)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11)",
                params![
                    set.id,
                    set.project,
                    set.name,
                    set.filename,
                    set.digest,
                    int::signed(set.bytes), // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                    int::of_index(set.sheets), // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                    set.uploaded,
                    set.uploaded_by,
                    set.supersedes,
                    set.folder
                ],
            )?;
            for sheet in &sheets {
                db.execute(
                    "INSERT INTO sheets (set_id, page, number, title, width, height, rotation, scale)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        set.id,
                        int::of_index(sheet.page), // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                        sheet.number,
                        sheet.title,
                        sheet.width,
                        sheet.height,
                        i64::from(sheet.rotation), // WHAT: widened, never cut. WHY: every one of these fits a 64-bit number
                        sheet.scale
                    ],
                )?;
            }
            if let Some(before) = before {
                db.execute(
                    "UPDATE sets SET superseded_by = ?1 WHERE id = ?2",
                    params![set.id, before.id],
                )?;
                if carry {
                    let (carried, note) =
                        crate::projects::carry_forward(db, &before.id, &set.id, &sheets)?;
                    set.carried_forward = carried;
                    set.carry_note = note;
                    if carried > 0 {
                        set.revision = read_set(db, &set.id)?.map_or(0, |s| s.revision); // WHAT: the set's revision after the carry, nought when it can't be read. WHY: the answer shows the markups' revision
                    }
                }
            }
            tx.commit()?;
            Ok(set.clone())
        })
        .map_err(|e| Denied::broke("record that drawing set", e))?;

    Ok(Json(settled))
}

/// The sheets of a drawing, as an upload records them.
fn sheets_in(bytes: Vec<u8>) -> Vec<Sheet> {
    let document = pdf::Document::from_bytes(bytes); // WHAT: the drawing, opened. WHY: its pages are read below.
    let count = document.page_count(); // WHAT: how many pages. WHY: one sheet each.
    let mut sheets = Vec::with_capacity(count.min(200_000)); // WHAT: room for them. WHY: the page walk stops at 200,000 anyway.
    for page in 0..count {
        let Some(dict) = document.page(page) else {
            continue;
        };
        let area = document.page_box(&dict);
        let rotation = document.page_rotation(&dict);
        let frame = annot::Frame::new(area, rotation);
        let (width, height) = frame.size();
        let scale = annot::viewport::scale_of(&document, &dict).map(|m| m.ratio);
        sheets.push(Sheet {
            page,
            number: String::new(),
            title: String::new(),
            width,
            height,
            rotation,
            scale,
            measure: None, // WHAT: nobody has set one yet. WHY: a new upload carries only what the drawing says
            measure_at: None, // WHAT: never set nor cleared. WHY: as above
        });
    }
    sheets
}

async fn set_file(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer<Response> {
    let who = caller(&server, &headers)?;
    may_reach_set(&server, &who, &id)?;
    let found = server
        .store
        .with(|db| Ok(read_set(db, &id)?))
        .map_err(|e| Denied::broke("read that drawing set", e))?;
    let set = found.ok_or_else(|| Denied::missing("drawing set"))?;

    // Reaching a drawing is the line an auditor most wants to see.
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::DOWNLOADED_SET, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about(set.name.clone())
            .saying(format!("{} sheets", set.sheets)),
    );

    // A client that already has these exact bytes is told so and downloads
    // nothing. Six people opening a sixty-megabyte set every morning is four
    // hundred megabytes that need not move.
    if let Some(have) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        if have.trim_matches('"') == set.digest {
            return Ok(StatusCode::NOT_MODIFIED.into_response());
        }
    }

    let bytes = server
        .store
        .get_blob(&set.digest)
        .map_err(|e| Denied::broke("read that drawing", e))?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::ETAG, format!("\"{}\"", set.digest)),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", safe_filename(&set.filename)),
            ),
        ],
        Body::from(bytes),
    )
        .into_response())
}

/// A filename going into a header, with anything that could break out of the
/// quoting taken out.
pub(crate) fn safe_filename(name: &str) -> String { // WHAT: crate-wide now. WHY: a file's download uses the same quoting.
    name.chars()
        .filter(|c| !matches!(c, '"' | '\\' | '\r' | '\n'))
        .take(120)
        .collect()
}

pub(crate) fn sheets_for(db: &Connection, set: &str) -> rusqlite::Result<Vec<Sheet>> {
    let mut statement = db.prepare(
        "SELECT page, number, title, width, height, rotation, scale, measure, measure_at
         FROM sheets WHERE set_id = ?1 ORDER BY page",
    )?; // WHAT: each sheet, with the scale a person set on it. WHY: a seat applies it on open
    let rows: Vec<Sheet> = statement
        .query_map(params![set], |r| {
            use base64::Engine;
            Ok(Sheet {
                page: int::index(r.get(0)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
                number: r.get(1)?,
                title: r.get(2)?,
                width: r.get(3)?,
                height: r.get(4)?,
                rotation: r.get::<_, i32>(5)?, // WHAT: read as the 32-bit number it was written from. WHY: SQLite refuses to hand back one that doesn't fit, where the cast cut it short
                scale: r.get(6)?,
                measure: r.get::<_, Option<Vec<u8>>>(7)?.map(|b| base64::engine::general_purpose::STANDARD.encode(b)), // WHAT: the set scale, as base64. WHY: as the markups' dictionaries travel
                measure_at: r.get::<_, Option<i64>>(8)?.map(int::unsigned), // WHAT: when it was last set or cleared, as the set's revision. WHY: a seat tells a clear from never set
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// A scale as kept: a `/Measure` dictionary written as PDF, read back.
fn measure_of(base64_text: &str) -> Option<annot::measure::Measure> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(base64_text).ok()?; // WHAT: the kept bytes. WHY: read below
    measure_from(&bytes)
}

/// A `/Measure` dictionary's bytes read as a scale, or `None`.
fn measure_from(bytes: &[u8]) -> Option<annot::measure::Measure> {
    let mut reader = pdf::Reader::new(bytes); // WHAT: a reader over the bytes. WHY: parsed as a PDF object
    let object = reader.object().ok()?; // WHAT: the object. WHY: a dictionary is expected
    if reader.went_too_deep() {
        return None; // WHAT: nested past any real scale. WHY: as markups are refused
    }
    object.as_dict().and_then(annot::measure::Measure::read) // WHAT: the scale, when it reads as one. WHY: anything else is no scale
}

/// The most a sheet's scale may be, written.
const MOST_MEASURE: usize = 16 * 1024; // WHAT: 16 KiB. WHY: a /Measure is a few hundred bytes; nothing bigger is one

#[derive(Deserialize)]
struct SheetScaleWrite {
    page: usize, // WHAT: the sheet, from zero. WHY: as markups name it
    measure: Option<String>, // WHAT: the /Measure written as PDF, base64; null to clear it. WHY: as markups' dictionaries travel
}

/// `POST /sets/{id}/scale` `{"page", "measure"}`: a sheet's scale, as a
/// person set it in the viewer (picked, calibrated, or put on every sheet),
/// kept with the office's copy beside the drawing's own scale words, or
/// cleared with `null` (the drawing's own scale, if it names one, then
/// applies again). Refused unless `Measure::trusted`. Every seat applies it
/// on its next sync, a clear included; the takeoff measures with it each
/// markup that carries no scale of its own, and one that carries another is
/// marked `ScaleNote`. The set's revision moves, so a program asking whether
/// the takeoff changed is told it did.
async fn set_sheet_scale(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let gate = writer(&server, &headers).and_then(|who| may_reach_set(&server, &who, &id).map(|()| who)); // WHAT: who may mark this set up, asked before the body is read. WHY: the same people who may add markups to it
    let who = match gate {
        Ok(who) => who, // WHAT: let in. WHY: the body is read next
        Err(denied) => return turned_away(body, denied).await, // WHAT: refused, the body read no further than a little. WHY: as every refusal
    };
    let asked: SheetScaleWrite = match json_once_let_in(body, SMALL_BODY).await {
        Ok(asked) => asked, // WHAT: the sheet and its scale. WHY: kept below
        Err(denied) => return denied.into_response(), // WHAT: too big, or not JSON. WHY: said plainly
    };
    sheet_scale_set(&server, &who, &id, &asked).into_response() // WHAT: kept. WHY: the answer is the set's sheets
}

fn sheet_scale_set(server: &Shared, who: &Who, id: &str, asked: &SheetScaleWrite) -> Answer<Json<Vec<Sheet>>> {
    use base64::Engine;
    let kept = match asked.measure.as_deref() {
        None => None, // WHAT: cleared. WHY: a person took the scale off
        Some(text) => {
            let bytes = base64::engine::general_purpose::STANDARD.decode(text.as_bytes()).map_err(|_| Denied::wrong("The scale was not valid base64."))?; // WHAT: its bytes. WHY: as markups are read
            if bytes.len() > MOST_MEASURE {
                return Err(Denied::wrong("That is more than a sheet's scale is.")); // WHAT: refused. WHY: see MOST_MEASURE
            }
            let measure = measure_from(&bytes).ok_or_else(|| Denied::wrong("The scale could not be read as a PDF /Measure dictionary. Nothing was saved."))?; // WHAT: read as a scale. WHY: only a scale the takeoff can measure with is kept
            measure.trusted().map_err(|why| Denied::wrong(format!("That scale can't be measured with: {why}. Nothing was saved.")))?; // WHAT: refused unless its numbers are real, in range, and match its words. WHY: review M1: a zero, negative or absurd scale made every length on the takeoff wrong
            let mut written = Vec::new(); // WHAT: the scale, written again. WHY: what is kept is what this server read, never the bytes as sent
            pdf::write::write_object(&pdf::Object::Dict(measure.write()), &mut written);
            Some((written, described(&measure))) // WHAT: the bytes and its words for the log. WHY: kept, and said
        }
    };
    let done = server
        .store
        .with(|db| {
            if read_set(db, id)?.is_none() {
                return Ok(None); // WHAT: no such set. WHY: 404 below
            }
            let page = int::of_index(asked.page); // WHAT: the page as SQLite keeps it. WHY: compared below
            let before: Option<(Option<Vec<u8>>, Option<String>)> = db
                .query_row("SELECT measure, scale FROM sheets WHERE set_id = ?1 AND page = ?2", params![id, page], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?; // WHAT: the sheet's scale before, set and drawn. WHY: written in the audit log with the new one
            let Some((was, drawn)) = before else {
                return Ok(Some(None)); // WHAT: no such sheet. WHY: refused below
            };
            let revision = Store::bump(db, id)?; // WHAT: the set's revision moved. WHY: the takeoff's numbers changed, so its stamp must; the sheet's scale is dated by it
            let bytes = kept.as_ref().map(|(b, _)| b.clone()); // WHAT: the new scale's bytes, or none. WHY: null clears it
            db.execute(
                "UPDATE sheets SET measure = ?1, measure_at = ?2 WHERE set_id = ?3 AND page = ?4",
                params![bytes, int::signed(revision), id, page],
            )?; // WHAT: the person's scale and when, the drawing's own words left as they are. WHY: review L6: clearing a calibration brings the drawing's own scale back; the date tells every seat a clear from never set
            let previous = was.as_deref().and_then(measure_from).map_or_else(
                || drawn.map_or_else(|| "none".to_string(), |d| format!("the drawing's own ({d})")),
                |m| described(&m),
            ); // WHAT: what it was, in words. WHY: the audit line says from what to what
            Ok(Some(Some((sheets_for(db, id)?, previous))))
        })
        .map_err(|e| Denied::broke("keep that scale", e))?;
    let (sheets, previous) = done.ok_or_else(|| Denied::missing("drawing set"))?.ok_or_else(|| Denied::wrong("That drawing set has no such sheet."))?; // WHAT: the sheets and what it was, or why not. WHY: said plainly
    let now = kept.map_or_else(|| "cleared".to_string(), |(_, words)| words); // WHAT: what it is now. WHY: the audit line
    record(
        server,
        &crate::audit::Entry::new(crate::audit::action::SET_SCALE, &who.email)
            .by(&who.id)
            .about(id.to_string())
            .saying(format!("sheet {}: {now}; before: {previous}", asked.page + 1)),
    ); // WHAT: written in the audit log, with its conversion and the value before. WHY: review L3: a takeoff's numbers moved; an admin can see who, from what, to what
    crate::notices::changed(server, id); // WHAT: whoever asked to be told is told. WHY: the takeoff changed, as when a markup does
    Ok(Json(sheets))
}

/// WHAT: A scale for the audit log: its words, its scale as a number, and its conversion. WHY: review L3: the words alone could hide a wrong number.
fn described(m: &annot::measure::Measure) -> String {
    let ratio = m.paper_ratio().map_or_else(String::new, |r| format!(", 1:{r:.2}")); // WHAT: real to paper, when its unit is known. WHY: one number to compare
    format!("{}{ratio}, {} {} a point", plain_label(&m.ratio), m.per_point(), plain_label(m.primary_unit())) // WHAT: the line. WHY: as above
}

/// A scale's words, kept to one plain line.
fn plain_label(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(120).collect() // WHAT: no control characters, 120 at most. WHY: shown and logged as it is
}

async fn sheets_of(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer<Json<Vec<Sheet>>> {
    let who = caller(&server, &headers)?;
    may_reach_set(&server, &who, &id)?;
    let list = server
        .store
        .with(|db| Ok(sheets_for(db, &id)?))
        .map_err(|e| Denied::broke("list those sheets", e))?;
    if list.is_empty() {
        let exists = server
            .store
            .with(|db| Ok(read_set(db, &id)?))
            .map_err(|e| Denied::broke("read that drawing set", e))?;
        if exists.is_none() {
            return Err(Denied::missing("drawing set"));
        }
    }
    Ok(Json(list))
}

// ---- markups --------------------------------------------------------------

#[derive(Deserialize)]
pub struct Since {
    #[serde(default)]
    pub since: u64,
}

fn markups_since(db: &Connection, set: &str, since: u64) -> rusqlite::Result<Vec<hub::Markup>> {
    use base64::Engine;
    let mut statement = db.prepare(
        "SELECT id, page, subject, kind, caption, author, colour, created, dictionary,
                revision, removed
         FROM markups WHERE set_id = ?1 AND revision > ?2 ORDER BY revision, id",
    )?;
    let rows: Vec<hub::Markup> = statement
        .query_map(params![set, int::signed(since)], |r| { // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
            let bytes: Vec<u8> = r.get(8)?;
            Ok(hub::Markup {
                id: r.get(0)?,
                page: int::index(r.get(1)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
                subject: r.get(2)?,
                kind: r.get(3)?,
                caption: r.get(4)?,
                author: r.get(5)?,
                colour: r.get(6)?,
                created: r.get(7)?,
                dictionary: base64::engine::general_purpose::STANDARD.encode(&bytes),
                revision: int::unsigned(r.get(9)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
                removed: r.get::<_, i64>(10)? != 0,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

async fn markups_of(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(since): Query<Since>,
) -> Answer<Json<MarkupPage>> {
    let who = caller(&server, &headers)?;
    may_reach_set(&server, &who, &id)?;
    let page = server
        .store
        .with(|db| {
            let Some(set) = read_set(db, &id)? else {
                return Ok(None);
            };
            Ok(Some(MarkupPage {
                markups: markups_since(db, &id, since.since)?,
                revision: set.revision,
            }))
        })
        .map_err(|e| Denied::broke("read those markups", e))?;
    page.map(Json).ok_or_else(|| Denied::missing("drawing set"))
}

async fn add_markups(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let gate = writer(&server, &headers).and_then(|who| may_reach_set(&server, &who, &id).map(|()| who)); // WHAT: who may mark this set up, asked before the body is read. WHY: a stranger's batch is never read.
    let who = match gate {
        Ok(who) => who, // WHAT: let in. WHY: their batch is read next.
        Err(denied) => return turned_away(body, denied).await, // WHAT: refused, with the body read no further than a little. WHY: as above.
    };
    let incoming: Vec<NewMarkup> = match json_once_let_in(body, MIDDLING_BODY).await {
        Ok(incoming) => incoming, // WHAT: the batch. WHY: saved below.
        Err(denied) => return denied.into_response(), // WHAT: too big, or not JSON. WHY: said plainly.
    };
    markups_added(&server, &who, &id, &incoming).into_response() // WHAT: the batch saved. WHY: what the route did before, unchanged.
}

fn markups_added(server: &Shared, who: &Who, id: &str, incoming: &[NewMarkup]) -> Answer<Json<MarkupPage>> { // WHAT: the batch, lent. WHY: only read, never kept
    use base64::Engine;

    // Everything is parsed and checked before anything is written, so a batch
    // with one bad markup in it does not leave half of itself in the file.
    let mut ready = Vec::with_capacity(incoming.len());
    for one in incoming { // WHAT: each markup in the batch. WHY: checked before any is written
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(one.dictionary.as_bytes())
            .map_err(|_| Denied::wrong("A markup's dictionary was not valid base64."))?;
        let markup = quantities::read_markup(&bytes).ok_or_else(|| {
            Denied::wrong(
                "A markup's dictionary could not be read as a PDF annotation. Nothing was saved.",
            )
        })?;
        ready.push((one, bytes, markup));
    }

    let now_text = now();
    let result = server
        .store
        .with(|db| {
            if read_set(db, id)?.is_none() {
                return Ok(None);
            }
            let sheets = sheets_for(db, id)?;
            let revision = Store::bump(db, id)?;

            for (one, bytes, markup) in &ready {
                // A replacement is a removal and an addition, so a client
                // syncing from an older revision sees both halves.
                if let Some(old) = &one.replaces {
                    db.execute(
                        "UPDATE markups SET removed = 1, revision = ?1
                         WHERE id = ?2 AND set_id = ?3",
                        params![int::signed(revision), old, id], // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                    )?;
                }
                let scale = sheets
                    .get(one.page)
                    .and_then(|s| s.scale.as_ref())
                    .map(|_| ())
                    .or_else(|| markup.dict.get("Measure").and_then(|o| o.as_dict()).and_then(annot::measure::Measure::read).filter(|m| m.trusted().is_ok()).map(|_| ())); // WHAT: the sheet's scale, or the markup's own when it can be trusted. WHY: a sheet calibrated in the viewer has none here, and its markups' captions were blanked (quantities::scale_for)
                let caption = if scale.is_some() {
                    markup.contents()
                } else {
                    // No scale on that sheet means no number, here as well as
                    // in the viewer.
                    String::new()
                };
                let colour = markup.colour();
                db.execute(
                    "INSERT INTO markups (id, set_id, page, subject, kind, caption, author,
                                          colour, created, dictionary, revision, removed)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0)",
                    params![
                        fresh_id("mk"),
                        id,
                        int::of_index(one.page), // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                        markup.subject(),
                        markup.kind().name(),
                        caption,
                        who.name,
                        format!(
                            "#{:02X}{:02X}{:02X}",
                            colour_byte(colour[0]), // WHAT: red as a byte. WHY: the stored colour is #RRGGBB
                            colour_byte(colour[1]), // WHAT: green as a byte. WHY: likewise
                            colour_byte(colour[2]) // WHAT: blue as a byte. WHY: likewise
                        ),
                        now_text,
                        bytes,
                        int::signed(revision) // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                    ],
                )?;
            }

            Ok(Some(MarkupPage {
                markups: markups_since(db, id, revision - 1)?,
                revision,
            }))
        })
        .map_err(|e| Denied::broke("save those markups", e))?;

    if result.is_some() {
        crate::notices::changed(server, id);
    }
    result.map(Json).ok_or_else(|| Denied::missing("drawing set"))
}

// ---- change notices -------------------------------------------------------

#[derive(Deserialize)]
struct NewNotice {
    url: String,
}

fn notice_rows(db: &Connection) -> rusqlite::Result<Vec<ChangeNotice>> {
    let mut q = db.prepare(
        "SELECT id, url, created, created_by, last_status, last_at FROM notices ORDER BY created",
    )?;
    let rows = q.query_map([], |r| {
        Ok(ChangeNotice {
            id: r.get(0)?,
            url: r.get(1)?,
            created: r.get(2)?,
            created_by: r.get(3)?,
            last_status: r.get(4)?,
            last_at: r.get(5)?,
            secret: None,
        })
    })?;
    rows.collect()
}

/// Where the office tells other programs a takeoff changed. Administrators only.
async fn list_notices(State(server): State<Shared>, headers: HeaderMap) -> Answer<Json<Vec<ChangeNotice>>> {
    administrator(&server, &headers)?;
    let list = server
        .store
        .with(|db| Ok(notice_rows(db)?))
        .map_err(|e| Denied::broke("list the notice addresses", e))?;
    Ok(Json(list))
}

/// A new address to tell. The secret its notices are signed with comes back
/// this once.
async fn add_notice(
    State(server): State<Shared>,
    headers: HeaderMap,
    Json(asked): Json<NewNotice>,
) -> Answer<Json<ChangeNotice>> {
    let who = administrator(&server, &headers)?;
    let url = asked.url.trim().to_string();
    crate::notices::acceptable_here(&url, server.config.in_the_cloud()).map_err(Denied::wrong)?; // WHAT: in the cloud, a public address only. WHY: review M1
    let notice = ChangeNotice {
        id: fresh_id("ntc"),
        url,
        created: now(),
        created_by: who.name.clone(),
        last_status: None,
        last_at: None,
        secret: Some(crate::notices::secret()),
    };
    server
        .store
        .with(|db| {
            db.execute(
                "INSERT INTO notices (id, url, secret, created, created_by) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    notice.id,
                    notice.url,
                    notice.secret.as_deref().unwrap_or_default(),
                    notice.created,
                    notice.created_by
                ],
            )?;
            Ok(())
        })
        .map_err(|e| Denied::broke("keep that notice address", e))?;
    tracing::info!("{} added a change notice to {}", who.name, notice.url);
    Ok(Json(notice))
}

/// Sends a test notice now, and says how it went.
async fn test_notice(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    _sent: Unused,
) -> Answer<Json<serde_json::Value>> {
    administrator(&server, &headers)?;
    let tried = server.clone();
    let status = tokio::task::spawn_blocking(move || crate::notices::test(&tried, &id))
        .await
        .map_err(|e| Denied::broke("send a test notice", e))?
        .map_err(Denied::wrong)?;
    Ok(Json(serde_json::json!({ "status": status })))
}

async fn remove_notice(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    _sent: Unused,
) -> Answer<Json<serde_json::Value>> {
    let who = administrator(&server, &headers)?;
    let gone = server
        .store
        .with(|db| Ok(db.execute("DELETE FROM notices WHERE id = ?1", params![id])?))
        .map_err(|e| Denied::broke("remove that notice address", e))?;
    if gone == 0 {
        return Err(Denied::missing("notice address"));
    }
    tracing::info!("{} removed change notice {id}", who.name);
    Ok(Json(serde_json::json!({ "removed": id })))
}

// ---- the takeoff ----------------------------------------------------------

fn gather(server: &Server, id: &str) -> Answer<(u64, Vec<Stored>, Vec<SheetScale>)> {
    let found = server
        .store
        .with(|db| {
            let Some(set) = read_set(db, id)? else {
                return Ok(None);
            };
            let sheets = sheets_for(db, id)?
                .into_iter()
                .map(|s| SheetScale {
                    number: if s.number.is_empty() {
                        format!("Sheet {}", s.page + 1)
                    } else {
                        s.number
                    },
                    // The scale is stored as the words the drawing uses. It is
                    // turned back into a measure by the same code the viewer
                    // uses, so the two cannot diverge.
                    scale: s.measure.as_deref().and_then(measure_of).or_else(|| s.scale.as_deref().and_then(scale_named)), // WHAT: the scale a person set, else the one the drawing names. WHY: what the viewer measures with
                })
                .collect::<Vec<_>>();

            let mut statement = db.prepare(
                "SELECT id, page, dictionary, author FROM markups
                 WHERE set_id = ?1 AND removed = 0 ORDER BY revision, id",
            )?;
            let markups = statement
                .query_map(params![id], |r| {
                    Ok(Stored {
                        id: r.get(0)?,
                        page: int::index(r.get(1)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
                        dictionary: r.get(2)?,
                        author: r.get(3)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some((set.revision, markups, sheets)))
        })
        .map_err(|e| Denied::broke("gather that takeoff", e))?;
    found.ok_or_else(|| Denied::missing("drawing set"))
}

/// The named scales, as words on a drawing.
///
/// A sheet whose scale is not one of these — a calibrated one, say — measures
/// from the `/Measure` dictionary on each markup, which every measurement
/// carries. Nothing here guesses a scale from a name it does not recognise.
fn scale_named(text: &str) -> Option<annot::measure::Measure> {
    const NAMED: &[(&str, f64)] = &[
        ("3\" = 1'-0\"", 4.0),
        ("1 1/2\" = 1'-0\"", 8.0),
        ("1\" = 1'-0\"", 12.0),
        ("3/4\" = 1'-0\"", 16.0),
        ("1/2\" = 1'-0\"", 24.0),
        ("3/8\" = 1'-0\"", 32.0),
        ("1/4\" = 1'-0\"", 48.0),
        ("3/16\" = 1'-0\"", 64.0),
        ("1/8\" = 1'-0\"", 96.0),
        ("3/32\" = 1'-0\"", 128.0),
        ("1/16\" = 1'-0\"", 192.0),
    ];
    NAMED
        .iter()
        .find(|(name, _)| *name == text)
        .map(|(name, ratio)| annot::measure::imperial(*ratio, name, 16))
}

async fn takeoff_of(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer<Json<Takeoff>> {
    let who = caller(&server, &headers)?;
    may_reach_set(&server, &who, &id)?;
    let (revision, markups, sheets) = gather(&server, &id)?;
    let result = quantities::takeoff(&id, revision, &markups, &sheets)
        .map_err(|e| Denied::broke("work out that takeoff", e))?;
    Ok(Json(result))
}

async fn takeoff_csv(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer<Response> {
    let who = caller(&server, &headers)?;
    may_reach_set(&server, &who, &id)?;
    let (_, markups, sheets) = gather(&server, &id)?;
    // A takeoff leaving the server is the thing an estimator takes to another
    // job, and it was the one export nobody could see had happened.
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::EXPORTED_TAKEOFF, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about(&id)
            .saying("as a spreadsheet")
            .from(seen_from(&headers)),
    );
    let columns = [
        takeoff::Column::Page,
        takeoff::Column::Subject,
        takeoff::Column::Measurement,
        takeoff::Column::Quantity,
        takeoff::Column::Count,
        takeoff::Column::Length,
        takeoff::Column::Area,
        takeoff::Column::Pounds,
        takeoff::Column::Tons,
        takeoff::Column::Author,
    ];
    let csv = quantities::to_csv(&markups, &sheets, &columns);
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/csv; charset=utf-8")],
        csv,
    )
        .into_response())
}

// ---- keys for programs ------------------------------------------------------

async fn make_key(
    State(server): State<Shared>,
    headers: HeaderMap,
    device: Option<axum::Extension<crate::devices::Device>>,
    Json(asked): Json<hub::NewKey>,
) -> Answer<Json<hub::ApiKey>> {
    let who = person(&server, &headers)?;
    let made_from = device.map(|axum::Extension(d)| d.id); // WHAT: the computer the key is made from, when the gate checked one. WHY: removing that computer takes the key back
    let purpose = match asked.purpose.trim() {
        p if p == auth::purpose::ASSISTANT => auth::purpose::ASSISTANT,
        p if p == auth::purpose::INTEGRATION => {
            if !who.role.may_administer() {
                return Err(Denied::forbidden("make a key for another system"));
            }
            auth::purpose::INTEGRATION
        }
        p if p == auth::purpose::SYNC => {
            if !who.role.may_administer() {
                // WHAT: only an administrator makes a sync key. WHY: it reaches every program-filed project, which only an administrator can already reach.
                return Err(Denied::forbidden("make a key for another system"));
            }
            auth::purpose::SYNC // WHAT: the narrow program key. WHY: what a program that only keeps projects in step should hold.
        }
        _ => return Err(Denied::wrong("A key is for an `assistant`, an `integration` or a `sync`.")),
    };
    let expires = match asked.expires_in_days {
        None => None, // WHAT: no end asked for. WHY: the default stays "never", so no program that makes keys today is changed.
        Some(days) if (1..=auth::LONGEST_KEY_DAYS).contains(&days) => auth::days_from(&now(), days), // WHAT: the end, that many days from now. WHY: a key a program holds can be made to run out on its own.
        Some(_) => {
            // WHAT: zero, or more than the longest. WHY: zero is a key dead on arrival and a huge number is "never" said badly; both are refused rather than guessed at.
            return Err(Denied::wrong(format!(
                "A key's end is between 1 and {} days from now; leave it out for a key that never runs out.",
                auth::LONGEST_KEY_DAYS
            )));
        }
    };
    let name = asked.name.trim();
    if name.is_empty() {
        return Err(Denied::wrong("Give the key a name, so it can be recognised later."));
    }
    check_name(name)?; // WHAT: one line of ordinary text. WHY: the name goes in the server's log, where a line break wrote a false line.
    let (key, digest) = auth::fresh_key();
    let id = fresh_id("key");
    let made = now();
    server
        .store
        .with(|db| {
            // One key per person, purpose and name: asking again replaces it,
            // which is what "connect again" means.
            db.execute(
                "DELETE FROM keys WHERE person = ?1 AND purpose = ?2 AND name = ?3",
                params![who.id, purpose, name],
            )?;
            db.execute(
                "INSERT INTO keys (id, digest, person, purpose, name, made, expires, device) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)", // WHAT: the new key, with its end if it has one, and the computer it came from. WHY: the end is checked on every use; the computer's removal takes it back
                params![id, digest, who.id, purpose, name, made, expires, made_from],
            )?;
            Ok(())
        })
        .map_err(|e| Denied::broke("make that key", e))?;
    tracing::info!("{} made a {purpose} key called {name}", who.email);
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::MADE_KEY, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about(name)
            .saying(purpose.to_string()),
    );
    Ok(Json(hub::ApiKey {
        id,
        name: name.to_string(),
        purpose: purpose.to_string(),
        person: who.name,
        made,
        last_used: None,
        key: Some(key),
        expires, // WHAT: the end it was given, if any. WHY: so whoever made it can see when it will stop.
    }))
}

async fn list_keys(State(server): State<Shared>, headers: HeaderMap) -> Answer<Json<Vec<hub::ApiKey>>> {
    let who = person(&server, &headers)?;
    let everybody = who.role.may_administer();
    let list = server
        .store
        .with(|db| {
            let mut statement = db.prepare(
                "SELECT keys.id, keys.name, keys.purpose, people.name, keys.made, keys.last_used, keys.expires
                 FROM keys JOIN people ON people.id = keys.person
                 WHERE ?1 OR keys.person = ?2
                 ORDER BY keys.made DESC",
            )?;
            let rows = statement
                .query_map(params![everybody, who.id], |r| {
                    Ok(hub::ApiKey {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        purpose: r.get(2)?,
                        person: r.get(3)?,
                        made: r.get(4)?,
                        last_used: r.get(5)?,
                        key: None,
                        expires: r.get(6)?, // WHAT: the key's end, if any. WHY: the list shows which keys will stop by themselves.
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .map_err(|e| Denied::broke("list the keys", e))?;
    Ok(Json(list))
}

async fn revoke_key(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    _sent: Unused,
) -> Answer<Json<serde_json::Value>> {
    let who = person(&server, &headers)?;
    let gone = server
        .store
        .with(|db| {
            Ok(db.execute(
                "DELETE FROM keys WHERE id = ?1 AND (person = ?2 OR ?3)",
                params![id, who.id, who.role.may_administer()],
            )?)
        })
        .map_err(|e| Denied::broke("take that key back", e))?;
    if gone == 0 {
        return Err(Denied::missing("key"));
    }
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::REVOKED_KEY, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about(&id),
    );
    Ok(Json(serde_json::json!({ "revoked": id })))
}

// ---- the markup list, the way Bluebeam hands one over ------------------------

/// The custom columns the office's tool chest defines — "LBS Per FT" and the
/// rest — read from the newest shared chest that names any. What the markup
/// list calls them, and which of them are unit weights.
///
/// Any kind of chest counts: "Share one" puts an `.evtools` on the server, and
/// a Revu profile (`.bpx`) carries names too. A Revu tool set (`.btx`) names
/// none, so an older chest that does is used instead of it.
fn office_columns(server: &Server) -> Vec<takeoff::user::UserColumn> {
    let digests: Vec<String> = server
        .store
        .with(|db| {
            let mut q = db.prepare("SELECT digest FROM chests WHERE shared = 1 ORDER BY uploaded DESC")?;
            let rows = q.query_map([], |r| r.get::<_, String>(0))?;
            Ok(rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    for digest in digests {
        let Ok(bytes) = server.store.get_blob(&digest) else { continue };
        let Some(profile) = chest::Profile::read(&bytes) else { continue };
        if profile.custom_columns.is_empty() {
            continue;
        }
        return profile
            .custom_columns
            .into_iter()
            .map(|c| takeoff::user::UserColumn {
                index: c.index,
                name: c.name.clone(),
                formula: c.is_formula().then(|| c.expression.clone()),
                precision: c.precision,
            })
            .collect();
    }
    Vec::new()
}

fn markuplist_of(server: &Server, id: &str, user: &[takeoff::user::UserColumn]) -> Answer<serde_json::Value> {
    let (set, markups, sheets, carried) = {
        let found = server
            .store
            .with(|db| read_set(db, id).map_err(Into::into))
            .map_err(|e| Denied::broke("read that drawing set", e))?;
        let set = found.ok_or_else(|| Denied::missing("drawing set"))?;
        let (_, markups, sheets) = gather(server, id)?;
        let carried: std::collections::HashSet<String> = server
            .store
            .with(|db| {
                let mut statement = db.prepare(
                    "SELECT id FROM markups
                     WHERE set_id = ?1 AND removed = 0 AND carried_from IS NOT NULL",
                )?;
                let ids = statement
                    .query_map(params![id], |r| r.get::<_, String>(0))?
                    .collect::<Result<_, _>>()?;
                Ok(ids)
            })
            .map_err(|e| Denied::broke("read that drawing set", e))?;
        (set, markups, sheets, carried)
    };
    let measured = quantities::measured(&markups, &sheets);
    let notes = quantities::scale_notes(&markups, &sheets); // WHAT: each markup's note on its scale. WHY: a scale that differs from its sheet's, or can't be trusted, is said beside it (review M2)
    let rows: Vec<takeoff::Row> = measured.iter().map(|(_, row, _)| row.clone()).collect();
    let lines: Vec<takeoff::export::Line> = rows
        .iter()
        .map(|row| takeoff::export::Line {
            row,
            sheet: sheets
                .get(row.page)
                .map(|s| s.number.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("{}", row.page + 1)),
            drawing: set.name.clone(),
        })
        .collect();
    let listing = takeoff::export::Listing {
        title: set.name.clone(),
        who: String::new(),
        when: now(),
        columns: Vec::new(),
        user: user.to_vec(),
        weights: takeoff::user::weight_columns(user),
        lines,
        group: takeoff::export::GroupBy::Subject,
    };
    let mut answer = listing.to_json();
    // Beside what a Bluebeam reader already reads, the same numbers with
    // nothing left to parse: which markup, what kind, how many, how long, in
    // stated units — and whether it was measured on this issue or brought
    // forward from the last one and not yet looked at.
    let mut brought = 0usize;
    let mut unchecked = 0usize;
    if let Some(list) = answer["Markups"].as_array_mut() {
        for (entry, (markup, row, _)) in list.iter_mut().zip(measured.iter()) {
            let each = if row.kind == annot::Kind::Count {
                row.count * row.quantity
            } else {
                row.quantity
            };
            let carried_forward = carried.contains(markup);
            let needs_check = row.status == crate::projects::CARRIED;
            brought += usize::from(carried_forward); // WHAT: one more when this markup was carried forward. WHY: the count the reply gives
            unchecked += usize::from(needs_check); // WHAT: one more when it still needs checking. WHY: likewise
            entry["MarkupId"] = serde_json::json!(markup);
            entry["Hyperview"] = serde_json::json!({
                "MarkupId": markup,
                "Set": set.id,
                "PageIndex": row.page,
                "Kind": row.kind.name(),
                "Scaled": row.scaled,
                "Quantity": row.quantity,
                "Each": each,
                "LengthFt": row.length_ft().filter(|_| row.scaled), // WHAT: the length in feet, whatever the sheet's unit. WHY: the field's name says feet, and Fabwire reads it as feet; a unit not known sends none, never a wrong number.
                "AreaSqFt": row.area_sqft().filter(|_| row.scaled), // WHAT: the area in square feet. WHY: the same.
                "VolumeCuFt": row.volume_cuft().filter(|_| row.scaled), // WHAT: the volume in cubic feet. WHY: the same.
                "Unit": row.measured_unit(), // WHAT: the sheet's own unit. WHY: said beside the feet, so a reader sees what was converted.
                "UnitKnown": row.feet_per_unit().is_some(), // WHAT: whether that unit could be turned into feet. WHY: false means no numbers were sent for it, not zero.
                "Status": row.status,
                "CarriedForward": carried_forward,
                "ScaleNote": notes.get(markup), // WHAT: why its scale needs a look, or null. WHY: a markup measured at a different scale than its sheet is never silently believed
                "NeedsCheck": needs_check,
            });
        }
    }
    answer["Set"] = serde_json::Value::String(set.id.clone());
    answer["File"] = serde_json::Value::String(set.filename.clone());
    answer["Revision"] = serde_json::json!(set.revision);
    answer["CarriedForward"] = serde_json::json!(brought);
    answer["NeedsCheck"] = serde_json::json!(unchecked);
    if let Some(newer) = &set.superseded_by {
        answer["SupersededBy"] = serde_json::json!(newer);
    }
    Ok(answer)
}

/// One set's markups: `Markups`, each with `Subject`, `Comment` (the
/// measurement, as Revu writes it) and the custom columns under
/// `ExtendedProperties` — what anything that reads a Bluebeam markup list
/// already reads — plus the totals, and the warning when the takeoff is short.
async fn set_markuplist(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer<Json<serde_json::Value>> {
    let who = caller(&server, &headers)?;
    may_reach_set(&server, &who, &id)?;
    let user = office_columns(&server);
    Ok(Json(markuplist_of(&server, &id, &user)?))
}

/// Every set in a project that counts, one after another: `{ "results": [ {
/// "file", "set", "markups": { "Markups": [...] } } ] }` — the shape a whole
/// bid's pull comes back in.
///
/// A drawing issued again is read from its newest issue only; the ones it
/// replaced are named under `superseded`, with how many markups each still
/// holds, so a takeoff left behind on an old issue is never silently missing.
/// `?all=1` reads those as well.
async fn project_markuplist(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(project): Path<String>,
    Query(everything): Query<Everything>,
) -> Answer<Json<serde_json::Value>> {
    type Listed = (String, String, Option<String>, i64); // WHAT: a set's id, name, folder and revision. WHY: named first, before the statements that use it
    let who = caller(&server, &headers)?;
    may_reach_project(&server, &who, &project)?;
    let sight = crate::folders::sight(&server, &project, &who)?; // WHAT: which folders this person sees. WHY: a hidden folder's sets are left out of the pull, its stamp included.
    let (sets, stamp): (Vec<Listed>, Option<crate::projects::Stamp>) = server
        .store
        .with(|db| {
            let mut statement = db.prepare(
                "SELECT s.id, s.name, s.superseded_by,
                        (SELECT count(*) FROM markups m WHERE m.set_id = s.id AND m.removed = 0),
                        s.folder
                 FROM sets s WHERE s.project = ?1 ORDER BY s.uploaded",
            )?; // WHAT: each set with its folder. WHY: the folder decides whether it is listed.
            let rows = statement
                .query_map(params![project], |r| {
                    Ok(((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?), r.get::<_, Option<String>>(4)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let rows: Vec<Listed> = rows.into_iter().filter(|(row, folder): &(Listed, Option<String>)| sight.sees_set(folder.as_deref(), &row.0, row.2.is_some())).map(|(row, _)| row).collect(); // WHAT: only the sets they may see. WHY: a takeoff pulled by a person, or a program acting for one, never carries a folder hidden from them.
            Ok((rows, crate::projects::stamp_seen(db, &project, &sight)?)) // WHAT: the stamp of what they see. WHY: a change in a hidden folder must not show as a change.
        })
        .map_err(|e| Denied::broke("list that project's drawing sets", e))?;
    let Some(stamp) = stamp else {
        return Err(Denied::missing("project"));
    };
    let user = office_columns(&server);
    let mut results = Vec::new();
    let mut superseded = Vec::new();
    for (id, name, newer, markups) in sets {
        if let (Some(newer), false) = (&newer, everything.all) {
            superseded.push(serde_json::json!({
                "file": name, "set": id, "supersededBy": newer, "markups": markups,
            }));
            continue;
        }
        let list = markuplist_of(&server, &id, &user)?;
        results.push(serde_json::json!({ "file": name, "set": id, "markups": list }));
    }
    Ok(Json(serde_json::json!({
        "project": project,
        "stamp": stamp.stamp,
        "archived": stamp.archived,
        "carriedForward": stamp.carried_forward,
        "results": results,
        "superseded": superseded,
    })))
}

// ---- shared tool chests ---------------------------------------------------

async fn chests(State(server): State<Shared>, headers: HeaderMap) -> Answer<Json<Vec<Chest>>> {
    caller(&server, &headers)?;
    let list = server
        .store
        .with(|db| {
            let mut statement = db.prepare(
                "SELECT id, name, filename, digest, bytes, tools, sets, uploaded, shared
                 FROM chests ORDER BY name",
            )?;
            let rows = statement
                .query_map([], |r| {
                    Ok(Chest {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        filename: r.get(2)?,
                        digest: r.get(3)?,
                        bytes: int::unsigned(r.get(4)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
                        tools: int::index(r.get(5)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
                        sets: int::index(r.get(6)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
                        uploaded: r.get(7)?,
                        shared: r.get::<_, i64>(8)? != 0,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .map_err(|e| Denied::broke("list the tool chests", e))?;
    Ok(Json(list))
}

async fn chest_file(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer<Response> {
    caller(&server, &headers)?;
    let digest = server
        .store
        .with(|db| {
            Ok(db
                .query_row("SELECT digest FROM chests WHERE id = ?1", params![id], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?)
        })
        .map_err(|e| Denied::broke("find that tool chest", e))?;
    let digest = digest.ok_or_else(|| Denied::missing("tool chest"))?;
    let bytes = server
        .store
        .get_blob(&digest)
        .map_err(|e| Denied::broke("read that tool chest", e))?;
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/octet-stream")],
        Body::from(bytes),
    )
        .into_response())
}

// ---- plugins ---------------------------------------------------------------
//
// An office's own tools. The server holds them and hands them out; it never
// runs one. It does check the signature on the way in, against the same keys
// a release must be signed by, so an office server cannot become the place a
// plugin gets trusted — and every seat checks again before loading one.

async fn plugins(State(server): State<Shared>, headers: HeaderMap) -> Answer<Json<Vec<hub::PluginInfo>>> {
    caller(&server, &headers)?;
    let list = server
        .store
        .with(|db| {
            let mut statement = db.prepare(
                "SELECT id, name, version, digest, bytes, uploaded, uploaded_by, key
                 FROM plugins ORDER BY name",
            )?;
            let rows = statement
                .query_map([], |r| {
                    Ok(hub::PluginInfo {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        version: r.get(2)?,
                        digest: r.get(3)?,
                        bytes: int::unsigned(r.get(4)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
                        uploaded: r.get(5)?,
                        uploaded_by: r.get(6)?,
                        key: r.get(7)?,
                        manifest: None,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .map_err(|e| Denied::broke("list the plugins", e))?;
    let mut list = list;
    for plugin in &mut list { // WHAT: each plugin listed. WHY: its manifest is filled in
        plugin.manifest = manifest_of(&server, &plugin.digest).await;
    }
    Ok(Json(list))
}

/// A plugin's manifest, read in the sandbox the first time it is asked for
/// and kept. `None` when the file can't be read or won't say.
async fn manifest_of(server: &Shared, digest: &str) -> Option<plugin_api::Manifest> {
    if let Some(known) = server.manifests.lock().ok()?.get(digest) {
        return known.clone();
    }
    let bytes = server.store.get_blob(digest).ok()?;
    let read = tokio::task::spawn_blocking(move || {
        let (_, wasm) = plugin_api::open(&bytes).ok()?;
        plugin_host::manifest_of(wasm).ok()
    })
    .await
    .ok()
    .flatten();
    if let Ok(mut known) = server.manifests.lock() {
        known.insert(digest.to_string(), read.clone());
    }
    read
}

/// Runs a plugin here, for a seat that can't run one itself: the Mac App
/// Store copy, which isn't allowed to run code it downloads. The body is the
/// input a seat would hand the plugin (`plugin_api::pack`, or plain JSON); the
/// answer is the plugin's own. Same sandbox and limits as on a seat, and the
/// signature is checked again first, so a plugin runs here only if every seat
/// would have run it.
async fn run_plugin(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let who = match caller(&server, &headers) {
        Ok(who) => who, // WHAT: somebody signed in, or a program's key. WHY: anybody who may read may run the office's plugins.
        Err(denied) => return turned_away(body, denied).await, // WHAT: refused before the input is read. WHY: a stranger's input is never read.
    };
    let body = match body_once_let_in(body, MIDDLING_BODY).await {
        Ok(body) => body, // WHAT: the plugin's input. WHY: handed to it below.
        Err(denied) => return denied.into_response(), // WHAT: too big. WHY: said plainly.
    };
    plugin_ran(server, who, id, body).await.into_response() // WHAT: the run, as before. WHY: unchanged once the caller is let in.
}

async fn plugin_ran(server: Shared, who: Who, id: String, body: axum::body::Bytes) -> Answer<Json<plugin_api::Answer>> {
    let digest = server
        .store
        .with(|db| {
            Ok(db
                .query_row("SELECT digest FROM plugins WHERE id = ?1", params![id], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?)
        })
        .map_err(|e| Denied::broke("find that plugin", e))?
        .ok_or_else(|| Denied::missing("plugin"))?;
    let file = server
        .store
        .get_blob(&digest)
        .map_err(|e| Denied::broke("read that plugin", e))?;
    let mut trusted = crate::plugin_trust();
    trusted.keys.extend(server.config.plugin_keys_for_tests.iter().cloned());
    let checked = hub::plugin::check(&trusted, &file).map_err(Denied::wrong)?;
    let input = plugin_api::unpack(&body)
        .map_err(|e| Denied::wrong(format!("That isn't a plugin's input: {e}")))?;
    let command = input.command.clone();
    let answer = tokio::task::spawn_blocking(move || plugin_host::run(&checked.wasm, &input))
        .await
        .map_err(|e| Denied::broke("run that plugin", e))?;
    tracing::info!(
        "ran plugin {id} {command} for {}: {}",
        who.name,
        if answer.is_ok() { "done" } else { "failed" }
    );
    Ok(Json(match answer {
        Ok(output) => plugin_api::Answer::Done(output),
        Err(why) => plugin_api::Answer::Failed(why),
    }))
}

async fn plugin_file(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer<Response> {
    caller(&server, &headers)?;
    let digest = server
        .store
        .with(|db| {
            Ok(db
                .query_row("SELECT digest FROM plugins WHERE id = ?1", params![id], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?)
        })
        .map_err(|e| Denied::broke("find that plugin", e))?;
    let digest = digest.ok_or_else(|| Denied::missing("plugin"))?;
    let bytes = server
        .store
        .get_blob(&digest)
        .map_err(|e| Denied::broke("read that plugin", e))?;
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/octet-stream")],
        Body::from(bytes),
    )
        .into_response())
}

/// Hands a plugin to the whole office. The body is the `.hvplugin` file.
async fn add_plugin(
    State(server): State<Shared>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let gate = administrator(&server, &headers).and_then(|who| sharing(&server).map(|()| who)); // WHAT: an administrator, while sharing is allowed, asked first. WHY: a plugin file is read only for them.
    let who = match gate {
        Ok(who) => who, // WHAT: let in. WHY: the file is read next.
        Err(denied) => return turned_away(body, denied).await, // WHAT: refused before the file is read. WHY: as above.
    };
    let _turn = big_turn().await; // WHAT: one of four big reads at a time. WHY: a plugin file can be as large as any upload (audit, 2026-11-11)
    let body = match body_once_let_in(body, usize::try_from(server.config.largest_upload).unwrap_or(usize::MAX)).await {
        Ok(body) => body, // WHAT: the plugin file. WHY: checked below.
        Err(denied) => return denied.into_response(), // WHAT: bigger than any upload. WHY: said plainly.
    };
    plugin_added(&server, &who, &body).into_response() // WHAT: the plugin checked and kept, as before. WHY: unchanged once let in.
}

fn plugin_added(server: &Shared, who: &Who, body: &[u8]) -> Answer<Json<hub::PluginInfo>> { // WHAT: who sent it and its bytes, lent. WHY: only read, never kept
    if body.is_empty() {
        return Err(Denied::wrong("No plugin came with that."));
    }
    let mut trusted = crate::plugin_trust();
    trusted.keys.extend(server.config.plugin_keys_for_tests.iter().cloned());
    let checked = hub::plugin::check(&trusted, body).map_err(Denied::wrong)?; // WHAT: the file's signature and shape checked. WHY: only a signed plugin is kept
    let digest = server
        .store
        .put_blob(body) // WHAT: the file kept by its digest. WHY: served to the seats
        .map_err(|e| Denied::broke("store that plugin", e))?;
    let manifest = plugin_host::manifest_of(&checked.wasm).ok();
    let plugin = hub::PluginInfo {
        id: checked.header.id.clone(),
        name: if checked.header.name.trim().is_empty() {
            checked.header.id.clone()
        } else {
            checked.header.name.clone()
        },
        version: checked.header.version.clone(),
        digest,
        bytes: body.len() as u64,
        uploaded: now(),
        uploaded_by: who.name.clone(),
        key: checked.header.key.clone(),
        manifest,
    };
    server
        .store
        .with(|db| {
            db.execute(
                "INSERT OR REPLACE INTO plugins (id, name, version, digest, bytes, key, uploaded, uploaded_by)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    plugin.id,
                    plugin.name,
                    plugin.version,
                    plugin.digest,
                    int::signed(plugin.bytes), // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                    plugin.key,
                    plugin.uploaded,
                    plugin.uploaded_by
                ],
            )?;
            Ok(())
        })
        .map_err(|e| Denied::broke("record that plugin", e))?;
    tracing::info!("{} added plugin {} {}", who.name, plugin.id, plugin.version);
    Ok(Json(plugin))
}

async fn remove_plugin(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    _sent: Unused,
) -> Answer<Json<serde_json::Value>> {
    let who = administrator(&server, &headers)?;
    let gone = server
        .store
        .with(|db| Ok(db.execute("DELETE FROM plugins WHERE id = ?1", params![id])?))
        .map_err(|e| Denied::broke("remove that plugin", e))?;
    if gone == 0 {
        return Err(Denied::missing("plugin"));
    }
    tracing::info!("{} removed plugin {id}", who.name);
    Ok(Json(serde_json::json!({ "removed": id })))
}

// ---- updates --------------------------------------------------------------

#[derive(Deserialize)]
pub struct Asking {
    /// Look at the publisher's feed before answering. Anything but `true` is
    /// the ordinary question.
    #[serde(default, deserialize_with = "said_yes")]
    pub fresh: bool,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub platform: String,
}

/// `true`, `1` or `yes`, and nothing else, is yes.
fn said_yes<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let said = <String as serde::Deserialize>::deserialize(d)?;
    Ok(matches!(said.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
}

async fn update_latest(
    State(server): State<Shared>,
    headers: HeaderMap,
    Query(asking): Query<Asking>,
) -> Answer<Json<UpdateOffer>> {
    let signed_in = signed_in_or_on_the_office_network(&server, &headers)?; // WHAT: whether a session stands behind the question. WHY: security review M2: outside the office a session is needed; inside, nobody need be signed in, but then only the office's own offer is shown
    // A seat asking is a reason to look at the publisher's feed, when the last
    // look was a while ago: the office hears about a fix within minutes of
    // somebody opening Hyperview, not at the server's next turn. Somebody who
    // pressed "Check for Updates" is waiting, so that look is waited for;
    // any other asking is answered at once and the look goes on behind it.
    let looking = crate::updates::on_asking(&server, asking.fresh && signed_in).await; // WHAT: a fresh look only for somebody signed in. WHY: security review M2: a stranger can't make the server go to the publisher and wait
    // The office's channel and the seat's, whichever is earlier. A shop that
    // has asked to try new versions first gets them on every seat, not only on
    // the seat that happened to be told.
    let channel = channel_for(&server, &asking.channel, signed_in); // WHAT: the channel, the seat's own word only when signed in. WHY: security review M2: an unsigned asker sees only what the office itself would install
    let platform = if asking.platform.trim().is_empty() {
        hub::feed::ASSUMED_PLATFORM.to_string()
    } else {
        asking.platform.clone()
    };

    // An administrator holding the office on one version is answered first,
    // because it is an instruction rather than a preference. A fabricator
    // halfway through a bid package should not have the tool change under them.
    // A pin written through the API is the administrator's most recent
    // instruction, so it wins over the one in the environment — including when
    // it is an explicit empty one, which means "let them move again". Only an
    // installation where nobody has ever set a pin falls back to the
    // environment.
    let pinned = match server
        .store
        .setting("pin_version")
        .map_err(|e| Denied::broke("read the pinned version", e))?
    {
        Some(explicit) => {
            let explicit = explicit.trim().to_string();
            (!explicit.is_empty()).then_some(explicit)
        }
        None => server.config.pin_version.clone(),
    };

    let wanted = pinned.clone();
    let found = server
        .store
        .with(|db| {
            let sql = "SELECT version, channel, platform, published, notes, bytes, digest,
                              signature, signing_key, minimum_api
                       FROM releases
                       WHERE platform = ?1 AND ready = 1
                         AND (channel = 'stable' OR ?2 = 'preview')";
            let mut statement = db.prepare(sql)?;
            let all = statement
                .query_map(params![platform, channel_name(channel)], |r| {
                    Ok(Release {
                        version: r.get(0)?,
                        channel: match r.get::<_, String>(1)?.as_str() {
                            "preview" => Channel::Preview,
                            _ => Channel::Stable,
                        },
                        platform: r.get(2)?,
                        published: r.get(3)?,
                        notes: r.get(4)?,
                        download: String::new(),
                        bytes: int::unsigned(r.get(5)?), // WHAT: read back as the unsigned number it was written as. WHY: SQLite keeps every integer signed
                        digest: r.get(6)?,
                        signature: r.get(7)?,
                        key: r.get(8)?,
                        minimum_api_version: r.get::<_, u32>(9)?, // WHAT: read as the 32-bit number it was written from. WHY: SQLite refuses to hand back one that doesn't fit, where the cast cut it short
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(all)
        })
        .map_err(|e| Denied::broke("look for an update", e))?;

    // Newest by version, not by the day somebody published it. Two releases
    // put up the same afternoon still have an order, and 1.10 comes after 1.9.
    let mut found = found;
    found.sort_by(|a, b| hub::update::compare(&b.version, &a.version));

    let chosen = match &wanted {
        // Pinned: exactly that version, or nothing.
        Some(version) => found.into_iter().find(|r| &r.version == version),
        None => found
            .into_iter()
            .find(|r| hub::update::newer(&r.version, &asking.version)),
    };

    let release = chosen.map(|mut r| {
        r.download = format!("{API_ROOT}/update/{}/download?platform={}", r.version, r.platform);
        if r.channel == Channel::Preview {
            r.download.push_str("&channel=preview"); // WHAT: the channel said in the address. WHY: the download serves only the office's channel, or the preview one to somebody signed in who asks for it
        }
        r
    });
    let required = release
        .as_ref()
        .is_some_and(|r| r.minimum_api_version > API_VERSION); // WHAT: whether the newest release needs a newer API than this server's. WHY: then the seat must update before it connects

    Ok(Json(UpdateOffer {
        release,
        pinned_to: pinned.filter(|_| signed_in), // WHAT: the hold, said only to somebody signed in. WHY: security review M2: who holds the office on which version is for the office's people
        required,
        looking: looking && signed_in, // WHAT: whether the server was still looking, said only to somebody signed in. WHY: as above; an unsigned asker was never waited for
    }))
}

/// Whether somebody is signed in behind a request to an update route: true
/// for a good session, false for none on the office network.
///
/// # Errors
///
/// 401 when nobody is signed in and the request came from outside the office.
fn signed_in_or_on_the_office_network(server: &Server, headers: &HeaderMap) -> Answer<bool> {
    match caller_still(server, headers) {
        Ok(_) => Ok(true), // WHAT: a session. WHY: left exactly as it was (security review H2e)
        Err(_) if crate::devices::on_the_office_network(headers) => Ok(false), // WHAT: nobody, on the office network. WHY: 0.7.2: a seat from before 0.7.0 that the device list turned away must still find the version that can ask to be approved; the builds are public on the release page anyway
        Err(e) => Err(e), // WHAT: nobody, from outside. WHY: a sign-in is needed
    }
}

/// The channel an update question is answered on: the office's own, or the
/// preview one when the asker is signed in and asked for it.
fn channel_for(server: &Server, asked: &str, signed_in: bool) -> Channel {
    match (asked, crate::updates::office_channel(server)) {
        ("preview", _) if signed_in => Channel::Preview, // WHAT: the seat's own wish. WHY: a shop's people may try new versions; a stranger may not choose
        (_, Channel::Preview) => Channel::Preview, // WHAT: the office's choice. WHY: a shop that tries new versions first gets them on every seat
        _ => Channel::Stable, // WHAT: stable. WHY: what an office installs unless it says otherwise
    }
}

#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn channel_name(channel: Channel) -> &'static str {
    match channel {
        Channel::Stable => "stable",
        Channel::Preview => "preview",
    }
}

async fn update_download(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(version): Path<String>,
    Query(asking): Query<Asking>,
) -> Answer<Response> {
    let signed_in = signed_in_or_on_the_office_network(&server, &headers)?; // WHAT: whether a session stands behind it. WHY: security review M2: nobody need be signed in on the office network (the build is signed and every seat checks it itself), but then the download is limited
    let place = if signed_in {
        None // WHAT: no place taken. WHY: a signed-in person is not the stranger the limit is for
    } else {
        match server.downloads.take(&seen_from(&headers)) {
            Ok(place) => Some(place), // WHAT: a place, held until the last byte. WHY: only a few at once
            Err(crate::download::Turned::TooOften) => return Err(Denied::new(StatusCode::TOO_MANY_REQUESTS, Problem::new("too_many", "This computer has asked for the update too often. Try again in a few minutes."))), // WHAT: 429. WHY: the per-address limit
            Err(crate::download::Turned::Busy) => return Err(Denied::new(StatusCode::SERVICE_UNAVAILABLE, Problem::new("busy", "The server is sending updates to other computers. Try again in a minute."))), // WHAT: 503. WHY: the seat retries; waiting connections cost nothing
        }
    };
    let platform = if asking.platform.trim().is_empty() {
        hub::feed::ASSUMED_PLATFORM.to_string()
    } else {
        asking.platform.clone()
    };
    let channel = channel_name(channel_for(&server, &asking.channel, signed_in)); // WHAT: the channel it may come from. WHY: security review M2: a preview build is not served to a stable office
    let digest = server
        .store
        .with(|db| {
            Ok(db
                .query_row(
                    "SELECT digest FROM releases WHERE version = ?1 AND platform = ?2 AND ready = 1 AND (channel = 'stable' OR ?3 = 'preview')",
                    params![version, platform, channel],
                    |r| r.get::<_, String>(0),
                )
                .optional()?)
        })
        .map_err(|e| Denied::broke("find that release", e))?; // WHAT: only a release that is ready and on the channel. WHY: security review M2: a build still being made or held for preview is nobody's download
    let digest = digest.ok_or_else(|| Denied::missing("release"))?;
    // The version came from outside, so the file is found by its digest out of
    // the database rather than by building a path from what was asked for.
    if !is_digest(&digest) {
        return Err(Denied::broke("read that release", "its digest is malformed"));
    }
    let (body, size) = crate::download::Streamed::open(&server.store.blob_path(&digest), place)
        .await
        .map_err(|e| Denied::broke("read that release", e))?; // WHAT: the file, opened to be sent a piece at a time. WHY: security review M2: never the whole installer in memory
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_LENGTH, size.to_string()), // WHAT: its length. WHY: the seat shows progress and spots a short file
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"Hyperview-{}-Setup.exe\"", safe_filename(&version)),
            ),
        ],
        Body::new(body),
    )
        .into_response())
}

// ---- what an administrator does -------------------------------------------

#[derive(Deserialize)]
pub struct NewPerson {
    pub name: String,
    pub email: String,
    pub password: String,
    /// viewer, estimator or admin. Anything else is an ordinary seat.
    #[serde(default)]
    pub role: String,
}

async fn people(State(server): State<Shared>, headers: HeaderMap) -> Answer<Json<Vec<User>>> {
    administrator(&server, &headers)?;
    let list = server
        .store
        .with(|db| {
            let mut statement =
                db.prepare("SELECT id, name, email, role FROM people ORDER BY name")?;
            let rows: Vec<User> = statement
                .query_map([], |r| {
                    Ok(User {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        email: r.get(2)?,
                        role: auth::role_from(&r.get::<_, String>(3)?),
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .map_err(|e| Denied::broke("list the people", e))?;
    Ok(Json(list))
}

async fn add_person(
    State(server): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<NewPerson>,
) -> Answer<Json<User>> {
    let who = administrator(&server, &headers)?;
    crate::license::room_for_another(&server).map_err(Denied::license_users)?;
    let email = body.email.trim().to_lowercase();
    check_email(&email)?; // WHAT: the same check as joining. WHY: one rule for every address.
    check_name(body.name.trim())?; // WHAT: one line of ordinary text. WHY: as at setup.
    // Short passwords are the commonest way a shop server ends up open, and
    // the only moment anybody will listen about it is when one is being set.
    if body.password.chars().count() < 12 {
        return Err(Denied::wrong(
            "Use at least twelve characters. Four unrelated words is easier to type and \
             far harder to guess than a short one with symbols in it.",
        ));
    }
    let hashed = auth::hash_password_in_turn(&body.password).await
        .map_err(|e| Denied::broke("set that password", e))?;
    let user = User {
        id: fresh_id("usr"),
        name: body.name.trim().to_string(),
        email: email.clone(),
        role: auth::role_from(body.role.trim()),
    };
    let created = now();
    server
        .store
        .with(|db| {
            db.execute(
                "INSERT INTO people (id, name, email, password, role, created)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    user.id,
                    user.name,
                    user.email,
                    hashed,
                    auth::role_name(user.role),
                    created
                ],
            )?;
            Ok(())
        })
        .map_err(|e| Denied::broke("add that person", e))?;
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::ADDED_PERSON, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about(&user.email)
            .saying(auth::role_name(user.role)),
    );
    Ok(Json(user))
}

// ---- people who leave --------------------------------------------------------
//
// A shop that cannot take somebody's access away has no access control, only
// a suggestion. Both of these end the person's sessions the instant they are
// written, because every request reads the role and the account fresh out of
// `people` rather than trusting what was true when they signed in.
//
// One rule guards both: a server must never be left without an administrator.
// There is no way back from that except editing the database by hand, and the
// person it happens to is always somebody who was trying to tidy up.

#[derive(Deserialize)]
struct NewRole {
    /// viewer, estimator or admin.
    role: String,
}

/// How many administrators there would be if `excluding` were not one.
fn other_admins(db: &rusqlite::Connection, excluding: &str) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT count(*) FROM people WHERE role = 'admin' AND id != ?1",
        params![excluding],
        |r| r.get(0),
    )
}

async fn change_role(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<NewRole>,
) -> Answer<Json<User>> {
    let who = administrator(&server, &headers)?;
    let role = auth::role_from(body.role.trim());

    let changed = server
        .store
        .with(|db| {
            let found: Option<(String, String, String)> = db
                .query_row(
                    "SELECT name, email, role FROM people WHERE id = ?1",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((name, email, was)) = found else {
                return Ok(None);
            };
            // Taking the last administrator's badge off is how a shop locks
            // itself out of its own server.
            if was == "admin" && !role.may_administer() && other_admins(db, &id)? == 0 {
                return Ok(Some(Err(())));
            }
            db.execute(
                "UPDATE people SET role = ?1 WHERE id = ?2",
                params![auth::role_name(role), id],
            )?;
            Ok(Some(Ok((name, email, was))))
        })
        .map_err(|e| Denied::broke("change what that person may do", e))?;

    let Some(outcome) = changed else {
        return Err(Denied::missing("person"));
    };
    let Ok((name, email, was)) = outcome else {
        return Err(Denied::wrong(
            "That is the only administrator on this server. Make somebody else an \
             administrator first, or nobody will be able to administer it at all.",
        ));
    };

    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::CHANGED_ROLE, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about(&email)
            .saying(format!("{was} to {}", auth::role_name(role))),
    );
    Ok(Json(User { id, name, email, role }))
}

/// Takes somebody's account away, and with it every session and key they had.
///
/// What they made stays. Markups carry an author's name and drawing sets carry
/// who uploaded them, as text rather than as a link to this row, so a takeoff
/// does not lose its history because somebody left the company.
async fn remove_person(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    _sent: Unused,
) -> Answer<Json<serde_json::Value>> {
    let who = administrator(&server, &headers)?;
    if id == who.id {
        return Err(Denied::wrong(
            "You cannot remove your own account. Another administrator can.",
        ));
    }

    let removed = server
        .store
        .with(|db| {
            let found: Option<(String, String)> = db
                .query_row(
                    "SELECT email, role FROM people WHERE id = ?1",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((email, role)) = found else {
                return Ok(None);
            };
            if role == "admin" && other_admins(db, &id)? == 0 {
                return Ok(Some(Err(())));
            }
            // Sessions go with the person by the schema's own cascade; the
            // keys they made are taken back here.
            db.execute("DELETE FROM keys WHERE person = ?1", params![id])?;
            db.execute("DELETE FROM people WHERE id = ?1", params![id])?;
            Ok(Some(Ok(email)))
        })
        .map_err(|e| Denied::broke("remove that person", e))?;

    let Some(outcome) = removed else {
        return Err(Denied::missing("person"));
    };
    let Ok(email) = outcome else {
        return Err(Denied::wrong(
            "That is the only administrator on this server. Make somebody else an \
             administrator first.",
        ));
    };

    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::REMOVED_PERSON, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about(&email)
            .saying("their sessions and keys went with them"),
    );
    Ok(Json(serde_json::json!({ "removed": id })))
}

/// Ends this session on the server, rather than only forgetting it here.
///
/// Before this, signing out dropped the connection in the program and left the
/// token working for another thirty days. Anybody who had it — a shared
/// machine, a stolen laptop — still had the shop's drawings.
async fn sign_out(State(server): State<Shared>, headers: HeaderMap, _sent: Unused) -> Answer<Json<serde_json::Value>> {
    let who = caller(&server, &headers)?;
    let Some(token) = bearer(&headers) else {
        return Err(Denied::unauthorised());
    };
    // A key is not a session. Taking one back is `/keys/{id}/revoke`, which
    // says so, rather than something that happens because a program quit.
    if token.starts_with(auth::KEY_PREFIX) {
        return Err(Denied::wrong(
            "That is a key, not a sign-in. Take a key back with /keys/{id}/revoke.",
        ));
    }
    server
        .store
        .with(|db| {
            db.execute(
                "DELETE FROM sessions WHERE token = ?1",
                params![auth::token_hash(&token)],
            )?;
            Ok(())
        })
        .map_err(|e| Denied::broke("sign you out", e))?;
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::SIGNED_OUT, &who.email).by(&who.id), // WHAT: the audit line, lent to the log. WHY: written there, not kept
    );
    Ok(Json(serde_json::json!({ "signed_out": true })))
}

// ---- the license ------------------------------------------------------------

/// Where this office stands with Excalibur View Office. Anybody signed in may
/// ask; an administrator is also told the license id.
async fn read_license(
    State(server): State<Shared>,
    headers: HeaderMap,
) -> Answer<Json<hub::license::Standing>> {
    let who = caller(&server, &headers)?; // WHAT: anybody signed in, or a key. WHY: the office's standing is everybody's to read.
    let administers = who.key.is_none() && who.role.may_administer(); // WHAT: a signed-in administrator only, never a key. WHY: the same rule as `administrator()` and /me's may_administer; a key is never told the license id.
    Ok(Json(crate::license::standing(&server, administers)))
}

#[derive(Deserialize)]
struct NewLicense {
    /// The whole text of the .evlicense file.
    license: String,
}

/// Adds a license file. Checked here, against the keys built into this
/// server; nothing is sent anywhere to do it.
async fn add_license(
    State(server): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<NewLicense>,
) -> Answer<Json<hub::license::Standing>> {
    let who = administrator(&server, &headers)?;
    let license = crate::license::install(&server, &body.license).map_err(Denied::wrong)?;
    tracing::info!("license {}… for {} added by {}", license.id.chars().take(8).collect::<String>(), license.company, who.email); // WHAT: the id shortened. WHY: the whole id finds the licence file on the feed (audit, 2026-11-11)
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::ADDED_LICENSE, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about(license.id.clone())
            .saying(format!("{} for {}", license.edition.title(), license.company)),
    );
    Ok(Json(crate::license::standing(&server, true)))
}



#[derive(Deserialize, Default)]
struct CopyAsked {
    /// What to call it. Empty gets "<the set> — Takeoff".
    #[serde(default)]
    name: String,
}

/// A copy of a drawing set to mark up.
///
/// An estimator does not take off on the set everybody else is reading. They
/// take a copy, mark it to pieces, and leave the issued set clean — so this
/// is one button rather than a re-upload.
///
/// **It costs no bytes.** A set's file is kept by its SHA-256, so the copy
/// points at the same file the original does. What is new is the row, the
/// sheets and, from then on, its own markups.
///
/// The copy supersedes nothing and is superseded by nothing: it is not
/// another issue of the drawing, it is somebody's working copy, and it must
/// never take the issued set's place in the project.
async fn copy_set(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(asked): Json<CopyAsked>,
) -> Answer<Json<DrawingSet>> {
    let who = writer(&server, &headers)?;
    may_reach_set(&server, &who, &id)?;
    let made = server
        .store
        .with(|db| {
            let tx = db.unchecked_transaction()?;
            let db: &Connection = &tx;
            let Some(from) = read_set(db, &id)? else {
                return Ok(None);
            };
            let wanted = asked.name.trim();
            let name = if wanted.is_empty() {
                format!("{} — Takeoff", from.name)
            } else {
                wanted.to_string()
            };
            let copy = DrawingSet {
                id: fresh_id("set"),
                name,
                uploaded: now(),
                uploaded_by: who.name.clone(),
                revision: 0,
                // A working copy is not an issue of the drawing.
                supersedes: None,
                superseded_by: None,
                ..from.clone()
            };
            db.execute(
                "INSERT INTO sets (id, project, name, filename, digest, bytes, sheets,
                                   uploaded, uploaded_by, revision, folder)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10)",
                params![
                    copy.id,
                    copy.project,
                    copy.name,
                    copy.filename,
                    copy.digest,
                    int::signed(copy.bytes), // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                    int::of_index(copy.sheets), // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                    copy.uploaded,
                    copy.uploaded_by,
                    copy.folder,
                ],
            )?;
            // The sheets come across with their numbers, titles and — the
            // part that matters — the scales somebody already calibrated.
            // Taking off on a copy that has forgotten the scales would be
            // worse than no copy at all.
            db.execute(
                "INSERT INTO sheets (set_id, page, number, title, width, height, rotation, scale, measure, measure_at)
                 SELECT ?1, page, number, title, width, height, rotation, scale, measure, CASE WHEN measure_at IS NULL THEN NULL ELSE 0 END
                 FROM sheets WHERE set_id = ?2",
                params![copy.id, from.id],
            )?;
            tx.commit()?;
            Ok(Some(copy))
        })
        .map_err(|e| Denied::broke("copy that drawing set", e))?;
    let copy = made.ok_or_else(|| Denied::missing("drawing set"))?;
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::UPLOADED_SET, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about(copy.name.clone())
            .saying("a copy to take off on"),
    );
    Ok(Json(copy))
}

// ---- the audit log -------------------------------------------------------

/// Records one thing that happened. Deliberately swallows its own failure: a
/// log that can stop somebody opening a drawing is a log that gets switched
/// off, and a server whose disk has filled should still let the shop work.
/// Where a request came from, for the log's `address` column.
///
/// The column has existed since the log did and was never filled in, which
/// made "signed in" and "sign-in refused" half a record: an administrator
/// looking at a string of refusals wants to know whether they came from one
/// machine or forty.
pub(crate) fn seen_from(headers: &HeaderMap) -> String {
    headers
        .get(PEER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string() // WHAT: the address `where_from` worked out for this request. WHY: never a header the caller wrote; that one is thrown away before any route runs.
}

/// The header `where_from` writes the caller's address into. Whatever a
/// caller sends under this name is removed first.
const PEER: &str = "x-excalibur-peer"; // WHAT: a header only this server writes. WHY: the routes read the caller's address from one place.

/// The header `where_from` sets to "1" for a request the tunnel's connector
/// passed on from the internet. Whatever a caller sends under this name is
/// removed first.
const OUTSIDE: &str = "x-excalibur-outside"; // WHAT: a header only this server writes. WHY: routes that trust the office network treat the internet differently

/// WHAT: how joining works for one caller: "open" becomes "code" for a
/// caller from the internet; anything else is as set. WHY: open joining is for
/// the office network (audit, 2026-11-11).
pub(crate) fn joining_for(how: String, outside: bool) -> String {
    if how == "open" && outside { "code".to_string() } else { how } // WHAT: the one rule. WHY: as above
}

/// Whether this request came from the internet, through the tunnel's
/// connector on this machine, as `where_from` worked it out.
pub(crate) fn from_outside(headers: &HeaderMap) -> bool {
    headers.get(OUTSIDE).is_some_and(|v| v.as_bytes() == b"1") // WHAT: set only by `where_from`. WHY: a caller's own copy was thrown away
}

/// Works out where a request came from and writes it where `seen_from`
/// reads it. Runs in front of every API route.
///
/// The address is the socket's: the machine that actually connected. A
/// forwarded header is believed only from this machine itself, and only when
/// a proxy is expected here (remote access is on, or `HYPERVIEW_BEHIND_PROXY=1`
/// says a proxy somebody set up by hand passes requests on): that is the tunnel's connector, which runs beside the server.
/// Before this, the first `X-Forwarded-For` entry of any request was
/// believed, so anybody could be anybody, and a request with none was not
/// counted at all: guessing at the join code from the shop network had no
/// limit, and a new made-up address per guess had none from anywhere.
pub(crate) async fn where_from(
    State(server): State<Shared>,
    connected: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let cloud = server.config.in_the_cloud(); // WHAT: whether this server is in Excalibur's cloud. WHY: there the web front on this machine passes every request on, and everybody is outside (crate::cloud)
    let proxied = cloud || behind_proxy() || !matches!(server.tunnel.state_now(), crate::tunnel::State::Off | crate::tunnel::State::Sealed); // WHAT: whether a proxy on this machine is expected. WHY: only then is a forwarded header anybody's but the caller's own.
    let peer = connected.map(|axum::extract::ConnectInfo(at)| at); // WHAT: the socket's other end, when the server knows it. WHY: what actually connected.
    let address = if cloud { crate::cloud::address_of(peer, request.headers()) } else { address_of(peer, request.headers(), proxied) }; // WHAT: the caller's address; in the cloud only the front's own entry. WHY: counted and written in the log; Caddy passes CF-Connecting-IP through as the caller wrote it, so believing it there let a guesser be somebody new each time
    request.headers_mut().remove(PEER); // WHAT: anything the caller sent under that name, gone. WHY: it is this server's to write.
    request.headers_mut().remove(OUTSIDE); // WHAT: the same for the outside mark. WHY: as above
    let outside = cloud
        || request.headers().contains_key("cf-connecting-ip")
        || (proxied && peer.is_some_and(|p| p.ip().to_canonical().is_loopback()) && request.headers().contains_key("x-forwarded-for")); // WHAT: every request in the cloud; elsewhere Cloudflare's header on any request, or a proxy's on this machine. WHY: the cloud has no office network; the marker was missed when an office ran its own connector or pointed the tunnel at the LAN address (audit re-check); a caller who adds the header only makes the server stricter with themselves
    if outside {
        request.headers_mut().insert(OUTSIDE, header::HeaderValue::from_static("1")); // WHAT: marked. WHY: read by `from_outside`
    }
    if let Ok(value) = header::HeaderValue::from_str(&address) {
        request.headers_mut().insert(PEER, value); // WHAT: written. WHY: `seen_from` reads it.
    }
    next.run(request).await
}

/// Whether a reverse proxy somebody set up by hand on this machine passes
/// requests on (`HYPERVIEW_BEHIND_PROXY=1`), read once. Remote access turned
/// on in the program implies it without this. Without a proxy, a caller could
/// name its own address; with one and without this, every remote caller would
/// share the proxy's address and one could hold up all of them.
fn behind_proxy() -> bool {
    static SAID: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); // WHAT: read once. WHY: the environment doesn't change under a running server.
    *SAID.get_or_init(|| std::env::var("HYPERVIEW_BEHIND_PROXY").is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"))) // WHAT: said outright by whoever runs the server. WHY: only then is a hand-made proxy's forwarded address believed.
}

/// The address a request came from: the socket's, or, from a proxy on this
/// machine, the address the proxy says it is passing on. Empty when the
/// server was not told the socket (only ever in a test).
#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn address_of(peer: Option<std::net::SocketAddr>, headers: &HeaderMap, proxied: bool) -> String {
    let Some(peer) = peer else {
        return String::new(); // WHAT: nothing known. WHY: as before, such a request is not counted with the others.
    };
    // WHAT: a forwarded address believed only when a proxy is expected here. WHY: believing Cloudflare's header from this
    // machine without that let any program on the server claim a new address per guess and dodge the limits (the ASVS
    // test caught it). An office running its own connector sets HYPERVIEW_BEHIND_PROXY=1 (docs/OFFICE-SERVER.md).
    if proxied && peer.ip().to_canonical().is_loopback() {
        let said = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string); // WHAT: one header's text. WHY: read twice below.
        // WHAT: Cloudflare's own header first. WHY: Cloudflare sets it and overwrites any a caller sent.
        if let Some(ip) = said("cf-connecting-ip").and_then(|v| v.trim().parse::<std::net::IpAddr>().ok()) {
            return ip.to_string();
        }
        // WHAT: else the last X-Forwarded-For entry. WHY: the one the nearest proxy added; the ones before it are whatever the caller claimed.
        if let Some(ip) = said("x-forwarded-for").and_then(|v| v.rsplit(',').next().and_then(|last| last.trim().parse::<std::net::IpAddr>().ok())) {
            return ip.to_string();
        }
    }
    peer.ip().to_canonical().to_string() // WHAT: the machine that connected, an IPv4 address written as IPv6 as itself. WHY: the only address a caller can't make up, written one way whatever the socket listens on.
}

pub(crate) fn record(server: &Server, entry: &crate::audit::Entry) { // WHAT: crate-wide now. WHY: the folders' and files' routes write the same log.
    if let Err(e) = server.store.audit(entry) { // WHAT: the line written. WHY: a failure is said, never passed on
        tracing::warn!("the audit log could not be written: {e}");
    }
}


#[derive(Deserialize)]
struct AuditAsked {
    /// Only what happened at or after this time (RFC 3339).
    since: Option<String>,
    /// At most this many lines, newest first.
    limit: Option<usize>,
}

/// How many lines an unasked-for read hands back, and the most it ever will.
const AUDIT_PAGE: usize = 500;
const AUDIT_MOST: usize = 50_000;

/// The audit log. Administrators only — it says who did what, which is not
/// everybody's to read.
async fn read_audit(
    State(server): State<Shared>,
    headers: HeaderMap,
    Query(asked): Query<AuditAsked>,
) -> Answer<Json<Vec<crate::audit::Entry>>> {
    administrator(&server, &headers)?;
    let limit = asked.limit.unwrap_or(AUDIT_PAGE).clamp(1, AUDIT_MOST);
    let entries = server
        .store
        .audit_since(asked.since.as_deref(), limit)
        .map_err(|e| Denied::broke("read the audit log", e))?;
    Ok(Json(entries))
}

/// The same thing as a CSV, which is what an auditor asks to be sent.
async fn audit_csv(
    State(server): State<Shared>,
    headers: HeaderMap,
    Query(asked): Query<AuditAsked>,
) -> Answer<Response> {
    administrator(&server, &headers)?;
    let limit = asked.limit.unwrap_or(AUDIT_MOST).clamp(1, AUDIT_MOST);
    let entries = server
        .store
        .audit_since(asked.since.as_deref(), limit)
        .map_err(|e| Denied::broke("read the audit log", e))?;
    let body = crate::audit::as_csv(&entries);
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"excalibur-audit.csv\"",
            ),
        ],
        body,
    )
        .into_response())
}

// ---- the first person in --------------------------------------------------
//
// A server arrives with nothing on it. Somebody has to be the first account,
// and asking a fabricator to run a command to make one is asking them to ring
// somebody who knows how. So the program does it: whoever first finds an
// unclaimed server and fills in four boxes becomes its administrator.
//
// It works exactly once. The moment there is an account here this route says
// so and stops, which is what makes it safe to leave open — a server on a shop
// floor is unclaimed for the ten minutes between being started and being set
// up, and claimed for the rest of its life.

async fn claim(State(server): State<Shared>, Json(body): Json<Setup>) -> Answer<Json<Claimed>> {
    if server.config.in_the_cloud() {
        return Err(Denied(
            StatusCode::FORBIDDEN,
            Problem::new("set_up_by_excalibur", "This server was set up by Excalibur. Ask your office's administrator for an invitation."),
        )); // WHAT: refused, whatever the server holds. WHY: in the cloud nobody claims a server over the internet; its first administrator comes in by an invitation made on the server itself
    }
    let company = body.company.trim().to_string();
    let name = body.name.trim().to_string();
    let email = body.email.trim().to_lowercase();
    if company.is_empty() {
        return Err(Denied::wrong(
            "Give the server a name — whatever the office calls itself is right. \
             It shows in everybody's title bar so nobody marks up a drawing on the wrong server.",
        ));
    }
    if name.is_empty() {
        return Err(Denied::wrong(
            "Put your own name in. It goes on every markup you make.",
        ));
    }
    check_email(&email)?;
    check_name(&name)?; // WHAT: one line of ordinary text. WHY: it goes in the log and on every markup.
    check_name(&company)?; // WHAT: likewise. WHY: it shows in everybody's title bar and answers on the network.
    check_password(&body.password)?;

    let hashed =
        auth::hash_password_in_turn(&body.password).await.map_err(|e| Denied::broke("set that password", e))?;
    let id = fresh_id("usr");
    let created = now();

    // Counted and inserted without letting go in between, so two people who
    // both found the same fresh server cannot both become its administrator.
    let claimed = server
        .store
        .with(|db| {
            let people: i64 = db.query_row("SELECT count(*) FROM people", [], |r| r.get(0))?;
            if people > 0 {
                return Ok(false);
            }
            db.execute(
                "INSERT INTO people (id, name, email, password, role, created)
                 VALUES (?1, ?2, ?3, ?4, 'admin', ?5)",
                params![id, name, email, hashed, created],
            )?;
            Ok(true)
        })
        .map_err(|e| Denied::broke("set this server up", e))?;

    if !claimed {
        return Err(Denied(
            StatusCode::CONFLICT,
            Problem::new(
                "already_set_up",
                "This server already belongs to somebody. Sign in, or ask whoever set it \
                 up for an account.",
            ),
        ));
    }

    let code = auth::readable_secret();
    let keep = |key: &str, value: &str| -> Answer<()> {
        server
            .store
            .set_setting(key, value)
            .map_err(|e| Denied::broke("remember how this server is set up", e))
    };
    keep(settings::COMPANY, &company)?;
    keep(settings::JOINING, "code")?;
    keep(settings::JOIN_CODE, &code)?;
    keep(settings::JOIN_ROLE, "estimator")?;
    keep(settings::JOIN_UNTIL, &in_days(crate::cloud::CODE_DAYS))?; // WHAT: the first code runs out in a week. WHY: a code that never runs out has to be asked for on purpose (Office panel, Forever)

    tracing::info!("{company} set up by {email}");
    let session = issue_session(&server, &id, &name, &email, Role::Admin)?;
    Ok(Json(Claimed {
        session,
        company,
        join_code: code,
    }))
}

// ---- and everybody after --------------------------------------------------

/// A join, and the computer it came from when it came from outside (§5).
#[derive(Deserialize)]
struct JoinBody {
    #[serde(flatten)]
    join: Join, // WHAT: the join itself, as always. WHY: every program already sends it
    #[serde(default)]
    device: Option<hub::device::Ask>, // WHAT: the computer's request to be let in. WHY: a good code or invitation from outside admits the computer too
}

#[allow(clippy::too_many_lines)] // WHAT: one request's checks in one function. WHY: they run in this order and each leans on the one before; split, the gate a reviewer must read in order would be scattered
async fn join(
    State(server): State<Shared>,
    headers: HeaderMap,
    Json(JoinBody { join: body, device }): Json<JoinBody>,
) -> Answer<Json<Session>> {
    let (how, code, role) = how_joining(&server);
    let how = joining_for(how, from_outside(&headers)); // WHAT: "open" is for the office network; from the internet a code or an invitation is still asked for. WHY: open joining with remote access on gave anybody an estimator's account (audit, 2026-11-11)
    let from = seen_from(&headers);
    let counted = crate::patience::counted_as(&from); // WHAT: the address as it is counted: an IPv6 caller by its /64. WHY: a new address from the same /64 is the same caller.

    // Harder than signing in, and on purpose. A join code has no username in
    // front of it: a guess is a guess at the whole secret, and the secret is
    // one string that names nobody, never expires and is not used up. Three
    // tries free and then an hour is the difference between a shared code
    // being a convenience and a shared code being the way in.
    // WHAT: asked and counted in one step, from the address `where_from` worked out; a right code clears it below. WHY: a burst is held to the limit, and nobody can make up a new address per guess.
    if let Err(owed) = server.patience.begin(crate::patience::JOINING, &[counted.as_str()]) {
        return Err(Denied(
            StatusCode::TOO_MANY_REQUESTS,
            Problem::new("too_many", crate::patience::refusal(owed)), // WHAT: refused, saying how long to wait. WHY: the sentence is handed over as it is made
        ));
    }

    // An invitation first, whatever the server's own setting is. It names
    // one person, carries the role they get, runs out on a date and dies when
    // it is used -- which is every weakness of the shared code, answered. A
    // server that is otherwise closed still honours one, because somebody
    // deliberately invited this person.
    let mut invited: Option<crate::store::Invite> = None;
    if let Ok(Some(invite)) = server.store.invite(body.code.trim()) {
        // Used or expired is refused exactly like a wrong code. Somebody
        // holding a dead invitation learns nothing about why.
        let dead = invite.used.is_some() || ran_out(&invite.expires, &crate::audit::now());
        if dead {
            // WHAT: counted already. WHY: `begin` counted this try.
            record(
                &server,
                &crate::audit::Entry::new(crate::audit::action::SIGN_IN_REFUSED, &invite.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
                    .saying(if invite.used.is_some() {
                        "that invitation has already been used"
                    } else {
                        "that invitation has run out"
                    })
                    .from(from.clone()),
            );
            return Err(Denied(
                StatusCode::FORBIDDEN,
                Problem::new(
                    "wrong_code",
                    "That code is not right. Ask whoever set the server up for another one.",
                ),
            ));
        }
        invited = Some(invite); // WHAT: a live invitation. WHY: the count is cleared only once its email matches (below): review L4, a holder of one live invitation could otherwise clear their own count between guesses
    }

    let role = match invited.as_ref() {
        Some(invite) => invite.role.clone(),
        None => role,
    };

    match how.as_str() {
        _ if invited.is_some() => {}
        "open" => server.patience.right(&counted), // WHAT: no code asked for, so nothing was guessed. WHY: `begin` counted the try in advance.
        "code" => {
            // A code with a date that has gone by is not a code. Checked
            // before the code itself and answered the same way, so somebody
            // guessing cannot tell a wrong code from an expired one.
            if join_has_run_out(&server) || (server.config.in_the_cloud() && join_runs_out(&server).is_none()) { // WHAT: run out, or in the cloud never given a date. WHY: review L3: a code with no date is never live on the internet
                // WHAT: counted already. WHY: `begin` counted this try.
                record(
                    &server,
                    &crate::audit::Entry::new(crate::audit::action::SIGN_IN_REFUSED, "") // WHAT: the audit line, lent to the log. WHY: written there, not kept
                        .saying("the join code has run out")
                        .from(from.clone()),
                );
                return Err(Denied(
                    StatusCode::FORBIDDEN,
                    Problem::new(
                        "wrong_code",
                        "That join code is not right. Ask whoever set the server up \
                         for the current one — it can be changed, so an old one stops working.",
                    ),
                ));
            }
            // The same refusal whether the code is wrong or the server is not
            // taking anybody, so guessing tells nobody anything.
            if !auth::secret_matches(&body.code, &code) {
                // WHAT: counted already. WHY: `begin` counted this try.
                if refusal_worth_a_line(&server, &format!("join:{counted}")) { // WHAT: at most a line a minute an address. WHY: review L4: every wrong code wrote a line, and the log is on the server's own disk
                record(
                    &server,
                    &crate::audit::Entry::new(crate::audit::action::SIGN_IN_REFUSED, "") // WHAT: the audit line, lent to the log. WHY: written there, not kept
                        .saying("the join code did not match")
                        .from(from.clone()),
                );
                }
                return Err(Denied(
                    StatusCode::FORBIDDEN,
                    Problem::new(
                        "wrong_code",
                        "That join code is not right. Ask whoever set the server up \
                         for the current one — it can be changed, so an old one stops working.",
                    ),
                ));
            }
            server.patience.right(&counted); // WHAT: the right code clears the count. WHY: `begin` counted the try in advance.
        }
        _ => {
            if body.code.trim().is_empty() {
                server.patience.right(&counted); // WHAT: no code given, so nothing was guessed. WHY: `begin` counted the try in advance.
            } // WHAT: a code that was given stays counted. WHY: on a closed server the only way in is an invitation, and a code that isn't one is a guess at one; cleared here, invitations could be guessed at without limit.
            return Err(Denied(
                StatusCode::FORBIDDEN,
                Problem::new(
                    "not_joining",
                    "This server is not taking new accounts. An administrator can add you.",
                ),
            ))
        }
    }

    let device = device.filter(|_| from_outside(&headers)); // WHAT: a computer's request, only from outside. WHY: in the office a computer asks and an admin approves; the gate already let this one through
    if let Some(ask) = device.as_ref() {
        crate::devices::proven_for_join(&server, ask)?; // WHAT: its proof checked before any account is made. WHY: a join never admits a key nobody holds
    }
    let name = body.name.trim().to_string();
    let email = body.email.trim().to_lowercase();
    check_email(&email)?; // WHAT: the address, first. WHY: an invitation and an account are both found by it
    // An invitation made out to one address is for that address. Otherwise
    // one forwarded email is a spare account for whoever got it.
    if let Some(invite) = invited.as_ref() {
        if !invite.email.trim().is_empty() && invite.email.trim().to_lowercase() != email {
            if refusal_worth_a_line(&server, &format!("invite-email:{counted}")) {
                record(
                    &server,
                    &crate::audit::Entry::new(crate::audit::action::SIGN_IN_REFUSED, &invite.email)
                        .saying("an invitation was used with another email address")
                        .from(from.clone()),
                ); // WHAT: written, at most a line a minute an address. WHY: a forwarded invitation tried by somebody else is the case the binding is for
            }
            return Err(Denied::wrong(
                "That invitation is for somebody else's email address. Ask for one of your own.",
            )); // WHAT: refused, the try still counted. WHY: review L4: the bound address is never named, and a wrong email doesn't clear the caller's count
        }
        server.patience.right(&counted); // WHAT: a live invitation for this email, so not a guess. WHY: `begin` counted the try in advance
        if let Some(account) = account_by_email(&server, &email)? {
            return new_computer(&server, &headers, invite, account, &body.password, device.as_ref(), &from).await; // WHAT: somebody with an account here, on a computer the office doesn't know. WHY: in the cloud a computer can't ask from the office network, so an invitation and the person's own password let it in
        }
    }
    crate::license::room_for_another(&server).map_err(Denied::license_users)?; // WHAT: a seat for one more person. WHY: only a new account takes one
    if name.is_empty() {
        return Err(Denied::wrong(
            "Put your own name in. It goes on every markup you make.",
        ));
    }
    check_name(&name)?; // WHAT: one line of ordinary text. WHY: as at setup.
    check_password(&body.password)?;

    let hashed =
        auth::hash_password_in_turn(&body.password).await.map_err(|e| Denied::broke("set that password", e))?;
    let role = auth::role_from(&role);
    let id = fresh_id("usr");
    let created = now();

    let invite_code = invited.as_ref().map(|i| i.code.clone()); // WHAT: the invitation's code, when joining by one. WHY: used up in the same step the account is made
    let (taken, spent) = server
        .store
        .with(|db| {
            let already: i64 = db.query_row(
                "SELECT count(*) FROM people WHERE lower(email) = ?1",
                params![email],
                |r| r.get(0),
            )?;
            if already > 0 {
                return Ok((true, false));
            }
            if let Some(code) = invite_code.as_deref() {
                let used = db.execute(
                    "UPDATE invites SET used = ?1, used_by = ?2 WHERE code = ?3 AND used IS NULL",
                    params![crate::audit::now(), id, code],
                )?; // WHAT: the invitation marked used, under the same lock as the account. WHY: review: an invitation thrown away or used while the password was being hashed must not still make an account
                if used != 1 {
                    return Ok((false, true)); // WHAT: gone meanwhile. WHY: refused below, nothing made
                }
            }
            db.execute(
                "INSERT INTO people (id, name, email, password, role, created)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, name, email, hashed, auth::role_name(role), created],
            )?;
            Ok((false, false))
        })
        .map_err(|e| Denied::broke("make that account", e))?;

    if spent {
        return Err(Denied(
            StatusCode::FORBIDDEN,
            Problem::new("wrong_code", "That code is not right. Ask whoever set the server up for another one."),
        )); // WHAT: the invitation went while this join was under way. WHY: an invitation lets one person in, once
    }
    if taken {
        return Err(Denied(
            StatusCode::CONFLICT,
            Problem::new(
                "email_taken",
                "There is already an account on this server with that email address. \
                 Sign in instead, or ask an administrator to reset the password.",
            ),
        ));
    }

    // Used up, and only once: marked in the same step the account was made,
    // so two people pressing at the same moment can't both use it.
    if invited.is_some() {
        record(
            &server,
            &crate::audit::Entry::new(crate::audit::action::USED_INVITATION, &email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
                .by(&id)
                .saying(format!("invited as {}", auth::role_name(role)))
                .from(from.clone()),
        );
    }

    tracing::info!("{email} made an account");
    if let Some(ask) = device.as_ref() {
        let by = match invited.as_ref() {
            Some(invite) => format!("an invitation for {}", invite.email), // WHAT: the invitation. WHY: who let it in
            None => "the join code".to_string(), // WHAT: the code. WHY: likewise
        };
        let admin = invited.is_some() && role == Role::Admin; // WHAT: an administrator's invitation, made on the server itself. WHY: its computer is the office's admin computer, as the first computer to claim an office's own server is
        crate::devices::joined(&server, ask, &from, &by, admin)?; // WHAT: the computer let in, approved. WHY: §5: the join code and invitations stay a way in from outside
    }
    Ok(Json(issue_session(&server, &id, &name, &email, role)?))
}

/// An account by its email address: (id, name, password hash, role), or none.
fn account_by_email(server: &Server, email: &str) -> Answer<Option<(String, String, String, String)>> {
    server
        .store
        .with(|db| {
            Ok(db
                .query_row(
                    "SELECT id, name, password, role FROM people WHERE lower(email) = ?1",
                    params![email],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?) // WHAT: the account, if there is one. WHY: an invitation for it lets a new computer in
        })
        .map_err(|e| Denied::broke("look you up", e))
}

/// An invitation used by somebody who already has an account: their own
/// password, counted as any sign-in is, lets a new computer in for them. The
/// account keeps its own role whatever the invitation said, and the
/// invitation is used up. Only an administrator can make one, for that
/// person's address, so a forwarded invitation is still no way in without the
/// password.
#[allow(clippy::too_many_lines)] // WHAT: one sign-in by invitation, checked in order. WHY: as sign_in; split, the order a reviewer must check would be scattered
async fn new_computer(
    server: &Server,
    headers: &HeaderMap,
    invite: &crate::store::Invite,
    account: (String, String, String, String),
    password: &str,
    device: Option<&hub::device::Ask>,
    from: &str,
) -> Answer<Json<Session>> {
    let (id, name, stored, role) = account; // WHAT: the account. WHY: below
    let email = invite.email.trim().to_lowercase(); // WHAT: its address, as invited. WHY: the same the caller typed (checked by the caller)
    let counted = crate::patience::counted_as(from); // WHAT: the caller's address as counted. WHY: as sign_in
    let account_key = if from_outside(headers) { format!("{email}\u{1}outside") } else { email.clone() }; // WHAT: the account counted apart from outside. WHY: as sign_in, so a stranger can't make the office wait
    if let Err(owed) = server.patience.begin_keeping(crate::patience::SIGNING_IN, &[account_key.as_str(), counted.as_str()], &[account_key.as_str()]) {
        if refusal_worth_a_line(server, &format!("wait:{counted}")) {
            record(
                server,
                &crate::audit::Entry::new(crate::audit::action::SIGN_IN_REFUSED, &email)
                    .saying("too many wrong tries, with an invitation for a new computer")
                    .from(from.to_string()),
            ); // WHAT: written once a minute an address. WHY: as sign_in writes it
        }
        return Err(Denied(StatusCode::TOO_MANY_REQUESTS, Problem::new("too_many", crate::patience::refusal(owed)))); // WHAT: refused, saying how long to wait. WHY: a password guessed through an invitation is held to the sign-in limit
    }
    if !auth::password_matches_in_turn(password, &stored).await {
        record(
            server,
            &crate::audit::Entry::new(crate::audit::action::SIGN_IN_REFUSED, &email)
                .by(&id)
                .saying("an invitation for a new computer, with a password that did not match")
                .from(from.to_string()),
        ); // WHAT: written. WHY: somebody trying a person's invitation without their password is worth a line
        return Err(Denied(StatusCode::UNAUTHORIZED, Problem::new("unauthorised", "That email address and password do not match."))); // WHAT: refused, the invitation kept. WHY: the person can try again with their own password
    }
    server.patience.right(&account_key); // WHAT: the account's count cleared. WHY: the right password
    server.patience.right(&counted); // WHAT: the address's. WHY: likewise
    match server.store.use_invite(&invite.code, &id) {
        Ok(true) => {} // WHAT: used, by this request. WHY: single use
        Ok(false) => {
            return Err(Denied(StatusCode::FORBIDDEN, Problem::new("wrong_code", "That code is not right. Ask whoever set the server up for another one."))); // WHAT: somebody used it first. WHY: an invitation lets one computer in, once
        }
        Err(e) => return Err(Denied::broke("use that invitation", e)),
    }
    record(
        server,
        &crate::audit::Entry::new(crate::audit::action::USED_INVITATION, &email)
            .by(&id)
            .saying("a new computer for an account the office already had")
            .from(from.to_string()),
    ); // WHAT: written. WHY: every invitation used is in the audit log
    if let Some(ask) = device {
        crate::devices::joined(server, ask, from, &format!("an invitation for {email}"), false)?; // WHAT: the computer let in, as an ordinary one. WHY: an administrator's new computer is made an admin computer by another admin, or at the server (`--make-admin`), never by an invitation
    }
    let role = auth::role_from(&role); // WHAT: the account's own role. WHY: never the invitation's
    Ok(Json(issue_session(server, &id, &name, &email, role)?))
}

// ---- inviting one person --------------------------------------------------

#[derive(Deserialize)]
pub struct NewInvite {
    /// Who it is for. Kept, and checked when it is used, so a forwarded
    /// invitation does not become a spare account for whoever got it.
    pub email: String,
    #[serde(default)]
    pub name: String,
    /// What they will be: `viewer`, `estimator` or `admin`.
    #[serde(default)]
    pub role: String,
    /// How many days it lasts: seven when not said, thirty at most.
    #[serde(default)]
    pub days: Option<u32>,
}

/// `POST /admin/invites` — one code, for one person, used once.
///
/// Nothing is emailed and nothing ever will be. Sending mail means an SMTP
/// server, a sending reputation, a bounce nobody sees and a support call when
/// a shop's spam filter eats it. An administrator already has a way to reach
/// somebody they work with; what they need is something to send them.
async fn make_invite(
    State(server): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<NewInvite>,
) -> Answer<Json<hub::Invitation>> {
    let who = administrator(&server, &headers)?;
    let email = body.email.trim().to_lowercase();
    check_email(&email)?;
    let asked = auth::role_from(body.role.trim());
    if asked == Role::Admin {
        return Err(Denied::wrong(
            "Invite them as an ordinary seat and promote them afterwards. An invitation              that makes an administrator is one forwarded email away from making somebody              else one.",
        ));
    }
    check_name(body.name.trim())?; // WHAT: one line of ordinary text. WHY: it is shown in the list and written in the log
    let days = body.days.filter(|d| *d > 0).unwrap_or(crate::cloud::INVITE_DAYS); // WHAT: a week unless said. WHY: an invitation is sent to be used now
    if days > crate::cloud::LONGEST_INVITE_DAYS {
        return Err(Denied::wrong(format!(
            "An invitation lasts {} days at most. Send a new one if it runs out.",
            crate::cloud::LONGEST_INVITE_DAYS
        ))); // WHAT: refused. WHY: a forwarded invitation should die soon
    }
    let now = crate::audit::now(); // WHAT: now. WHY: which waiting invitations are still live
    let waiting = server
        .store
        .invites_outstanding()
        .map_err(|e| Denied::broke("count the invitations", e))?
        .iter()
        .filter(|i| !ran_out(&i.expires, &now))
        .count(); // WHAT: invitations not used and not run out. WHY: the list is bounded
    if waiting >= crate::cloud::MOST_INVITES_WAITING {
        return Err(Denied(
            StatusCode::CONFLICT,
            Problem::new("too_many_invitations", format!("{waiting} invitations are already waiting. Throw away the ones nobody will use first.")),
        )); // WHAT: refused. WHY: nobody can grow the table without end
    }
    let code = auth::invitation_secret(); // WHAT: a longer code than the join code. WHY: review L4: it is pasted, never typed, so it can carry 32 more bits
    let expires = in_days(days);
    server
        .store
        .make_invite(
            &code,
            &email,
            body.name.trim(),
            auth::role_name(asked),
            &who.id,
            &expires,
        )
        .map_err(|e| Denied::broke("write that invitation down", e))?;
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::MADE_INVITATION, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about(email.clone())
            .saying(format!("as {}, runs out {expires}", auth::role_name(asked)))
            .from(seen_from(&headers)),
    );
    Ok(Json(hub::Invitation {
        code,
        email,
        name: body.name.trim().to_string(),
        role: auth::role_name(asked).to_string(),
        expires,
        used: false,
        run_out: false, // WHAT: new. WHY: it has a week or more to go
    }))
}

/// An administrator's invitation, made on the server itself (`hyperview-server
/// --invite-admin <email> [days]`): the code, and when it runs out. The one way
/// an administrator's invitation is ever made: the API refuses one, so only
/// somebody who can already run programs on the server (Excalibur, setting a
/// cloud server up) can make one. Used from outside, it makes that person's
/// account an administrator's and their computer the admin computer.
///
/// # Errors
///
/// When the address or the days don't read, or the database can't be written.
pub fn invite_admin_here(store: &Store, email: &str, days: Option<u32>) -> anyhow::Result<(String, String)> {
    let email = email.trim().to_lowercase(); // WHAT: the address, as kept. WHY: compared with what the person types
    if check_email(&email).is_err() {
        anyhow::bail!("{email:?} doesn't look like an email address"); // WHAT: refused. WHY: an invitation is for one address
    }
    let days = days.filter(|d| *d > 0).unwrap_or(crate::cloud::INVITE_DAYS); // WHAT: a week unless said. WHY: as any invitation
    if days > crate::cloud::LONGEST_INVITE_DAYS {
        anyhow::bail!("an invitation lasts {} days at most", crate::cloud::LONGEST_INVITE_DAYS); // WHAT: refused. WHY: as any invitation
    }
    crate::devices::note_began(store, time::OffsetDateTime::now_utc()); // WHAT: the device list's beginning written before the first account. WHY: review L2: a fresh server never counts as upgraded
    let code = auth::invitation_secret(); // WHAT: the code, an invitation's length. WHY: the whole of what is handed over
    let expires = in_days(days); // WHAT: when it runs out. WHY: kept with it
    store.make_invite(&code, &email, "", auth::role_name(Role::Admin), "the server console", &expires)?; // WHAT: kept, as an administrator's. WHY: only this console makes one
    store.audit(
        &crate::audit::Entry::new(crate::audit::action::MADE_INVITATION, "the server console")
            .about(email.clone())
            .saying(format!("as admin, made on the server itself, runs out {expires}")),
    )?; // WHAT: written. WHY: every invitation made is in the audit log
    Ok((code, expires))
}

/// `GET /admin/invites` — the ones nobody has used yet.
async fn list_invites(
    State(server): State<Shared>,
    headers: HeaderMap,
) -> Answer<Json<Vec<hub::Invitation>>> {
    administrator(&server, &headers)?;
    let now = crate::audit::now();
    let list = server
        .store
        .invites_outstanding()
        .map_err(|e| Denied::broke("list the invitations", e))?
        .into_iter()
        .filter(|i| i.role != auth::role_name(Role::Admin)) // WHAT: an administrator's invitation, made on the server itself, never listed. WHY: review L5: anybody signed in as an administrator on an ordinary computer could read its code and come back in on an admin computer
        .map(|i| hub::Invitation {
            code: i.code,
            email: i.email,
            name: i.name,
            role: i.role,
            // An expired one is listed, not hidden: an administrator wondering
            // why somebody never joined should be able to see the thing that
            // ran out. `used` stays true for it too, as every older program
            // reads it.
            used: ran_out(&i.expires, &now),
            run_out: ran_out(&i.expires, &now), // WHAT: ran out, said on its own. WHY: the list says "ran out" rather than "used"
            expires: i.expires,
        })
        .collect();
    Ok(Json(list))
}

/// `DELETE /admin/invites/:code` — for one sent to the wrong person.
async fn drop_invite(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(code): Path<String>,
    _sent: Unused,
) -> Answer<Json<Vec<hub::Invitation>>> {
    let who = administrator(&server, &headers)?;
    let Some(dropped) = server.store.invite(code.trim()).map_err(|e| Denied::broke("find that invitation", e))? else {
        return Err(Denied(StatusCode::NOT_FOUND, Problem::new("not_found", "There is no invitation with that code."))); // WHAT: nothing to throw away. WHY: the log never says one went that didn't
    };
    server
        .store
        .drop_invite(&dropped.code)
        .map_err(|e| Denied::broke("throw that invitation away", e))?;
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::DROPPED_INVITATION, &who.email) // WHAT: the audit line, lent to the log. WHY: written there, not kept
            .by(&who.id)
            .about(dropped.email.clone())
            .saying(if dropped.used.is_some() { "it had been used" } else { "it had not been used" })
            .from(seen_from(&headers)),
    ); // WHAT: whose invitation went. WHY: every admin action on invitations is in the audit log
    list_invites(State(server), headers).await
}

async fn read_joining(
    State(server): State<Shared>,
    headers: HeaderMap,
) -> Answer<Json<hub::Joining>> {
    administrator(&server, &headers)?;
    let (how, code, role) = how_joining(&server);
    Ok(Json(hub::Joining {
        how,
        code,
        role,
        until: join_runs_out(&server).unwrap_or_default(),
        run_out: join_has_run_out(&server),
    }))
}

#[derive(Deserialize)]
pub struct ChangeJoining {
    /// `code`, `open` or `closed`. Absent leaves it alone.
    #[serde(default)]
    pub how: Option<String>,
    /// What a new account gets. Absent leaves it alone.
    #[serde(default)]
    pub role: Option<String>,
    /// True throws the old code away and makes a new one, which is what
    /// somebody does when a person leaves.
    #[serde(default)]
    pub new_code: bool,
    /// How many days the code should last from now. `Some(0)` means forever,
    /// which is the old behaviour and now has to be asked for. Absent leaves
    /// whatever is set alone.
    #[serde(default)]
    pub days: Option<u32>,
}

#[allow(clippy::too_many_lines)] // WHAT: one change to how people join, checked, kept and written in the log in one place. WHY: each rule leans on the one before; split, a reviewer would have to piece the order together
async fn change_joining(
    State(server): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<ChangeJoining>,
) -> Answer<Json<hub::Joining>> {
    let who = administrator(&server, &headers)?; // WHAT: the administrator asking. WHY: named in the audit line
    let cloud = server.config.in_the_cloud(); // WHAT: whether this server is in the cloud. WHY: stricter rules there
    let (was_how, was_code, was_role) = how_joining(&server); // WHAT: how it was. WHY: the audit line says what changed
    let (mut how, mut code, mut role) = (was_how.clone(), was_code.clone(), was_role.clone()); // WHAT: what it becomes. WHY: changed below

    if let Some(asked) = body.how.as_deref() {
        how = match asked.trim() {
            "code" => "code".to_string(),
            "open" if cloud => {
                return Err(Denied::wrong(
                    "This server is in Excalibur's cloud, where anybody on the internet could reach an open door. People join with the code or an invitation.",
                )) // WHAT: refused. WHY: open joining is for an office network, and the cloud has none
            }
            "open" => "open".to_string(),
            "closed" => "closed".to_string(),
            other => {
                return Err(Denied::wrong(format!(
                    "'{other}' is not a way of letting people in. Use 'code', 'open' or 'closed'."
                )))
            }
        };
    }
    if let Some(asked) = body.role.as_deref() {
        // Round-tripped through the parser so a typo cannot quietly make every
        // new account an administrator.
        role = auth::role_name(auth::role_from(asked.trim())).to_string();
        if auth::role_from(asked.trim()) == Role::Admin {
            return Err(Denied::wrong(
                "New accounts should not make themselves administrators. Add one by hand \
                 instead, or promote somebody after they have joined.",
            ));
        }
    }
    if let Some(days) = body.days {
        if cloud && days == 0 {
            return Err(Denied::wrong(format!(
                "A join code on a server in the cloud always runs out. Pick up to {} days; make a new code when people still need one.",
                crate::cloud::LONGEST_CODE_DAYS
            ))); // WHAT: refused. WHY: a code that never runs out, on a server anybody on the internet can reach, is the weakness the date fixes
        }
        if cloud && days > crate::cloud::LONGEST_CODE_DAYS {
            return Err(Denied::wrong(format!(
                "A join code on a server in the cloud lasts {} days at most.",
                crate::cloud::LONGEST_CODE_DAYS
            ))); // WHAT: refused. WHY: likewise
        }
    }
    let mut until = join_runs_out(&server).unwrap_or_default();
    let fresh = body.new_code || (how == "code" && code.trim().is_empty()); // WHAT: whether a new code is made. WHY: asked for, or a code is needed and there is none
    if fresh {
        code = auth::readable_secret();
        // A fresh code starts its clock again, a week unless a life was
        // asked for. Making a new code because somebody left, and having it
        // inherit a date that has already gone by, would be a code that never
        // worked; one that never runs out has to be asked for (Forever).
        until = in_days(days_of(&body).unwrap_or(crate::cloud::CODE_DAYS));
    }
    if let Some(days) = body.days {
        until = if days == 0 { String::new() } else { in_days(days) };
    }
    if cloud && how == "code" && until.is_empty() {
        until = in_days(crate::cloud::CODE_DAYS); // WHAT: a code kept from before, with no date, given a week. WHY: review L3: in the cloud a live code always runs out
    }

    let keep = |key: &str, value: &str| -> Answer<()> {
        server
            .store
            .set_setting(key, value)
            .map_err(|e| Denied::broke("change how people join", e))
    };
    keep(settings::JOINING, &how)?;
    keep(settings::JOIN_CODE, &code)?;
    keep(settings::JOIN_ROLE, &role)?;
    keep(settings::JOIN_UNTIL, &until)?;
    let mut changed = Vec::new(); // WHAT: what changed, in words. WHY: the audit line; never the code itself
    if how != was_how {
        changed.push(format!("joining {was_how} to {how}"));
    }
    if role != was_role {
        changed.push(format!("new accounts {was_role} to {role}"));
    }
    if code != was_code {
        changed.push("a new join code made; the old one stops working".to_string());
    }
    if body.days.is_some() || fresh {
        changed.push(if until.is_empty() { "the code never runs out".to_string() } else { format!("the code runs out {until}") });
    }
    record(
        &server,
        &crate::audit::Entry::new(crate::audit::action::CHANGED_JOINING, &who.email)
            .by(&who.id)
            .saying(if changed.is_empty() { "nothing changed".to_string() } else { changed.join("; ") })
            .from(seen_from(&headers)),
    ); // WHAT: written. WHY: every change to how people get in is in the audit log
    let run_out = !until.is_empty() && ran_out(&until, &crate::audit::now());
    Ok(Json(hub::Joining {
        how,
        code,
        role,
        until,
        run_out,
    }))
}

// ---- the bits all three of those share ------------------------------------

fn check_email(email: &str) -> Answer<()> {
    // Deliberately not a pattern that tries to be right about what an address
    // may contain. The point is to catch somebody typing their name in the
    // wrong box, not to adjudicate RFC 5322.
    if email.len() < 3 || !email.contains('@') || email.starts_with('@') || email.ends_with('@') {
        return Err(Denied::wrong("That does not look like an email address."));
    }
    if email.chars().count() > 254 || email.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(Denied::wrong("That does not look like an email address.")); // WHAT: too long, or with a space or a line break in it. WHY: no address has them, and a line break in one wrote a false line into the server's log.
    }
    Ok(())
}

/// A person's name as somebody typed it: one line of ordinary text.
fn check_name(name: &str) -> Answer<()> {
    if name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err(Denied::wrong("A name is one line of ordinary text, two hundred characters at most.")); // WHAT: refused. WHY: a name goes on every markup and in the log, where a line break would write a false line.
    }
    Ok(())
}

fn check_password(password: &str) -> Answer<()> {
    if password.chars().count() < 12 {
        return Err(Denied::wrong(
            "Use at least twelve characters. Four unrelated words is easier to type and \
             far harder to guess than a short one with symbols in it.",
        ));
    }
    Ok(())
}

/// Starts a session for somebody who has just proved who they are, whether
/// that was by password, by claiming the server or by joining it.
fn issue_session(
    server: &Server,
    id: &str,
    name: &str,
    email: &str,
    role: Role,
) -> Answer<Session> {
    let (token, hashed) = auth::new_token();
    let issued = time::OffsetDateTime::now_utc();
    let expires = issued + time::Duration::days(auth::SESSION_DAYS);
    let format = &time::format_description::well_known::Rfc3339;
    let (issued_text, expires_text) = (
        issued.format(format).unwrap_or_default(),
        expires.format(format).unwrap_or_default(),
    );
    server
        .store
        .with(|db| {
            db.execute(
                "INSERT INTO sessions (token, person, issued, expires) VALUES (?1, ?2, ?3, ?4)",
                params![hashed, id, issued_text, expires_text],
            )?;
            Ok(())
        })
        .map_err(|e| Denied::broke("start a session", e))?;
    Ok(Session {
        token,
        expires_in: (auth::SESSION_DAYS * 24 * 60 * 60) as u64,
        user: User {
            id: id.to_string(),
            name: name.to_string(),
            email: email.to_string(),
            role,
        },
        api_version: API_VERSION,
    })
}

#[derive(Deserialize)]
pub struct Pin {
    /// Empty or absent lets the office move to whatever is newest again.
    #[serde(default)]
    pub version: String,
}

async fn set_pin(
    State(server): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Pin>,
) -> Answer<Json<UpdateOffer>> {
    administrator(&server, &headers)?;
    let version = body.version.trim();
    server
        .store
        .set_setting("pin_version", version)
        .map_err(|e| Denied::broke("set the pinned version", e))?;
    Ok(Json(UpdateOffer {
        release: None,
        pinned_to: (!version.is_empty()).then(|| version.to_string()),
        required: false,
        looking: false,
    }))
}

/// Publishes an installer and the signed description of it.
///
/// The server does not sign anything and does not hold a signing key. It is
/// handed a release that was signed elsewhere, and every seat checks that
/// signature for itself against a key compiled into its own binary. That is
/// what makes a server that has been tampered with unable to push anything
/// onto six machines.
async fn upload_release(
    State(server): State<Shared>,
    headers: HeaderMap,
    mut form: Multipart,
) -> Answer<Json<Release>> {
    use sha2::{Digest, Sha256}; // WHAT: the digest the installer is checked against. WHY: named first, before the statements that use it
    administrator(&server, &headers)?;
    let mut manifest: Option<Release> = None;
    let mut installer: Vec<u8> = Vec::new();

    while let Some(field) = form
        .next_field()
        .await
        .map_err(|e| Denied::wrong(format!("That upload was malformed: {e}")))?
    {
        match field.name().unwrap_or("") {
            "manifest" => {
                let text = field.text().await.unwrap_or_default();
                manifest = Some(
                    serde_json::from_str(&text)
                        .map_err(|e| Denied::wrong(format!("That manifest is not readable: {e}")))?,
                );
            }
            "file" => {
                installer = field
                    .bytes()
                    .await
                    .map_err(|e| Denied::wrong(format!("That file did not arrive whole: {e}")))?
                    .to_vec();
            }
            _ => {}
        }
    }

    let release = manifest.ok_or_else(|| Denied::wrong("That upload had no manifest."))?;
    if installer.is_empty() {
        return Err(Denied::wrong("That upload had no installer."));
    }

    // The server cannot check the signature — it does not decide which keys
    // are trusted, the seats do — but it can check that the file and the
    // manifest describe each other, and refuse a pairing that is already
    // wrong rather than serving it to six machines that will each reject it.
    let digest = crate::store::hex(&Sha256::digest(&installer));
    if digest != release.digest.to_lowercase() {
        return Err(Denied::wrong(format!(
            "That installer does not match its manifest: the manifest says {}, the file is {digest}.",
            release.digest
        )));
    }
    if installer.len() as u64 != release.bytes {
        return Err(Denied::wrong(
            "That installer is not the size the manifest says it is.",
        ));
    }
    if release.signature.trim().is_empty() || release.key.trim().is_empty() {
        return Err(Denied::wrong(
            "That release is not signed. An unsigned release would be refused by every seat, \
             so it is refused here.",
        ));
    }
    server
        .store
        .put_blob(&installer)
        .map_err(|e| Denied::broke("store that installer", e))?;

    server
        .store
        .with(|db| {
            db.execute(
                "INSERT INTO releases (version, channel, platform, published, notes, bytes,
                                       digest, signature, signing_key, minimum_api, ready)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0)
                 ON CONFLICT(version, platform) DO UPDATE SET
                     channel = excluded.channel, published = excluded.published,
                     notes = excluded.notes, bytes = excluded.bytes,
                     digest = excluded.digest, signature = excluded.signature,
                     signing_key = excluded.signing_key, minimum_api = excluded.minimum_api,
                     ready = 0", // WHAT: replaced bytes are offered again only when made ready again. WHY: an upload silently swapped what seats were already being offered (audit, 2026-11-11)
                params![
                    release.version,
                    channel_name(release.channel),
                    release.platform,
                    release.published,
                    release.notes,
                    int::signed(release.bytes), // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                    release.digest.to_lowercase(),
                    release.signature,
                    release.key,
                    i64::from(release.minimum_api_version) // WHAT: widened, never cut. WHY: every one of these fits a 64-bit number
                ],
            )?;
            Ok(())
        })
        .map_err(|e| Denied::broke("record that release", e))?;

    Ok(Json(release))
}

#[derive(Deserialize)]
pub struct Ready {
    #[serde(default)]
    pub platform: String,
    #[serde(default = "yes")]
    pub ready: bool,
}

fn yes() -> bool {
    true
}

/// Lets the office have it, or takes it back.
///
/// A release sits here unoffered until somebody says so, which is how one seat
/// tries a new version while the other five carry on working.
async fn release_ready(
    State(server): State<Shared>,
    headers: HeaderMap,
    Path(version): Path<String>,
    Json(body): Json<Ready>,
) -> Answer<Json<serde_json::Value>> {
    administrator(&server, &headers)?;
    let platform = if body.platform.trim().is_empty() {
        hub::feed::ASSUMED_PLATFORM.to_string()
    } else {
        body.platform.clone()
    };
    let changed = server
        .store
        .with(|db| {
            Ok(db.execute(
                "UPDATE releases SET ready = ?1 WHERE version = ?2 AND platform = ?3",
                params![i64::from(body.ready), version, platform], // WHAT: ready as 1 or 0. WHY: SQLite has no true or false
            )?)
        })
        .map_err(|e| Denied::broke("change that release", e))?;
    if changed == 0 {
        return Err(Denied::missing("release"));
    }
    Ok(Json(serde_json::json!({
        "version": version,
        "platform": platform,
        "ready": body.ready,
    })))
}

/// Uploads a tool chest for the whole office.
async fn upload_chest(
    State(server): State<Shared>,
    headers: HeaderMap,
    mut form: Multipart,
) -> Answer<Json<Chest>> {
    administrator(&server, &headers)?;
    sharing(&server)?;
    let mut name = String::new();
    let mut filename = String::new();
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(field) = form
        .next_field()
        .await
        .map_err(|e| Denied::wrong(format!("That upload was malformed: {e}")))?
    {
        match field.name().unwrap_or("") {
            "name" => name = field.text().await.unwrap_or_default(),
            "file" => {
                filename = field.file_name().unwrap_or("chest.bpx").to_string();
                bytes = field
                    .bytes()
                    .await
                    .map_err(|e| Denied::wrong(format!("That file did not arrive whole: {e}")))?
                    .to_vec();
            }
            _ => {}
        }
    }
    if bytes.is_empty() {
        return Err(Denied::wrong("No file came with that upload."));
    }

    // Read it now, so the office is told how many tools it got rather than
    // finding out when somebody opens the panel.
    let profile = chest::Profile::read(&bytes);
    let (tools, sets) = match &profile {
        Some(p) => (p.sets.iter().map(|s| s.tools.len()).sum(), p.sets.len()),
        None => (0usize, 0usize),
    };
    if tools == 0 {
        return Err(Denied::wrong(
            "No tools could be read out of that file. It should be an Excalibur View tool chest \
             (.evtools), or a Revu profile (.bpx) or tool set (.btx).",
        ));
    }

    let digest = server
        .store
        .put_blob(&bytes)
        .map_err(|e| Denied::broke("store that tool chest", e))?;
    let chest = Chest {
        id: fresh_id("cst"),
        name: if name.trim().is_empty() {
            profile.map_or_else(|| filename.clone(), |p| p.name) // WHAT: the chest's own name, else its file's. WHY: a chest is never nameless
        } else {
            name.trim().to_string()
        },
        filename,
        digest,
        bytes: bytes.len() as u64,
        tools,
        sets,
        uploaded: now(),
        shared: true,
    };
    server
        .store
        .with(|db| {
            db.execute(
                "INSERT INTO chests (id, name, filename, digest, bytes, tools, sets, uploaded, shared)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1)",
                params![
                    chest.id,
                    chest.name,
                    chest.filename,
                    chest.digest,
                    int::signed(chest.bytes), // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                    int::of_index(chest.tools), // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                    int::of_index(chest.sets), // WHAT: written as SQLite keeps it, a signed 64-bit number. WHY: read back the same by int::unsigned or int::index
                    chest.uploaded
                ],
            )?;
            Ok(())
        })
        .map_err(|e| Denied::broke("record that tool chest", e))?;
    Ok(Json(chest))
}

// ---- answering an assistant ------------------------------------------------
//
// The MCP endpoint (`crate::mcp`) asks its questions through these. They live
// here because this is where the store is read, and they hand back text rather
// than JSON on purpose: what comes out is read by something that will turn it
// into sentences for a person, and a warning written as a sentence survives
// that journey where a field named `left_out` does not.
//
// Every one of them is read-only. Nothing in this section writes.

/// Who is asking, for the MCP endpoint. Any signed-in person, or their
/// assistant or integration key; never a sync key, which is for its own list
/// of routes. The answers are exactly what that person would get from the API:
/// every tool below takes this Who and applies the same project gate.
/// `None`, with nothing said, when the request carries no assistant or
/// integration key that is still good.
#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn mcp_caller(server: &Server, headers: &HeaderMap) -> Option<Who> { // WHAT: the person behind an assistant or integration key, or none. WHY: an absent caller is all the endpoint needs to know
    caller_as(
        server,
        headers,
        &[auth::purpose::ASSISTANT, auth::purpose::INTEGRATION],
    )
    .ok() // WHAT: the person, or none. WHY: why it was refused is not told to an assistant
}

/// One channel of a colour, 0 to 1, as the byte `#RRGGBB` writes.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // WHAT: a fraction scaled to a byte by a float-to-int cast. WHY: Rust's cast saturates, so 0..1 lands in 0..255 and anything outside is held at the ends; no conversion without a cast exists for a float
fn colour_byte(channel: f32) -> u8 {
    (channel * 255.0) as u8 // WHAT: the byte, cut toward zero as before. WHY: the same colour text the markups have always been stored with
}

fn broke(what: &str, e: impl std::fmt::Display) -> String {
    format!("Could not {what}: {e}")
}

/// The projects a person may see, as SQL over `p`, the projects table:
/// `?1` is whether they see everything (an administrator), `?2` who they are.
/// The same rule as `Store::may_see` and the project list, written once for
/// the listings that filter in the query rather than one project at a time.
const SEEN_BY: &str = "(?1
        OR (NOT EXISTS (SELECT 1 FROM project_people m WHERE m.project = p.id) AND (p.reference IS NULL OR p.reference NOT LIKE 'fabwire:%' OR EXISTS (SELECT 1 FROM people u WHERE u.id = ?2 AND u.role <> 'viewer')))
        OR EXISTS (SELECT 1 FROM project_people m WHERE m.project = p.id AND m.person = ?2))"; // WHAT: everybody's job (a Fabwire job the office's only, the same as store::OPEN_WHEN_EMPTY), or one they are named on, or an administrator. WHY: an assistant sees exactly what its person would.

/// Whether the person behind an assistant may read a drawing set; refused in
/// the same words as a set that does not exist, so nobody learns it does.
fn mcp_may_read_set(server: &Server, who: &Who, id: &str) -> Result<(), String> {
    may_reach_set(server, who, id).map_err(|_| format!("There is no drawing set called {id} on this server.")) // WHAT: the REST routes' own gate. WHY: one rule for both doors; a refusal reads as "not here".
}

/// # Errors
///
/// Fails with a sentence for the assistant when the person may not see it, it isn't there, or the database can't be read.
pub fn mcp_projects(server: &Server, who: &Who) -> Result<String, String> {
    let everything = who.role == hub::Role::Admin; // WHAT: whether this person sees every job. WHY: the same administrator rule as the project list.
    let list: Vec<(String, String, String, i64, Option<String>)> = server
        .store
        .with(|db| {
            let mut statement = db.prepare(&format!(
                "SELECT p.id, p.number, p.name,
                        (SELECT count(*) FROM sets WHERE sets.project = p.id AND sets.superseded_by IS NULL),
                        p.archived
                 FROM projects p WHERE {SEEN_BY} ORDER BY p.archived IS NOT NULL, p.number"
            ))?; // WHAT: only the jobs this person may see. WHY: an assistant key must never list a job its person is not on.
            let mut rows: Vec<(String, String, String, i64, Option<String>)> = statement
                .query_map(params![everything, who.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if !crate::folders::is_office(who) {
                for row in &mut rows {
                    let sight = crate::folders::sight_of(db, &row.0, who)?; // WHAT: what this person sees of the job. WHY: its count of sets is only theirs.
                    row.3 = int::of_index(crate::folders::current_sets_seen(db, &row.0, &sight)?); // WHAT: the sets they can read. WHY: a hidden folder is not even counted for an assistant.
                }
            }
            Ok(rows)
        })
        .map_err(|e| broke("read the jobs", e))?;
    if list.is_empty() {
        return Ok("There are no jobs on this server yet.".into());
    }
    let mut out = format!("{} job(s):\n", list.len());
    for (id, number, name, sets, archived) in list {
        let put_away = match archived {
            Some(when) => format!("  (archived {})", when.get(..10).unwrap_or(&when)),
            None => String::new(),
        };
        let _ = writeln!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
            "  {number}  {name}  —  {sets} current drawing set(s){put_away}   [id {id}]" // WHAT: one job's line. WHY: what the assistant reads
        );
    }
    Ok(out)
}

/// The drawing sets, newest first. A set that a newer issue of the same
/// drawing replaced is marked so, because its quantities are not the job's
/// any more; so is takeoff carried forward onto a new issue and not yet
/// checked.
///
/// # Errors
///
/// Fails with a sentence for the assistant when the person may not see it, it isn't there, or the database can't be read.
pub fn mcp_sets(server: &Server, who: &Who, project: Option<&str>) -> Result<String, String> {
    type Row = (String, String, String, i64, i64, Option<String>, Option<String>, i64);
    let everything = who.role == hub::Role::Admin; // WHAT: whether this person sees every job. WHY: the same administrator rule as everywhere else.
    let rows_seen: Vec<(Row, String, Option<String>)> = server
        .store
        .with(|db| {
            // The job by its id, its number (26-114) or another program's
            // reference to it: whichever the person or the assistant has to hand.
            let mut statement = db.prepare(&format!(
                "SELECT s.id, s.name, s.uploaded, s.sheets, s.revision,
                        (SELECT n.name FROM sets n WHERE n.id = s.superseded_by),
                        s.superseded_by,
                        (SELECT count(*) FROM markups m
                          WHERE m.set_id = s.id AND m.removed = 0 AND m.carried_from IS NOT NULL),
                        s.project, s.folder
                 FROM sets s
                 WHERE (?3 IS NULL OR s.project = ?3
                        OR s.project IN (SELECT id FROM projects WHERE number = ?3 OR reference = ?3))
                   AND s.project IN (SELECT p.id FROM projects p WHERE {SEEN_BY})
                 ORDER BY s.superseded_by IS NOT NULL, s.uploaded DESC"
            ))?; // WHAT: only sets on jobs this person may see. WHY: a job they are not on reads as having no sets, the same as one that does not exist.
            let rows = statement
                .query_map(params![everything, who.id, project], |r| {
                    Ok(((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?), r.get(8)?, r.get(9)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .map_err(|e| broke("read the drawing sets", e))?;
    let mut sights: std::collections::HashMap<String, crate::folders::Sight> = std::collections::HashMap::new(); // WHAT: what this person sees of each job, read once per job. WHY: a set in a folder hidden from them is left off.
    let mut list: Vec<Row> = Vec::with_capacity(rows_seen.len()); // WHAT: the sets they may see. WHY: the same as the API's list.
    for (row, on, folder) in rows_seen {
        if !sights.contains_key(&on) {
            let sight = crate::folders::sight(server, &on, who).map_err(|_| broke("read the drawing sets", "the folders could not be read"))?; // WHAT: their sight of that job. WHY: refused rather than shown when it can't be read.
            sights.insert(on.clone(), sight); // WHAT: kept. WHY: once per job.
        }
        if sights.get(&on).is_some_and(|s| s.sees_set(folder.as_deref(), &row.0, row.6.is_some())) { // WHAT: the folder rules and the tablet manifest. WHY: the assistant lists only what the person may open
            list.push(row); // WHAT: kept. WHY: theirs to see.
        }
    }
    if list.is_empty() {
        return Ok(match project {
            Some(p) => format!("There are no drawing sets on job {p}."),
            None => "There are no drawing sets on this server yet.".into(),
        });
    }
    let current = list.iter().filter(|r| r.6.is_none()).count();
    let mut out = format!("{} drawing set(s), {current} current, newest first:\n", list.len());
    let mut said_old = false;
    for (id, name, uploaded, sheets, revision, newer_name, newer, carried) in list {
        if newer.is_some() && !said_old {
            out.push_str("Replaced by a newer issue (kept for the record; NOT the job's quantities):\n");
            said_old = true;
        }
        let mut notes = String::new();
        if let (Some(newer), Some(newer_name)) = (&newer, &newer_name) {
            let _ = write!(notes, "  — superseded by {newer_name} [id {newer}]"); // WHAT: written straight into the text. WHY: no string is made only to be copied in
        }
        if carried > 0 {
            let _ = write!(notes, // WHAT: written straight into the text. WHY: no string is made only to be copied in
                "  — {carried} markup(s) carried forward from the issue before, marked \"{}\" until somebody checks them",
                crate::projects::CARRIED
            );
        }
        let _ = writeln!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
            "  {name}  —  {sheets} sheets, revision {revision}, uploaded {uploaded}   [id {id}]{notes}" // WHAT: one set's line. WHY: likewise
        );
    }
    Ok(out)
}

/// The measurements on a set, and the sheets they were measured against.
fn mcp_gather(
    server: &Server,
    who: &Who,
    id: &str,
) -> Result<(Vec<takeoff::Row>, Vec<quantities::SheetScale>), String> {
    mcp_may_read_set(server, who, id)?; // WHAT: the project gate, before anything is read. WHY: every tool that reads a set comes through here.
    let (_, markups, sheets) =
        gather(server, id).map_err(|_| format!("There is no drawing set called {id} on this server."))?;
    Ok((quantities::rows_of(&markups, &sheets), sheets))
}

/// What is missing from a set of measurements, as a sentence. Empty when
/// nothing is.
fn mcp_short_by(rows: &[takeoff::Row], sheets: &[quantities::SheetScale]) -> String {
    let summary = takeoff::summarise(rows, quantities::WEIGHTS);
    if summary.unscaled == 0 {
        return String::new();
    }
    let named: Vec<String> = summary
        .unscaled_pages
        .iter()
        .map(|page| {
            sheets
                .get(*page)
                .map_or_else(|| format!("sheet {}", page + 1), |s| s.number.clone()) // WHAT: the sheet's number, else its place. WHY: every page has a name to show
        })
        .collect();
    format!(
        "\nSHORT: {} measurement(s) are NOT in these totals, because their sheets have \
         no scale set — {}. They are not counted as zero; they are simply not counted. \
         Any total above is short by whatever is on those sheets, and you must say so.\n",
        summary.unscaled,
        named.join(", ")
    )
}

/// # Errors
///
/// Fails with a sentence for the assistant when the person may not see it, it isn't there, or the database can't be read.
pub fn mcp_takeoff(server: &Server, who: &Who, id: &str) -> Result<String, String> {
    let (rows, sheets) = mcp_gather(server, who, id)?; // WHAT: the set's measurements, if this person may read it. WHY: the gate lives in mcp_gather.
    if rows.is_empty() {
        return Ok(format!("Nothing has been taken off {id} yet."));
    }
    let summary = takeoff::summarise(&rows, quantities::WEIGHTS);
    let mut out = format!("Takeoff for {id} — {} markup(s).\n\n", summary.picks);
    for group in &summary.groups {
        let _ = writeln!(out, "  {}  ({})", group.subject, group.kind.name()); // WHAT: written straight into the text. WHY: no string is made only to be copied in
        let _ = write!(out, "      {} markup(s)", group.picks); // WHAT: written straight into the text. WHY: no string is made only to be copied in
        if group.length > 0.0 {
            let _ = write!(out, ", {:.2} ft", group.length); // WHAT: written straight into the text. WHY: no string is made only to be copied in
        }
        if group.area > 0.0 {
            let _ = write!(out, ", {:.2} sq ft", group.area); // WHAT: written straight into the text. WHY: no string is made only to be copied in
        }
        if group.count > 0.0 && group.kind == annot::Kind::Count {
            let _ = write!(out, ", count {:.0}", group.count); // WHAT: written straight into the text. WHY: no string is made only to be copied in
        }
        // Absent, never zero. The distinction is the whole argument.
        if group.weighed { // WHAT: a shape with a unit weight. WHY: its pounds are shown
            let _ = write!(out, ", {:.0} lb", group.pounds); // WHAT: written straight into the text. WHY: no string is made only to be copied in
        } else { // WHAT: one without. WHY: said, never shown as zero
            out.push_str(", NO unit weight in the tool chest for this shape — \
                                   it has no weight, which is not a weight of zero"); // WHAT: that there is no weight. WHY: absent is never zero
        } // WHAT: the weight, or that there is none. WHY: absent is never zero
        if group.unscaled > 0 {
            let _ = write!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
                " — {} of them left out for want of a scale",
                group.unscaled
            );
        }
        out.push('\n');
    }
    if summary.pounds > 0.0 { // WHAT: a takeoff with weight. WHY: the total shown
        let _ = writeln!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
            "\nTOTAL: {:.0} lb · {:.3} tons", // WHAT: the total, with its line ended by writeln. WHY: the same text as before
            summary.pounds,
            summary.tons()
        );
    } else { // WHAT: one with none. WHY: said plainly
        out.push_str( // WHAT: that nothing carries a weight. WHY: as above
            "\nTOTAL: no weight — nothing on this takeoff carries a unit weight.\n",
        );
    } // WHAT: the total weight, or that there is none. WHY: the same distinction for the whole
    out.push_str(&mcp_short_by(&rows, &sheets));
    Ok(out)
}

/// # Errors
///
/// Fails with a sentence for the assistant when the person may not see it, it isn't there, or the database can't be read.
pub fn mcp_shop_list(
    server: &Server,
    who: &Who,
    id: &str,
    stock_feet: Option<f64>,
) -> Result<String, String> {
    let (rows, sheets) = mcp_gather(server, who, id)?; // WHAT: the set's measurements, if this person may read it. WHY: the gate lives in mcp_gather.
    let list = takeoff::shoplist::build(
        &rows,
        quantities::WEIGHTS,
        takeoff::shoplist::INCH,
    );
    if list.shapes.is_empty() {
        return Ok(format!(
            "There are no length measurements on {id}, so there is no cut list. \
             Areas and counts are on the takeoff instead."
        ));
    }
    let mut out = format!("Cut list for {id} — lengths in feet, every one rounded UP.\n\n");
    for shape in &list.shapes {
        let _ = writeln!(out, "  {}", shape.name); // WHAT: written straight into the text. WHY: no string is made only to be copied in
        for cut in &shape.cuts {
            let _ = write!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
                "      {:.3} ft  × {}",
                cut.length, cut.count
            );
            if !cut.places.is_empty() {
                let _ = write!(out, "   at {}", cut.places.join(", ")); // WHAT: written straight into the text. WHY: no string is made only to be copied in
            }
            out.push('\n');
        }
        let _ = writeln!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
            "      {} piece(s), {:.2} ft, {}", // WHAT: one cut's line. WHY: likewise
            shape.pieces,
            shape.total_length,
            match shape.pounds {
                Some(lb) => format!("{lb:.0} lb"),
                None => "NO unit weight in the tool chest — no weight, not a weight of zero"
                    .to_string(),
            }
        );
    }
    let _ = write!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
        "\n{} piece(s) altogether · {}\n",
        list.pieces,
        list.weight_says()
    );

    match stock_feet {
        Some(stock) if stock > 0.0 => {
            let _ = write!(out, "\nWHAT TO BUY, in {stock} ft stock:\n"); // WHAT: written straight into the text. WHY: no string is made only to be copied in
            for nest in takeoff::shoplist::nest_all(&list, stock, takeoff::shoplist::INCH / 8.0)
            {
                let _ = writeln!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
                    "  {}: {} stick(s), {:.0}% of the steel ends up in the building", // WHAT: one shape's nest. WHY: likewise
                    nest.shape,
                    nest.sticks_to_buy(),
                    nest.yield_of() * 100.0
                );
                if nest.unnested > 0 {
                    let _ = writeln!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
                        "      {} piece(s) were NOT nested: a shape with more than {} pieces, or one past the first {} pieces of the whole list, is not nested one by one, so none of them is on a stick", // WHAT: the pieces left unnested. WHY: likewise
                        nest.unnested,
                        takeoff::shoplist::MOST_NESTED,
                        takeoff::shoplist::MOST_NESTED_IN_ALL
                    ); // WHAT: said plainly. WHY: an answer with no sticks must not read as nothing to buy.
                } else if !nest.is_whole() {
                    let _ = writeln!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
                        "      {} piece(s) WILL NOT come out of {stock} ft stock and are on \
                         no stick: {}", // WHAT: the pieces too long for the stock. WHY: likewise
                        nest.too_long.len(),
                        nest.too_long
                            .iter()
                            .map(|p| format!("{p:.2} ft"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
            }
        }
        _ => out.push_str(
            "\nNothing has been nested, because no stock length was given. Do not pick \
             one — twenty, forty and sixty feet are all ordinary, they differ by shape \
             and by supplier, and a guess here orders the wrong steel. Ask whoever wants \
             this what length they buy.\n",
        ),
    }

    let missing = list.what_is_missing();
    if !missing.is_empty() {
        let _ = write!(out, "\n{missing}\n"); // WHAT: written straight into the text. WHY: no string is made only to be copied in
    }
    out.push_str(&mcp_short_by(&rows, &sheets));
    Ok(out)
}

/// # Errors
///
/// Fails with a sentence for the assistant when the person may not see it, it isn't there, or the database can't be read.
pub fn mcp_doubles(server: &Server, who: &Who, id: &str) -> Result<String, String> {
    let (rows, sheets) = mcp_gather(server, who, id)?; // WHAT: the set's measurements, if this person may read it. WHY: the gate lives in mcp_gather.
    let found = takeoff::doubles::find(&rows, takeoff::doubles::HowClose::default());
    if !found.found_anything() {
        return Ok(format!(
            "Nothing on {id} looks counted twice. That is not a guarantee: two markups \
             on different sheets for the same member look like an ordinary takeoff from \
             here, and always will."
        ));
    }
    let name_of = |page: usize| {
        sheets
            .get(page)
            .map_or_else(|| format!("sheet {}", page + 1), |s| s.number.clone()) // WHAT: the sheet's number, else its place. WHY: every page has a name to show
    };
    let mut out = format!(
        "{} pair(s) on {id} sit in the same place measuring the same thing. \
         NOTHING HAS BEEN CHANGED — this is a list, not a fix, and no total has been \
         adjusted.\n\n",
        found.pairs.len()
    );
    for pair in &found.pairs {
        let _ = write!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
            "  {}  {}  ({})\n      {}\n",
            name_of(pair.page),
            pair.subject,
            pair.sure.name(),
            pair.why
        );
    }
    let worth = found.what_it_is_worth(quantities::WEIGHTS, &rows);
    if !worth.is_empty() {
        let _ = write!(out, "\n{worth}\n"); // WHAT: written straight into the text. WHY: no string is made only to be copied in
    }
    out.push_str(
        "\nWhether any of these is really a double is for the estimator to decide. A \
         doorway measured once for the frame and once for the opening is an ordinary \
         takeoff. Do not recommend deleting anything.\n",
    );
    Ok(out)
}

/// # Errors
///
/// Fails with a sentence for the assistant when the person may not see it, it isn't there, or the database can't be read.
pub fn mcp_revision(server: &Server, who: &Who, was_bid: &str, arrived: &str) -> Result<String, String> {
    let (before, _) = mcp_gather(server, who, was_bid)?; // WHAT: the set that was bid, if this person may read it. WHY: both sides are gated.
    let (after, _) = mcp_gather(server, who, arrived)?; // WHAT: the set that arrived, likewise. WHY: comparing against a set you may not see would leak it.
    let revision = takeoff::revision::compare(&before, &after, quantities::WEIGHTS);
    let mut out = format!(
        "{was_bid} → {arrived}\n\n{}\n\n",
        revision.headline()
    );
    for line in revision.changes() {
        let _ = writeln!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
            "  {}  ({})  {} → {} {}  [{}]", // WHAT: one change's line. WHY: likewise
            line.subject,
            line.what.name(),
            format_args!("{:.2}", line.quantity.0),
            format_args!("{:.2}", line.quantity.1),
            line.unit,
            match line.pounds_moved() {
                Some(lb) => format!("{lb:+.0} lb"),
                None => "no unit weight on one side or the other, so no weight change \
                         can be worked out"
                    .to_string(),
            }
        );
    }
    let missing = revision.what_is_missing();
    if !missing.is_empty() {
        let _ = write!(out, "\n{missing}\n"); // WHAT: written straight into the text. WHY: no string is made only to be copied in
    }
    Ok(out)
}

/// # Errors
///
/// Fails with a sentence for the assistant when the person may not see it, it isn't there, or the database can't be read.
pub fn mcp_sheets(server: &Server, who: &Who, id: &str) -> Result<String, String> {
    mcp_may_read_set(server, who, id)?; // WHAT: the project gate. WHY: the sheet list of a set is part of the set.
    let (_, _, sheets) =
        gather(server, id).map_err(|_| format!("There is no drawing set called {id} on this server."))?;
    if sheets.is_empty() {
        return Ok(format!("{id} has no sheets recorded."));
    }
    let without: Vec<&str> = sheets
        .iter()
        .filter(|s| s.scale.is_none())
        .map(|s| s.number.as_str())
        .collect();
    let mut out = format!("{} sheet(s) in {id}:\n", sheets.len());
    for sheet in &sheets {
        let _ = writeln!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
            "  {}  —  {}", // WHAT: one sheet's line. WHY: likewise
            sheet.number,
            match &sheet.scale {
                Some(scale) => scale.ratio.clone(),
                None => "NO SCALE SET".to_string(),
            }
        );
    }
    if !without.is_empty() {
        let _ = write!(out, // WHAT: written straight into the text. WHY: no string is made only to be copied in
            "\n{} sheet(s) have no scale: {}. Any measurement on those is left out of \
             every total — never counted as zero. A takeoff of this set is short by \
             whatever is on them.\n",
            without.len(),
            without.join(", ")
        );
    }
    Ok(out)
}


#[cfg(test)]
mod a_join_code_that_runs_out {
    //! One server-wide secret that names nobody and is never used up was
    //! defensible while the only way to type it was to be standing in the
    //! building. With a public address it is the weakest thing about the
    //! server: one code shared in one group chat in 2026 still works in 2028.

    use super::ran_out;

    #[test]
    fn no_date_means_it_never_runs_out() {
        // Every server that already exists is in this state, and none of
        // them may be broken by adding the feature.
        assert!(!ran_out("", "2026-09-24T00:00:00Z"));
        assert!(!ran_out("   ", "2099-01-01T00:00:00Z"));
    }

    #[test]
    fn a_date_in_the_future_is_still_good() {
        assert!(!ran_out("2026-12-01T00:00:00Z", "2026-09-24T12:00:00Z"));
    }

    #[test]
    fn a_date_that_has_gone_by_is_not() {
        assert!(ran_out("2026-09-01T00:00:00Z", "2026-09-24T12:00:00Z"));
    }

    #[test]
    fn the_same_instant_is_still_good() {
        // A code that expires "in thirty days" should work for the whole of
        // the thirtieth day rather than stopping at an arbitrary moment
        // somebody cannot predict.
        assert!(!ran_out("2026-09-24T12:00:00Z", "2026-09-24T12:00:00Z"));
    }

    #[test]
    fn something_that_is_not_a_date_reads_as_run_out() {
        // The safe way round. A setting nobody can parse must not become
        // "forever" on a secret that lets people in.
        assert!(ran_out("soon", "2026-09-24T00:00:00Z"));
        assert!(ran_out("2026", "2026-09-24T00:00:00Z"));
    }
}

#[cfg(test)]
mod where_a_request_came_from {
    //! The address counted against wrong guesses and written in the log.

    use super::address_of; // WHAT: the function under test. WHY: pure, so tested without a server.
    use axum::http::HeaderMap; // WHAT: request headers. WHY: what a caller can write.

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new(); // WHAT: empty headers. WHY: filled below.
        for (name, value) in pairs {
            map.insert(*name, value.parse().unwrap()); // WHAT: one header. WHY: as a caller sent it.
        }
        map
    }

    #[test]
    fn a_caller_on_the_network_is_its_socket_whatever_it_writes() {
        let said = headers(&[("x-forwarded-for", "203.0.113.9"), ("cf-connecting-ip", "198.51.100.4"), ("x-real-ip", "192.0.2.1")]); // WHAT: every header a caller could use to claim an address. WHY: none is believed from the network.
        let lan = Some("192.168.1.50:51000".parse().unwrap()); // WHAT: a machine on the shop network. WHY: what really connected.
        assert_eq!(address_of(lan, &said, true), "192.168.1.50", "a LAN caller can't name itself, even with remote access on");
        let local = Some("127.0.0.1:51000".parse().unwrap()); // WHAT: this machine. WHY: the only place a proxy runs.
        assert_eq!(address_of(local, &said, false), "127.0.0.1", "with no proxy expected, not even this machine is believed");
    }

    #[test]
    fn behind_the_tunnel_the_address_is_the_one_the_proxy_added() {
        let local = Some("127.0.0.1:51000".parse().unwrap()); // WHAT: the tunnel's connector, on this machine. WHY: the proxy.
        assert_eq!(address_of(local, &headers(&[("cf-connecting-ip", "198.51.100.4"), ("x-forwarded-for", "1.2.3.4, 198.51.100.4")]), true), "198.51.100.4", "Cloudflare's own header first");
        assert_eq!(address_of(local, &headers(&[("x-forwarded-for", "1.2.3.4, 203.0.113.9")]), true), "203.0.113.9", "else the last entry, the one the proxy added, not the caller's first");
        assert_eq!(address_of(local, &headers(&[("x-forwarded-for", "not an address")]), true), "127.0.0.1", "nonsense is not an address");
        assert_eq!(address_of(None, &headers(&[]), true), "", "no socket known, nothing to say");
    }
}


#[cfg(test)]
mod audit_2026_11_11 {
    #[test]
    fn open_joining_asks_a_caller_from_the_internet_for_a_code() {
        assert_eq!(super::joining_for("open".into(), true), "code"); // WHAT: from the internet. WHY: a code or invitation still asked for
        assert_eq!(super::joining_for("open".into(), false), "open"); // WHAT: the office network. WHY: unchanged
        assert_eq!(super::joining_for("closed".into(), true), "closed"); // WHAT: other settings. WHY: as set
        assert_eq!(super::joining_for("code".into(), true), "code");
    }

    #[test]
    fn a_huge_number_of_days_is_ten_years_not_a_crash() {
        let far = super::in_days(u32::MAX); // WHAT: the largest a caller could send. WHY: it overflowed the date before
        assert!(far.starts_with("20"), "{far}"); // WHAT: a real date. WHY: clamped to ten years
    }
}
