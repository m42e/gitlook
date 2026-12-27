//! All HTML pages.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::http::StatusCode;
use chrono::{DateTime, Local, NaiveDate, TimeDelta, TimeZone};
use maud::{DOCTYPE, Html, html};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use crate::git::{self, Commit, Entry, FileDiff};
use crate::render::{self, ChatLinks, Links};
use crate::scan::{App, Repo, Snapshot};
use crate::sessions::{self, Session, Tool};
use crate::{Page, Query};

// ---- links and small pieces ----

/// Encode a path for use in a URL, keeping the slashes.
pub fn enc(path: &str) -> String {
    const KEEP: &AsciiSet =
        &NON_ALPHANUMERIC.remove(b'/').remove(b'-').remove(b'_').remove(b'.').remove(b'~');
    utf8_percent_encode(path, KEEP).to_string()
}

fn repo_url(id: &str) -> String {
    format!("/r/{}", enc(id))
}

fn session_url(s: &Session) -> String {
    format!("/s/{}/{}", s.tool.key(), enc(&s.id))
}

fn commit_url(id: &str, sha: &str) -> String {
    format!("{}/-/commit/{sha}", repo_url(id))
}

fn local(t: i64) -> DateTime<Local> {
    Local.timestamp_opt(t, 0).single().unwrap_or_default()
}

fn ago(t: i64) -> Html {
    let s = (Local::now().timestamp() - t).max(0);
    let text = match s {
        _ if t == 0 => "never".to_string(),
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86400 => format!("{} h ago", s / 3600),
        86400..172_800 => "yesterday".into(),
        172_800..2_592_000 => format!("{} days ago", s / 86400),
        2_592_000..63_072_000 => format!("{} ago", plural((s / 2_592_000) as usize, "month")),
        _ => format!("{} years ago", s / 31_536_000),
    };
    html! { time title=(local(t).format("%Y-%m-%d %H:%M")) { (text) } }
}

fn clock(t: i64) -> Html {
    let t = local(t);
    html! { time title=(t.format("%Y-%m-%d %H:%M")) { (t.format("%H:%M")) } }
}

fn day_name(d: NaiveDate) -> String {
    let today = Local::now().date_naive();
    match (today - d).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..7 => d.format("%A").to_string(),
        _ => d.format("%A, %-d %B %Y").to_string(),
    }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

fn size(n: u64) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1_048_576 => format!("{:.1} KB", n as f64 / 1024.0),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

fn badge(t: Tool) -> Html {
    html! { span class={ "tool " (t.key()) } { (t.label()) } }
}

fn title_or(s: &str) -> &str {
    if s.is_empty() { "Untitled" } else { s }
}

/// Web page of a remote, without credentials that may be part of the URL.
fn remote_web(url: &str) -> Option<String> {
    let u = url.trim().trim_end_matches(".git");
    let rest = match u.split_once("://") {
        Some(("http" | "https" | "ssh" | "git", r)) => r.to_string(),
        Some(_) => return None,
        None => u.split_once('@')?.1.replacen(':', "/", 1),
    };
    let (host, path) = rest.split_once('/')?;
    let host = host.rsplit('@').next()?;
    let host = if u.starts_with("http") { host } else { host.split(':').next()? };
    Some(format!("https://{host}/{path}"))
}

fn layout(title: &str, crumbs: Html, body: Html) -> String {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="color-scheme" content="light dark";
                title { (title) }
                link rel="stylesheet" href="/style.css";
                script src="/app.js" defer {}
            }
            body {
                header.top {
                    a.home href="/" { "gitlook" }
                    nav.crumbs { (crumbs) }
                    a.all href="/sessions" { "Sessions" }
                }
                main { (body) }
            }
        }
    }
    .into_string()
}

fn ok(title: &str, crumbs: Html, body: Html) -> Page {
    Page::Html(StatusCode::OK, layout(title, crumbs, body))
}

pub fn error(message: &str) -> String {
    layout(message, html! {}, html! {
        div.empty { h1 { (message) } p { a href="/" { "Back to the overview" } } }
    })
}

// ---- overview ----

#[derive(Default)]
struct Activity<'a> {
    latest: i64,
    commits: Vec<&'a Commit>,
    sessions: Vec<&'a Session>,
    automated: usize,
    /// Number of uncommitted files and when the newest one changed.
    dirty: Option<(usize, i64)>,
}

