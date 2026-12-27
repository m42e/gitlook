"""Take the screenshots for the README, with invented repositories and sessions.

Usage: python3 scripts/screenshot.py (after `cargo build --release`, needs Chrome)
"""

import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
CHROME = os.environ.get("CHROME") or next(
    (
        c
        for c in (
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            shutil.which("google-chrome"),
            shutil.which("chromium"),
        )
        if c and os.path.exists(c)
    ),
    None,
)
PORT = 4798
DAY = 24 * 60
ME, SAM = ("Robin Example", "robin@example.org"), ("Sam Sample", "sam@example.org")

# Repository: commits as (minutes ago, author, subject), then changed files.
REPOS = {
    "weather-station": (
        [
            (25, ME, "Retry sensor readings after a timeout"),
            (70, ME, "Show the pressure trend of the last three hours"),
            (95, SAM, "Calibrate the humidity sensor on startup"),
            (DAY + 200, ME, "Store readings in SQLite"),
        ],
        [("src/display.rs", 8), ("docs/wiring.md", 12)],
    ),
    "recipe-box": (
        [
            (50, ME, "Scale ingredients to the number of servings"),
            (130, ME, "Import recipes from a web page"),
            (DAY + 90, ME, "Add a shopping list"),
            (DAY + 150, ME, "Group ingredients by aisle"),
        ],
        [],
    ),
    "tools/photo-sorter": (
        [
            (DAY + 60, ME, "Read the capture date from RAW files"),
            (DAY + 75, ME, "Skip files that are already sorted"),
        ],
        [("sorter.py", DAY + 30)],
    ),
    "garden-planner": ([(2 * DAY + 100, SAM, "Warn about late frost"), (2 * DAY + 160, ME, "Add crop rotation")], []),
    "tools/dotfiles": ([(4 * DAY, ME, "Use the same theme everywhere")], []),
    "chess-clock": ([(9 * DAY, ME, "Add increment per move")], []),
    "homepage": ([(16 * DAY, ME, "Write about the weather station")], []),
    "tide-table": ([(40 * DAY, ME, "Release 1.2.0")], []),
}
# Assistant, repository, minutes ago, title
SESSIONS = [
    ("claude", "weather-station", 15, "Fix flaky sensor timeouts"),
    ("codex", "weather-station", 80, "Draw a pressure trend arrow"),
    ("claude", "recipe-box", 45, "Scale recipes by servings"),
    ("copilot", "recipe-box", 120, "Parse recipes from schema.org markup"),
    ("codex", "tools/photo-sorter", DAY + 55, "Read EXIF data without extra tools"),
    ("claude", "garden-planner", 2 * DAY + 90, "Where to get frost forecasts"),
]
NOW = time.time()


def stamp(minutes):
    return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(NOW - minutes * 60))


def make_repos(projects, env):
    for name, (commits, changed) in REPOS.items():
        repo = projects / name
        repo.mkdir(parents=True)

        def git(*args, **extra):
            subprocess.run(["git", "-C", repo, *args], check=True, env={**env, **extra})

        git("init", "-q", "-b", "main")
        for file, _ in changed:
            (repo / file).parent.mkdir(exist_ok=True)
            (repo / file).write_text("first version\n")
        (repo / "README.md").write_text(f"# {name}\n")
        git("add", "-A")
        for minutes, (author, mail), subject in sorted(commits, key=lambda c: -c[0]):
            date = f"@{int(NOW - minutes * 60)} +0000"
            git(
                "commit", "-q", "--allow-empty", "-m", subject,
                GIT_AUTHOR_NAME=author, GIT_AUTHOR_EMAIL=mail, GIT_AUTHOR_DATE=date,
                GIT_COMMITTER_NAME=author, GIT_COMMITTER_EMAIL=mail, GIT_COMMITTER_DATE=date,
            )  # fmt: skip
        for file, minutes in changed:
            (repo / file).write_text("second version\n")
            os.utime(repo / file, (NOW - minutes * 60,) * 2)


def make_sessions(home, projects):
    codex = home / ".codex"
    codex.mkdir()
    db = sqlite3.connect(codex / "state_1.sqlite")
    db.execute(
        "create table threads (id, rollout_path, created_at integer, updated_at integer, source, cwd, title)"
    )
    for n, (tool, repo, minutes, title) in enumerate(SESSIONS):
        cwd, sid = str(projects / repo), f"demo-{n}"
        if tool == "claude":
            file = home / ".claude/projects" / repo.replace("/", "-") / f"{sid}.jsonl"
            file.parent.mkdir(parents=True, exist_ok=True)
            prompt = {"type": "user", "timestamp": stamp(minutes), "cwd": cwd, "message": {"content": title}}
            lines = [prompt, {"type": "ai-title", "aiTitle": title}]
            file.write_text("\n".join(json.dumps(x, separators=(",", ":")) for x in lines))
        elif tool == "codex":
            t = int(NOW - minutes * 60)
            db.execute("insert into threads values (?,?,?,?,?,?,?)", (sid, "none", t, t, "cli", cwd, title))
        else:
            folder = home / ".copilot/session-state" / sid
            folder.mkdir(parents=True)
            (folder / "events.jsonl").touch()
            (folder / "workspace.yaml").write_text(
                f"cwd: {cwd}\nname: {title}\ncreated_at: {stamp(minutes)}\nupdated_at: {stamp(minutes)}\n"
            )
    db.commit()
    db.close()


def shoot(work, theme):
    target = ROOT / "docs" / f"overview-{theme}.png"
    target.unlink(missing_ok=True)
    chrome = subprocess.Popen(
        [
            CHROME, "--headless=new", "--disable-gpu", "--hide-scrollbars", "--no-first-run",
            f"--user-data-dir={work / ('chrome-' + theme)}", "--window-size=1200,760",
            "--force-device-scale-factor=2",
            f"--blink-settings=preferredColorScheme={0 if theme == 'dark' else 1}",
            f"--screenshot={target}", f"http://127.0.0.1:{PORT}/",
        ],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )  # fmt: skip
    # Chrome sometimes keeps running after it is done.
    size = -1
    for _ in range(60):
        time.sleep(0.5)
        new = target.stat().st_size if target.exists() else 0
        if new and new == size:
            break
        size = new
    chrome.kill()
    chrome.wait()
    print(target.relative_to(ROOT), size)


def main():
    if not CHROME:
        raise SystemExit("Chrome not found, set CHROME to its path")
    work = pathlib.Path(tempfile.mkdtemp()).resolve()
    try:
        home, projects = work / "home", work / "projects"
        home.mkdir()
        (home / ".gitconfig").write_text(f"[user]\nname = {ME[0]}\nemail = {ME[1]}\n")
        # Nothing of the real user may end up in the picture.
        env = {"PATH": os.environ["PATH"], "HOME": str(home), "GIT_CONFIG_NOSYSTEM": "1"}
        make_repos(projects, env)
        make_sessions(home, projects)
        server = subprocess.Popen(
            [ROOT / "target/release/gitlook", "--port", str(PORT), projects], env=env
        )
        try:
            time.sleep(2)  # the state of the working trees is collected in the background
            for theme in ("light", "dark"):
                shoot(work, theme)
        finally:
            server.kill()
            server.wait()
    finally:
        shutil.rmtree(work, ignore_errors=True)


main()
