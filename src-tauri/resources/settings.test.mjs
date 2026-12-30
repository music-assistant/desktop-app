import { readFileSync } from "node:fs";
import { strict as assert } from "node:assert";
import vm from "node:vm";
import { test } from "node:test";

const html = readFileSync(new URL("./settings.html", import.meta.url), "utf8");
const messages = JSON.parse(
  readFileSync(new URL("./translations/en.json", import.meta.url), "utf8")
).desktop.settings;
const logging = readFileSync(new URL("./logging.js", import.meta.url), "utf8");
const start = html.indexOf("      async function loadSettingsLoadError(");
const end = html.indexOf("      // Load initial settings", start);
assert.ok(start !== -1 && end > start);

function harness(invoke) {
  const elements = new Map();
  const errors = [];
  const announcements = [];
  const context = vm.createContext({
    invoke,
    Error,
    settingsLoadGeneration: 1,
    settingsLoadStatusRequest: 0,
    announceSettingChange: (message) => announcements.push(message),
    console: { error: (...args) => errors.push(args) },
    t: (key) => messages[key.split(".").at(-1)],
    document: {
      getElementById(id) {
        if (!elements.has(id)) {
          elements.set(id, {
            hidden: true,
            textContent: "",
            dataset: {},
            set innerHTML(_) {
              assert.fail("Diagnostics must never be parsed as HTML");
            },
          });
        }
        return elements.get(id);
      },
    },
  });
  vm.runInContext(logging, context);
  vm.runInContext(html.slice(start, end), context);
  const reportStart = html.indexOf("      function reportSettingSaveFailure(");
  const reportEnd = html.indexOf("      async function saveBooleanSetting(", reportStart);
  assert.ok(reportStart !== -1 && reportEnd > reportStart);
  vm.runInContext(html.slice(reportStart, reportEnd), context);
  return {
    context,
    elements,
    errors,
    announcements,
    load: (generation = 1) => context.loadSettingsLoadError(generation),
  };
}

function audioSelectionHarness() {
  const calls = [];
  const container = {
    dataset: {},
    _customSelect: {
      setOptions(options, selected) {
        calls.push({ options, selected });
      },
    },
  };
  const context = vm.createContext({
    document: {
      getElementById: (id) => {
        assert.equal(id, "audio-device-select");
        return container;
      },
    },
    t: (key, value) => (messages[key.split(".").at(-1)] || "").replace("{0}", value || ""),
  });
  const begin = html.indexOf("      function audioDeviceLabels(");
  const end = html.indexOf("      async function toggleDiscord(", begin);
  assert.ok(begin !== -1 && end > begin);
  vm.runInContext(html.slice(begin, end), context);
  return {
    container,
    calls,
    render: (devices, settings) => context.setAudioDeviceOptions(devices, settings),
  };
}

test("failed legacy migration save still displays its unique output without writing", () => {
  const ui = audioSelectionHarness();
  ui.render([{ id: "opaque:one", name: "Speakers" }], {
    audio_device_id: "Speakers",
    audio_device_stable_id: null,
    audio_device_legacy_migration_complete: false,
  });
  assert.equal(ui.calls[0].selected, "opaque:one");
  assert.equal(ui.container.dataset.previous, "opaque:one");
  assert.equal(ui.calls[0].options[1].label, "Speakers");
});

test("ambiguous legacy output displays system default without inventing a stable ID", () => {
  const ui = audioSelectionHarness();
  ui.render(
    [
      { id: "opaque:one", name: "Speakers" },
      { id: "opaque:two", name: "Speakers" },
    ],
    {
      audio_device_id: "Speakers",
      audio_device_stable_id: null,
      audio_device_legacy_migration_complete: false,
    }
  );
  assert.equal(ui.calls[0].selected, "");
  assert.equal(ui.container.dataset.previous, "");
});

