"""Offline release and MCP peer for the real-host plugin checks; no credentials or Runs."""
import hashlib
import json
import os
from pathlib import Path
import platform
import shlex
import shutil
import sys
import tarfile
import zipfile

VERSION = "1.2.3"
RELEASES = "https://github.com/lhj6102/artifactize/releases"


def shell(*args):
    return "#!/bin/sh\nexec " + shlex.join([Path(sys.executable).as_posix(), "-I", Path(__file__).resolve().as_posix(),
                                        *args]) + ' "$@"\n'


def executable(path, content):
    path.write_text(content, encoding="utf-8", newline="\n")
    path.chmod(0o755)


def release(directory, project, host):
    """Serve only the native public archive layout, with an incompatible CLI on PATH."""
    cpu = {"arm64": "aarch64", "amd64": "x86_64"}.get(platform.machine().lower(), platform.machine().lower())
    target = {"linux": "unknown-linux-musl", "darwin": "apple-darwin", "win32": "pc-windows-msvc"}[sys.platform]
    windows = os.name == "nt"
    prefix = "artifactize-runtime" if windows else "artifactize"
    name = f"{prefix}-v{VERSION}-{cpu}-{target}"
    directory.mkdir()
    package = directory / name
    package.mkdir()
    bindir = directory / "bin"
    bindir.mkdir()
    executable(bindir / "curl", shell("curl", directory.as_posix()))
    executable(bindir / "artifactize", "#!/bin/sh\nexit 2\n")
    for program in ["artifactize", "artifactize-tools"]:
        executable(package / (program + (".exe" if windows else "")),
                   shell(program, project.as_posix(), host))
    archive = directory / (name + (".zip" if windows else ".tar.gz"))
    if windows:
        with zipfile.ZipFile(archive, "w") as bundle:
            for path in package.iterdir():
                bundle.write(path, path.relative_to(directory))
    else:
        with tarfile.open(archive, "w:gz") as bundle:
            bundle.add(package, name)
    return archive


def checksum(archive, valid):
    digest = hashlib.sha256(archive.read_bytes()).hexdigest() if valid else "0" * 64
    Path(f"{archive}.sha256").write_bytes(f"{digest}  {archive.name}\n".encode())


def fetch(directory, args):
    url = args[-1]
    if url == f"{RELEASES}/latest":
        print(f"{RELEASES}/tag/v{VERSION}", end="")
    else:
        name = url.split("/")[-1]
        if url != f"{RELEASES}/download/v{VERSION}/{name}":
            sys.exit(f"Unexpected download: {url}")
        shutil.copyfile(Path(directory) / name, args[args.index("-o") + 1])


def runtime(command, project, host, args):
    if args == ["--version"]:
        print(command, VERSION)
        return
    if args == ["run", "show", "--help"]:
        print("verify_url")
        return
    project_args = ["--repo", project]
    if args == [*project_args, "verify", "--all", "--json"]:
        print(json.dumps({"run": "fixture"}))
        return
    if args != ([*project_args, "mcp"] if host == "claude" else ["mcp"]):
        sys.exit(f"Unexpected invocation: {args}")
    for line in sys.stdin:
        message = json.loads(line)
        if "id" not in message:
            continue
        method = message["method"]
        if method == "initialize":
            result = {"protocolVersion": message["params"]["protocolVersion"], "capabilities": {"tools": {}},
                      "serverInfo": {"name": "artifactize", "version": VERSION}}
        elif method == "tools/list":
            result = {"tools": [{"name": "verify", "description": "Plugin fixture",
                                 "inputSchema": {"type": "object", "properties": {}}}]}
        else:
            result = {}
        print(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}), flush=True)


if __name__ == "__main__":
    if sys.argv[1] == "curl":
        fetch(sys.argv[2], sys.argv[3:])
    else:
        runtime(*sys.argv[1:4], sys.argv[4:])
