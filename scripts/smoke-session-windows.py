"""macOS smoke test: opens disposable GUI windows and isolated core sessions.

All homes, state and sockets are temporary. Only the created GUI PID and core
namespaces are stopped. Private logs remain under /tmp for inspection.
"""
from pathlib import Path
import argparse
import json
import os
import shlex
import subprocess
import sys
import tempfile
import time
import uuid

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("binary", help="built native herdr-app executable")
parser.add_argument("launcher", help="herdr-gui launcher source")
parser.add_argument("core", help="installed hc executable")
args = parser.parse_args()
if sys.platform != "darwin":
    parser.error("this GUI smoke test is for macOS")
binary = Path(args.binary).resolve()
launcher = Path(args.launcher).resolve()
core = Path(args.core).resolve()
for executable in [binary, core]:
    if not executable.is_file() or not os.access(executable, os.X_OK):
        parser.error(f"not an executable: {executable}")
if not launcher.is_file():
    parser.error(f"launcher source not found: {launcher}")
root = Path(tempfile.mkdtemp(prefix="herdr-gui-smoke-", dir="/tmp"))
home = root / "home"
config = home / ".config"
name_a, name_b = ("smoke_a_" + uuid.uuid4().hex[:6], "smoke_b_" + uuid.uuid4().hex[:6])
bundle = home / "Applications/Herdr.app"
app_binary = bundle / "Contents/MacOS/Herdr"
app_binary.parent.mkdir(parents=True)
app_binary.symlink_to(binary)
for path in [home, config, root / "tmp", root / "tmpbase", root / "runtime", root / "work-a", root / "work-b"]:
    path.mkdir(parents=True, exist_ok=True)
    path.chmod(0o700)
env = {key: value for key, value in os.environ.items() if not key.startswith(("HERDR", "HC_"))}
env.update({"HOME": str(home), "SHELL": "/bin/sh", "TMPDIR": str(root / "tmp") + "/",
            "XDG_CONFIG_HOME": str(config), "XDG_STATE_HOME": str(home / ".local/state"),
            "XDG_CACHE_HOME": str(home / ".cache"), "XDG_RUNTIME_DIR": str(root / "runtime"),
            "HERDR_APP_HOST_SOCKET": str(root / "host/control.sock"), "HERDR_TELEMETRY": "0",
            "HERDR_APP_NO_SOUND": "1", "HERDR_CORE_DIRS": str(core.parent),
            "HERDR_APP_BENCH": str(root / "frames.jsonl"),
            "PATH": str(core.parent) + os.pathsep + env.get("PATH", ""),
            "TEST_BUNDLE": str(bundle), "TEST_TMP_BASE": str(root / "tmpbase")})

def context(name):
    result = env.copy()
    result.update({"HERDR_APP_HOME": str(config / f"herdr-app-{name}"),
                   "HERDR_HOME": str(config / f"herdr-core-{name}"),
                   "HC_SESSION": name, "HERDR_SESSION": name})
    return result

for name, zoom in [(name_a, 0.9), (name_b, 1.3)]:
    app = Path(context(name)["HERDR_APP_HOME"])
    app.mkdir()
    (app / "settings.json").write_text(json.dumps({"zoom": zoom, "core": str(core), "telemetry": False}))
    (app / "shared.json").write_text(json.dumps({"frame.welcomed": "finished"}))

driver = root / "launcher-driver.py"
driver.write_text('''from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
from pathlib import Path
import os, sys
source = sys.argv[1]
sys.argv = [source] + sys.argv[2:]
loader = SourceFileLoader("smoke_gui", source)
module = module_from_spec(spec_from_loader("smoke_gui", loader))
sys.modules["smoke_gui"] = module
loader.exec_module(module)
module.HERDR_APP_PATHS = (Path(os.environ["TEST_BUNDLE"]),)
module.TMP_BASE = Path(os.environ["TEST_TMP_BASE"])
original_popen = module.subprocess.Popen
def diagnostic_popen(*args, **kwargs):
    if args and args[0] == [str(module.HERDR_BIN)]:
        kwargs["stderr"] = open(Path(os.environ["TEST_TMP_BASE"]).parent / "forwarder.log", "a")
    return original_popen(*args, **kwargs)
module.subprocess.Popen = diagnostic_popen
module.main()
''')