test("duplicate endpoint names use compact stable identifiers and retain exact IDs", () => {
  const ui = audioSelectionHarness();
  const devices = [
    { id: "{0.0.0.00000000}.{11111111-aaaa-bbbb-cccc-000000001234}", name: "Speakers" },
    { id: "{0.0.0.00000000}.{22222222-aaaa-bbbb-cccc-000000005678}", name: "Speakers" },
    { id: "opaque:headphones", name: "Headphones", is_default: true },
  ];
  const settings = {
    audio_device_id: "Speakers",
    audio_device_stable_id: devices[1].id,
    audio_device_legacy_migration_complete: true,
  };
  ui.render(devices, settings);
  const first = ui.calls[0];
  assert.equal(first.selected, devices[1].id);
  assert.equal(ui.container.dataset.previous, devices[1].id);
  assert.deepEqual(
    Array.from(first.options.slice(1), (option) => option.value),
    devices.map((d) => d.id)
  );
  assert.equal(first.options[1].label, "Speakers · 1234");
  assert.equal(first.options[2].label, "Speakers · 5678");
  assert.equal(first.options[1].title, devices[0].id);
  assert.equal(first.options[3].label, "Headphones (Default)");
  ui.render([...devices].reverse(), settings);
  const reordered = ui.calls[1];
  for (const option of first.options.slice(1)) {
    assert.equal(reordered.options.find((item) => item.value === option.value).label, option.label);
  }
});

test("duplicate IDs with shared trailing fragments use compact deterministic fingerprints", () => {
  const ui = audioSelectionHarness();
  const devices = [
    { id: "endpoint:A/very-long-common-trailing-identifier", name: "Speakers" },
    { id: "endpoint:B/very-long-common-trailing-identifier", name: "Speakers" },
  ];
  ui.render(devices, {
    audio_device_id: "Speakers",
    audio_device_legacy_migration_complete: false,
  });
  const options = ui.calls[0].options.slice(1);
  assert.equal(ui.calls[0].selected, "");
  assert.notEqual(options[0].label, options[1].label);
  for (const [index, option] of options.entries()) {
    assert.equal(option.value, devices[index].id);
    assert.match(option.label, /^Speakers · [a-f0-9]{8}$/);
    assert.ok(!option.label.includes(devices[index].id));
  }
  ui.render([...devices].reverse(), { audio_device_id: "Speakers" });
  for (const option of options) {
    assert.equal(
      ui.calls[1].options.find((item) => item.value === option.value).label,
      option.label
    );
  }
});

test("offline stable output remains selected as an unavailable disabled choice", () => {
  const ui = audioSelectionHarness();
  ui.render([{ id: "other", name: "Other" }], {
    audio_device_id: "Speakers",
    audio_device_stable_id: "opaque:offline",
    audio_device_legacy_migration_complete: true,
  });
  const { options, selected } = ui.calls[0];
  assert.equal(selected, "opaque:offline");
  assert.equal(ui.container.dataset.previous, selected);
  assert.equal(options.at(-1).value, selected);
  assert.equal(options.at(-1).disabled, true);
  assert.match(options.at(-1).label, /Speakers.*unavailable.*System Default/);
  assert.equal(options[0].value, "");
});

test("warning is a persistent accessible region at the top of main and checked on load", () => {
  assert.match(
    html,
    /<main>\s*<div\s+id="settings-load-warning"[^>]*role="alert"[^>]*aria-atomic="true"[^>]*hidden\s*>/
  );
  const load = html.slice(html.indexOf("      async function loadSettings()"));
  assert.ok(
    load.indexOf("void loadSettingsLoadError(loadGeneration)") <
      load.indexOf('await invoke("get_settings")')
  );
  assert.ok(html.includes(".then(() => loadSettings())"));
  assert.ok(!html.slice(start, end).includes("setTimeout"));
});

