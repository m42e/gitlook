//! Finds repositories below the root and keeps a cached picture of them.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::git::{self, Commit, Status};
use crate::sessions::{self, Session};

/// Commits kept per repository for the activity overview.
pub const RECENT: usize = 200;
const REFRESH: Duration = Duration::from_secs(10);
const REFRESH_STATUS: Duration = Duration::from_secs(45);

pub struct Repo {
    /// Path relative to the root, `~` for the root itself.
    pub id: String,
    pub path: PathBuf,
    pub bare: bool,
    /// Id of the main repository if this is a linked worktree of it.
    pub worktree_of: Option<String>,
    pub branch: String,
    pub remote: Option<String>,
    pub commits: Vec<Commit>,
}

impl Repo {
    pub fn name(&self) -> String {
        if self.id != "~" {
            return self.id.clone();
        }
        self.path.file_name().map_or("/".into(), |n| n.to_string_lossy().into())
    }
}

pub struct Attached {
    pub session: Session,
    /// The (main) repository this session belongs to.
    pub repo: Option<String>,
    /// The worktree, if it ran in one that is below the root.
    pub worktree: Option<String>,
}

pub struct Snapshot {
    pub repos: Vec<Repo>,
    /// Newest first.
    pub sessions: Vec<Attached>,
    taken: Instant,
}

impl Snapshot {
    pub fn repo(&self, id: &str) -> Option<&Repo> {
        self.repos.iter().find(|r| r.id == id)
    }

    pub fn sessions_of<'a>(&'a self, repo: &'a Repo) -> impl Iterator<Item = &'a Session> {
        self.sessions
            .iter()
            .filter(|a| [&a.repo, &a.worktree].into_iter().flatten().any(|id| *id == repo.id))
            .map(|a| &a.session)
    }
}

pub struct App {
    pub root: PathBuf,
    pub depth: usize,
    pub with_sessions: bool,
    /// The user's own git identity, to only show authors that are someone else.
    pub me: (String, String),
    snapshot: RwLock<Option<Arc<Snapshot>>>,
    refreshing: Mutex<()>,
    status: RwLock<HashMap<PathBuf, Status>>,
    status_at: Mutex<Option<Instant>>,
    status_running: AtomicBool,
}

impl App {
    pub fn new(root: PathBuf, depth: usize, with_sessions: bool) -> Self {
        let config = |key| {
            git::text(&root, &["config", key]).map(|s| s.trim().to_string()).unwrap_or_default()
        };
        App {
            me: (config("user.name"), config("user.email")),
            root,
            depth,
            with_sessions,
            snapshot: RwLock::default(),
            refreshing: Mutex::default(),
            status: RwLock::default(),
            status_at: Mutex::default(),
            status_running: AtomicBool::new(false),
        }
    }

    /// The current picture; refreshed first when it is no longer fresh. If another
    /// request is already refreshing, the previous one is returned right away.
    pub fn snapshot(self: &Arc<Self>) -> Arc<Snapshot> {
        let old = self.snapshot.read().unwrap().clone();
        if let Some(s) = old.as_ref().filter(|s| s.taken.elapsed() < REFRESH) {
            return s.clone();
        }
        let guard = match (&old, self.refreshing.try_lock()) {
            (_, Ok(g)) => g,
            (Some(s), Err(_)) => return s.clone(),
            (None, Err(_)) => self.refreshing.lock().unwrap_or_else(|e| e.into_inner()),
        };
        if let Some(s) = self.snapshot.read().unwrap().as_ref()
            && s.taken.elapsed() < REFRESH
        {
            return s.clone();
        }
        let new = Arc::new(self.scan());
        *self.snapshot.write().unwrap() = Some(new.clone());
        drop(guard);
        self.refresh_status(new.clone());
        new
    }

    pub fn status(&self, repo: &Repo) -> Option<Status> {
        self.status.read().unwrap().get(&repo.path).cloned()
    }