log = open(root / "app.log", "w")
app = subprocess.Popen([str(app_binary)], env=context(name_a), cwd=root, stdout=log, stderr=log)


def cli(args, name=name_a, timeout=10):
    result = subprocess.run([str(app_binary), *args], env=context(name), cwd=root,
                            text=True, capture_output=True, timeout=timeout)
    if result.returncode:
        raise RuntimeError(f"CLI {args[0]} failed: {result.stderr.strip()} {result.stdout.strip()}")
    return json.loads(result.stdout) if result.stdout.strip() else None


def wrapper(args):
    result = subprocess.run([sys.executable, str(driver), str(launcher), *args], env=env,
                            cwd=root, text=True, capture_output=True, timeout=60)
    with (root / "launcher.log").open("a") as output:
        output.write(result.stdout + result.stderr)
    if result.returncode:
        raise RuntimeError(f"Launcher {args[0]} failed: {result.stderr.strip()}")
    return result.stdout


def core_command(args, name, parse=True):
    result = subprocess.run([str(core), *args], env=context(name), cwd=root,
                            text=True, capture_output=True, timeout=10)
    if result.returncode:
        raise RuntimeError(f"Core {args[0]} failed: {result.stderr.strip()}")
    return json.loads(result.stdout) if parse else result.stdout


def pids(value):
    found = set()
    if isinstance(value, dict):
        if type(value.get("pid")) is int:
            found.add(value["pid"])
        for child in value.values():
            found.update(pids(child))
    elif isinstance(value, list):
        for child in value:
            found.update(pids(child))
    return found


def until(check, label, timeout=20):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        if app.poll() is not None:
            raise RuntimeError(f"scratch GUI exited ({app.returncode}); see app.log")
        try:
            value = check()
            if value:
                return value
        except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired) as error:
            last = error
        time.sleep(0.15)
    raise RuntimeError(f"Timed out: {label}; last error: {last}")


def names(value):
    return {space.get("name") for space in value.get("spaces", [])}


def terminals(value):
    found = set()
    if isinstance(value, dict):
        if isinstance(value.get("terminal"), str):
            found.add(value["terminal"])
        for child in value.values():
            found.update(terminals(child))
    elif isinstance(value, list):
        for child in value:
            found.update(terminals(child))
    return found

