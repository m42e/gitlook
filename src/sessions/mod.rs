//! Reads the local session stores of AI coding assistants. Strictly read-only.
//!
//! Every assistant has a module with `list()` for the overview and
//! `transcript()` for the conversation of one session.

mod antigravity;
mod claude;
mod codex;
mod copilot;
mod opencode;
mod vscode;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tool {
    Claude,
    Codex,
    Copilot,
    VsCode,
    OpenCode,
    Antigravity,
}

impl Tool {
    pub const ALL: [Tool; 6] = [
        Tool::Claude,
        Tool::Codex,
        Tool::Copilot,
        Tool::VsCode,
        Tool::OpenCode,
        Tool::Antigravity,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::Codex => "codex",
            Tool::Copilot => "copilot",
            Tool::VsCode => "vscode",
            Tool::OpenCode => "opencode",
            Tool::Antigravity => "antigravity",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tool::Claude => "Claude Code",
            Tool::Codex => "Codex",
            Tool::Copilot => "Copilot CLI",
            Tool::VsCode => "VS Code Chat",
            Tool::OpenCode => "OpenCode",
            Tool::Antigravity => "Antigravity",
        }
    }

    pub fn from_key(k: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.key() == k)
    }

    fn list(self) -> Vec<Session> {
        match self {
            Tool::Claude => claude::list(),
            Tool::Codex => codex::list(),
            Tool::Copilot => copilot::list(),
            Tool::VsCode => vscode::list(),
            Tool::OpenCode => opencode::list(),
            Tool::Antigravity => antigravity::list(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Session {
    pub tool: Tool,
    pub id: String,
    pub title: String,
    pub cwd: PathBuf,
    pub started: i64,
    pub updated: i64,
    pub branch: Option<String>,
    pub remote: Option<String>,
    /// Started by a script (`codex exec`, an SDK) instead of a person typing.
    pub automated: bool,
    /// File holding the conversation.
    pub source: PathBuf,
}

impl Session {
    pub fn resume_command(&self) -> Option<String> {
        let c = match self.tool {
            Tool::Claude => format!("claude --resume {}", self.id),
            Tool::Codex => format!("codex resume {}", self.id),
            Tool::Copilot => format!("copilot --resume={}", self.id),
            Tool::OpenCode => format!("opencode --session {}", self.id),
            Tool::VsCode | Tool::Antigravity => return None,
        };
        let cwd = self.cwd.to_string_lossy();
        Some(if cfg!(windows) {
            format!("cd '{}'; {c}", cwd.replace('\'', "''")) // PowerShell
        } else {
            format!("cd '{}' && {c}", cwd.replace('\'', r"'\''"))
        })
    }
}

#[derive(Debug, PartialEq)]
pub enum Entry {
    User(String),
    Assistant(String),
    Tool { name: String, summary: String, input: String, output: String },
    Note(String),
}

pub fn list_all() -> Vec<Session> {
    std::thread::scope(|s| {
        let all = Tool::ALL.map(|t| s.spawn(move || t.list()));
        all.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

pub fn transcript(s: &Session) -> Option<Vec<Entry>> {
    match s.tool {
        Tool::Claude => claude::transcript(&s.source),
        Tool::Codex => codex::transcript(&s.source),
        Tool::Copilot => copilot::transcript(&s.source),
        Tool::VsCode => vscode::transcript(&s.source),
        Tool::OpenCode => opencode::transcript(&s.source, &s.id),
        Tool::Antigravity => antigravity::transcript(&s.source),
    }
}

// ---- helpers shared by the readers ----

fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}

/// Directory from an environment variable, or a default below the home directory.
fn dir_or(var: &str, default: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => v.into(),
        _ => home().join(default),
    }
}

fn children(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
}

/// Parsing results are kept until the modification time or size of a file changes.
fn cached(path: &Path, parse: impl FnOnce() -> Vec<Session>) -> Vec<Session> {
    type Cache = HashMap<PathBuf, (Option<SystemTime>, u64, Vec<Session>)>;
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);
    let Ok(meta) = path.metadata() else { return vec![] };
    let (time, len) = (meta.modified().ok(), meta.len());
    if let Some((t, l, v)) = CACHE.lock().unwrap().get(path)
        && (*t, *l) == (time, len)
    {
        return v.clone();
    }
    let v = parse();
    CACHE.lock().unwrap().insert(path.into(), (time, len, v.clone()));
    v
}

fn open_db(path: &Path) -> Option<Connection> {
    const ESCAPE: &AsciiSet = &CONTROLS.add(b' ').add(b'?').add(b'#').add(b'%');
    if !path.is_file() {
        return None;
    }
    let file = utf8_percent_encode(&crate::git::slashes(path), ESCAPE).to_string();
    let file = file.trim_start_matches('/');
    // SQLite creates `-wal` and `-shm` files next to a database in WAL mode, even
    // when it is only read. Without pending changes in there, "immutable" gives the
    // same result and leaves the directory alone.
    let mut head = [0; 19];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let pending = std::fs::metadata(wal).is_ok_and(|m| m.len() > 0);
    let query = if head[18] == 2 && !pending { "immutable=1" } else { "mode=ro" };
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    let db = Connection::open_with_flags(format!("file:///{file}?{query}"), flags).ok()?;
    db.busy_timeout(std::time::Duration::from_millis(300)).ok()?;
    Some(db)
}

fn time_of(v: &Value) -> i64 {
    match v {
        Value::String(s) => parse_time(s),
        // milliseconds
        _ => v.as_i64().unwrap_or(0) / 1000,
    }
}

fn parse_time(s: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(&s.replacen(' ', "T", 1)).map_or(0, |t| t.timestamp())
}

/// First meaningful line, shortened, for use as a title.
fn title_from(s: &str) -> String {
    let line = s
        .lines()
        .map(|l| l.trim().trim_start_matches(['#', '*', '>', ' ']))
        .find(|l| !l.is_empty())
        .unwrap_or("");
    clip(line, 140)
}

pub fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", s[..i].trim_end()),
        None => s.to_string(),
    }
}

fn file_uri(uri: &str) -> Option<PathBuf> {
    let p = percent_decode_str(uri.strip_prefix("file://")?).decode_utf8_lossy();
    // file:///c%3A/Users/me
    let drive = cfg!(windows) && p.as_bytes().get(2) == Some(&b':');
    Some(PathBuf::from(if drive { &p[1..] } else { &p }))
}

/// Plain text of the many shapes message content comes in.
fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            let parts: Vec<String> = a.iter().map(text_of).filter(|s| !s.is_empty()).collect();
            parts.join("\n")
        }
        Value::Object(o) => {
            let kind = o.get("type").and_then(Value::as_str).unwrap_or("");
            if kind.contains("image") {
                return "[image]".into();
            }
            ["text", "content", "output", "value"]
                .iter()
                .find_map(|k| o.get(*k))
                .map(text_of)
                .unwrap_or_default()
        }
        _ => String::new(),
    }
}

