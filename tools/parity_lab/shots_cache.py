"""Source keys for the shots cache: map a commit or the working tree to the sources that decide screenshots.

A commit and the dirty working tree it was made from share the same key when the client sources are
identical, so a capture taken from a verified dirty build can be reused as the next batch's baseline
without any extra build. Docs, tools and progress files are not part of the key.
"""

import hashlib
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# Everything the client binary embeds (include_bytes! of tray/badge icons included) or compiles from; other paths cannot change a screenshot.
SOURCE_PATHS = ("fluxer_client", "packages/markdown_parser/rust", "fluxer_app/src/features/i18n/locales", "fluxer_app/src/media/sounds",
               "fluxer_desktop/build_resources/icons-stable")


def _git(repo: Path, *args: str, env: dict | None = None, check: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(["git", *args], cwd=repo, env=env, capture_output=True, text=True,
                          encoding="utf-8", errors="replace", timeout=120, check=check)


def _key(repo: Path, tree_ish: str) -> str:
    parts = []
    for path in SOURCE_PATHS:
        found = _git(repo, "rev-parse", "--verify", "--quiet", f"{tree_ish}:{path}", check=False)
        parts.append(f"{path}={found.stdout.strip() if found.returncode == 0 else '-'}")
    return hashlib.sha256("\n".join(parts).encode()).hexdigest()[:24]


def commit_key(rev: str, repo: Path = ROOT) -> str:
    """Key of the client sources recorded in a commit."""
    return _key(repo, _git(repo, "rev-parse", "--verify", "--end-of-options", f"{rev}^{{commit}}").stdout.strip())


def worktree_key(repo: Path = ROOT) -> str:
    """Key of the client sources in the working tree (tracked changes and non-ignored new files)."""
    with tempfile.TemporaryDirectory() as folder:
        env = dict(os.environ, GIT_INDEX_FILE=str(Path(folder) / "index"))
        _git(repo, "read-tree", "HEAD", env=env)
        _git(repo, "add", "-A", "--", *SOURCE_PATHS, env=env)
        return _key(repo, _git(repo, "write-tree", env=env).stdout.strip())


def source_dir(cache: Path, key: str) -> Path:
    return cache / f"src-{key}"


def selftest() -> None:
    with tempfile.TemporaryDirectory() as folder:
        repo = Path(folder)

        def git(*args):
            _git(repo, "-c", "user.name=t", "-c", "user.email=t@t", *args)

        git("init", "-q")
        (repo / "fluxer_client").mkdir()
        (repo / "docs").mkdir()
        for path in SOURCE_PATHS[1:]:
            (repo / path).mkdir(parents=True)
            (repo / path / "keep.txt").write_text("x")
        (repo / "fluxer_client" / "a.rs").write_text("fn a() {}\n")
        (repo / "docs" / "d.md").write_text("one\n")
        git("add", "-A")
        git("commit", "-q", "-m", "base")
        base = commit_key("HEAD", repo)
        assert worktree_key(repo) == base
        (repo / "docs" / "d.md").write_text("two\n")
        assert worktree_key(repo) == base, "docs must not change the key"
        (repo / "fluxer_client" / "a.rs").write_text("fn a() { 1; }\n")
        dirty = worktree_key(repo)
        assert dirty != base
        (repo / "fluxer_client" / "new.rs").write_text("fn b() {}\n")
        assert worktree_key(repo) != dirty, "new untracked client file must change the key"
        before_commit = worktree_key(repo)
        git("add", "-A")
        git("commit", "-q", "-m", "change")
        assert commit_key("HEAD", repo) == before_commit == worktree_key(repo)
        assert commit_key("HEAD~1", repo) == base
    print("shots_cache selftest PASS")


if __name__ == "__main__":
    if "--selftest" in sys.argv:
        selftest()
    else:
        print(worktree_key())
