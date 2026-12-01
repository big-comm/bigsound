// Exercise the production QML status reducer without requiring a Plasma session.
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { resolve } = require("node:path");
const { runInNewContext } = require("node:vm");
const { test } = require("node:test");

const source = readFileSync(resolve(__dirname,
  "br.com.biglinux.micnoise/contents/ui/main.qml"), "utf8");
const match = source.match(/function parseStatus\(stdout\) \{([\s\S]*?)\n    \}\n\n    Plasma5Support/);
assert.ok(match, "production status reducer must be found");
const attention = source.match(/readonly property bool needsAttention: (.*)\n/);
assert.ok(attention, "the warning's rule must be found");
function controller() {
  const state = {
    micEnabled: false, outputEnabled: false, audioAvailable: false,
    micFault: "", outputReady: false, actionError: "", statusError: "",
    i18nd: (_domain, message) => message,
  };
  runInNewContext(`this.parse = function(stdout) {${match[1]}\n}`, state);
  runInNewContext(`this.needsAttention = function() { return ${attention[1]} }`, state);
  return state;
}
test("a successful status read clears an obsolete query error", () => {
  const state = controller();
  state.parse("{broken");
  assert.ok(state.statusError.length > 0);
  state.parse(JSON.stringify({
    mic_enabled: true, output_enabled: false, audio_available: true,
    mic_running: true, output_running: false,
  }));
  assert.equal(state.statusError, "");
  assert.equal(state.micEnabled, true);
});
// Warn on a mark that keeps a filter out, never on a microphone with
// nothing to filter: none in use, a Bluetooth one, or every filter off.
test("the applet warns on a fault, not on nothing to filter", () => {
  const state = controller();
  const status = { mic_enabled: true, output_enabled: false, audio_available: true };
  state.parse(JSON.stringify({ ...status, mic_running: false, mic_fault: null }));
  assert.equal(state.needsAttention(), false);
  state.parse(JSON.stringify({ ...status, mic_running: false, mic_fault: "spa_aec_gtcrn" }));
  assert.equal(state.needsAttention(), true);
  state.parse(JSON.stringify({ ...status, mic_running: true }));
  assert.equal(state.needsAttention(), false);
});
// A status that cannot be read is a damaged settings file or the
// command failing, never a connection to check.
test("a status failure names no connection", () => {
  const state = controller();
  state.parse("{broken");
  assert.equal(state.audioAvailable, false);
  assert.doesNotMatch(state.statusError, /connection/);
});
// Exit 16 of `set`: the change is saved, and only the microphones do not
// follow it yet (EXIT_UNPUBLISHED in bigsound-core's microphone_chains.rs).
test("a saved change not yet followed is told apart", () => {
  const failed = source.match(/function failedAction\(code\) \{([\s\S]*?)\n    \}\n/);
  assert.ok(failed, "the failed action's words must be found");
  const state = { i18nd: (_domain, message) => message };
  runInNewContext(`this.failedAction = function(code) {${failed[1]}\n}`, state);
  assert.match(state.failedAction(16), /saved/);
  assert.doesNotMatch(state.failedAction(16), /could not be applied/);
  assert.match(state.failedAction(1), /could not be applied/);
});
test("a status refresh does not erase a distinct failed-action message", () => {
  const state = controller();
  state.actionError = "previous action failed";
  state.parse(JSON.stringify({ mic_enabled: false, output_enabled: false, audio_available: true }));
  assert.equal(state.actionError, "previous action failed");
  assert.equal(state.statusError, "");
});

// The settings watcher, run as the applet runs it, wakes for settings.json
// replaced through a temporary file and the lock touched, as every save does.
test("the settings watcher reports a save of settings.json", { timeout: 10000 }, async (t) => {
  const { spawn, spawnSync } = require("node:child_process");
  const { mkdtempSync, mkdirSync, writeFileSync, renameSync, rmSync } = require("node:fs");
  const { tmpdir } = require("node:os");
  if (spawnSync("sh", ["-c", "command -v inotifywait"]).status !== 0) {
    t.skip("inotifywait is not installed");
    return;
  }
  const watch = source.match(/readonly property string watchCommand: ("(?:[^"\\]|\\.)*")/);
  assert.ok(watch, "the watch command must be found");
  const command = JSON.parse(watch[1]).replace(/^sh -c '/, "").replace(/'$/, "");
  const config = mkdtempSync(resolve(process.env.TMPDIR || tmpdir(), "applet-watch-"));
  t.after(() => rmSync(config, { recursive: true, force: true }));
  const dir = resolve(config, "biglinux-microphone");
  mkdirSync(dir);
  const watcher = spawn("sh", ["-c", command], { env: { ...process.env, XDG_CONFIG_HOME: config } });
  t.after(() => watcher.kill());
  let printed = "";
  watcher.stdout.on("data", (chunk) => { printed += chunk; });
  const ended = new Promise((done) => watcher.on("exit", (code) => done(code)));
  await new Promise((done) => setTimeout(done, 500));
  writeFileSync(resolve(dir, "settings.lock"), "");
  writeFileSync(resolve(dir, "settings.tmp-1-0"), "{}");
  renameSync(resolve(dir, "settings.tmp-1-0"), resolve(dir, "settings.json"));
  let timer;
  const late = new Promise((done) => { timer = setTimeout(() => done("no event within 3 s"), 3000); });
  const code = await Promise.race([ended, late]);
  clearTimeout(timer);
  assert.equal(code, 0);
  assert.equal(printed.trim(), "settings.json");
});