    /// Working tree status right now, also updating the cache.
    pub fn fresh_status(&self, repo: &Repo) -> Status {
        if repo.bare {
            return Status::default();
        }
        let s = git::status(&repo.path).unwrap_or_default();
        self.status.write().unwrap().insert(repo.path.clone(), s.clone());
        s
    }

    /// `git status` has to look at every file, so it runs behind the scenes.
    fn refresh_status(self: &Arc<Self>, snap: Arc<Snapshot>) {
        let due = self.status_at.lock().unwrap().is_none_or(|t| t.elapsed() > REFRESH_STATUS);
        if !due || self.status_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let app = self.clone();
        std::thread::spawn(move || {
            parallel(&snap.repos, |r| {
                app.fresh_status(r);
            });
            *app.status_at.lock().unwrap() = Some(Instant::now());
            app.status_running.store(false, Ordering::SeqCst);
        });
    }

    fn scan(&self) -> Snapshot {
        let (mut repos, sessions) = std::thread::scope(|s| {
            let sessions = s.spawn(|| if self.with_sessions { sessions::list_all() } else { vec![] });
            let mut found = vec![];
            walk(&self.root, self.depth, &mut found);
            let repos = parallel(&found, |f| self.load(f));
            (repos, sessions.join().unwrap_or_default())
        });

        // Link worktrees to their main repository, if that one is also below the root.
        let mains: HashMap<PathBuf, String> = repos
            .iter()
            .filter(|(_, main)| main.is_none())
            .map(|(r, _)| (r.path.clone(), r.id.clone()))
            .collect();
        for (r, main) in &mut repos {
            r.worktree_of = main.as_ref().and_then(|m| mains.get(m).cloned());
        }
        let mut repos: Vec<Repo> = repos.into_iter().map(|(r, _)| r).collect();
        repos.sort_by(|a, b| a.id.cmp(&b.id));

        let sessions = self.attach(&repos, sessions);
        Snapshot { repos, sessions, taken: Instant::now() }
    }

    fn load(&self, f: &Found) -> (Repo, Option<PathBuf>) {
        let id = match f.path.strip_prefix(&self.root) {
            Ok(p) if !p.as_os_str().is_empty() => p.to_string_lossy().into_owned(),
            _ => "~".to_string(),
        };
        let repo = Repo {
            id,
            bare: f.bare,
            worktree_of: None,
            branch: git::branch(&f.path),
            remote: git::text(&f.path, &["config", "--get", "remote.origin.url"])
                .map(|s| s.trim().to_string()),
            // The commits of a worktree are already part of its main repository.
            commits: git::recent(&f.path, RECENT),
            path: f.path.clone(),
        };
        (repo, f.main.clone())
    }

    fn attach(&self, repos: &[Repo], sessions: Vec<Session>) -> Vec<Attached> {
        // Every directory that belongs to a repository, including linked worktrees
        // which live somewhere else (Codex keeps those in ~/.codex/worktrees).
        let mut dirs: HashMap<PathBuf, &Repo> = HashMap::new();
        for r in repos.iter().filter(|r| r.worktree_of.is_none()) {
            let git_dir = if r.bare { r.path.clone() } else { r.path.join(".git") };
            for e in std::fs::read_dir(git_dir.join("worktrees")).into_iter().flatten().flatten() {
                if let Ok(p) = std::fs::read_to_string(e.path().join("gitdir"))
                    && let Some(p) = Path::new(p.trim()).parent()
                {
                    dirs.insert(p.to_path_buf(), r);
                }
            }
        }
        dirs.extend(repos.iter().map(|r| (r.path.clone(), r)));
        let remotes: HashMap<String, &Repo> = repos
            .iter()
            .filter(|r| r.worktree_of.is_none())
            .filter_map(|r| Some((normalize_remote(r.remote.as_ref()?), r)))
            .collect();

        let mut real: HashMap<PathBuf, PathBuf> = HashMap::new();
        let mut out: Vec<Attached> = sessions
            .into_iter()
            .filter_map(|session| {
                let cwd = real
                    .entry(session.cwd.clone())
                    .or_insert_with_key(|p| p.canonicalize().unwrap_or_else(|_| p.clone()));
                let hit = cwd.ancestors().find_map(|a| dirs.get(a)).copied().or_else(|| {
                    // The directory is gone; the remote may still tell the repository.
                    remotes.get(&normalize_remote(session.remote.as_ref()?)).copied()
                });
                if hit.is_none() && !cwd.starts_with(&self.root) {
                    return None;
                }
                let main = hit.map(|r| r.worktree_of.clone().unwrap_or_else(|| r.id.clone()));
                let worktree = hit.filter(|r| r.worktree_of.is_some()).map(|r| r.id.clone());
                Some(Attached { session, repo: main, worktree })
            })
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.session.updated));
        out
    }
}

