//! `agentboard up`: one process with the web UI, the HTTP API, MCP for cloud agents, live updates and chat
//! sync.
//!
//! A board on one machine is for the person who started it, and it listens only on this machine. A hub is for
//! a team. People join it with an invite and sign in with a key. [`guard`] checks every request, and [`who`]
//! finds out who sent it.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_stream::StreamExt;

use crate::config;
use crate::core::{Actor, Board, Kind, OpError, OpResult, now, random_token, sha256};
use crate::http;
use crate::mcp;

include!(concat!(env!("OUT_DIR"), "/ui.rs")); // build.rs makes this: pub static UI: &[(&str, &[u8])]

/// The name of the browser's cookie.
const COOKIE: &str = "agentboard";
const COOKIE_DAYS: i64 = 30;
const CSP: &str = "default-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; \
                   base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

#[derive(Clone)]
pub struct Options {
    /// The IP address to listen on.
    pub host: String,
    pub port: u16,
    /// The address that people use. If it is set, the board is a hub.
    pub url: Option<String>,
    pub name: Option<String>,
}

impl Options {
    /// Is this board for more people than the one at this machine?
    pub fn hub(&self) -> bool {
        self.url.is_some() || !self.host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }
}

/// The state that every request can use.
struct Server {
    board: Arc<Board>,
    hub: bool,
    /// The host names that this server answers to, with their ports.
    hosts: Vec<String>,
    /// The key that `agentboard down` needs to stop this server. It is in run/server.json, which only the
    /// account that runs the server can read.
    stop_key: String,
    stop: tokio::sync::Notify,
    /// The id of the newest event. It changes with every change on the board.
    news: watch::Receiver<i64>,
    /// The secret behind the proof that a request comes from our own page. See [`page`].
    page_key: String,
    /// How many open `wait` calls the agents of each person have.
    waiting: Mutex<HashMap<String, usize>>,
}
/// The most open `wait` calls for the agents of one person. Without a limit, one key could use up the server.
const MAX_WAITING: usize = 50;
type App = Arc<Server>;

/// The file where a running server saves its address and its stop key. Other commands use it to find the
/// server.
fn run_file() -> PathBuf {
    config::home().join("run").join("server.json")
}

/// The answer to `/healthz?n=…`. It proves that this server wrote run/server.json. Another program on the
/// same port does not know the stop key, so it can't make this answer.
fn pulse(key: &str, nonce: &str) -> String {
    format!("ok {}", sha256(&format!("{key}:{nonce}")))
}

/// The content of run/server.json, if a server runs for this board and answers. Otherwise `None`.
pub fn info() -> Option<Value> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(run_file()).ok()?).ok()?;
    let (nonce, at) = (random_token(12), v["local"].as_str()?);
    let http = http::client(at, Duration::from_millis(800), None);
    let mut r = http.get(format!("{at}/healthz?n={nonce}")).call().ok()?;
    (r.body_mut().read_to_string().ok()?.trim() == pulse(v["key"].as_str()?, &nonce)).then_some(v)
}
pub fn running() -> bool {
    info().is_some()
}

/// Stop the running server. Returns `false` if there was none.
pub fn shut_down() -> Result<bool> {
    let Some(v) = info() else { return Ok(false) };
    let at = v["local"].as_str().unwrap_or("");
    let r = http::client(at, Duration::from_secs(5), None)
        .post(format!("{at}/api/stop"))
        .header("X-Agentboard-Stop", v["key"].as_str().unwrap_or(""))
        .send_empty()?;
    Ok(r.status() == 200)
}

/// Start `agentboard up` as a separate process that continues after this one ends. Its output goes to
/// `agentboard.log`.
pub fn start_in_background(o: Option<&Options>) -> Result<()> {
    let home = config::home();
    std::fs::create_dir_all(&home)?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(home.join("agentboard.log"))?;
    crate::core::restrict(&home.join("agentboard.log"), 0o600);
    let mut cmd = std::process::Command::new(std::env::current_exe()?);
    cmd.arg("up").stdin(std::process::Stdio::null()).stdout(log.try_clone()?).stderr(log);
    if let Some(o) = o {
        cmd.args(["--host", &o.host, "--port", &o.port.to_string()]);
        for (flag, value) in [("--url", &o.url), ("--name", &o.name)] {
            cmd.args(value.iter().flat_map(|v| [flag, v.as_str()]));
        }
    }
    for v in ["AGENTBOARD_SESSION", "AGENTBOARD_AGENT"] {
        cmd.env_remove(v);
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0000_0008 | 0x0000_0200); // DETACHED_PROCESS, CREATE_NEW_PROCESS_GROUP
    cmd.spawn()?;
    Ok(())
}

