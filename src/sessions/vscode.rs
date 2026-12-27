//! Copilot Chat in VS Code. Sessions are listed in the state database of each
//! workspace. A conversation is a log of changes to a JSON document.

use std::io::{BufRead, BufReader};
use std::path::Path;

use super::*;

pub fn list() -> Vec<Session> {
    let config = if cfg!(target_os = "macos") {
        home().join("Library/Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default()
    } else {
        dir_or("XDG_CONFIG_HOME", ".config")
    };
    let workspaces: Vec<PathBuf> = ["Code", "Code - Insiders", "VSCodium"]
        .iter()
        .flat_map(|app| children(&config.join(app).join("User/workspaceStorage")))
        .collect();
    crate::scan::parallel(&workspaces, |w| {
        let db = w.join("state.vscdb");
        cached(&db, || parse(w, &db).unwrap_or_default())
    })
    .into_iter()
    .flatten()
    .collect()
}

fn parse(workspace: &Path, db: &Path) -> Option<Vec<Session>> {
    let info = std::fs::read(workspace.join("workspace.json")).ok()?;
    let info: Value = serde_json::from_slice(&info).ok()?;
    let cwd = file_uri(info["folder"].as_str()?)?;
    let sql = "select value from ItemTable where key = 'chat.ChatSessionStore.index'";
    let index: Vec<u8> = open_db(db)?
        .query_row(sql, [], |r| r.get_ref(0).map(|v| v.as_bytes().unwrap_or_default().to_vec()))
        .ok()?;
    let index: Value = serde_json::from_slice(&index).ok()?;
    let sessions = index["entries"].as_object()?.iter().filter_map(|(id, e)| {
        let source = workspace.join("chatSessions").join(format!("{id}.jsonl"));
        // External ones belong to other tools (Copilot CLI) and are listed there.
        if e["isEmpty"] == true || e["isExternal"] == true || !source.is_file() {
            return None;
        }
        let updated = time_of(&e["lastMessageDate"]);
        let started = time_of(&e["timing"]["created"]);
        Some(Session {
            tool: Tool::VsCode,
            id: id.clone(),
            title: title_from(e["title"].as_str().unwrap_or("")),
            cwd: cwd.clone(),
            started: if started > 0 { started } else { updated },
            updated,
            branch: None,
            remote: None,
            automated: false,
            source,
        })
    });
    Some(sessions.collect())
}

pub fn transcript(file: &Path) -> Option<Vec<Entry>> {
    let requests = replay(file)?;
    let mut t = Transcript::default();
    for (n, r) in requests.iter().enumerate() {
        t.user(&text_of(&r["message"]));
        // Text arrives in pieces, interrupted by references to files.
        let mut text = String::new();
        for (m, part) in r["response"].as_array().into_iter().flatten().enumerate() {
            match part["kind"].as_str() {
                None | Some("markdownContent") => {
                    let v = if part["content"].is_null() { part } else { &part["content"] };
                    text.push_str(&text_of(v));
                }
                Some("inlineReference") => {
                    let r = &part["inlineReference"];
                    let path = [&r["path"], &r["uri"]["path"], &r["location"]["uri"]["path"]]
                        .into_iter()
                        .find_map(Value::as_str)
                        .unwrap_or("");
                    let name = part["name"].as_str().or(r["name"].as_str());
                    let name = name.unwrap_or(path.rsplit('/').next().unwrap_or(path));
                    text.push_str(&format!("`{name}`"));
                }
                Some("toolInvocationSerialized") => {
                    t.assistant(&std::mem::take(&mut text));
                    let id = format!("{n}.{m}");
                    let line = &part["toolSpecificData"]["commandLine"];
                    let input = [&line["original"], &part["pastTenseMessage"], &part["invocationMessage"]]
                        .into_iter()
                        .find(|v| !v.is_null())
                        .map(text_of)
                        .unwrap_or_default();
                    t.call(&id, part["toolId"].as_str().unwrap_or("tool"), &Value::String(input));
                    let output = &part["resultDetails"]["output"];
                    t.result(&id, &text_of(output));
                }
                Some("textEditGroup") => {
                    t.assistant(&std::mem::take(&mut text));
                    t.call("", "edit", &part["uri"]["path"]);
                }
                _ => {}
            }
        }
        t.assistant(&text);
    }
    Some(t.entries)
}

/// Apply the changes that concern messages. The logs can be hundreds of MB, most
/// of which is bookkeeping, so other lines are skipped before parsing them.
fn replay(file: &Path) -> Option<Vec<Value>> {
    let mut requests: Vec<Value> = vec![];
    let mut reader = BufReader::with_capacity(1 << 20, std::fs::File::open(file).ok()?);
    let mut line = vec![];
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).ok()? == 0 {
            return Some(requests);
        }
        let head = String::from_utf8_lossy(&line[..line.len().min(80)]);
        let wanted = head.starts_with(r#"{"kind":0"#)
            || head.contains(r#""k":["requests"]"#)
            || head.contains(r#","response"]"#);
        if !wanted {
            continue;
        }
        let Ok(mut op) = serde_json::from_slice::<Value>(&line) else { continue };
        let mut value = op["v"].take();
        if op["kind"] == 0 {
            requests = into_vec(value["requests"].take());
            continue;
        }
        let path = op["k"].as_array().cloned().unwrap_or_default();
        let target = match path.as_slice() {
            [_] => &mut requests,
            [_, n, _] => {
                let Some(r) = n.as_u64().and_then(|n| requests.get_mut(n as usize)) else {
                    continue;
                };
                if !r["response"].is_array() {
                    r["response"] = Value::Array(vec![]);
                }
                r["response"].as_array_mut()?
            }
            _ => continue,
        };
        if op["kind"] == 1 {
            target.clear(); // set
        } else if let Some(i) = op["i"].as_u64() {
            target.truncate(i as usize); // replace the tail
        }
        target.extend(into_vec(value));
    }
}

fn into_vec(v: Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a,
        _ => vec![],
    }
}