test("a load error appears without saving, as literal text, with recovery guidance", async () => {
  const diagnostic = '<img src=x onerror="alert(1)">: settings.json';
  const h = harness(async (...args) => {
    assert.deepEqual(args, ["get_settings_load_error"]);
    return diagnostic;
  });
  await h.load();
  assert.equal(h.elements.get("settings-load-warning").hidden, false);
  assert.equal(h.elements.get("settings-load-error").textContent, diagnostic);
  assert.equal(h.elements.get("settings-load-error").hidden, false);
  assert.equal(h.elements.get("settings-load-recovery").hidden, false);
  assert.equal(h.elements.get("settings-load-summary").textContent, messages.load_failed);
  assert.match(messages.load_failed_recovery, /Quit.*repair or remove.*restart/);
});

test("healthy settings hide and clear the warning on reload", async () => {
  let error = "settings.json could not load";
  const h = harness(async () => error);
  await h.load();
  error = null;
  await h.load();
  assert.equal(h.elements.get("settings-load-warning").hidden, true);
  assert.equal(h.elements.get("settings-load-error").textContent, "");
});

test("query failure is visible and logs only sanitized diagnostics", async () => {
  const h = harness(async () => {
    throw new Error("https://user:secret@example.com/?token=sensitive-query-value");
  });
  await h.load();
  assert.equal(h.elements.get("settings-load-warning").hidden, false);
  assert.equal(
    h.elements.get("settings-load-summary").textContent,
    messages.load_status_unavailable
  );
  assert.equal(h.elements.get("settings-load-recovery").hidden, true);
  assert.equal(h.elements.get("settings-load-error").hidden, true);
  assert.equal(h.errors.length, 1);
  const logged = JSON.stringify(h.errors);
  assert.ok(logged.includes("example.com"));
  assert.ok(!logged.includes("secret"));
  assert.ok(!logged.includes("sensitive-query-value"));
});

test("save failure refreshes the warning without invalidating settings handlers", async () => {
  let status = null;
  let calls = 0;
  const h = harness(async (command) => {
    assert.equal(command, "get_settings_load_error");
    calls++;
    return status;
  });
  await h.load();
  status = "settings.json could not be loaded";
  const error = new Error(
    "Save failed: https://user:url-secret@example.com/?token=query-secret " +
      "token=first-secret password=second-secret"
  );
  error.code = "ECONNREFUSED";
  h.context.reportSettingSaveFailure(error);
  await new Promise(setImmediate);
  assert.equal(calls, 2);
  assert.equal(h.context.settingsLoadGeneration, 1);
  assert.equal(h.elements.get("settings-load-warning").hidden, false);
  assert.equal(h.elements.get("settings-load-error").textContent, status);
  assert.deepEqual(h.announcements, [messages.setting_save_failed]);
  assert.equal(h.errors.length, 1);
  assert.equal(h.errors[0][0], "[Settings] Failed to save setting:");
  assert.notEqual(h.errors[0][1], error);
  assert.equal(h.errors[0][1].code, "ECONNREFUSED");
  const logged = JSON.stringify(h.errors);
  assert.ok(logged.includes("Save failed"));
  assert.ok(logged.includes("example.com"));
  assert.ok(!logged.includes("-secret"));
  assert.ok(!/defaults/i.test(messages.load_failed));
  assert.match(messages.load_failed, /cannot be saved.*restarted/);
});

test("non-load save failures retain the generic visible error", async () => {
  const h = harness(async () => null);
  h.context.reportSettingSaveFailure(new Error("Permission denied"));
  await new Promise(setImmediate);
  assert.deepEqual(h.announcements, [messages.setting_save_failed]);
  assert.equal(h.elements.get("settings-load-warning").hidden, true);
});