/// Make a link that signs a person in to the web UI. It works once and for two minutes. A new link replaces
/// the old one.
pub fn login_link(board: &Board, person: &str, base: &str) -> Result<String> {
    let code = random_token(24);
    board.set_meta("login", &format!("{} {} {person}", sha256(&code), now() + 120))?;
    Ok(format!("{base}/login?k={code}"))
}

/// Run the server until Ctrl+C, a signal from the system, or `agentboard down`.
pub fn serve(board: Arc<Board>, o: Options) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let r = runtime.block_on(run(board, o));
    runtime.shutdown_background();
    r
}

/// What to tell the person who started a hub that has no people yet. Each call makes a new link, and the one
/// before it stops working.
pub fn owner_wanted(board: &Board, url: &str) -> Result<Option<String>> {
    Ok(board.first_invite()?.map(|code| {
        format!(
            "\nThis board has no owner yet. Open this link to become the first one (works once, for 7 days):\n  {url}/join#{code}\n"
        )
    }))
}

async fn run(board: Arc<Board>, o: Options) -> Result<()> {
    let ip: std::net::IpAddr = o.host.parse().with_context(|| format!("'{}' is not an IP address", o.host))?;
    let hub = o.hub();
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(ip, o.port)).await.map_err(|e| {
        let hint = if e.kind() == std::io::ErrorKind::AddrInUse {
            "; is agentboard already up? (agentboard open, or --port)"
        } else {
            ""
        };
        anyhow::anyhow!("can't listen on {}:{}: {e}{hint}", o.host, o.port)
    })?;
    let port = listener.local_addr()?.port();
    let at = if ip.is_unspecified() {
        "127.0.0.1".to_string()
    } else if ip.is_ipv6() {
        format!("[{ip}]")
    } else {
        ip.to_string()
    };
    let local = format!("http://{at}:{port}");
    let url = o.url.map(|u| u.trim_end_matches('/').to_string()).unwrap_or_else(|| local.clone());
    if let Some(n) = &o.name {
        board.set_meta("name", n)?;
    }
    board.set_public_url(Some(url.clone()));

    // Answer only to these host names. Otherwise a web page could make its own name point at 127.0.0.1 and
    // read a board on this machine (DNS rebinding).
    let mut hosts: Vec<String> = ["127.0.0.1", "localhost", "[::1]"].iter().map(|h| format!("{h}:{port}")).collect();
    hosts.push(format!("{at}:{port}"));
    if let Some(h) = url.split("://").nth(1) {
        hosts.push(h.split('/').next().unwrap_or(h).to_lowercase());
    }

    let (tx, news) = watch::channel(board.last_event());
    let stop_key = random_token(24);
    let page_key = match board.meta("page_key") {
        Some(k) => k,
        None => {
            let k = random_token(24);
            board.set_meta("page_key", &k)?;
            k
        }
    };
    let app: App = Arc::new(Server {
        board: board.clone(),
        hub,
        hosts,
        stop_key: stop_key.clone(),
        stop: Default::default(),
        news,
        page_key,
        waiting: Default::default(),
    });

    config::write_private(
        &run_file(),
        &json!({"local": local, "url": url, "pid": std::process::id(), "key": stop_key}).to_string(),
    )?;

    // The CLI and the hooks write to the board from other processes, and SQLite does not tell us. So look for
    // a new event a few times per second.
    let watched = board.clone();
    tokio::spawn(async move {
        let mut last = watched.last_event();
        loop {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let b = watched.clone();
            let n = tokio::task::spawn_blocking(move || b.last_event()).await.unwrap_or(last);
            if n != last {
                last = n;
                if tx.send(n).is_err() {
                    return;
                }
            }
        }
    });
    // Mark the questions that nobody read for a while. Chat sync then pings people about them.
    let unread = board.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let b = unread.clone();
            if let Ok(Err(e)) = tokio::task::spawn_blocking(move || b.escalate()).await {
                eprintln!("agentboard: looking for unread questions: {e:#}");
            }
        }
    });
    let stop = Arc::new(AtomicBool::new(false));
    let sync = {
        let (board, stop) = (board.clone(), stop.clone());
        std::thread::spawn(move || crate::connect::sync::run(board, stop))
    };

    eprintln!("agentboard is up at {url}");
    if hub && let Some(text) = owner_wanted(&board, &url)? {
        eprintln!("{text}");
    }

    let (done, closing) = (app.clone(), Arc::new(tokio::sync::Notify::new()));
    let closes = closing.clone();
    let serving = axum::serve(listener, router(app).into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = done.stop.notified() => {}
                _ = signalled() => {}
            }
            closes.notify_one();
        });
    // The event streams of open pages never end by themselves, so wait at most two seconds for them.
    let late = async {
        closing.notified().await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    };
    tokio::select! {
        r = serving.into_future() => r?,
        _ = late => {}
    }
    stop.store(true, Ordering::Relaxed);
    std::fs::remove_file(run_file()).ok();
    // Don't wait for the thread of chat sync, because it can be in a request that takes seconds. It is safe
    // to stop it at any point. src/connect/sync.rs says why.
    drop(sync);
    Ok(())
}

