import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const script = readFileSync(new URL("./settings-shortcut.js", import.meta.url), "utf8");

test("only Ctrl+, opens settings and holding it does not repeat", () => {
  const calls = [];
  const window = new EventTarget();
  window.top = window;
  window.__TAURI__ = { core: { invoke: async (command) => calls.push(command) } };
  vm.runInNewContext(script, { window });

  function press(overrides = {}) {
    const event = new Event("keydown", { cancelable: true });
    Object.assign(event, { key: ",", ctrlKey: true }, overrides);
    window.dispatchEvent(event);
    return event.defaultPrevented;
  }

  for (const modifier of ["altKey", "metaKey", "shiftKey", "isComposing"]) {
    assert.equal(press({ [modifier]: true }), false);
  }
  assert.equal(press({ ctrlKey: false }), false);
  assert.equal(press({ key: "." }), false);
  assert.equal(press(), true);
  assert.equal(press({ repeat: true }), true);
  assert.deepEqual(calls, ["open_companion_settings"]);
});