test("an initial status response cannot hide a newer save-failure warning", async () => {
  let finishInitial;
  let calls = 0;
  const h = harness(() =>
    ++calls === 1
      ? new Promise((resolve) => {
          finishInitial = resolve;
        })
      : Promise.resolve("settings became invalid")
  );
  const initialLoad = h.load();
  h.context.reportSettingSaveFailure(new Error("Save failed"));
  await new Promise(setImmediate);
  assert.equal(h.elements.get("settings-load-warning").hidden, false);
  finishInitial(null);
  await initialLoad;
  assert.equal(h.context.settingsLoadGeneration, 1);
  assert.equal(h.elements.get("settings-load-warning").hidden, false);
  assert.equal(h.elements.get("settings-load-error").textContent, "settings became invalid");
});

test("an older failure cannot replace a newer healthy status in the same load", async () => {
  let finishOld;
  let calls = 0;
  const h = harness(() =>
    ++calls === 1
      ? new Promise((resolve) => {
          finishOld = resolve;
        })
      : Promise.resolve(null)
  );
  const oldLoad = h.load();
  await h.load();
  finishOld("stale failure");
  await oldLoad;
  assert.equal(h.elements.get("settings-load-warning").hidden, true);
  assert.equal(h.elements.get("settings-load-error").textContent, "");
});

test("older status responses cannot overwrite a newer reload", async () => {
  let finishOld;
  let count = 0;
  const h = harness(() =>
    ++count === 1
      ? new Promise((resolve) => {
          finishOld = resolve;
        })
      : Promise.resolve(null)
  );
  const oldLoad = h.load();
  h.context.settingsLoadGeneration = 2;
  await h.load(2);
  finishOld("stale failure");
  await oldLoad;
  assert.equal(h.elements.get("settings-load-warning").hidden, true);
});

function dockControls(invoke) {
  const tray = { checked: true };
  const dock = { checked: true, disabled: false };
  const errors = [];
  const announcements = [];
  const context = vm.createContext({
    document: {
      getElementById(id) {
        return id === "tray-toggle" ? tray : id === "dock-visibility-toggle" ? dock : null;
      },
    },
    invoke,
    beginSettingMutation: () => 1,
    isCurrentSettingMutation: () => true,
    reportSettingSaveFailure: (error) => errors.push(error),
    announceSettingChange: (message) => announcements.push(message),
    t: (key) => key,
  });
  const controlsStart = html.indexOf("      function updateDockVisibilityAvailability() {");
  const controlsEnd = html.indexOf("      async function changeTrayIconTheme(", controlsStart);
  const saveStart = html.indexOf("      async function saveBooleanSetting(");
  const saveEnd = html.indexOf("      function updateTraceLoggingVisibility(", saveStart);
  assert.ok(controlsStart !== -1 && controlsEnd > controlsStart);
  assert.ok(saveStart !== -1 && saveEnd > saveStart);
  vm.runInContext(html.slice(controlsStart, controlsEnd), context);
  vm.runInContext(html.slice(saveStart, saveEnd), context);
  return { context, tray, dock, errors, announcements };
}

test("Dock preference is a labeled macOS-only control with explained menubar dependency", () => {
  assert.match(html, /id="dock-visibility-setting" hidden/);
  assert.match(html, /id="dock-visibility-toggle"[\s\S]*?aria-describedby="desc-dock-visibility"/);
  assert.match(
    html,
    /for="dock-visibility-toggle"\s+data-i18n="desktop.settings.hide_dock_icon_when_hidden"/
  );
  assert.match(html, /getElementById\("dock-visibility-setting"\)\.hidden = !isMacos/);
  assert.match(
    messages.hide_dock_icon_when_hidden_description,
    /menubar icon.*Dock icon stays visible/
  );
});