fn tool(name: &str, input: &Value) -> Entry {
    // Arguments are often JSON packed into a string.
    let parsed = input
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .filter(Value::is_object);
    let input = parsed.as_ref().unwrap_or(input);
    let show = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Array(a) if a.iter().all(Value::is_string) => {
            a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")
        }
        _ => v.to_string(),
    };
    const TELLING: [&str; 16] = [
        "command", "cmd", "CommandLine", "file_path", "filePath", "path", "AbsolutePath",
        "TargetFile", "pattern", "Query", "query", "url", "skill", "description", "prompt",
        "code",
    ];
    let (summary, detail) = match input {
        Value::Object(o) => {
            let summary = TELLING
                .iter()
                .find_map(|k| o.get(*k).map(show).filter(|s| !s.trim().is_empty()))
                .unwrap_or_default();
            let detail: Vec<String> = o.iter().map(|(k, v)| format!("{k}: {}", show(v))).collect();
            (summary, detail.join("\n"))
        }
        Value::Null => Default::default(),
        v => (show(v), show(v)),
    };
    Entry::Tool {
        name: name.to_string(),
        summary: title_from(&summary),
        input: clip(&detail, MAX_TOOL_TEXT),
        output: String::new(),
    }
}

const MAX_TOOL_TEXT: usize = 6000;

/// Collects entries and matches tool results to their calls.
#[derive(Default)]
struct Transcript {
    entries: Vec<Entry>,
    open: HashMap<String, usize>,
}

impl Transcript {
    fn push(&mut self, e: Entry) {
        self.entries.push(e);
    }

    fn user(&mut self, text: &str) {
        if let Some(t) = clean_user(text) {
            self.push(Entry::User(t));
        }
    }

    fn assistant(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.push(Entry::Assistant(text.trim().to_string()));
        }
    }

    fn call(&mut self, id: &str, name: &str, input: &Value) {
        self.open.insert(id.to_string(), self.entries.len());
        self.push(tool(name, input));
    }

    fn result(&mut self, id: &str, text: &str) {
        if let Some(Entry::Tool { output, .. }) =
            self.open.get(id).and_then(|i| self.entries.get_mut(*i))
        {
            *output = clip(text, MAX_TOOL_TEXT);
        }
    }
}

