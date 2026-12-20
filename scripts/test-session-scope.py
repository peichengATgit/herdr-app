#!/usr/bin/env python3
"""Build production dependencies and run session tests without starting a GUI.

Avoid enabling GPUI's render-test dependencies for tests of session state,
asset identities, asynchronous ownership and the local host protocol.
"""
from pathlib import Path
import json
import subprocess
import sys
import tempfile


def main():
    root = Path(__file__).resolve().parent.parent
    required = {"gpui", "gpui_shell", "serde", "serde_json", "anyhow", "async_channel"}
    if sys.platform == "darwin":
        required.add("libc")
    artifacts = {}
    build = subprocess.Popen(
        ["cargo", "build", "--release", "--locked", "--offline", "--message-format=json"],
        cwd=root, stdout=subprocess.PIPE, text=True,
    )
    assert build.stdout is not None
    for line in build.stdout:
        record = json.loads(line)
        if record.get("reason") == "compiler-message":
            rendered = record["message"].get("rendered")
            if rendered:
                sys.stderr.write(rendered)
        if record.get("reason") != "compiler-artifact":
            continue
        name = record["target"]["name"]
        if name not in required:
            continue
        rank = (record["profile"].get("opt_level") == "3", len(record.get("features", [])))
        for filename in record["filenames"]:
            if filename.endswith(".rlib") and (name not in artifacts or rank > artifacts[name][0]):
                artifacts[name] = (rank, filename)
    if build.wait():
        return build.returncode
    missing = required - artifacts.keys()
    if missing:
        raise RuntimeError(f"Missing production test dependencies: {sorted(missing)}")
    with tempfile.TemporaryDirectory(prefix="herdr-session-tests-") as directory:
        binary = Path(directory) / ("session-tests.exe" if sys.platform == "win32" else "session-tests")
        command = ["rustc", "--edition=2024", "--test", str(root / "tests/session_scope.rs"), "-o", str(binary)]
        for name, (_, filename) in sorted(artifacts.items()):
            command.extend(["--extern", f"{name}={filename}"])
        for directory in sorted({str(Path(value[1]).parent) for value in artifacts.values()}):
            command.extend(["-L", f"dependency={directory}"])
        subprocess.run(command, cwd=root, check=True)
        return subprocess.run([str(binary)], cwd=root).returncode


if __name__ == "__main__":
    sys.exit(main())