test("Dock preference saves independently and rolls back when persistence fails", async () => {
  const calls = [];
  let fail = false;
  const h = dockControls(async (command, args) => {
    calls.push({ command, args });
    if (fail) throw new Error("Cannot save");
  });
  h.dock.checked = false;
  await h.context.toggleDockVisibility();
  assert.equal(calls[0].command, "set_setting");
  assert.equal(calls[0].args.key, "hide_dock_icon_when_hidden");
  assert.equal(calls[0].args.value, false);
  assert.equal(h.announcements.length, 1);
  fail = true;
  h.dock.checked = true;
  await h.context.toggleDockVisibility();
  assert.equal(h.dock.checked, false);
  assert.equal(h.errors.length, 1);
});

test("menubar visibility disables Dock control without clearing preference, including save rollback", async () => {
  let fail = false;
  const h = dockControls(async () => {
    if (fail) throw new Error("Cannot save");
  });
  h.tray.checked = false;
  await h.context.toggleTrayIcon();
  assert.equal(h.dock.disabled, true);
  assert.equal(h.dock.checked, true);
  fail = true;
  h.tray.checked = true;
  await h.context.toggleTrayIcon();
  assert.equal(h.tray.checked, false);
  assert.equal(h.dock.disabled, true);
  assert.equal(h.dock.checked, true);
  fail = false;
  h.tray.checked = true;
  await h.context.toggleTrayIcon();
  assert.equal(h.dock.disabled, false);
  assert.equal(h.dock.checked, true);
});

function traceRow() {
  const start = html.indexOf('<div class="setting-item" id="trace-logging-setting" hidden>');
  const end = html.indexOf("</section>", start);
  assert.ok(start !== -1 && end > start);
  return html.slice(start, end);
}

test("trace logging label and description are translated and remain linked to the checkbox", () => {
  const row = traceRow();
  assert.ok(row);
  assert.match(
    row,
    /<label for="trace-logging-toggle" data-i18n="desktop\.settings\.trace_logging">/
  );
  assert.match(
    row,
    /<small id="desc-trace-logging" data-i18n="desktop\.settings\.trace_logging_description">/
  );
  assert.match(row, /id="trace-logging-toggle"[\s\S]*?aria-describedby="desc-trace-logging"/);
  assert.equal(
    messages.trace_logging_description,
    "Very noisy. Only enable while actively reproducing an issue."
  );
});

for (const missingDescription of [false, true]) {
  test(`trace logging ${missingDescription ? "falls back when the description is missing" : "uses the available German translations"}`, () => {
    const german = JSON.parse(
      readFileSync(new URL("./translations/de.json", import.meta.url), "utf8")
    );
    const english = JSON.parse(
      readFileSync(new URL("./translations/en.json", import.meta.url), "utf8")
    );
    const row = traceRow();
    const nodes = [...row.matchAll(/<(label|small)\b[^>]*data-i18n="([^"]+)"[^>]*>/g)].map(
      ([, , key]) => ({ dataset: { i18n: key }, textContent: "" })
    );
    const document = {
      documentElement: { lang: "" },
      querySelectorAll(selector) {
        return selector === "[data-i18n]" ? nodes : [];
      },
    };
    const window = {};
    vm.runInNewContext(readFileSync(new URL("./i18n.js", import.meta.url), "utf8"), {
      window,
      document,
    });
    const expectedDescription = missingDescription
      ? english.desktop.settings.trace_logging_description
      : (german.desktop.settings.trace_logging_description ??
        english.desktop.settings.trace_logging_description);
    if (missingDescription) delete german.desktop.settings.trace_logging_description;
    window.initI18n({ locale: "de", messages: german, fallback_messages: english });
    window.applyTranslations();
    assert.equal(
      nodes.find((node) => node.dataset.i18n.endsWith(".trace_logging"))?.textContent,
      german.desktop.settings.trace_logging
    );
    assert.equal(
      nodes.find((node) => node.dataset.i18n.endsWith(".trace_logging_description"))?.textContent,
      expectedDescription
    );
  });
}

