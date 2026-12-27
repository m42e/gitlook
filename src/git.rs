//! Thin wrappers around the `git` command line tool. Everything here only reads.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct Commit {
    pub sha: String,
    pub time: i64,
    pub author: String,
    pub email: String,
    pub subject: String,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    /// (two letter state, path)
    pub files: Vec<(String, String)>,
    /// Newest modification time among the changed files.
    pub latest: i64,
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: Option<u64>,
}

/// Absolute path without links. Avoids the `\\\\?\\` form on Windows, which git and
/// other tools do not understand.
pub fn canonical(p: &Path) -> std::io::Result<PathBuf> {
    dunce::canonicalize(p)
}

/// Path as text with `/` between the parts, also on Windows.
pub fn slashes(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) { s.replace('\\', "/") } else { s.into_owned() }
}

pub fn command(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=off"])
        .args(["-c", "log.showSignature=false", "-c", "color.ui=false"])
        .arg("-C")
        .arg(dir)
        // Never take locks, prompt, or download missing objects: we are only looking.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    c
}

pub fn bytes(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = command(dir).args(args).output().ok()?;
    out.status.success().then_some(out.stdout)
}

pub fn text(dir: &Path, args: &[&str]) -> Option<String> {
    bytes(dir, args).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Resolve a user supplied revision to a commit id.
pub fn resolve(dir: &Path, rev: &str) -> Option<String> {
    let spec = format!("{rev}^{{commit}}");
    let sha = text(dir, &["rev-parse", "--verify", "--quiet", "--end-of-options", &spec])?;
    let sha = sha.trim();
    (!sha.is_empty()).then(|| sha.to_string())
}

const LOG_FORMAT: &str = "--format=%H%x1f%ct%x1f%an%x1f%ae%x1f%s";

fn parse_log(out: &str) -> Vec<Commit> {
    out.lines()
        .filter_map(|l| {
            let mut p = l.splitn(5, '\x1f');
            Some(Commit {
                sha: p.next()?.to_string(),
                time: p.next()?.parse().ok()?,
                author: p.next()?.to_string(),
                email: p.next()?.to_string(),
                subject: p.next()?.to_string(),
            })
        })
        .collect()
}

/// Newest commits over all local branches (and a detached HEAD).
pub fn recent(dir: &Path, n: usize) -> Vec<Commit> {
    let n = format!("-n{n}");
    text(dir, &["log", "--branches", "HEAD", &n, LOG_FORMAT, "--"])
        .or_else(|| text(dir, &["log", "--branches", &n, LOG_FORMAT, "--"]))
        .map(|o| parse_log(&o))
        .unwrap_or_default()
}

pub fn log(dir: &Path, rev: &str, path: &str, skip: usize, n: usize) -> Vec<Commit> {
    let (skip, n) = (format!("--skip={skip}"), format!("-n{n}"));
    let mut args = vec!["log", &skip, &n, LOG_FORMAT, rev, "--"];
    if !path.is_empty() {
        args.push(path);
    }
    text(dir, &args).map(|o| parse_log(&o)).unwrap_or_default()
}

pub fn branch(dir: &Path) -> String {
    text(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .or_else(|| text(dir, &["rev-parse", "--short", "HEAD"]))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn refs(dir: &Path) -> Vec<String> {
    let args = [
        "for-each-ref",
        "--sort=-committerdate",
        "--count=200",
        "--format=%(refname:short)",
        "refs/heads",
        "refs/tags",
        "refs/remotes",
    ];
    text(dir, &args)
        .map(|o| o.lines().map(String::from).collect())
        .unwrap_or_default()
}

pub fn mtime(p: &Path) -> i64 {
    p.symlink_metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn status(dir: &Path) -> Option<Status> {
    let out = text(dir, &["status", "--porcelain=v2", "--branch", "-z"])?;
    let mut st = Status::default();
    let mut it = out.split('\0');
    while let Some(l) = it.next() {
        // Number of space separated fields in front of the path, by record type.
        let fields = match l.as_bytes().first() {
            Some(b'1') => 8,
            Some(b'2') => 9,
            Some(b'u') => 10,
            Some(b'?') => 1,
            Some(b'#') => {
                if let Some(ab) = l.strip_prefix("# branch.ab ") {
                    let mut n = ab.split(' ').map(|x| x[1..].parse().unwrap_or(0));
                    st.ahead = n.next().unwrap_or(0);
                    st.behind = n.next().unwrap_or(0);
                }
                continue;
            }
            _ => continue,
        };
        if fields == 9 {
            it.next(); // the original name of a rename
        }
        let Some(path) = l.splitn(fields + 1, ' ').nth(fields) else {
            continue;
        };
        let state = if fields == 1 { "??" } else { &l[2..4] };
        if st.files.len() < 500 {
            st.latest = st.latest.max(mtime(&dir.join(path)));
        }
        st.files.push((state.to_string(), path.to_string()));
    }
    Some(st)
}

fn sort_entries(mut v: Vec<Entry>) -> Vec<Entry> {
    v.sort_by_key(|e| (!e.is_dir, e.name.to_lowercase()));
    v
}

/// Files on disk below `path` that are tracked or untracked, but not ignored.
pub fn list_worktree(dir: &Path, path: &str) -> Option<Vec<Entry>> {
    let mut args = vec!["ls-files", "-z", "-co", "--exclude-standard", "--"];
    if !path.is_empty() {
        args.push(path);
    }
    let out = text(dir, &args)?;
    let prefix = if path.is_empty() { String::new() } else { format!("{path}/") };
    let mut names: BTreeMap<&str, bool> = BTreeMap::new();
    for f in out.split('\0') {
        let Some(rest) = f.strip_prefix(prefix.as_str()).filter(|r| !r.is_empty()) else {
            continue;
        };
        match rest.split_once('/') {
            Some((d, _)) => names.insert(d, true),
            None => names.insert(rest, false),
        };
    }
    let base = dir.join(path);
    let entries = names
        .into_iter()
        .filter_map(|(name, nested)| {
            // Tracked files that were deleted on disk drop out here.
            let meta = base.join(name).symlink_metadata().ok()?;
            let is_dir = nested || meta.is_dir();
            Some(Entry {
                name: name.to_string(),
                is_dir,
                size: (!is_dir).then_some(meta.len()),
            })
        })
        .collect();
    Some(sort_entries(entries))
}

pub fn list_tree(dir: &Path, sha: &str, path: &str) -> Option<Vec<Entry>> {
    let out = text(dir, &["ls-tree", "-z", "-l", &format!("{sha}:{path}")])?;
    let entries = out
        .split('\0')
        .filter_map(|l| {
            let (meta, name) = l.split_once('\t')?;
            let mut m = meta.split_whitespace().skip(1);
            let is_dir = m.next()? != "blob";
            let size = m.nth(1).and_then(|s| s.parse().ok());
            Some(Entry { name: name.to_string(), is_dir, size })
        })
        .collect();
    Some(sort_entries(entries))
}

/// The newest commit that touched each direct child of `path`. Gives up after a
/// moment on huge histories, leaving the remaining entries without a commit.
pub fn last_commits(dir: &Path, rev: &str, path: &str, names: &[Entry]) -> HashMap<String, Commit> {
    let mut found = HashMap::new();
    let mut cmd = command(dir);
    cmd.args(["log", "--no-renames", "--name-only"])
        .arg("--format=%x1e%H%x1f%ct%x1f%an%x1f%ae%x1f%s")
        .args([rev, "--"]);
    if !path.is_empty() {
        cmd.arg(path);
    }
    let Ok(mut child) = cmd.stdout(Stdio::piped()).spawn() else {
        return found;
    };
    let stdout = child.stdout.take().expect("stdout is piped");
    let (done, wait) = mpsc::channel::<()>();
    let killer = std::thread::spawn(move || {
        let _ = wait.recv_timeout(Duration::from_millis(1200));
        let _ = child.kill();
        let _ = child.wait();
    });

    let prefix = if path.is_empty() { String::new() } else { format!("{path}/") };
    let mut missing: std::collections::HashSet<&str> =
        names.iter().map(|e| e.name.as_str()).collect();
    let mut current: Option<Commit> = None;
    for line in BufReader::new(stdout).split(b'\n') {
        let Ok(line) = line else { break };
        let line = String::from_utf8_lossy(&line);
        if let Some(head) = line.strip_prefix('\x1e') {
            current = parse_log(head).pop();
        } else if let (Some(rest), Some(c)) = (line.strip_prefix(prefix.as_str()), &current) {
            let name = rest.split('/').next().unwrap_or(rest);
            if missing.remove(name) {
                found.insert(name.to_string(), c.clone());
            }
        }
        if missing.is_empty() {
            break;
        }
    }
    let _ = done.send(());
    let _ = killer.join();
    found
}

/// Map a repository relative path to a real file, refusing everything that is
/// outside of the working tree, inside `.git`, or ignored (think `.env`).
pub fn worktree_path(dir: &Path, rel: &str) -> Option<PathBuf> {
    let clean = |p: &Path| {
        p.components().all(|c| match c {
            Component::Normal(s) => !s.eq_ignore_ascii_case(".git"),
            _ => false,
        })
    };
    // On Windows `.git::$INDEX_ALLOCATION` is another name for `.git`.
    if !clean(Path::new(rel)) || (cfg!(windows) && rel.contains(':')) {
        return None;
    }
    let base = canonical(dir).ok()?;
    let full = canonical(&base.join(rel)).ok()?;
    let inside = full.strip_prefix(&base).ok()?;
    if !clean(inside) {
        return None;
    }
    // Check the link itself and what it points to; exit code 1 means "not ignored".
    let ignored = |p: &str| {
        !p.is_empty()
            && command(dir)
                // Not supported by this command; the prefix keeps `:(magic)` away.
                .env_remove("GIT_LITERAL_PATHSPECS")
                .args(["check-ignore", "-q", "--", &format!("./{p}")])
                .status()
                .map_or(true, |s| s.code() != Some(1))
    };
    if ignored(rel) || (inside != Path::new(rel) && ignored(&slashes(inside))) {
        return None;
    }
    Some(full)
}

pub fn blob_size(dir: &Path, sha: &str, path: &str) -> Option<u64> {
    text(dir, &["cat-file", "-s", &format!("{sha}:{path}")])?.trim().parse().ok()
}

pub fn blob(dir: &Path, sha: &str, path: &str) -> Option<Vec<u8>> {
    bytes(dir, &["cat-file", "blob", &format!("{sha}:{path}")])
}

pub struct CommitInfo {
    pub commit: Commit,
    pub parents: Vec<String>,
    pub message: String,
}

pub fn commit_info(dir: &Path, sha: &str) -> Option<CommitInfo> {
    let out = text(dir, &["show", "-s", "--format=%H%x1f%ct%x1f%an%x1f%ae%x1f%P%x1f%B", sha])?;
    let p: Vec<&str> = out.splitn(6, '\x1f').collect();
    let [sha, time, author, email, parents, message] = p[..] else {
        return None;
    };
    let message = message.trim();
    Some(CommitInfo {
        commit: Commit {
            sha: sha.into(),
            time: time.parse().ok()?,
            author: author.into(),
            email: email.into(),
            subject: message.lines().next().unwrap_or("").into(),
        },
        parents: parents.split_whitespace().map(String::from).collect(),
        message: message.lines().skip(1).collect::<Vec<_>>().join("\n").trim().into(),
    })
}

#[derive(Default)]
pub struct FileDiff {
    pub path: String,
    pub header: Vec<String>,
    pub lines: Vec<String>,
    pub added: usize,
    pub removed: usize,
}

const DIFF_ARGS: [&str; 5] =
    ["--no-ext-diff", "--no-textconv", "-M", "--src-prefix=a/", "--dst-prefix=b/"];

/// Files of a commit, and whether the diff was cut because it is too large.
pub fn commit_diff(dir: &Path, sha: &str) -> (Vec<FileDiff>, bool) {
    let mut args = vec!["show", "--format=", "-p", "-m", "--first-parent"];
    args.extend(DIFF_ARGS);
    args.push(sha);
    parse_diff(&bytes(dir, &args).unwrap_or_default())
}

pub fn worktree_diff(dir: &Path) -> (Vec<FileDiff>, bool) {
    let mut args = vec!["diff"];
    args.extend(DIFF_ARGS);
    args.push("HEAD");
    parse_diff(&bytes(dir, &args).unwrap_or_default())
}

fn parse_diff(raw: &[u8]) -> (Vec<FileDiff>, bool) {
    const MAX: usize = 1_500_000;
    let cut = raw.len() > MAX;
    let out = String::from_utf8_lossy(&raw[..raw.len().min(MAX)]);
    let mut files: Vec<FileDiff> = vec![];
    let mut in_hunk = false;
    for l in out.lines() {
        if let Some(names) = l.strip_prefix("diff --git ") {
            in_hunk = false;
            files.push(FileDiff {
                path: names.rsplit_once(" b/").map_or(names, |x| x.1).to_string(),
                ..Default::default()
            });
            continue;
        }
        let Some(f) = files.last_mut() else { continue };
        in_hunk |= l.starts_with("@@");
        if !in_hunk {
            let boring = ["index ", "--- ", "+++ "].iter().any(|p| l.starts_with(p));
            if !boring {
                f.header.push(l.to_string());
            }
            continue;
        }
        match l.as_bytes().first() {
            Some(b'+') => f.added += 1,
            Some(b'-') => f.removed += 1,
            _ => {}
        }
        f.lines.push(l.to_string());
    }
    (files, cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_is_split_into_files() {
        let raw = b"diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1 +1,2 @@\n-a\n+b\n+++ c\ndiff --git a/old b/new\nsimilarity index 100%\nrename from old\nrename to new\n";
        let (files, cut) = parse_diff(raw);
        assert!(!cut);
        assert_eq!(files.len(), 2);
        assert_eq!((files[0].added, files[0].removed), (2, 1));
        assert_eq!(files[1].path, "new");
        assert_eq!(files[1].header.len(), 3);
    }

    #[test]
    fn worktree_path_stays_inside() {
        let tmp = std::env::temp_dir().join(format!("gitlook-test-{}", std::process::id()));
        let repo = tmp.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(tmp.join("secret"), "s").unwrap();
        for (f, c) in [("ok", "o"), (".env", "e"), (".gitignore", ".env\n")] {
            std::fs::write(repo.join(f), c).unwrap();
        }
        assert!(command(&repo).args(["init", "-q"]).status().unwrap().success());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("../secret", repo.join("out")).unwrap();
            std::os::unix::fs::symlink(".env", repo.join("env-link")).unwrap();
        }
        assert!(worktree_path(&repo, "ok").is_some());
        for bad in ["../secret", "/etc/passwd", ".git/config", ".GIT/config", ".env", "out", "env-link"] {
            assert!(worktree_path(&repo, bad).is_none(), "{bad} must be refused");
        }
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
