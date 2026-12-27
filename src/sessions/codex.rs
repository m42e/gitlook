//! OpenAI Codex: threads are indexed in `~/.codex/state_<n>.sqlite`, the
//! conversations are JSON lines which get compressed after a while.

use std::path::Path;

use super::*;

pub fn list() -> Vec<Session> {
    let version = |p: &PathBuf| -> Option<u32> {
        p.file_name()?.to_str()?.strip_prefix("state_")?.strip_suffix(".sqlite")?.parse().ok()
    };
    let db = children(&dir_or("CODEX_HOME", ".codex"))
        .filter_map(|p| Some((version(&p)?, p)))
        .max()
        .and_then(|(_, p)| open_db(&p));
    db.and_then(|db| query(&db).ok()).unwrap_or_default()
}

fn query(db: &Connection) -> rusqlite::Result<Vec<Session>> {
    let mut stmt = db.prepare("select * from threads")?;
    let rows = stmt.query_map([], |r| {
        // Columns come and go between versions, so missing ones are fine.
        let s = |k: &str| r.get::<_, Option<String>>(k).ok().flatten().filter(|s| !s.is_empty());
        let source = s("source").unwrap_or_default();
        let origin = s("thread_source").unwrap_or_default();
        // Helpers that Codex starts on its own are not worth listing.
        if source.contains("subagent") || matches!(&*origin, "subagent" | "guardian_review") {
            return Ok(None);
        }
        let title = ["name", "title", "first_user_message", "preview"]
            .iter()
            .find_map(|k| s(k).and_then(|t| clean_user(&t)));
        Ok(Some(Session {
            tool: Tool::Codex,
            id: r.get("id")?,
            title: title_from(&title.unwrap_or_default()),
            cwd: r.get::<_, String>("cwd")?.into(),
            started: r.get("created_at")?,
            updated: r.get("updated_at")?,
            branch: s("git_branch"),
            remote: s("git_origin_url"),
            automated: source == "exec",
            source: r.get::<_, String>("rollout_path")?.into(),
        }))
    })?;
    Ok(rows.flatten().flatten().collect())
}

pub fn transcript(file: &Path) -> Option<Vec<Entry>> {
    let data = std::fs::read(file).ok().or_else(|| {
        let mut packed = file.as_os_str().to_owned();
        packed.push(".zst");
        zstd::decode_all(std::fs::File::open(packed).ok()?).ok()
    })?;
    let mut t = Transcript::default();
    for v in json_lines(&data) {
        if v["type"] == "compacted" {
            t.push(Entry::Note("Context compacted".into()));
        }
        if v["type"] != "response_item" {
            continue;
        }
        let p = &v["payload"];
        let id = p["call_id"].as_str().unwrap_or("");
        let name = p["name"].as_str().unwrap_or("tool");
        match p["type"].as_str().unwrap_or("") {
            "message" => {
                for c in p["content"].as_array().into_iter().flatten() {
                    match p["role"].as_str() {
                        Some("user") => t.user(&text_of(c)),
                        Some("assistant") => t.assistant(&text_of(c)),
                        _ => {}
                    }
                }
            }
            "function_call" => t.call(id, name, &p["arguments"]),
            "custom_tool_call" => t.call(id, name, &p["input"]),
            "local_shell_call" => t.call(id, "shell", &p["action"]),
            "web_search_call" => t.call(id, "web search", &p["action"]),
            "function_call_output" | "custom_tool_call_output" => {
                t.result(id, &text_of(&p["output"]));
            }
            _ => {}
        }
    }
    Some(t.entries)
}