function autostartControls(invoke) {
  const attributes = { "aria-describedby": "desc-autostart" };
  const toggle = {
    checked: false,
    setAttribute(name, value) {
      attributes[name] = value;
    },
    getAttribute(name) {
      return attributes[name];
    },
  };
  const notice = { hidden: true, textContent: "", dataset: {} };
  const genericErrors = [];
  const loggedErrors = [];
  const announcements = [];
  const context = vm.createContext({
    document: {
      getElementById(id) {
        if (id === "autostart-toggle") return toggle;
        if (id === "autostart-error") return notice;
        return null;
      },
    },
    invoke,
    beginSettingMutation: () => 1,
    isCurrentSettingMutation: () => true,
    reportSettingSaveFailure: (error) => genericErrors.push(error),
    announceSettingChange: (message) => announcements.push(message),
    console: { error: (...args) => loggedErrors.push(args) },
    t: (key, ...args) => {
      const leaf = key.split(".").at(-1);
      let text = messages[leaf] ?? key;
      args.forEach((arg, idx) => {
        text = text.replace(`{${idx}}`, arg);
      });
      return text;
    },
  });
  vm.runInContext(logging, context);
  const autoStart = html.indexOf("      const AUTOSTART_ERROR_KEYS = {");
  const autoEnd = html.indexOf("      function updateDockVisibilityAvailability() {", autoStart);
  const saveStart = html.indexOf("      async function saveBooleanSetting(");
  const saveEnd = html.indexOf("      function updateTraceLoggingVisibility(", saveStart);
  assert.ok(autoStart !== -1 && autoEnd > autoStart);
  assert.ok(saveStart !== -1 && saveEnd > saveStart);
  vm.runInContext(html.slice(autoStart, autoEnd), context);
  vm.runInContext(html.slice(saveStart, saveEnd), context);
  return { context, toggle, notice, genericErrors, loggedErrors, announcements };
}

test("autostart Windows startup restrictions show localized inline guidance and wire aria-describedby", async () => {
  const cases = [
    {
      code: "autostart_disabled_by_user",
      attemptedChecked: true,
      expectedChecked: false,
      expectedMessage: messages.launch_at_login_disabled_by_user,
    },
    {
      code: "autostart_disabled_by_policy",
      attemptedChecked: true,
      expectedChecked: false,
      expectedMessage: messages.launch_at_login_disabled_by_policy,
    },
    {
      code: "autostart_enabled_by_policy",
      attemptedChecked: false,
      expectedChecked: true,
      expectedMessage: messages.launch_at_login_enabled_by_policy,
    },
  ];

  for (const testCase of cases) {
    let nextError = testCase.code;
    const h = autostartControls(async () => {
      if (nextError) throw nextError;
    });
    h.toggle.checked = testCase.attemptedChecked;
    await h.context.toggleAutostart();

    assert.equal(h.toggle.checked, testCase.expectedChecked);
    assert.equal(h.notice.hidden, false);
    assert.equal(h.notice.textContent, testCase.expectedMessage);
    assert.equal(h.toggle.getAttribute("aria-describedby"), "desc-autostart autostart-error");
    assert.deepEqual(h.announcements, [testCase.expectedMessage]);
    assert.equal(h.genericErrors.length, 0);

    // A subsequent successful toggle clears the inline notice and restores aria-describedby.
    nextError = null;
    h.toggle.checked = true;
    await h.context.toggleAutostart();
    assert.equal(h.notice.hidden, true);
    assert.equal(h.notice.textContent, "");
    assert.equal(h.toggle.getAttribute("aria-describedby"), "desc-autostart");
  }
});

test("unknown autostart save failure falls back to generic save failure reporting", async () => {
  const h = autostartControls(async () => {
    throw new Error("Disk full");
  });
  h.toggle.checked = true;
  await h.context.toggleAutostart();
  assert.equal(h.toggle.checked, false);
  assert.equal(h.notice.hidden, true);
  assert.equal(h.toggle.getAttribute("aria-describedby"), "desc-autostart");
  assert.equal(h.genericErrors.length, 1);
});