/// Return after Ctrl+C, or after a signal from the system to stop.
async fn signalled() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signals");
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await.ok();
}

fn router(app: App) -> axum::Router {
    axum::Router::new()
        .route("/", get(index))
        .route("/join", get(index))
        .route("/login", get(login_with_code))
        .route("/assets/{file}", get(asset))
        .route("/favicon.ico", get(|| async { Redirect::permanent("/assets/favicon.svg") }))
        .route("/healthz", get(healthz))
        .route("/api/me", get(me))
        .route("/api/op/{op}", post(op))
        .route("/api/events", get(events))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/invite", post(invite))
        .route("/api/join", post(join))
        .route("/api/stop", post(stop))
        .route("/mcp", post(mcp_post).get(|| async { StatusCode::METHOD_NOT_ALLOWED }).delete(mcp_delete))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

/// Check every request before anything else sees it, and add the security headers to every answer.
async fn guard(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    // Other accounts on this computer may use a hub like everybody else. They may not use a board for one
    // person. They may not use a sign-in link from `agentboard open` either.
    if (!app.hub || req.uri().path() == "/login") && other_account(peer) {
        return (StatusCode::FORBIDDEN, "this board belongs to another account on this computer").into_response();
    }
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("").to_lowercase();
    if !app.hosts.contains(&host) {
        return (StatusCode::MISDIRECTED_REQUEST, "this board does not answer to that name; start it with --url")
            .into_response();
    }
    // A browser tells us which site sent a request. Accept it only from our own pages.
    if let Some(origin) = req.headers().get(header::ORIGIN).and_then(|o| o.to_str().ok()) {
        let from = origin.split("://").nth(1).unwrap_or("").to_lowercase();
        if !app.hosts.contains(&from) {
            return refuse(OpError::new("forbidden", "requests from other sites are refused"));
        }
    }
    // Another site may link to the board. It may not load the board as an image, a script or a frame.
    let says = |h: &HeaderMap, name: &str, what: &str| h.get(name).is_some_and(|v| v.as_bytes() == what.as_bytes());
    if says(req.headers(), "sec-fetch-site", "cross-site") && !says(req.headers(), "sec-fetch-mode", "navigate") {
        return refuse(OpError::new("forbidden", "requests from other sites are refused"));
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    let mut set = |k: &'static str, v: &'static str| h.insert(k, HeaderValue::from_static(v));
    set("content-security-policy", CSP);
    set("x-content-type-options", "nosniff");
    set("referrer-policy", "no-referrer");
    set("x-frame-options", "DENY");
    if !h.contains_key(header::CACHE_CONTROL) {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

/// Whether this local connection comes from another account on this computer. Only Linux can tell us. Root
/// may connect, because root can read the board's file anyway. If the system does not know, the answer is no.
#[cfg(target_os = "linux")]
fn other_account(peer: SocketAddr) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(me) = std::fs::metadata("/proc/self").map(|m| m.uid()) else { return false };
    let table = |f: &str| std::fs::read_to_string(f).unwrap_or_default();
    let uid = socket_owner(&table("/proc/net/tcp"), peer).or_else(|| socket_owner(&table("/proc/net/tcp6"), peer));
    uid.is_some_and(|uid| uid != me && uid != 0)
}
#[cfg(not(target_os = "linux"))]
fn other_account(_: SocketAddr) -> bool {
    false
}

/// The account that owns the socket with this local address, from the text of /proc/net/tcp or tcp6. The
/// kernel writes each address there as 32-bit words in the byte order of the machine.
#[cfg(target_os = "linux")]
fn socket_owner(table: &str, at: SocketAddr) -> Option<u32> {
    let words = |bytes: &[u8]| -> String {
        bytes.chunks(4).map(|w| format!("{:08X}", u32::from_ne_bytes([w[0], w[1], w[2], w[3]]))).collect()
    };
    let port = at.port();
    let wanted = match at.ip() {
        std::net::IpAddr::V4(ip) => [
            format!("{}:{port:04X}", words(&ip.octets())),
            format!("{}:{port:04X}", words(&ip.to_ipv6_mapped().octets())),
        ],
        std::net::IpAddr::V6(ip) => {
            let v6 = format!("{}:{port:04X}", words(&ip.octets()));
            [v6.clone(), v6]
        }
    };
    table.lines().find_map(|l| {
        let mut f = l.split_whitespace().skip(1);
        let local = f.next()?;
        wanted.iter().any(|w| w == local).then(|| f.nth(5)?.parse().ok())?
    })
}

/// Turn an error into an HTTP answer. docs/api.md lists the status of each code.
fn refuse(e: OpError) -> Response {
    let status = match e.code {
        "unauthorized" => StatusCode::UNAUTHORIZED,
        "forbidden" => StatusCode::FORBIDDEN,
        "not_found" => StatusCode::NOT_FOUND,
        "taken" => StatusCode::CONFLICT,
        "blocked" => StatusCode::UNPROCESSABLE_ENTITY,
        "chat" => StatusCode::BAD_GATEWAY,
        "internal" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    };
    (status, Json(json!({"ok": false, "error": e.to_json()}))).into_response()
}
/// The JSON in a request. If it is not JSON, the answer has the same form as every other error.
struct Sent(Value);
impl axum::extract::FromRequest<App> for Sent {
    type Rejection = Response;
    async fn from_request(req: Request, app: &App) -> Result<Sent, Response> {
        let read: Result<Json<Value>, JsonRejection> = Json::from_request(req, app).await;
        read.map(|Json(v)| Sent(v)).map_err(|e| {
            let mut r = refuse(OpError::new("invalid", format!("send JSON: {}", e.body_text())));
            *r.status_mut() = e.status();
            r
        })
    }
}

fn reply(r: OpResult) -> Response {
    match r {
        Ok(data) => Json(json!({"ok": true, "data": data})).into_response(),
        Err(e) => refuse(e),
    }
}

/// Run work on the board in a separate thread. SQLite and requests to chat block, so they must not run in the
/// threads that serve requests.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Response> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| refuse(OpError::new("internal", "something broke; see the server's log")))
}

/// A header with a short, plain value. Any other value counts as missing.
fn text_header(h: &HeaderMap, name: &str) -> Option<String> {
    let v = h.get(name)?.to_str().ok()?;
    let ok = (1..=128).contains(&v.len())
        && v.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b' '));
    ok.then(|| v.to_string())
}

