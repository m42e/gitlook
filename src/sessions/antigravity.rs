//! Google Antigravity CLI: a summary database and a JSON lines log per conversation.

use std::path::Path;

use super::*;

pub fn list() -> Vec<Session> {
    let base = home().join(".gemini/antigravity-cli");
    let query = |db: Connection| -> rusqlite::Result<Vec<Session>> {
        let mut stmt = db.prepare(
            "select conversation_id, title, preview, cast(last_modified_time as text),
                    workspace_uris
             from conversation_summaries where parent_conversation_id = ''",
        )?;
        let rows = stmt.query_map([], |r| {
            let id: String = r.get(0)?;
            let title: String = r.get(1)?;
            let uris: Vec<String> =
                serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
            let Some(cwd) = uris.iter().find_map(|u| file_uri(u)) else { return Ok(None) };
            let updated = parse_time(&r.get::<_, String>(3)?);
            let source =
                base.join("brain").join(&id).join(".system_generated/logs/transcript.jsonl");
            Ok(Some(Session {
                tool: Tool::Antigravity,
                title: title_from(&if title.is_empty() { r.get(2)? } else { title }),
                id,
                cwd,
                started: updated,
                updated,
                branch: None,
                remote: None,
                automated: false,
                source,
            }))
        })?;
        Ok(rows.flatten().flatten().collect())
    };
    open_db(&base.join("conversation_summaries.db"))
        .and_then(|db| query(db).ok())
        .unwrap_or_default()
}

pub fn transcript(file: &Path) -> Option<Vec<Entry>> {
    let data = std::fs::read(file).ok()?;
    let mut t = Transcript::default();
    let mut waiting = std::collections::VecDeque::new();
    let mut calls = 0;
    for v in json_lines(&data) {
        let content = text_of(&v["content"]);
        match v["type"].as_str().unwrap_or("") {
            "USER_INPUT" => t.user(&content),
            "PLANNER_RESPONSE" => {
                t.assistant(&content);
                for c in v["tool_calls"].as_array().into_iter().flatten() {
                    calls += 1;
                    t.call(
                        &calls.to_string(),
                        c["name"].as_str().unwrap_or("tool"),
                        &unquote(&c["args"]),
                    );
                    waiting.push_back(calls.to_string());
                }
            }
            "SYSTEM_MESSAGE" | "ERROR_MESSAGE" => {}
            // Results follow in the order of the calls.
            _ => {
                if let Some(id) = waiting.pop_front() {
                    t.result(&id, &content);
                }
            }
        }
    }
    Some(t.entries)
}

/// The arguments are an object whose string values are themselves JSON.
fn unquote(args: &Value) -> Value {
    let Some(o) = args.as_object() else { return args.clone() };
    let inner = |v: &Value| {
        v.as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_else(|| v.clone())
    };
    o.iter().map(|(k, v)| (k.clone(), inner(v))).collect()
}
