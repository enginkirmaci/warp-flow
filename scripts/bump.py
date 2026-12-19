#!/usr/bin/env python3
"""The bump gate's command: move PATCH once, validate it, commit it.

`bump` used to be a harness step whose session ran the version writer and then
committed by hand. The work is mechanical, so this script is the whole step: it
guards the tree, runs `scripts/version.py bump patch` and its `check`, and
commits the writer's staged files as one commit.

The gate runs from the repository root, on `main`, before the merge queue
starts. It never tags and never pushes: a release is a person's action.
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path
from typing import NoReturn

if sys.version_info < (3, 11):
    print("version: Python 3.11+ is required (tomllib)", file=sys.stderr)
    raise SystemExit(1)

import tomllib

ROOT = Path(__file__).resolve().parent.parent
VERSION_FILE = ROOT / "version.toml"
WRITER = ROOT / "scripts" / "version.py"
# The directories the version writer skips when it looks for manifests.
SKIP_DIRS = {".git", "target", "out", "dist", ".build", ".worktrees", ".scratch"}


def fail(message: str) -> NoReturn:
    raise SystemExit(f"bump: {message}")


def git(*args: str) -> str:
    """Run git from the repository root and return its stdout."""
    result = subprocess.run(
        ["git", *args], cwd=ROOT, text=True, capture_output=True
    )
    if result.returncode != 0:
        fail(f"git {' '.join(args)} failed: {result.stderr.strip()}")
    return result.stdout


def best_effort_git(*args: str) -> str | None:
    """Run git after the commit; a failure is not the gate's failure."""
    try:
        result = subprocess.run(
            ["git", *args], cwd=ROOT, text=True, capture_output=True
        )
    except OSError:
        return None
    if result.returncode != 0:
        return None
    return result.stdout.strip() or None


def run(command: list[str]) -> None:
    """Run a command from the root, forwarding its output; stop when it fails."""
    result = subprocess.run(command, cwd=ROOT)
    if result.returncode != 0:
        raise SystemExit(result.returncode)


def dirty_paths(status: str) -> list[str]:
    """The paths `git status --porcelain -z` reports, in its own order."""
    fields = [field for field in status.split("\0") if field]
    paths: list[str] = []
    index = 0
    while index < len(fields):
        field = fields[index]
        index += 1
        if len(field) < 4:
            continue
        paths.append(field[3:])
        code = field[:2]
        if "R" in code or "C" in code:
            # A rename or copy carries its source as a second field. A rename
            # also deletes its source, so that path is dirty too: a tracked
            # file moved out of the tree and into `.scratch/` must still
            # refuse the clean-tree rule. A copy leaves its source untouched.
            if index < len(fields):
                source = fields[index]
                index += 1
                if "R" in code:
                    paths.append(source)
    return paths


def is_engine_path(path: str) -> bool:
    """Whether a path lives under `.scratch/`, the issue area the engine writes.

    This mirrors `prepare::require_clean`/`is_engine_path`: a first component of
    exactly `.scratch`, including the collapsed untracked `?? .scratch/` entry.
    """
    return Path(path).parts[:1] == (".scratch",)


def require_root() -> None:
    top = Path(git("rev-parse", "--show-toplevel").strip()).resolve()
    if top != ROOT:
        fail(f"the bump runs from {ROOT}, but git's top level is {top}")


def require_main() -> None:
    branch = git("rev-parse", "--abbrev-ref", "HEAD").strip()
    if branch != "main":
        if branch == "HEAD":
            fail("HEAD is detached; the bump commits on main")
        fail(f"the bump commits on main, not {branch}")


def require_writer() -> None:
    if not WRITER.is_file():
        fail(f"{WRITER} is missing")


def require_clean() -> None:
    for path in dirty_paths(git("status", "--porcelain", "-z")):
        if not is_engine_path(path):
            fail(
                "the working tree has uncommitted changes outside `.scratch/`: "
                f"{path}; commit or stash them before the bump"
            )


def read_version() -> str:
    try:
        data = tomllib.loads(VERSION_FILE.read_text(encoding="utf-8"))
    except OSError as error:
        fail(f"cannot read {VERSION_FILE}: {error}")
    except tomllib.TOMLDecodeError as error:
        fail(f"{VERSION_FILE} does not parse: {error}")
    version = str(data.get("version", "")).strip()
    if not version:
        fail(f"{VERSION_FILE} has no version")
    return version


def writer_paths() -> list[str]:
    """The files the version writer owns, relative to the repository root."""
    manifests = sorted(
        path
        for path in ROOT.rglob("Cargo.toml")
        if not path.is_symlink()
        and SKIP_DIRS.isdisjoint(path.relative_to(ROOT).parts)
    )
    paths = [VERSION_FILE, ROOT / "Cargo.lock", *manifests]
    return [
        path.relative_to(ROOT).as_posix() for path in paths if path.is_file()
    ]


def main(argv: list[str]) -> int:
    if argv:
        fail("bump.py takes no arguments")

    require_root()
    require_main()
    require_writer()
    require_clean()

    old = read_version()
    run([sys.executable, str(WRITER), "bump", "patch"])
    run([sys.executable, str(WRITER), "check"])
    new = read_version()

    body = (
        "The run bumps PATCH once, before the merge queue lands a task, so the\n"
        "merged result carries the version it ships. The writer staged\n"
        "version.toml, the Cargo manifests and Cargo.lock; --no-verify is\n"
        "deliberate because .githooks/pre-commit would bump PATCH a second time."
    )
    # Commit only the files the writer owns. A path already staged in the
    # index (an issue folder's record, say) is not part of this gate's act,
    # and committing the whole index would put it under a version-bump
    # message.
    run(
        [
            "git",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--no-verify",
            "--only",
            "-m",
            f"build: bump to {new}",
            "-m",
            body,
            "--",
            *writer_paths(),
        ]
    )

    # The commit holds the bumped version; nothing after it may fail this
    # gate. `--no-verify` already ran; the summary is best effort.
    short = best_effort_git("rev-parse", "--short", "HEAD")
    line = f"bump: {old} -> {new}" + (f" ({short})" if short else "")
    try:
        os.write(1, f"{line}\n".encode())
    except OSError:
        pass
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