fn cookie(h: &HeaderMap) -> Option<&str> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|c| c.to_str().ok())
        .flat_map(|c| c.split(';'))
        .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

fn bearer(h: &HeaderMap) -> Option<&str> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = v.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

/// The proof that a request comes from our own page.
///
/// The cookie alone is not enough. Browsers send a cookie to every port of a host, and any program on the
/// computer can listen on a port and read it. So the page gets this proof when it signs in. It keeps the
/// proof in local storage, which only pages of the same address and port can read, and sends it with each
/// request.
fn page(app: &Server, token: &str) -> String {
    sha256(&format!("{}:{token}", app.page_key))[..32].to_string()
}

/// Find out who sent a request. This is the owner of the key in it, or the owner of the browser's cookie if
/// the proof of the page is there too. A browser can't add headers to an event stream, so the proof comes in
/// the address there. That is `stream_page`.
fn who(app: &Server, h: &HeaderMap, stream_page: Option<&str>) -> OpResult<Actor> {
    let denied = || OpError::new("unauthorized", "sign in, or send a valid key");
    if let Some(t) = bearer(h) {
        let mut a = app.board.authenticate(t).ok_or_else(denied)?;
        a.via = text_header(h, "x-agentboard-via").filter(|v| v == "cli" || v == "mcp").unwrap_or("api".into());
        if a.kind == Kind::Agent {
            a.session = text_header(h, "x-agentboard-session").filter(|s| !s.contains(' '));
            a.agent = text_header(h, "x-agentboard-agent");
        }
        return Ok(a);
    }
    let token = cookie(h).ok_or_else(denied)?;
    let proof = h.get("x-agentboard").and_then(|v| v.to_str().ok()).or(stream_page);
    if proof != Some(page(app, token).as_str()) {
        return Err(denied());
    }
    let mut a = app.board.authenticate_browser(token).filter(|a| a.kind == Kind::Human).ok_or_else(denied)?;
    a.via = "ui".into();
    Ok(a)
}