/// What the person typed, without the context that the tools wrap around it.
/// `None` if nothing is left.
fn clean_user(text: &str) -> Option<String> {
    // Codex in an editor: everything before this marker is about open files.
    let text = text.rsplit_once("## My request for Codex:").map_or(text, |x| x.1);
    let mut text = match between(text, "<USER_REQUEST>", "</USER_REQUEST>") {
        Some(t) => t.to_string(),
        None => text.to_string(),
    };
    if let Some(cmd) = between(&text, "<command-name>", "</command-name>") {
        let args = between(&text, "<command-args>", "</command-args>").unwrap_or("");
        return Some(format!("{cmd} {args}").trim().to_string());
    }
    while let Some(start) = text.find("<system-reminder>") {
        let end = text[start..].find("</system-reminder>").map(|e| start + e + 18);
        text.replace_range(start..end.unwrap_or(text.len()), "");
    }
    const INJECTED: [&str; 12] = [
        "<environment_context", "<user_instructions", "# AGENTS.md", "<permissions", "<turn_aborted",
        "<recommended_plugins", "<skill", "<image name=", "<local-command", "<task-notification",
        "<subagent_notification", "</image>",
    ];
    let text = text.trim();
    let skip = text.is_empty() || INJECTED.iter().any(|p| text.starts_with(p));
    (!skip).then(|| text.to_string())
}

fn between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let s = &s[s.find(start)? + start.len()..];
    Some(s[..s.find(end)?].trim())
}

fn json_lines(data: &[u8]) -> impl Iterator<Item = Value> {
    data.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice(l).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn user_text_is_cleaned() {
        assert_eq!(clean_user("hi <system-reminder>x</system-reminder>there").unwrap(), "hi there");
        assert_eq!(clean_user("<environment_context>\n…"), None);
        assert_eq!(clean_user("<USER_REQUEST>\nyes\n</USER_REQUEST><X>y</X>").unwrap(), "yes");
        assert_eq!(
            clean_user("<command-name>/loop</command-name><command-args>5m</command-args>").unwrap(),
            "/loop 5m"
        );
        assert_eq!(clean_user("a <system-reminder> never closed").unwrap(), "a");
    }

    #[test]
    fn reading_a_database_leaves_no_files() {
        let dir = std::env::temp_dir().join(format!("gitlook-db-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a b.db");
        let count = |db: &Connection| -> i64 {
            db.query_row("select count(*) from t", [], |r| r.get(0)).unwrap()
        };
        let writer = Connection::open(&file).unwrap();
        writer.execute_batch("pragma journal_mode=wal; create table t(x); insert into t values(1)").unwrap();
        // Changes that are still in the WAL are visible.
        assert_eq!(count(&open_db(&file).unwrap()), 1);
        drop(writer);
        assert_eq!(count(&open_db(&file).unwrap()), 1);
        assert_eq!(children(&dir).count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn claude_and_codex_transcripts() {
        let dir = std::env::temp_dir().join(format!("gitlook-sessions-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, lines: &[Value]| {
            let p = dir.join(name);
            let text: Vec<String> = lines.iter().map(Value::to_string).collect();
            std::fs::write(&p, text.join("\n")).unwrap();
            p
        };
        let expected = vec![
            Entry::User("do it".into()),
            Entry::Tool {
                name: "Bash".into(),
                summary: "ls".into(),
                input: "command: ls".into(),
                output: "a\nb".into(),
            },
            Entry::Assistant("done".into()),
        ];
        let claude = write("c.jsonl", &[
            json!({"type":"user","message":{"content":"do it"}}),
            json!({"type":"user","isMeta":true,"message":{"content":"hidden"}}),
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"1","name":"Bash","input":{"command":"ls"}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"1","content":"a\nb"}]}}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"done"}]}}),
        ]);
        assert_eq!(claude::transcript(&claude).unwrap(), expected);
        let item = |p: Value| json!({"type":"response_item","payload":p});
        let codex = write("x.jsonl", &[
            item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>"},{"type":"input_text","text":"do it"}]})),
            item(json!({"type":"function_call","name":"Bash","call_id":"1","arguments":"{\"command\":\"ls\"}"})),
            item(json!({"type":"function_call_output","call_id":"1","output":[{"type":"input_text","text":"a\nb"}]})),
            item(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]})),
        ]);
        assert_eq!(codex::transcript(&codex).unwrap(), expected);
        let vs = write("v.jsonl", &[
            json!({"kind":0,"v":{"requests":[]}}),
            json!({"kind":2,"k":["requests"],"v":[{"message":{"text":"do it"},"response":[]}]}),
            json!({"kind":2,"k":["requests",0,"response"],"v":[{"value":"nope"}]}),
            json!({"kind":2,"k":["requests",0,"response"],"i":0,"v":[{"value":"do"},{"value":"ne"}]}),
        ]);
        assert_eq!(
            vscode::transcript(&vs).unwrap(),
            vec![Entry::User("do it".into()), Entry::Assistant("done".into())]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