/// Show some items, hide the rest behind a disclosure.
fn folded<T>(items: &[T], show: usize, what: &str, one: impl Fn(&T) -> Html) -> Html {
    // Unfolding to see a single line is silly.
    let show = if items.len() == show + 1 { items.len() } else { show.min(items.len()) };
    html! {
        @for i in &items[..show] { (one(i)) }
        @if items.len() > show {
            details.more {
                summary { (plural(items.len() - show, &format!("more {what}"))) }
                @for i in &items[show..] { (one(i)) }
            }
        }
    }
}

fn author(app: &App, c: &Commit) -> Html {
    let mine = c.author == app.me.0 || c.email.eq_ignore_ascii_case(&app.me.1);
    html! { @if !mine { span.author { (c.author) } } }
}

fn commit_line(app: &App, id: &str, c: &Commit, when: Html) -> Html {
    html! {
        div.line {
            span.when { (when) }
            a.sha href=(commit_url(id, &c.sha)) { (c.sha.get(..7).unwrap_or(&c.sha)) }
            a.text href=(commit_url(id, &c.sha)) { (title_or(&c.subject)) }
            (author(app, c))
        }
    }
}

fn session_line(s: &Session, when: Html) -> Html {
    html! {
        div.line {
            span.when { (when) }
            (badge(s.tool))
            a.text href=(session_url(s)) { (title_or(&s.title)) }
            @if s.automated { span.author { "automated" } }
        }
    }
}