// --- Pages ------------------------------------------------------------------------------

/// A file of the web UI. If `AGENTBOARD_UI_DIR` is set, this reads the file from that folder. So you can work
/// on the UI without a new build.
fn ui_file(name: &str) -> Option<Vec<u8>> {
    if let Some(dir) = std::env::var_os("AGENTBOARD_UI_DIR") {
        let plain = name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            && !name.starts_with('.');
        return plain.then(|| std::fs::read(PathBuf::from(dir).join(name)).ok()).flatten();
    }
    UI.iter().find(|(n, _)| *n == name).map(|(_, b)| b.to_vec())
}

fn file(name: &str) -> Response {
    let Some(bytes) = ui_file(name) else { return StatusCode::NOT_FOUND.into_response() };
    let mime = match name.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "png" => "image/png",
        _ => "text/plain; charset=utf-8",
    };
    let cache = if name.ends_with(".woff2") { "public, max-age=31536000, immutable" } else { "no-cache" };
    ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, cache)], Body::from(bytes)).into_response()
}
async fn index() -> Response {
    file("index.html")
}
async fn asset(Path(name): Path<String>) -> Response {
    file(&name)
}

// --- Signing in -------------------------------------------------------------------------

/// Sign a browser in. It gets its own token, so a sign-out ends only this one. Returns the cookie and the
/// proof for the page.
fn sign_in(app: &Server, person: &str) -> OpResult<(String, String)> {
    let token = app.board.issue_browser_token(person, COOKIE_DAYS)?;
    let secure = if app.board.public_url().is_some_and(|u| u.starts_with("https://")) { "; Secure" } else { "" };
    let cookie =
        format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{secure}", COOKIE_DAYS * 86400);
    Ok((cookie, page(app, &token)))
}

/// Show that the server is up. With `n`, the answer also proves which server it is. See [`pulse`].
async fn healthz(State(app): State<App>, Query(q): Query<HashMap<String, String>>) -> String {
    q.get("n").map_or("ok".into(), |n| pulse(&app.stop_key, n))
}

/// Sign in with a person's key.
async fn login(State(app): State<App>, Sent(b): Sent) -> Response {
    let r = blocking(move || {
        if let Some(code) = b["code"].as_str() {
            let person = app.board.use_login_code(code);
            return sign_in(
                &app,
                &person.ok_or_else(|| OpError::new("unauthorized", "this link was used or is too old"))?,
            );
        }
        let a = app.board.authenticate(b["token"].as_str().unwrap_or("").trim());
        match a {
            Some(a) if a.kind == Kind::Human => sign_in(&app, &a.person),
            Some(_) => Err(OpError::new("forbidden", "that key is for an agent; sign in with a person's key")),
            None => Err(OpError::new("unauthorized", "that key is not valid (any more)")),
        }
    });
    match r.await {
        Ok(Ok((c, page))) => ([(header::SET_COOKIE, c)], reply(Ok(json!({"page": page})))).into_response(),
        Ok(Err(e)) => refuse(e),
        Err(r) => r,
    }
}

