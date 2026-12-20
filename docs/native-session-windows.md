# Native session windows

The macOS app owns one GUI host per installed executable and user home. Session windows keep their existing
profile directories and independent herdr-core connections. The default profile stays the native
default; opening a profile already in the registry focuses it. Older running GUI processes are
focused through their existing control sockets rather than adopted or terminated.

## Ownership

`session.rs` captures a session environment without switching process environment variables.
`spawn::command` configures child commands explicitly. Foreground futures enter their owner only
for each poll; background futures and threads capture that owner when scheduled. `Local` stores
UI state per profile and thread; `Shared` stores per-profile state shared across worker threads.

The small GPUI `WindowUpdateScope` hook selects ownership around whole window and entity updates,
including native widgets, timers and event listeners. Theme, keys and pixel scale follow that
scope. Binding selection is silent; only a configuration edit requests a redraw, so switching
contexts cannot create a global refresh loop. Native Option-key translation follows actual window activation. Every window owns an isolated JavaScript VM. Mod host callbacks retain
their loading session even when invoked after another window gains focus.

`AssetSource::cache_key` defaults to the previous behavior for other GPUI consumers. Herdr qualifies
embedded image/SVG identities before caching or background loading. Each opened window context
gets a fresh asset namespace; mod file invalidation uses the same qualified key. Outstanding loads
retain their original root. Shared bundled fonts remain an application resource.

Core update state, release-note presentation, placement and shared-storage writes are session-owned.
The app update checker visits live session contexts. Process-wide telemetry honors every session's
opt-out: opening an opted-in session cannot re-enable collection against another session's choice.

## Host protocol and compatibility

A private, user-owned directory under `/tmp` holds the short host socket and its lifetime lock.
Only the lock owner binds or removes the socket; competing launches forward requests. Readers
accept fragmented frames, and the launcher waits for an opening acknowledgment. Protocol
frames are bounded, and environment serialization preserves non-UTF-8 environment values.
`HERDR_APP_HOST_SOCKET` selects a separate endpoint for disposable tests.

Per-profile `herdr-app.sock` endpoints remain agent-compatible. On reopen, those endpoints route to
the new window receiver, and profile UI stores reload saved configuration. The native Dock menu
reads the host registry directly and needs no launcher or recent-history database.

The optional launcher probes native host support. Released apps that reject the capability flag
retain process-per-session behavior. Shared-host listing and stop use the native protocol; even
`--force` never signals a shared PID. A host that cannot be inspected blocks destructive session
operations. GUI-only close preserves core terminals; launcher stop also stops that session's core.
The macOS red button closes only its window, using the same save and plugin cleanup as an
explicit GUI-only close. Other session windows stay open. The closed session returns to the
Dock session list and can reopen with its core terminals intact. Save editor buffers before
closing; GUI plugin lifetime ends with the window. Hide Herdr still hides the entire app.

Terminal visibility epochs are local to the owning session window. Rendering another window
must not mark a visible terminal hidden: output notifications, incremental search, and selection
scrolling consult the owning window's epoch so typing echo can repaint immediately.

## Validation

Run `python3 scripts/test-session-scope.py` for the production build and focused state, callback,
asset, environment and socket tests. This does not open a GUI or start a core. The normal full
GUI/render suite remains a separate check. Live checks must use disposable HOME, app/core homes,
state directories and host socket; do not reopen or stop a person's working GUI/core for a test.

The macOS runtime check is explicit because it opens GUI windows:

```sh
python3 scripts/smoke-session-windows.py target/release/herdr-app ../herdr-gui/herdr-gui "$(command -v hc)"
```

It uses a disposable home, fake test bundle and isolated core namespaces. It checks two windows
under one PID, mod loading, per-session settings/spaces, bounded idle redraw, repeated close/reopen with the same shell
PIDs, and scoped launcher force-stop followed by live input/output in the surviving terminal.
It stops only its created GUI PID and core namespaces; private logs remain under `/tmp`.