/// `git@host:me/x.git` and `https://host/me/x` are the same thing.
fn normalize_remote(url: &str) -> String {
    let u = url.trim().trim_end_matches('/').trim_end_matches(".git");
    let u = u.split_once("://").map_or(u, |x| x.1);
    let u = u.rsplit_once('@').map_or(u, |x| x.1);
    u.replacen(':', "/", 1).to_lowercase()
}

struct Found {
    path: PathBuf,
    bare: bool,
    /// Main repository if this is a linked worktree.
    main: Option<PathBuf>,
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<Found>) {
    const SKIP: [&str; 9] = [
        "node_modules", "target", "venv", "vendor", "Pods", "build", "dist", "__pycache__",
        "DerivedData",
    ];
    let dot_git = dir.join(".git");
    if dot_git.is_dir() {
        out.push(Found { path: dir.into(), bare: false, main: None });
    } else if let Ok(link) = std::fs::read_to_string(&dot_git) {
        let git_dir = dir.join(link.trim().trim_start_matches("gitdir:").trim());
        let git_dir = git_dir.canonicalize().unwrap_or(git_dir);
        let git_dir = git_dir.to_string_lossy();
        if let Some((main, _)) = git_dir.rsplit_once("/worktrees/") {
            let main = main.strip_suffix("/.git").unwrap_or(main);
            out.push(Found { path: dir.into(), bare: false, main: Some(main.into()) });
        } else if !git_dir.contains("/modules/") {
            out.push(Found { path: dir.into(), bare: false, main: None });
        }
    } else if dir.join("HEAD").is_file() && dir.join("objects").is_dir() && dir.join("refs").is_dir() {
        out.push(Found { path: dir.into(), bare: true, main: None });
        return;
    }
    if depth == 0 {
        return;
    }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        // file_type() does not follow symlinks, so there are no loops.
        if e.file_type().is_ok_and(|t| t.is_dir())
            && !name.starts_with('.')
            && !SKIP.contains(&name.as_ref())
        {
            walk(&e.path(), depth - 1, out);
        }
    }
}

/// Run `f` over all items on several threads, keeping the order.
pub fn parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(16);
    let mut all: Vec<(usize, R)> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads.min(items.len()))
            .map(|_| {
                s.spawn(|| {
                    let mut mine = vec![];
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { return mine };
                        mine.push((i, f(item)));
                    }
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    });
    all.sort_by_key(|x| x.0);
    all.into_iter().map(|x| x.1).collect()
}

/// Repositories that have the given names, used to link nested ones.
pub fn ids(snap: &Snapshot) -> HashSet<&str> {
    snap.repos.iter().map(|r| r.id.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_compare_equal() {
        let a = normalize_remote("git@gitea.example.org:me/Thing.git");
        assert_eq!(a, normalize_remote("https://user:pw@gitea.example.org/me/thing"));
        assert_eq!(a, normalize_remote("ssh://git@gitea.example.org/me/thing.git/"));
    }

    #[test]
    fn parallel_keeps_order() {
        let v: Vec<usize> = (0..500).collect();
        assert_eq!(parallel(&v, |x| x * 2), v.iter().map(|x| x * 2).collect::<Vec<_>>());
    }
}