/// Sign in with the link that `agentboard open` made on this machine. See [`login_link`].
async fn login_with_code(State(app): State<App>, Query(q): Query<HashMap<String, String>>) -> Response {
    let code = q.get("k").cloned().unwrap_or_default();
    let r = blocking(move || {
        let used = || OpError::new("unauthorized", "this link was used or is too old");
        // Delete the code only if it matches. Otherwise a wrong guess would use up the link of another
        // person.
        let right = |v: &String| v.split(' ').next() == Some(sha256(&code).as_str());
        app.board.meta("login").filter(right).ok_or_else(used)?;
        let stored = app.board.take_meta("login")?.filter(right).ok_or_else(used)?;
        let mut parts = stored.split(' ').skip(1);
        let until = parts.next().and_then(|u| u.parse::<i64>().ok()).unwrap_or(0);
        let person = parts.next().filter(|_| until > now()).ok_or_else(used)?;
        sign_in(&app, person)
    });
    match r.await {
        Ok(Ok((c, page))) => ([(header::SET_COOKIE, c)], Redirect::to(&format!("/#/in/{page}"))).into_response(),
        _ => Redirect::to("/#/login").into_response(),
    }
}

async fn logout(State(app): State<App>, headers: HeaderMap) -> Response {
    if let Some(t) = cookie(&headers).map(String::from) {
        blocking(move || app.board.revoke_token(&t)).await.ok();
    }
    let gone = format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0");
    ([(header::SET_COOKIE, gone)], reply(Ok(json!({})))).into_response()
}

/// Show what an invite is for. The code comes in the body, because servers write addresses to their logs.
async fn invite(State(app): State<App>, Sent(b): Sent) -> Response {
    match blocking(move || app.board.invite_info(b["code"].as_str().unwrap_or(""))).await {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => refuse(OpError::new("not_found", "this invite is not valid any more: ask for a new one")),
        Err(r) => r,
    }
}

async fn join(State(app): State<App>, headers: HeaderMap, Sent(b): Sent) -> Response {
    // Browsers name the page that asks. A terminal does not, and has no use for a cookie.
    let browser = headers.contains_key(header::ORIGIN);
    let r = blocking(move || {
        let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
        let j = app.board.join(&s("code"), &s("handle"), &s("name"))?;
        let mut v = json!({"person": j.person, "human_token": j.human_token, "agent_token": j.agent_token});
        if !browser {
            return Ok((None, v));
        }
        let (cookie, page) = sign_in(&app, j.person["id"].as_str().unwrap_or(""))?;
        v["page"] = json!(page);
        Ok::<_, OpError>((Some(cookie), v))
    });
    match r.await {
        Ok(Ok((Some(c), v))) => ([(header::SET_COOKIE, c)], reply(Ok(v))).into_response(),
        Ok(Ok((None, v))) => reply(Ok(v)),
        Ok(Err(e)) => refuse(e),
        Err(r) => r,
    }
}

/// `agentboard down`. Without the right key, the answer is the same as for an unknown address.
async fn stop(State(app): State<App>, headers: HeaderMap) -> Response {
    if text_header(&headers, "x-agentboard-stop").as_deref() != Some(app.stop_key.as_str()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    app.stop.notify_one();
    reply(Ok(json!({})))
}

// --- API --------------------------------------------------------------------------------

async fn me(State(app): State<App>, headers: HeaderMap) -> Response {
    let r = blocking(move || {
        let a = who(&app, &headers, None)?;
        let people = app.board.call(&a, "people", json!({}))?;
        let person = people.as_array().into_iter().flatten().find(|p| p["id"] == a.person.as_str()).cloned();
        Ok::<_, OpError>(json!({"person": person, "kind": a.kind.as_str(), "board": {
            "name": app.board.meta("name").unwrap_or_else(|| "Agent Board".into()), "url": app.board.public_url(),
            "version": env!("CARGO_PKG_VERSION"), "mode": if app.hub { "hub" } else { "local" }}}))
    });
    match r.await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => refuse(e),
        Err(r) => r,
    }
}

async fn op(State(app): State<App>, Path(name): Path<String>, headers: HeaderMap, Sent(params): Sent) -> Response {
    let r = blocking(move || {
        let a = who(&app, &headers, None)?;
        app.board.call(&a, &name, params)
    });
    r.await.map(reply).unwrap_or_else(|r| r)
}

/// `after` is the last event that the page saw. `page` is its proof. See [`who`].
#[derive(serde::Deserialize)]
struct Stream {
    after: Option<i64>,
    page: Option<String>,
}

