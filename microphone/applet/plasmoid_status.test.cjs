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
function controller() {
  const state = {
    micEnabled: false, outputEnabled: false, audioAvailable: false,
    micReady: false, outputReady: false, actionError: "", statusError: "",
    i18nd: (_domain, message) => message,
  };
  runInNewContext(`this.parse = function(stdout) {${match[1]}\n}`, state);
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
  assert.equal(state.micReady, true);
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
  writeFileSync(resolve(dir, ".goutputstream-TEST"), "{}");
  renameSync(resolve(dir, ".goutputstream-TEST"), resolve(dir, "settings.json"));
  let timer;
  const late = new Promise((done) => { timer = setTimeout(() => done("no event within 3 s"), 3000); });
  const code = await Promise.race([ended, late]);
  clearTimeout(timer);
  assert.equal(code, 0);
  assert.equal(printed.trim(), "settings.json");
});
