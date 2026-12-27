//! OpenCode: one SQLite database for everything.

use std::path::Path;

use super::*;

fn db_path() -> PathBuf {
    dir_or("XDG_DATA_HOME", ".local/share").join("opencode/opencode.db")
}

pub fn list() -> Vec<Session> {
    let path = db_path();
    let query = |db: Connection| -> rusqlite::Result<Vec<Session>> {
        let mut stmt = db.prepare(
            "select id, title, directory, time_created / 1000, time_updated / 1000
             from session where parent_id is null",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Session {
                tool: Tool::OpenCode,
                id: r.get(0)?,
                title: title_from(&r.get::<_, String>(1)?),
                cwd: r.get::<_, String>(2)?.into(),
                started: r.get(3)?,
                updated: r.get(4)?,
                branch: None,
                remote: None,
                automated: false,
                source: path.clone(),
            })
        })?;
        Ok(rows.flatten().collect())
    };
    open_db(&path).and_then(|db| query(db).ok()).unwrap_or_default()
}

pub fn transcript(file: &Path, id: &str) -> Option<Vec<Entry>> {
    let db = open_db(file)?;
    let mut stmt = db
        .prepare(
            "select json_extract(m.data, '$.role'), p.data
             from message m join part p on p.message_id = m.id
             where m.session_id = ?1 order by m.time_created, m.id, p.id",
        )
        .ok()?;
    let rows = stmt
        .query_map([id], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?)))
        .ok()?;
    let mut t = Transcript::default();
    for (role, data) in rows.flatten() {
        let Ok(p) = serde_json::from_str::<Value>(&data) else { continue };
        match p["type"].as_str() {
            Some("text") if p["synthetic"] == true => {}
            Some("text") if role.as_deref() == Some("user") => t.user(&text_of(&p["text"])),
            Some("text") => t.assistant(&text_of(&p["text"])),
            Some("tool") => {
                let id = p["callID"].as_str().unwrap_or("");
                t.call(id, p["tool"].as_str().unwrap_or("tool"), &p["state"]["input"]);
                t.result(id, &text_of(&p["state"]["output"]));
            }
            _ => {}
        }
    }
    Some(t.entries)
}