/// Live updates. Each change on the board is one server-sent event. It says only that something changed, and
/// the page then loads its data again. A browser that reconnects continues where it stopped.
async fn events(State(app): State<App>, headers: HeaderMap, Query(q): Query<Stream>) -> Response {
    let (auth_app, h, page) = (app.clone(), headers.clone(), q.page.clone());
    match blocking(move || who(&auth_app, &h, page.as_deref())).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => return refuse(e),
        Err(r) => return r,
    }
    let resumed = headers.get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
    let mut last: i64 = resumed.or(q.after).unwrap_or_else(|| *app.news.borrow());
    let board = app.board.clone();
    let (tx, rx) = tokio::sync::mpsc::channel::<Event>(64);
    let mut news = app.news.clone();
    tokio::spawn(async move {
        let mut checked = std::time::Instant::now();
        loop {
            let b = board.clone();
            let batch = tokio::task::spawn_blocking(move || b.events_after(last)).await;
            for e in batch.ok().and_then(Result::ok).unwrap_or_default() {
                last = e["id"].as_i64().unwrap_or(last);
                if tx.send(Event::default().event("change").id(last.to_string()).data(e.to_string())).await.is_err() {
                    return;
                }
            }
            tokio::select! {
                r = news.changed() => if r.is_err() { return },
                _ = tx.closed() => return,
                _ = tokio::time::sleep(Duration::from_secs(60)) => {}
            }
            // Check once a minute who this is. So the stream ends soon after somebody revokes its key.
            if checked.elapsed() > Duration::from_secs(60) {
                let (a, h, page) = (app.clone(), headers.clone(), q.page.clone());
                if !matches!(tokio::task::spawn_blocking(move || who(&a, &h, page.as_deref())).await, Ok(Ok(_))) {
                    return;
                }
                checked = std::time::Instant::now();
            }
        }
    });
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx).map(Ok::<_, std::convert::Infallible>);
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(20))).into_response()
}

// --- MCP over HTTP ----------------------------------------------------------------------

/// An agent on another machine that uses MCP over HTTP.
struct Remote {
    board: Arc<Board>,
    actor: Actor,
}
impl mcp::Host for Remote {
    fn call(&self, op: &str, params: Value) -> OpResult {
        self.board.call(&self.actor, op, params)
    }
    fn person(&self) -> String {
        self.actor.person.clone()
    }
    fn session(&self) -> Option<String> {
        self.actor.session.clone()
    }
    fn begin(&mut self, client: &str) {
        self.actor.agent = Some(client.to_string());
        self.board.call(&self.actor, "session.start", json!({})).ok();
    }
    fn repo(&self) -> Option<String> {
        None // we don't know where it works, so it must name the repo
    }
}

/// The header with the session id. The client gets the id from `initialize`.
const SESSION: &str = "mcp-session-id";

fn mcp_actor(app: &Server, h: &HeaderMap) -> OpResult<Actor> {
    let token = bearer(h).ok_or_else(|| OpError::new("unauthorized", "send Authorization: Bearer <key>"))?;
    let mut a = app.board.authenticate(token).ok_or_else(|| OpError::new("unauthorized", "that key is not valid"))?;
    // A caller over MCP always counts as an agent, even with a person's key.
    a.kind = Kind::Agent;
    a.via = "mcp".into();
    Ok(a)
}

/// Keep a `wait` call open until there is a message or the time is up. It uses no thread while it waits, so
/// many agents can wait at once.
async fn mcp_wait(app: &App, headers: &HeaderMap, time: Duration) -> Result<(), Response> {
    let end = tokio::time::Instant::now() + time;
    let (a, h) = (app.clone(), headers.clone());
    let actor = blocking(move || {
        let mut actor = mcp_actor(&a, &h)?;
        actor.session = text_header(&h, SESSION);
        Ok::<_, OpError>(actor)
    })
    .await?
    .map_err(refuse)?;
    let _place = Place::take(app, &actor.person)?;
    let mut news = app.news.clone();
    loop {
        news.borrow_and_update();
        let (b, a) = (app.board.clone(), actor.clone());
        let found = blocking(move || b.call(&a, "inbox", json!({"peek": true, "idle": true}))).await?;
        // After an error, stop. The call that follows gets the same error and reports it.
        if !matches!(&found, Ok(v) if v.as_array().is_some_and(Vec::is_empty)) {
            return Ok(());
        }
        tokio::select! {
            _ = tokio::time::sleep_until(end) => return Ok(()),
            r = news.changed() => if r.is_err() { return Ok(()) },
        }
    }
}

