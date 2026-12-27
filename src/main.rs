mod git;
mod render;
mod scan;
mod sessions;
mod update;
mod views;

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Response, StatusCode, Uri, header};
use axum::routing::get;
use percent_encoding::percent_decode_str;

use scan::App;

const HELP: &str = "\
gitlook - browse a folder full of git repositories

Usage: gitlook [OPTIONS] [DIR]
       gitlook self-update

  DIR                   Folder to look at (default: current directory)
  -p, --port <PORT>     Port to listen on (default: 4780)
      --host <IP>       Address to listen on (default: 127.0.0.1)
  -d, --depth <N>       How deep to search for repositories (default: 4)
      --no-sessions     Do not show AI assistant sessions
      --expose-sessions Show sessions even if other machines can connect
  -V, --version         Show the version
  -h, --help            Show this help

  self-update           Replace this program with the latest release";

struct Args {
    dir: PathBuf,
    addr: SocketAddr,
    depth: usize,
    sessions: bool,
    expose: bool,
}

fn parse_args() -> Result<Args, String> {
    let (mut dir, mut port, mut host) = (None, 4780, IpAddr::from([127, 0, 0, 1]));
    let (mut depth, mut sessions, mut expose) = (4, true, false);
    let mut it = std::env::args_os().skip(1);
    while let Some(a) = it.next() {
        let name = a.to_string_lossy().into_owned();
        let mut value = || {
            let v = it.next().ok_or(format!("{name} needs a value"))?;
            Ok::<_, String>(v.to_string_lossy().into_owned())
        };
        let bad = |v: &str| format!("invalid value for {name}: {v}");
        match name.as_str() {
            "-p" | "--port" => port = value().and_then(|v| v.parse().map_err(|_| bad(&v)))?,
            "--host" => host = value().and_then(|v| v.parse().map_err(|_| bad(&v)))?,
            "-d" | "--depth" => depth = value().and_then(|v| v.parse().map_err(|_| bad(&v)))?,
            "--no-sessions" => sessions = false,
            "--expose-sessions" => expose = true,
            "-h" | "--help" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("gitlook {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            _ if name.starts_with('-') || dir.is_some() => {
                return Err(format!("unexpected argument: {name}"));
            }
            _ => dir = Some(PathBuf::from(a)),
        }
    }
    let dir = dir.unwrap_or_else(|| ".".into());
    let dir = git::canonical(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(Args { dir, addr: SocketAddr::new(host, port), depth, sessions, expose })
}

struct Server {
    app: Arc<App>,
    /// Only reachable from this machine.
    local: bool,
}

#[tokio::main]
async fn main() {
    update::clean_up();
    // Only as the very first argument, a folder of that name is still `./self-update`.
    if std::env::args_os().nth(1).is_some_and(|a| a == "self-update") {
        if std::env::args_os().len() > 2 {
            eprintln!("gitlook: self-update takes no arguments");
            std::process::exit(2);
        }
        if let Err(e) = update::run() {
            eprintln!("gitlook: {e}");
            std::process::exit(1);
        }
        return;
    }
    let args = parse_args().unwrap_or_else(|e| {
        eprintln!("gitlook: {e}\n\n{HELP}");
        std::process::exit(2);
    });
    let local = args.addr.ip().is_loopback();
    let sessions = args.sessions && (local || args.expose);
    if !local {
        eprintln!("Warning: everyone who can reach {} can read these repositories.", args.addr);
        if args.sessions && !sessions {
            eprintln!("Sessions are hidden, use --expose-sessions to show them as well.");
        }
    }
    let listener = tokio::net::TcpListener::bind(args.addr).await.unwrap_or_else(|e| {
        eprintln!("gitlook: can't listen on {}: {e}", args.addr);
        std::process::exit(1);
    });

    let app = Arc::new(App::new(args.dir, args.depth, sessions));
    let start = Instant::now();
    let first = app.clone();
    let snap = tokio::task::spawn_blocking(move || first.snapshot()).await.expect("scan failed");
    println!(
        "{}: {} repositories, {} sessions ({} ms)",
        app.root.display(),
        snap.repos.iter().filter(|r| r.worktree_of.is_none()).count(),
        snap.sessions.len(),
        start.elapsed().as_millis()
    );
    println!("http://{}", args.addr);

    let router = Router::new()
        .route("/", get(handle))
        .fallback(get(handle))
        .with_state(Arc::new(Server { app, local }));
    if let Err(e) = axum::serve(listener, router).await {
        eprintln!("gitlook: {e}");
    }
}

async fn handle(State(server): State<Arc<Server>>, uri: Uri, headers: HeaderMap) -> Response<Body> {
    // A website could point its own name to 127.0.0.1 and read everything through
    // the browser, so only answer to names that really mean this machine.
    if server.local && !is_local_host(&headers) {
        return Page::error(StatusCode::FORBIDDEN, "Unexpected host name").respond();
    }
    tokio::task::spawn_blocking(move || route(&server.app, &uri))
        .await
        .unwrap_or_else(|_| Page::error(StatusCode::INTERNAL_SERVER_ERROR, "Something broke"))
        .respond()
}

fn is_local_host(headers: &HeaderMap) -> bool {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub enum Page {
    Html(StatusCode, String),
    Redirect(String),
    File { mime: &'static str, body: Vec<u8> },
    Asset { mime: &'static str, body: String },
}

impl Page {
    pub fn error(code: StatusCode, message: &str) -> Page {
        Page::Html(code, views::error(message))
    }

    pub fn not_found() -> Page {
        Page::error(StatusCode::NOT_FOUND, "Not found")
    }

    fn respond(self) -> Response<Body> {
        const PAGE_CSP: &str = "default-src 'none'; style-src 'self'; script-src 'self'; \
            img-src * data:; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";
        // Files from repositories never run as part of this site.
        const FILE_CSP: &str =
            "default-src 'none'; style-src 'unsafe-inline'; img-src data:; sandbox";
        let r = Response::builder()
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(header::REFERRER_POLICY, "no-referrer");
        let r = match self {
            Page::Html(code, body) => r
                .status(code)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .header(header::CONTENT_SECURITY_POLICY, PAGE_CSP)
                .body(body.into()),
            Page::Redirect(to) => {
                r.status(StatusCode::FOUND).header(header::LOCATION, to).body(Body::empty())
            }
            Page::File { mime, body } => {
                // Browsers refuse to show PDFs in a sandbox; they can't run scripts anyway.
                let csp = if mime == "application/pdf" { "default-src 'none'" } else { FILE_CSP };
                r.header(header::CONTENT_TYPE, mime)
                    .header(header::CONTENT_SECURITY_POLICY, csp)
                    .body(body.into())
            }
            Page::Asset { mime, body } => r
                .header(header::CONTENT_TYPE, mime)
                .header(header::CACHE_CONTROL, "no-cache")
                .body(body.into()),
        };
        r.expect("headers are valid")
    }
}

/// Decoded query parameters.
pub struct Query(Vec<(String, String)>);

impl Query {
    fn parse(q: &str) -> Query {
        let decode =
            |s: &str| percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned();
        let pair = |p: &str| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        };
        Query(q.split('&').filter(|p| !p.is_empty()).map(pair).collect())
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
    }

    pub fn num(&self, key: &str) -> Option<usize> {
        self.get(key)?.parse().ok()
    }
}

fn route(app: &Arc<App>, uri: &Uri) -> Page {
    let query = Query::parse(uri.query().unwrap_or(""));
    let decode = |s: &str| percent_decode_str(s).decode_utf8().ok().map(|s| s.into_owned());
    let path = uri.path();
    match path {
        "/" => return views::home(app, &query),
        "/sessions" => return views::all_sessions(app, &query),
        "/style.css" => {
            let body = format!("{}\n{}", *render::SYNTAX_CSS, include_str!("../assets/style.css"));
            return Page::Asset { mime: "text/css; charset=utf-8", body };
        }
        "/app.js" => {
            let body = include_str!("../assets/app.js").to_string();
            return Page::Asset { mime: "text/javascript; charset=utf-8", body };
        }
        _ => {}
    }
    if let Some((tool, id)) = path.strip_prefix("/s/").and_then(|p| p.split_once('/')) {
        return views::session(app, tool, id);
    }
    let Some(rest) = path.strip_prefix("/r/") else { return Page::not_found() };
    let (id, rest) = rest.split_once("/-/").unwrap_or((rest, "tree/"));
    let (view, file) = rest.split_once('/').unwrap_or((rest, ""));
    let (Some(id), Some(file)) = (decode(id.trim_end_matches('/')), decode(file)) else {
        return Page::not_found();
    };
    views::repo(app, &id, view, file.trim_matches('/'), &query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_names_are_accepted() {
        let check = |h: &str| {
            let mut m = HeaderMap::new();
            m.insert(header::HOST, h.parse().unwrap());
            is_local_host(&m)
        };
        for ok in ["localhost:4780", "127.0.0.1", "[::1]:4780"] {
            assert!(check(ok), "{ok}");
        }
        for bad in ["evil.example:4780", "127.0.0.1.evil.example", "192.168.1.2", ""] {
            assert!(!check(bad), "{bad}");
        }
    }
}