try:
    until(lambda: cli(["status"], timeout=2).get("zoom") == 0.9, "first window")
    cli(["do", "space.new", json.dumps({"name": "Only A", "folder": str(root / "work-a")})])
    until(lambda: "Only A" in names(cli(["ls"])), "first session space")
    wrapper(["launch", name_b, "--space-name", "Only B", "--cwd", str(root / "work-b")])
    until(lambda: cli(["status"], name_b, timeout=2).get("zoom") == 1.3, "second window")
    until(lambda: "Only B" in names(cli(["ls"], name_b)), "second session space")
    # The launcher writes its custom header mod after the native window opens;
    # wait for the file watcher to load it before checking the settled state.
    until(lambda: cli(["status"])["errors"] == [], "first window mods ready")
    until(lambda: cli(["status"], name_b)["errors"] == [], "second window mods ready")
    snapshot = cli(["--session-windows"])
    (root / "windows.json").write_text(json.dumps(snapshot, indent=2))
    assert {window["session"] for window in snapshot["windows"]} == {name_a, name_b}, snapshot
    assert {window["pid"] for window in snapshot["windows"]} == {app.pid}, snapshot
    assert not {name_a, name_b}.intersection(snapshot["sessions"]), "open sessions leaked into the saved-session section"
    a_world, b_world = cli(["ls"]), cli(["ls"], name_b)
    assert "Only B" not in names(a_world) and "Only A" not in names(b_world)
    a_terminal = sorted(terminals(a_world))[0]
    b_terminals = terminals(b_world)
    assert b_terminals, "second session should have a live terminal"
    b_terminal = sorted(b_terminals)[0]
    a_pids = until(lambda: pids(core_command(["get", a_terminal, "--json"], name_a)), "first shell PID")
    b_pids = until(lambda: pids(core_command(["get", b_terminal, "--json"], name_b)), "second shell PID")
    assert a_pids and b_pids, "core should report the test shell PIDs"
    assert cli(["status"])["zoom"] == 0.9
    wrapper(["launch", name_a])
    assert len(cli(["--session-windows"])["windows"]) == 2
    # Let startup work settle with both windows open. A context switch must
    # not continually refresh every window through the global keymap API.
    time.sleep(4.2)
    samples = []
    for line in (root / "frames.jsonl").read_text().splitlines():
        try:
            samples.append(json.loads(line))
        except json.JSONDecodeError:
            pass  # the logger may be partway through its last line
    idle_frames = [sample["window"] for sample in samples[-2:]]
    assert len(idle_frames) == 2 and min(idle_frames) <= 25, f"continuous idle redraw: {idle_frames}"
    for desired_zoom in [1.1, 1.2]:
        if desired_zoom == 1.1:
            cli(["do", "window.close"], name_b)
        else:
            cli(["--close-session", name_b, "--home", context(name_b)["HERDR_APP_HOME"]])
        closed_snapshot = cli(["--session-windows"])
        assert [w["session"] for w in closed_snapshot["windows"]] == [name_a]
        assert name_b in closed_snapshot["sessions"] and name_a not in closed_snapshot["sessions"]
        settings = Path(context(name_b)["HERDR_APP_HOME"]) / "settings.json"
        data = json.loads(settings.read_text())
        data["zoom"] = desired_zoom
        settings.write_text(json.dumps(data))
        wrapper(["launch", name_b])
        until(lambda: cli(["status"], name_b, timeout=2).get("zoom") == desired_zoom, "reopened settings")
        until(lambda: "Only B" in names(cli(["ls"], name_b)), "restored backend space")
        assert b_terminals <= terminals(cli(["ls"], name_b)), "closing only the GUI must preserve core terminals"
        assert cli(["status"])["zoom"] == 0.9
        assert pids(core_command(["get", b_terminal, "--json"], name_b)) == b_pids, "GUI reopen replaced the live shell process"
    wrapper(["session", "stop", name_b, "--force"])
    assert app.poll() is None, "per-session stop killed shared GUI"
    assert [w["session"] for w in cli(["--session-windows"])["windows"]] == [name_a]
    assert "Only A" in names(cli(["ls"]))
    assert pids(core_command(["get", a_terminal, "--json"], name_a)) == a_pids, "stopping the other session replaced the first shell"
    probe = root / "alive-after-stop"
    command = "printf alive > " + shlex.quote(str(probe))
    core_command(["send", "--force", a_terminal, command], name_a, parse=False)
    until(lambda: probe.exists() and probe.read_text().strip() == "alive", "remaining terminal input/output")
    # Closing the last GUI window keeps the host and core available for reopening.
    cli(["do", "window.close"])
    until(lambda: cli(["--session-windows"])["windows"] == [], "last GUI window closed")
    assert app.poll() is None, "closing the last window must leave the macOS host running"
    assert pids(core_command(["get", a_terminal, "--json"], name_a)) == a_pids
    wrapper(["launch", name_a])
    until(lambda: "Only A" in names(cli(["ls"])), "reopened last window")
    assert pids(core_command(["get", a_terminal, "--json"], name_a)) == a_pids
    (root / "results.json").write_text(json.dumps({"passed": True, "gui_pid": app.pid,
        "sessions": [name_a, name_b], "idle_frames_per_second": idle_frames, "first_shell_pids": sorted(a_pids), "restored_shell_pids": sorted(b_pids)}, indent=2))
    assert " ERROR " not in (root / "app.log").read_text(), "runtime errors in app.log"
    print("PASS: one GUI PID / two windows; isolated spaces and zoom; focus deduplication; GUI-only close/reopen preserves terminals; wrapper force-stop preserves the other window; last-window close/reopen preserves the host and shell.")
    print(f"Disposable test logs: {root}")
finally:
    # Only the PID and core namespaces created above are stopped. Never use
    # process-name matching or the person's real home/configuration.
    if app.poll() is None:
        try:
            cli(["do", "app.quit"], timeout=3)
            app.wait(timeout=5)
        except Exception:
            app.terminate()
            try:
                app.wait(timeout=5)
            except subprocess.TimeoutExpired:
                app.kill()
                app.wait(timeout=3)
    for name in [name_a, name_b]:
        try:
            subprocess.run([str(core), "server", "stop"], env=context(name), cwd=root,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
        except (OSError, subprocess.TimeoutExpired):
            pass
    log.close()
