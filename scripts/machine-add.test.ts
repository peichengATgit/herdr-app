import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";

const source = (await readFile(new URL("../defaults/mods/machine-add/main.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "").replace("export default class MachineAdd", "class MachineAdd");

function harness(defaultSession: string | null, responses: any[]) {
  const calls: string[][] = [], tasks: Promise<any>[] = [];
  let input = defaultSession ?? "";
  const globals = {
    View: class {}, shared: () => defaultSession,
    hc: async (args: string[]) => { calls.push(args); const response = responses.shift(); if (!response) throw new Error("unexpected call"); return response; },
    openOverlay() {}, props: () => ({}),
  };
  const MachineAdd = new Function(...Object.keys(globals), `${source}; return MachineAdd;`)(...Object.values(globals));
  const view = new MachineAdd();
  Object.assign(view, { state: {}, added: [], input: { set_value() {} }, remoteInput: { value: () => input } });
  view.refresh = async () => {};
  view.checkMac = async () => {};
  const cx = { notify() {}, spawn(fn: any) { tasks.push(fn(cx)); } };
  return { view, calls, cx, set: (value: string) => { input = value; }, drain: () => Promise.all(tasks) };
}
const listing = (machines: any[] = []) => ({ code: 0, stdout: JSON.stringify({ machines }) });
const ok = { code: 0, stdout: "{}" };
const login = { code: 1, stdout: JSON.stringify({ error: { kind: "login_needed", message: "login required" } }) };

test("new GUI connections use their isolated default; blank input keeps isolation", async () => {
  for (const input of ["gui_a", ""]) {
    const h = harness("gui_a", [listing(), ok]);
    h.set(input); h.view.add("server", h.cx); await h.drain();
    expect(h.calls[1]).toEqual(["machine", "add", "server", "--json", "--session", "gui_a"]);
  }
});

test("interactive setup keeps the original session selection even if the field changes", async () => {
  const h = harness("gui_a", [listing(), login, { code: 0, stdout: '{"address":"t1"}' }]);
  h.set("team"); h.view.add("server", h.cx); h.set("other"); await h.drain();
  expect(h.calls[1].slice(-2)).toEqual(["--session", "team"]);
  expect(h.calls[2].slice(-6)).toEqual(["hc", "machine", "add", "server", "--session", "team"]);
});

test("explicit default shares the server default; ordinary native windows keep their old default", async () => {
  const shared = harness("gui_a", [listing(), ok]);
  shared.set("default"); shared.view.add("server", shared.cx); await shared.drain();
  expect(shared.calls[1].slice(-2)).toEqual(["--session", "default"]);
  const plain = harness(null, [listing(), ok]);
  plain.view.add("server", plain.cx); await plain.drain();
  expect(plain.calls[1]).toEqual(["machine", "add", "server", "--json"]);
});

test("saved connections are preserved, including those learned after the dialog opened", async () => {
  const h = harness("gui_a", [listing([{ name: "server", session: null }])]);
  h.view.add("server", h.cx); await h.drain();
  expect(h.calls).toEqual([["machine", "ls", "--json"]]);
  h.view.add("server", h.cx); await h.drain();
  expect(h.calls).toHaveLength(1);
});

test("unreadable registry and invalid session names never start add or an interactive fallback", async () => {
  for (const response of [{ code: 1, stdout: "" }, { code: 0, stdout: "bad" }, { code: 0, stdout: '{}' }]) {
    const h = harness("gui_a", [response]);
    h.view.add("server", h.cx); await h.drain();
    expect(h.calls).toHaveLength(1);
    expect(h.view.state.server).toBeTruthy();
  }
  const h = harness("gui_a", []); h.set("bad/name"); h.view.add("server", h.cx); await h.drain();
  expect(h.calls).toEqual([]);
});
