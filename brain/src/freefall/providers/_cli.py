"""Finding and running the user's own signed-in command line tools (Codex, Claude Code).

Freefall never installs or downloads them and never reads their credentials.
It runs the one it found by absolute path, with a trimmed environment that
holds no API keys.
"""
from __future__ import annotations

import atexit
import os
import subprocess
from glob import glob
from pathlib import Path

_TRUSTED_GIDS = {0}
_SYSTEM_PATH = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"]
_ENV_KEEP = {"HOME", "USER", "LOGNAME", "SHELL", "TMPDIR", "LANG", "TERM", "SSL_CERT_FILE", "SSL_CERT_DIR",
             "HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY", "ALL_PROXY", "https_proxy", "http_proxy", "no_proxy",
             "all_proxy", "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"}


def candidate_dirs(home: Path) -> list[str]:
    """Where these tools usually live. Searched before PATH, so an earlier PATH
    folder cannot shadow a normal install."""
    dirs = [str(home / ".local/bin"), "/usr/local/bin", str(home / ".npm-global/bin"),
            str(home / ".bun/bin"), str(home / ".volta/bin"), str(home / ".cargo/bin"), "/home/linuxbrew/.linuxbrew/bin"]
    dirs += sorted(glob(str(home / ".nvm/versions/node/*/bin")), reverse=True)
    dirs += sorted(glob(str(home / ".local/share/mise/installs/node/*/bin")), reverse=True)
    return dirs


def safe_owner(path: Path) -> bool:
    """Owned by root or this user, and not writable by anyone else. A group
    write bit is fine on the user's own private group (the common Linux umask)."""
    try:
        st = path.stat()
    except OSError:
        return False
    if st.st_uid not in (0, os.getuid()) or st.st_mode & 0o002:
        return False
    if not st.st_mode & 0o020 or st.st_gid in _TRUSTED_GIDS:
        return True
    return st.st_gid == os.getgid() and _private_group(st.st_gid)


def _private_group(gid: int) -> bool:
    import grp
    import pwd

    try:
        me = pwd.getpwuid(os.getuid()).pw_name
        group = grp.getgrgid(gid)
    except KeyError:
        return False
    return group.gr_name == me and set(group.gr_mem) <= {me}


def trusted_executable(path: str | Path) -> str | None:
    """`path` itself (absolute, unresolved) when nobody but root or this user
    can replace it: the file, its folder, and what a symlink points to."""
    p = Path(path)
    if not p.is_absolute():
        return None
    try:
        real = p.resolve(strict=True)
    except (OSError, RuntimeError):
        return None
    if not real.is_file() or not os.access(real, os.X_OK):
        return None
    return str(p) if all(safe_owner(x) for x in {p.parent, real, real.parent}) else None


def _path_dirs(env: dict[str, str]) -> list[str]:
    """PATH folders that may be searched: absolute only, never the current folder."""
    try:
        cwd = os.path.realpath(os.getcwd())
    except OSError:
        cwd = None
    return [e for e in env.get("PATH", "").split(os.pathsep)
            if e and os.path.isabs(e) and os.path.realpath(e) != cwd]


def find_cli(name: str, explicit: str = "", env: dict[str, str] | None = None, home: Path | None = None) -> str | None:
    """Absolute path to a trusted `name`, or None. An explicit path must be
    absolute and trusted, and then nothing else is tried."""
    env = os.environ if env is None else env
    if explicit.strip():
        p = os.path.expanduser(explicit.strip())
        return trusted_executable(p) if os.path.isabs(p) else None
    seen: set[str] = set()
    for folder in [*candidate_dirs(home or Path.home()), *_path_dirs(env)]:
        if folder in seen or not safe_owner(Path(folder)):
            continue
        seen.add(folder)
        if found := trusted_executable(os.path.join(folder, name)):
            return found
    return None


def child_env(exe: str, keep: set[str] = frozenset(), env: dict[str, str] | None = None,
              home: Path | None = None) -> dict[str, str]:
    """What the tool needs to run and reach the network, and nothing else: no
    API keys. PATH holds only trusted folders."""
    env = os.environ if env is None else env
    out = {k: v for k, v in env.items() if k in _ENV_KEEP or k in keep or k.startswith("LC_")}
    folders = [os.path.dirname(exe), os.path.dirname(os.path.realpath(exe)),
               *candidate_dirs(home or Path.home()), *_SYSTEM_PATH]
    path: list[str] = []
    for f in folders:
        if f not in path and os.path.isdir(f) and safe_owner(Path(f)):
            path.append(f)
    out["PATH"] = os.pathsep.join(path)
    return out


def run_cli(argv: list[str], keep: set[str] = frozenset(), timeout: float = 15) -> subprocess.CompletedProcess | None:
    """Run one short command, with the home folder as working folder (no
    project config from wherever the brain was started)."""
    try:
        return subprocess.run(argv, capture_output=True, text=True, timeout=timeout, stdin=subprocess.DEVNULL,
                              env=child_env(argv[0], keep), cwd=str(Path.home()))
    except (OSError, subprocess.SubprocessError):
        return None


LIVE_PIDS: set[int] = set()


@atexit.register
def _kill_leftovers() -> None:
    for pid in list(LIVE_PIDS):
        try:
            os.kill(pid, 15)
        except OSError:
            pass