pub fn home(app: &Arc<App>, q: &Query) -> Page {
    let snap = app.snapshot();
    let days = q.num("days").unwrap_or(14).clamp(1, 3650);
    let first = Local::now().date_naive() - TimeDelta::days(days as i64 - 1);
    let day = |t: i64| Some(local(t).date_naive()).filter(|d| *d >= first);

    let mut feed: BTreeMap<NaiveDate, HashMap<&str, Activity>> = BTreeMap::new();
    let mut latest: HashMap<&str, i64> = HashMap::new();
    let mut seen = |id, t: i64| {
        let e = latest.entry(id).or_insert(0);
        *e = t.max(*e);
    };
    for r in snap.repos.iter().filter(|r| r.worktree_of.is_none()) {
        seen(&r.id, r.commits.first().map_or(0, |c| c.time));
        for c in &r.commits {
            if let Some(d) = day(c.time) {
                let a = feed.entry(d).or_default().entry(&r.id).or_default();
                a.latest = a.latest.max(c.time);
                a.commits.push(c);
            }
        }
        if let Some(st) = app.status(r).filter(|s| !s.files.is_empty()) {
            seen(&r.id, st.latest);
            if let Some(d) = day(st.latest) {
                let a = feed.entry(d).or_default().entry(&r.id).or_default();
                a.latest = a.latest.max(st.latest);
                a.dirty = Some((st.files.len(), st.latest));
            }
        }
    }
    for s in &snap.sessions {
        let Some(id) = s.repo.as_deref() else { continue };
        let t = s.session.updated;
        seen(id, t);
        if let Some(d) = day(t) {
            let a = feed.entry(d).or_default().entry(id).or_default();
            a.latest = a.latest.max(t);
            if s.session.automated { a.automated += 1 } else { a.sessions.push(&s.session) }
        }
    }

    let mut repos: Vec<(&Repo, i64)> = snap
        .repos
        .iter()
        .filter(|r| r.worktree_of.is_none())
        .map(|r| (r, latest.get(r.id.as_str()).copied().unwrap_or(0)))
        .collect();
    repos.sort_by_key(|(_, t)| std::cmp::Reverse(*t));
    let root = app.root.file_name().map_or("/".into(), |n| n.to_string_lossy());

    let body = html! {
        div.columns {
            section.feed {
                h1 { "Recent activity" }
                @if feed.is_empty() {
                    p.quiet { "Nothing happened in the last " (plural(days, "day")) "." }
                }
                @for (d, repos) in feed.iter().rev() {
                    h2.day { (day_name(*d)) }
                    @let sorted = {
                        let mut v: Vec<_> = repos.iter().collect();
                        v.sort_by_key(|(id, a)| (std::cmp::Reverse(a.latest), **id));
                        v
                    };
                    @for (id, a) in sorted {
                        article.activity {
                            h3 { a href=(repo_url(id)) { (snap.repo(id).map(Repo::name).unwrap_or_default()) } }
                            div.lines {
                                @if let Some((n, t)) = a.dirty {
                                    div.line {
                                        span.when { (clock(t)) }
                                        span.dirty { "Uncommitted" }
                                        a.text href={ (repo_url(id)) "/-/changes" } { (plural(n, "changed file")) }
                                    }
                                }
                                (folded(&a.commits, 5, "commit", |c| commit_line(app, id, c, clock(c.time))))
                                (folded(&a.sessions, 4, "session", |s| session_line(s, clock(s.updated))))
                                @if a.automated > 0 {
                                    div.line {
                                        span.when {}
                                        a.text.quiet href={ (repo_url(id)) "/-/sessions?auto=1" } {
                                            (plural(a.automated, "automated session"))
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                p { a href={ "/?days=" (days * 4) } { "Show older activity" } }
            }
            aside {
                h2 { "Repositories" span.count { (repos.len()) } }
                input #filter type="search" placeholder="Filter (press /)" aria-label="Filter repositories";
                ul #repos.repos {
                    @for (r, t) in &repos {
                        li {
                            a href=(repo_url(&r.id)) { (r.name()) }
                            @if app.status(r).is_some_and(|s| !s.files.is_empty()) {
                                span.dot title="Uncommitted changes" {}
                            }
                            (ago(*t))
                        }
                    }
                }
                @if repos.is_empty() {
                    p.quiet { "No git repositories found below " code { (app.root.display()) } "." }
                }
            }
        }
    };
    ok(&format!("{root} - gitlook"), html! { span { (root) } }, body)
}

// ---- sessions ----

fn session_table<'a>(list: &[(&'a Session, Option<&'a str>)]) -> Html {
    html! {
        div.rows {
            @for (s, repo) in list {
                div.row {
                    (badge(s.tool))
                    div.main {
                        a href=(session_url(s)) { (title_or(&s.title)) }
                        div.sub {
                            @if let Some(id) = repo { a href=(repo_url(id)) { (id) } " " }
                            @if let Some(b) = &s.branch { span.branch { (b) } " " }
                            @if s.automated { "automated" }
                        }
                    }
                    (ago(s.updated))
                }
            }
        }
    }
}

struct SessionFilter {
    tool: Option<Tool>,
    auto: bool,
    limit: usize,
}

impl SessionFilter {
    fn new(q: &Query) -> Self {
        SessionFilter {
            tool: q.get("tool").and_then(Tool::from_key),
            auto: q.get("auto").is_some(),
            limit: q.num("limit").unwrap_or(200),
        }
    }

    fn url(&self, base: &str) -> String {
        let tool = self.tool.map_or("", Tool::key);
        let auto = if self.auto { "1" } else { "" };
        format!("{base}?tool={tool}&auto={auto}&limit={}", self.limit)
    }

    fn render(&self, base: &str, all: Vec<(&Session, Option<&str>)>) -> Html {
        let count = |t: Tool| all.iter().filter(|(s, _)| s.tool == t).count();
        let automated = all.iter().filter(|(s, _)| s.automated).count();
        let mut list: Vec<_> = all
            .iter()
            .filter(|(s, _)| self.tool.is_none_or(|t| t == s.tool) && (self.auto || !s.automated))
            .copied()
            .collect();
        let total = list.len();
        list.truncate(self.limit);
        let with = |tool, auto, limit| SessionFilter { tool, auto, limit }.url(base);
        html! {
            nav.tabs {
                a.on[self.tool.is_none()] href=(with(None, self.auto, 200)) { "All" }
                @for t in Tool::ALL.into_iter().filter(|t| count(*t) > 0) {
                    a.on[self.tool == Some(t)] href=(with(Some(t), self.auto, 200)) { (t.label()) }
                }
                @if automated > 0 {
                    a.end href=(with(self.tool, !self.auto, 200)) {
                        @if self.auto { "Hide automated" } @else { "Include " (automated) " automated" }
                    }
                }
            }
            @if list.is_empty() { p.quiet { "No sessions." } }
            (session_table(&list))
            @if total > list.len() {
                p { a href=(with(self.tool, self.auto, self.limit * 5)) { "Show more of " (total) } }
            }
        }
    }
}

pub fn all_sessions(app: &Arc<App>, q: &Query) -> Page {
    let snap = app.snapshot();
    let all = snap.sessions.iter().map(|a| (&a.session, a.repo.as_deref())).collect();
    let body = html! {
        h1 { "Sessions" }
        @if app.with_sessions {
            (SessionFilter::new(q).render("/sessions", all))
        } @else {
            p.quiet { "Sessions are turned off." }
        }
    };
    ok("Sessions", html! { span { "Sessions" } }, body)
}

pub fn session(app: &Arc<App>, tool: &str, id: &str) -> Page {
    let snap = app.snapshot();
    // Only sessions from the list can be opened, so the id never becomes a path.
    let found = snap.sessions.iter().find(|a| a.session.tool.key() == tool && a.session.id == id);
    let Some(a) = found else { return Page::not_found() };
    let s = &a.session;
    let entries = sessions::transcript(s);

    const MAX: usize = 3000;
    let total = entries.as_ref().map_or(0, Vec::len);
    let skipped = total.saturating_sub(MAX);
    let entries = entries.as_deref().map(|e| &e[skipped..]);
    let links = a.worktree.as_ref().or(a.repo.as_ref()).and_then(|id| snap.repo(id)).map(|r| {
        ChatLinks {
            root: format!("{}/", git::slashes(&r.path)),
            base: format!("{}/-", repo_url(&r.id)),
        }
    });
    let tools = |e: &sessions::Entry| matches!(e, sessions::Entry::Tool { .. });

    let body = html! {
        div.session-head {
            h1 { (title_or(&s.title)) }
            p.meta {
                (badge(s.tool))
                span { (local(s.started).format("%-d %B %Y, %H:%M")) }
                span { "last active " (ago(s.updated)) }
                @if let Some(b) = &s.branch { span.branch { (b) } }
            }
            p.meta { code { (s.cwd.display()) } }
            @if let Some(c) = s.resume_command() {
                div.resume { code { (c) } button type="button" data-copy=(c) { "Copy" } }
            }
        }
        @match entries {
            None => p.quiet { "The conversation could not be read. Its file may have been removed." },
            Some([]) => p.quiet { "This conversation is empty." },
            Some(entries) => {
                @if skipped > 0 { p.quiet { "The first " (skipped) " entries are not shown." } }
                div.chat {
                    @for group in entries.chunk_by(|a, b| tools(a) && tools(b)) {
                        @match &group[0] {
                            sessions::Entry::User(t) => div.msg.user { (Html::from_already_escaped(render::chat(t, links.as_ref()))) },
                            sessions::Entry::Assistant(t) => div.msg { (Html::from_already_escaped(render::chat(t, links.as_ref()))) },
                            sessions::Entry::Note(t) => p.note { (t) },
                            sessions::Entry::Tool { .. } => (tool_calls(group)),
                        }
                    }
                }
            }
        }
    };
    let crumbs = html! {
        @if let Some(id) = &a.repo { a href=(repo_url(id)) { (id) } a href={ (repo_url(id)) "/-/sessions" } { "sessions" } }
        @else { a href="/sessions" { "sessions" } }
    };
    ok(title_or(&s.title), crumbs, body)
}

fn tool_calls(group: &[sessions::Entry]) -> Html {
    let calls = html! {
        @for e in group {
            @if let sessions::Entry::Tool { name, summary, input, output } = e {
                details.call {
                    summary { b { (name) } " " span { (summary) } }
                    @if !input.is_empty() { pre { (input) } }
                    @if !output.is_empty() { pre.out { (output) } }
                }
            }
        }
    };
    html! {
        @if group.len() > 3 {
            details.calls { summary { (plural(group.len(), "tool call")) } (calls) }
        } @else {
            div.calls { (calls) }
        }
    }
}

// ---- repository ----

/// Everything the repository pages have in common.
struct Ctx<'a> {
    app: &'a Arc<App>,
    snap: &'a Snapshot,
    repo: &'a Repo,
    /// `/r/<id>`
    url: String,
    /// Branch or commit that was asked for, `None` means the files on disk.
    rev: Option<&'a str>,
    /// Commit id of `rev`, or of HEAD. `None` if there are no commits yet.
    sha: Option<String>,
    /// `?ref=...` or empty
    query: String,
}

pub fn repo(app: &Arc<App>, id: &str, view: &str, path: &str, q: &Query) -> Page {
    let snap = app.snapshot();
    let Some(repo) = snap.repo(id) else { return Page::not_found() };
    // There are no files on disk in a bare repository.
    let rev = q.get("ref").or(repo.bare.then_some("HEAD"));
    let sha = git::resolve(&repo.path, rev.unwrap_or("HEAD"));
    if q.get("ref").is_some() && sha.is_none() {
        return Page::error(StatusCode::NOT_FOUND, "There is no such branch or commit");
    }
    let c = Ctx {
        app,
        snap: &snap,
        repo,
        url: repo_url(id),
        rev,
        sha,
        query: q.get("ref").map(|r| format!("?ref={}", enc(r))).unwrap_or_default(),
    };
    match view {
        "tree" => c.tree(path),
        "blob" => c.blob(path, q.get("plain").is_some()),
        "raw" => c.raw(path),
        "commits" => c.commits(path, q.num("page").unwrap_or(0)),
        "commit" => c.commit(path),
        "changes" => c.changes(),
        "sessions" => {
            let all = snap.sessions_of(repo).map(|s| (s, None)).collect();
            let list = SessionFilter::new(q).render(&format!("{}/-/sessions", c.url), all);
            c.page("Sessions", "sessions", list)
        }
        _ => Page::not_found(),
    }
}

impl Ctx<'_> {
    fn page(&self, title: &str, tab: &str, body: Html) -> Page {
        let name = self.repo.name();
        let r = self.repo;
        let sessions = self.snap.sessions_of(r).filter(|s| !s.automated).count();
        let changes = self.app.status(r).map_or(0, |s| s.files.len());
        let content = html! {
            div.repo-head {
                h1 { (name) }
                @if let Some(w) = r.remote.as_deref().and_then(remote_web) {
                    a.remote href=(w) rel="noreferrer" { (w.trim_start_matches("https://")) }
                }
                @if let Some(m) = &r.worktree_of { span.quiet { "worktree of " a href=(repo_url(m)) { (m) } } }
            }
            nav.tabs {
                a.on[tab == "files"] href={ (self.url) (self.query) } { "Files" }
                a.on[tab == "commits"] href={ (self.url) "/-/commits" (self.query) } { "Commits" }
                @if !r.bare {
                    a.on[tab == "changes"] href={ (self.url) "/-/changes" } {
                        "Changes" @if changes > 0 { span.count { (changes) } }
                    }
                }
                @if self.app.with_sessions {
                    a.on[tab == "sessions"] href={ (self.url) "/-/sessions" } {
                        "Sessions" @if sessions > 0 { span.count { (sessions) } }
                    }
                }
            }
            (body)
        };
        let title = if title.is_empty() { name.clone() } else { format!("{title} - {name}") };
        ok(&title, html! { a href=(self.url) { (name) } }, content)
    }

    fn link(&self, view: &str, path: &str) -> String {
        format!("{}/-/{view}/{}{}", self.url, enc(path), self.query)
    }

    /// Path with a link for each directory, next to the branch picker.
    fn path_bar(&self, view: &str, path: &str, end: Html) -> Html {
        let mut parts: Vec<(&str, &str)> = vec![];
        for (i, _) in path.match_indices('/').chain([(path.len(), "")]) {
            let name = path[..i].rsplit('/').next().unwrap_or("");
            if !name.is_empty() {
                parts.push((name, &path[..i]));
            }
        }
        let current = match self.rev {
            Some(r) if r.len() == 40 => &r[..7],
            Some(r) => r,
            None => &self.repo.branch,
        };
        let to = |r: &str| format!("{}/-/{view}/{}?ref={}", self.url, enc(path), enc(r));
        html! {
            div.bar {
                details.refs {
                    summary { (if current.is_empty() { "no commits" } else { current }) }
                    ul {
                        @if !self.repo.bare {
                            li { a href={ (self.url) "/-/" (view) "/" (enc(path)) } { "Files on disk" } }
                        }
                        @for r in git::refs(&self.repo.path) { li { a href=(to(&r)) { (r) } } }
                    }
                }
                nav.path {
                    a href={ (self.url) (self.query) } { (self.repo.name().rsplit('/').next().unwrap_or("")) }
                    @for (i, (name, full)) in parts.iter().enumerate() {
                        span { "/" }
                        @if i + 1 == parts.len() { b { (name) } }
                        @else { a href=(self.link("tree", full)) { (name) } }
                    }
                }
                div.end { (end) }
            }
        }
    }

    fn list(&self, path: &str) -> Option<Vec<Entry>> {
        match (self.rev, &self.sha) {
            (None, _) => git::list_worktree(&self.repo.path, path),
            (Some(_), Some(sha)) => git::list_tree(&self.repo.path, sha, path),
            _ => Some(vec![]),
        }
    }

    fn size_of(&self, path: &str) -> Option<u64> {
        match (self.rev, &self.sha) {
            (None, _) => {
                let m = git::worktree_path(&self.repo.path, path)?.metadata().ok()?;
                m.is_file().then_some(m.len())
            }
            (_, Some(sha)) => git::blob_size(&self.repo.path, sha, path),
            _ => None,
        }
    }

    fn read(&self, path: &str) -> Option<Vec<u8>> {
        match (self.rev, &self.sha) {
            (None, _) => {
                let p = git::worktree_path(&self.repo.path, path)?;
                if p.is_file() { std::fs::read(p).ok() } else { None }
            }
            (_, Some(sha)) => git::blob(&self.repo.path, sha, path),
            _ => None,
        }
    }

    fn markdown(&self, text: &str, path: &str) -> Html {
        let links = Links {
            base: format!("{}/-", self.url),
            dir: path.rsplit_once('/').map_or("", |x| x.0).to_string(),
            query: self.query.clone(),
        };
        html! { div.markdown { (Html::from_already_escaped(render::document(text, &links))) } }
    }

    fn tree(&self, path: &str) -> Page {
        let entries = self.list(path).unwrap_or_default();
        if entries.is_empty() && !path.is_empty() {
            return Page::not_found();
        }
        if path.is_empty() {
            self.app.fresh_status(self.repo);
        }
        let commits = match &self.sha {
            Some(sha) => git::last_commits(&self.repo.path, sha, path, &entries),
            None => HashMap::new(),
        };
        let join = |name: &str| {
            if path.is_empty() { name.to_string() } else { format!("{path}/{name}") }
        };
        // Repositories inside of this one have their own page.
        let nested = crate::scan::ids(self.snap);
        let href = |e: &Entry, full: &str| {
            let id = if self.repo.id == "~" { full.into() } else { format!("{}/{full}", self.repo.id) };
            match e.is_dir {
                true if self.rev.is_none() && nested.contains(id.as_str()) => repo_url(&id),
                true => self.link("tree", full),
                false => self.link("blob", full),
            }
        };
        let files = html! {
            table.files {
                tbody {
                    @if !path.is_empty() {
                        @let up = path.rsplit_once('/').map_or("", |x| x.0);
                        tr { td colspan="3" { a.dir href=(self.link("tree", up)) { ".." } } }
                    }
                    @for e in &entries {
                        @let full = join(&e.name);
                        @let c = commits.get(&e.name);
                        tr {
                            td.name { a class=(if e.is_dir { "dir" } else { "file" }) href=(href(e, &full)) { (e.name) } }
                            td.what {
                                @if let Some(c) = c { a href=(commit_url(&self.repo.id, &c.sha)) { (c.subject) } }
                            }
                            td.when { @if let Some(c) = c { (ago(c.time)) } }
                        }
                    }
                }
            }
            @if entries.is_empty() { p.quiet { "There are no files yet." } }
        };
        let readme = entries
            .iter()
            .filter(|e| !e.is_dir && e.size.is_none_or(|s| s < MAX_TEXT))
            .filter_map(|e| {
                let n = e.name.to_lowercase();
                let rank = ["readme.md", "readme.markdown", "readme", "readme.txt", "readme.rst"];
                Some((rank.iter().position(|r| *r == n)?, &e.name))
            })
            .min();
        let readme = readme.and_then(|(rank, name)| {
            let full = join(name);
            let text = String::from_utf8_lossy(&self.read(&full)?).into_owned();
            Some(html! {
                section.readme {
                    h2 { a href=(self.link("blob", &full)) { (name) } }
                    @if rank < 2 { (self.markdown(&text, &full)) } @else { pre.plain { (text) } }
                }
            })
        });
        let end = html! { a href=(self.link("commits", path)) { "History" } };
        let main = html! {
            (self.path_bar("tree", path, end))
            (files)
            @if let Some(r) = readme { (r) }
        };
        let body = if path.is_empty() {
            html! { div.columns { section { (main) } (self.sidebar()) } }
        } else {
            main
        };
        self.page(path, "files", body)
    }

    fn sidebar(&self) -> Html {
        let r = self.repo;
        let sessions: Vec<_> = self.snap.sessions_of(r).filter(|s| !s.automated).take(8).collect();
        let worktrees: Vec<_> = self
            .snap
            .repos
            .iter()
            .filter(|w| w.worktree_of.as_deref() == Some(&r.id))
            .collect();
        let status = self.app.status(r).unwrap_or_default();
        html! {
            aside {
                @if !status.files.is_empty() || status.ahead + status.behind > 0 {
                    p.state {
                        @if !status.files.is_empty() {
                            a href={ (self.url) "/-/changes" } { (plural(status.files.len(), "uncommitted file")) }
                        }
                        @if status.ahead > 0 { span { (plural(status.ahead as usize, "commit")) " to push" } }
                        @if status.behind > 0 { span { (plural(status.behind as usize, "commit")) " to pull" } }
                    }
                }
                h2 { "Recent commits" }
                @if r.commits.is_empty() { p.quiet { "No commits yet." } }
                ul.side {
                    @for c in r.commits.iter().take(8) {
                        li {
                            a href=(commit_url(&r.id, &c.sha)) { (title_or(&c.subject)) }
                            div.sub { (ago(c.time)) " " (author(self.app, c)) }
                        }
                    }
                }
                @if !sessions.is_empty() {
                    h2 { a href={ (self.url) "/-/sessions" } { "Sessions" } }
                    ul.side {
                        @for s in sessions {
                            li {
                                a href=(session_url(s)) { (title_or(&s.title)) }
                                div.sub { (badge(s.tool)) " " (ago(s.updated)) }
                            }
                        }
                    }
                }
                @if !worktrees.is_empty() {
                    h2 { "Worktrees" }
                    ul.side {
                        @for w in worktrees {
                            li { a href=(repo_url(&w.id)) { (w.id) } div.sub { span.branch { (w.branch) } } }
                        }
                    }
                }
            }
        }
    }

    fn blob(&self, path: &str, plain: bool) -> Page {
        let Some(len) = self.size_of(path) else {
            // Links in documents don't tell whether they mean a file or a directory.
            return match self.list(path) {
                Some(v) if !v.is_empty() => Page::Redirect(self.link("tree", path)),
                _ => Page::not_found(),
            };
        };
        let mime = mime(path);
        let raw = self.link("raw", path);
        let is_md = [".md", ".markdown"].iter().any(|e| path.to_lowercase().ends_with(e));
        let text = if len <= MAX_TEXT && !mime.starts_with("image/png") {
            self.read(path).filter(|b| !is_binary(b)).map(|b| String::from_utf8_lossy(&b).into_owned())
        } else {
            None
        };
        let lines = text.as_ref().map(|t| t.lines().count());
        let content = match text {
            _ if mime.starts_with("image/") && !plain => {
                html! { div.image { img src=(raw) alt=(path); } }
            }
            Some(t) if is_md && !plain => self.markdown(&t, path),
            Some(t) => html! {
                div.code {
                    pre.gutter aria-hidden="true" {
                        @for n in 1..=lines.unwrap_or(0) { a id={ "L" (n) } href={ "#L" (n) } { (n) } "\n" }
                    }
                    pre.source { code { (Html::from_already_escaped(render::highlight_file(&t, path))) } }
                }
            },
            None => html! {
                p.quiet { "This file is binary or too large to show. " a href=(raw) { "Open it" } "." }
            },
        };
        let other = if self.query.is_empty() { "?plain=1" } else { "&plain=1" };
        let end = html! {
            span.quiet {
                @if let Some(n) = lines { (plural(n, "line")) ", " }
                (size(len))
            }
            @if is_md || mime == "image/svg+xml" {
                @if plain { a href=(self.link("blob", path)) { "Rendered" } }
                @else { a href={ (self.link("blob", path)) (other) } { "Source" } }
            }
            a href=(raw) { "Raw" }
            a href=(self.link("commits", path)) { "History" }
        };
        let body = html! { (self.path_bar("blob", path, end)) (content) };
        self.page(path, "files", body)
    }

    fn raw(&self, path: &str) -> Page {
        let Some(body) = self.read(path) else { return Page::not_found() };
        let mime = match mime(path) {
            "" if is_binary(&body) => "application/octet-stream",
            "" => "text/plain; charset=utf-8",
            m => m,
        };
        Page::File { mime, body }
    }

    fn commits(&self, path: &str, page: usize) -> Page {
        const N: usize = 60;
        let mut list = match &self.sha {
            Some(sha) => git::log(&self.repo.path, sha, path, page.saturating_mul(N), N + 1),
            None => vec![],
        };
        let more = list.len() > N;
        list.truncate(N);
        let base = self.link("commits", path);
        let sep = if self.query.is_empty() { '?' } else { '&' };
        let body = html! {
            (self.path_bar("commits", path, html! {}))
            @if list.is_empty() { p.quiet { "No commits." } }
            @for day in list.chunk_by(|a, b| local(a.time).date_naive() == local(b.time).date_naive()) {
                h2.day { (day_name(local(day[0].time).date_naive())) }
                div.lines { @for c in day { (commit_line(self.app, &self.repo.id, c, clock(c.time))) } }
            }
            p.pages {
                @if page > 0 { a href={ (base) (sep) "page=" (page - 1) } { "Newer" } }
                @if more { a href={ (base) (sep) "page=" (page + 1) } { "Older" } }
            }
        };
        self.page("Commits", "commits", body)
    }

    fn commit(&self, rev: &str) -> Page {
        let dir = &self.repo.path;
        let Some(info) = git::resolve(dir, rev).and_then(|sha| git::commit_info(dir, &sha)) else {
            return Page::not_found();
        };
        let c = &info.commit;
        let (files, cut) = git::commit_diff(dir, &c.sha);
        let body = html! {
            div.commit-head {
                h2 { (title_or(&c.subject)) }
                @if !info.message.is_empty() { pre.plain { (info.message) } }
                p.meta {
                    span { (c.author) }
                    span { (local(c.time).format("%-d %B %Y, %H:%M")) }
                    code { (c.sha) }
                    @for p in &info.parents {
                        span { "parent " a.sha href=(commit_url(&self.repo.id, p)) { (p.get(..7).unwrap_or(p)) } }
                    }
                    a href={ (self.url) "?ref=" (c.sha) } { "Browse files" }
                }
            }
            (diff(&files, cut, |p| format!("{}/-/blob/{}?ref={}", self.url, enc(p), c.sha)))
        };
        self.page(&c.subject, "commits", body)
    }

    fn changes(&self) -> Page {
        let status = self.app.fresh_status(self.repo);
        let (files, cut) = git::worktree_diff(&self.repo.path);
        let tracked: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        let rest: Vec<_> =
            status.files.iter().filter(|(_, p)| !tracked.contains(&p.as_str())).collect();
        let body = html! {
            @if status.files.is_empty() { p.quiet { "Everything is committed." } }
            @if !rest.is_empty() {
                h2 { "New files" }
                ul.new { @for (_, p) in rest { li { a href=(self.link("blob", p)) { (p) } } } }
            }
            @if !files.is_empty() { (diff(&files, cut, |p| self.link("blob", p))) }
        };
        self.page("Changes", "changes", body)
    }
}

fn diff(files: &[FileDiff], cut: bool, link: impl Fn(&str) -> String) -> Html {
    let (add, del) = files.iter().fold((0, 0), |(a, d), f| (a + f.added, d + f.removed));
    let class = |l: &str| match l.as_bytes().first() {
        Some(b'+') => "add",
        Some(b'-') => "del",
        Some(b'@') => "hunk",
        _ => "",
    };
    html! {
        p.stats {
            (plural(files.len(), "changed file")) " "
            span.plus { "+" (add) } " " span.minus { "-" (del) }
        }
        @if cut { p.quiet { "The diff is very large, only the beginning is shown." } }
        @for f in files {
            details.diff open[f.lines.len() <= 600] {
                summary {
                    a href=(link(&f.path)) { (f.path) }
                    span.plus { "+" (f.added) } span.minus { "-" (f.removed) }
                }
                @if !f.header.is_empty() { p.quiet { (f.header.join(", ")) } }
                @if !f.lines.is_empty() {
                    pre { @for l in &f.lines { span class=(class(l)) { (l) "\n" } } }
                }
            }
        }
    }
}

// ---- files ----

/// Larger files are only offered for download.
const MAX_TEXT: u64 = 1_500_000;

fn is_binary(b: &[u8]) -> bool {
    b[..b.len().min(8000)].contains(&0)
}

/// Types that a browser should display; empty for everything else. HTML is left
/// out on purpose and shown as text.
fn mime(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_pages() {
        let w = |u| remote_web(u).unwrap_or_default();
        assert_eq!(w("git@github.com:me/x.git"), "https://github.com/me/x");
        assert_eq!(w("https://user:token@host.example:8443/a/b.git"), "https://host.example:8443/a/b");
        assert_eq!(w("ssh://git@host.example:2222/a/b"), "https://host.example/a/b");
        assert_eq!(remote_web("/srv/git/x.git"), None);
    }

    #[test]
    fn urls_are_encoded() {
        assert_eq!(enc("a b/ü#?.md"), "a%20b/%C3%BC%23%3F.md");
    }
}