/// One open `wait` call of a person. When this is dropped, the person can open another one.
struct Place(App, String);
impl Place {
    fn take(app: &App, person: &str) -> Result<Place, Response> {
        let mut all = app.waiting.lock().unwrap_or_else(|e| e.into_inner());
        let n = all.entry(person.to_string()).or_default();
        if *n >= MAX_WAITING {
            return Err(refuse(OpError::new("invalid", "too many of your agents are waiting at once")));
        }
        *n += 1;
        Ok(Place(app.clone(), person.to_string()))
    }
}
impl Drop for Place {
    fn drop(&mut self) {
        let mut all = self.0.waiting.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = all.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.1);
            }
        }
    }
}

/// Handle one message from an MCP client. `initialize` starts a session. After that, the client sends the id
/// of the session with each message.
async fn mcp_post(State(app): State<App>, headers: HeaderMap, Sent(mut msg): Sent) -> Response {
    if let Some(time) = mcp::waits(&msg) {
        if let Err(r) = mcp_wait(&app, &headers, time).await {
            return r;
        }
        msg["params"]["arguments"] = json!({"seconds": 0});
    }
    let r = blocking(move || {
        let mut actor = mcp_actor(&app, &headers)?;
        let mut new_session = None;
        if msg["method"] == "initialize" {
            let id = format!("mcp-{}", random_token(24));
            actor.session = Some(id.clone());
            new_session = Some(id);
        } else if let Some(id) = text_header(&headers, SESSION) {
            // The session must belong to this person. The status 404 tells the client to call `initialize`
            // again.
            match app.board.session_agent(&id, &actor.person) {
                Some(agent) => actor.agent = Some(agent),
                None => return Err(OpError::new("not_found", "no such session: initialize again")),
            }
            actor.session = Some(id);
        }
        let mut host = Remote { board: app.board.clone(), actor };
        Ok((mcp::answer(&mut host, &msg), new_session))
    });
    match r.await {
        Ok(Ok((Some(answer), session))) => {
            let mut res = Json(answer).into_response();
            if let Some(v) = session.and_then(|s| HeaderValue::from_str(&s).ok()) {
                res.headers_mut().insert(SESSION, v);
            }
            res
        }
        Ok(Ok((None, _))) => StatusCode::ACCEPTED.into_response(),
        Ok(Err(e)) => {
            let mut res = refuse(e);
            if res.status() == StatusCode::UNAUTHORIZED {
                res.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            }
            res
        }
        Err(r) => r,
    }
}

/// The client is done, so end its session.
async fn mcp_delete(State(app): State<App>, headers: HeaderMap) -> Response {
    let r = blocking(move || {
        let mut a = mcp_actor(&app, &headers)?;
        a.session = text_header(&headers, SESSION);
        app.board.call(&a, "session.end", json!({}))
    });
    r.await.map(reply).unwrap_or_else(|r| r)
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn a_local_connection_has_an_owner() {
        use super::*;
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:0D63 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1 1 0 100 0 0 10 0
   1: 0100007F:C350 0100007F:0D63 01 00000000:00000000 00:00000000 00000000  1001        0 2 1 0 20 4 30 10 -1";
        assert_eq!(socket_owner(table, "127.0.0.1:50000".parse().unwrap()), Some(1001));
        assert_eq!(socket_owner(table, "127.0.0.1:50001".parse().unwrap()), None);
        let v6 = "   0: 0000000000000000FFFF00000100007F:C350 0000000000000000FFFF00000100007F:0D63 01 00000000:00000000 00:00000000 00000000  1002        0 2 1
   1: 00000000000000000000000001000000:C351 00000000000000000000000001000000:0D63 01 00000000:00000000 00:00000000 00000000  1003        0 2 1";
        assert_eq!(socket_owner(v6, "127.0.0.1:50000".parse().unwrap()), Some(1002));
        assert_eq!(socket_owner(v6, "[::1]:50001".parse().unwrap()), Some(1003));
        // This test makes a real connection from its own account, so the server accepts it.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let c = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let peer = c.local_addr().unwrap();
        assert!(socket_owner(&std::fs::read_to_string("/proc/net/tcp").unwrap(), peer).is_some());
        assert!(!other_account(peer));
    }
}
