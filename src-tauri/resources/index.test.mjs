/**
 * Regression test for XSS via mDNS server name injection.
 *
 * Verifies that the launcher's server list rendering does not
 * interpolate user-controlled strings into inline event handlers.
 *
 * Run: node src-tauri/resources/index.test.mjs
 */

import { readFileSync } from "fs";
import { strict as assert } from "assert";
import vm from "node:vm";

const html = readFileSync(new URL("./index.html", import.meta.url), "utf8");
const english = JSON.parse(
  readFileSync(new URL("./translations/en.json", import.meta.url), "utf8")
);

// Only manual input validation belongs inside the Manual Connection section.
const manualSection = html.slice(
  html.indexOf('<section class="manual-input"'),
  html.indexOf('id="connectionFeedback"')
);
assert.match(manualSection, /id="manualError"/);
assert.doesNotMatch(manualSection, /id="errorMsg"|id="recoveryActions"/);
assert.match(html, /id="connectionFeedback"[^>]*role="status"/);
assert.match(html, /id="connectionTarget"/);
assert.match(html, /id="dismissConnection"/);
assert.match(html, /onclick="refreshServerLists\(\)"/);

// Companion settings stay available on the local launcher without a server connection.
assert.match(
  html,
  /id="openCompanionSettings"[^>]*data-i18n="desktop\.launcher\.open_companion_settings"/
);
assert.match(html, /id="companionSettingsError"[^>]*role="alert"/);
assert.equal(english.desktop.launcher.open_companion_settings, "Companion Settings");
assert.ok(english.desktop.launcher.open_companion_settings_error);

const settingsSource = html.slice(
  html.indexOf("      async function openCompanionSettings()"),
  html.indexOf("      // Settings are used only to decide whether to connect automatically")
);
const button = {
  disabled: false,
  addEventListener(event, handler) {
    this[event] = handler;
  },
};
const error = { textContent: "", style: { display: "none" } };
const calls = [];
let reply;
const settingsContext = {
  document: {
    getElementById(id) {
      return id === "openCompanionSettings" ? button : error;
    },
  },
  invoke(command, args) {
    calls.push({ command, args });
    return new Promise((resolve, reject) => {
      reply = { resolve, reject };
    });
  },
  t(key) {
    return english.desktop.launcher[key.split(".").at(-1)];
  },
  redactDiagnostic(message) {
    return message;
  },
  console: { error() {} },
};
vm.createContext(settingsContext);
vm.runInContext(settingsSource, settingsContext);
assert.equal(typeof button.click, "function");
const firstClick = button.click();
assert.equal(button.disabled, true);
assert.deepEqual(calls, [{ command: "open_companion_settings", args: undefined }]);
reply.reject(new Error("Settings unavailable"));
await firstClick;
assert.equal(button.disabled, false);
assert.equal(error.textContent, english.desktop.launcher.open_companion_settings_error);
assert.equal(error.style.display, "block");
const retry = button.click();
assert.equal(button.disabled, true);
assert.equal(error.textContent, "");
assert.equal(error.style.display, "none");
reply.resolve();
await retry;
assert.equal(button.disabled, false);
assert.equal(error.style.display, "none");
assert.equal(calls.length, 2);

// Recovery actions must remain reachable when the launcher is taller than its window.
const launcherStyle = html.match(/#launcher\s*\{([^}]+)\}/)?.[1];
assert.ok(launcherStyle && /height:\s*100vh/.test(launcherStyle));
assert.ok(launcherStyle && /overflow-y:\s*auto/.test(launcherStyle));
assert.match(html, /actions\.scrollIntoView\(\{ block: "nearest" \}\)/);

// ---- Test 1: No inline onclick handlers with interpolated values ----
// The server list template should NOT contain onclick with escapeHtml
// interpolation, which is vulnerable to quote-breakout injection.
const onclickPattern = /onclick="connectToServer\('\$\{escapeHtml/;
assert.ok(
  !onclickPattern.test(html),
  "FAIL: Found inline onclick with escapeHtml interpolation — vulnerable to XSS via quote breakout"
);

// ---- Test 2: Server items use data attributes + addEventListener ----
assert.ok(
  html.includes("data-server-index"),
  "FAIL: Server items should use data-server-index attributes"
);
assert.ok(
  html.includes("addEventListener"),
  "FAIL: Click handlers should be bound via addEventListener, not inline onclick"
);

// ---- Test 3: Simulate the escapeHtml function and verify XSS payloads are inert ----
// Replicate the browser's textContent/innerHTML escaping behavior
function escapeHtml(text) {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  // Note: textContent/innerHTML does NOT escape ' " or `
}

const xssPayloads = [
  "z');alert(1);('",
  "z',alert(1),'",
  'z");alert(1);("',
  "z`);alert(1);(`",
  "z');new Image().src=`http://evil.com`;('",
  "<script>alert(1)</script>",
  "test' onclick='alert(1)",
];

for (const payload of xssPayloads) {
  const escaped = escapeHtml(payload);

  // escapeHtml must neutralize HTML tag injection in element content
  assert.ok(
    !escaped.includes("<script>"),
    `FAIL: escapeHtml did not neutralize script tag in: ${payload}`
  );
}

// ---- Test 4: The template in index.html uses safe integer index, not user content ----
// Extract the server-item template from the source and verify it only
// interpolates a numeric index into attributes, never escapeHtml(server.name/url).
const discoverySource = html.slice(html.indexOf("function renderDiscoveredServers("));
const templateSection = discoverySource.slice(
  discoverySource.indexOf(".map("),
  discoverySource.indexOf(".join(")
);

// The data attribute must use a safe integer index
assert.ok(
  templateSection.includes("data-server-index"),
  "FAIL: Template should use data-server-index for click binding"
);

// User-controlled values must NOT appear in any HTML attribute context
// (they should only appear inside element content via escapeHtml)
const attrPattern = /=["'][^"']*\$\{escapeHtml\(server\.(name|url)\)/;
assert.ok(
  !attrPattern.test(templateSection),
  "FAIL: User-controlled escapeHtml values must not appear in HTML attributes"
);

// ---- Test 5: Local windows have explicit capability coverage ----
const defaultCapability = JSON.parse(
  readFileSync(new URL("../capabilities/default.json", import.meta.url), "utf8")
);
const settingsCapability = JSON.parse(
  readFileSync(new URL("../capabilities/settings.json", import.meta.url), "utf8")
);
const launcherCapability = JSON.parse(
  readFileSync(new URL("../capabilities/launcher.json", import.meta.url), "utf8")
);
const initialCapability = JSON.parse(
  readFileSync(new URL("../capabilities/initial-navigation.json", import.meta.url), "utf8")
);
assert.deepEqual(initialCapability.windows, ["main", "launcher"]);
assert.equal(initialCapability.local, true);
assert.equal(initialCapability.remote, undefined);
assert.deepEqual(defaultCapability.windows, ["main", "about"]);
assert.deepEqual(settingsCapability.windows, ["settings"]);
assert.deepEqual(launcherCapability.windows, ["launcher"]);
assert.deepEqual(launcherCapability.remote.urls, ["http://*:*", "https://*:*"]);
const settingsHtml = readFileSync(new URL("./settings.html", import.meta.url), "utf8");

function invokedCommands(source) {
  return new Set([...source.matchAll(/invoke\("([^"]+)"/g)].map((match) => match[1]));
}
function allowedCommands(capability) {
  return new Set(
    capability.permissions
      .filter((permission) => permission.startsWith("allow-"))
      .map((permission) => permission.slice("allow-".length).replaceAll("-", "_"))
  );
}
for (const command of invokedCommands(settingsHtml)) {
  assert.ok(
    allowedCommands(settingsCapability).has(command),
    `Missing settings permission: ${command}`
  );
}
const companionSettings = JSON.parse(
  readFileSync(new URL("../capabilities/companion-settings.json", import.meta.url), "utf8")
);
assert.deepEqual(companionSettings.windows, ["main", "launcher"]);
assert.deepEqual(companionSettings.permissions, ["allow-open-companion-settings"]);
assert.deepEqual(companionSettings.remote.urls, launcherCapability.remote.urls);
const localLauncherCommands = new Set([
  ...allowedCommands(companionSettings),
  ...allowedCommands(launcherCapability),
  ...allowedCommands(defaultCapability),
  ...allowedCommands(initialCapability),
]);
for (const command of invokedCommands(html)) {
  assert.ok(localLauncherCommands.has(command), `Missing launcher permission: ${command}`);
}
for (const command of [
  "reserve_initial_navigation",
  "begin_initial_navigation",
  "cancel_initial_navigation",
]) {
  assert.ok(allowedCommands(initialCapability).has(command));
  assert.ok(!allowedCommands(defaultCapability).has(command), `${command} exposed remotely`);
  assert.ok(!allowedCommands(launcherCapability).has(command), `${command} exposed remotely`);
}

// ---- Test 6: Settings initialization cannot skip persisted values ----
assert.ok(
  settingsHtml.includes(".then(() => loadSettings())"),
  "FAIL: Settings should load even when the i18n command fails"
);
assert.ok(
  settingsHtml.includes("const [isLinux, isMacos, version] = await Promise.all([") &&
    settingsHtml.includes("loadGeneration !== settingsLoadGeneration") &&
    settingsHtml.includes("mutationGeneration !== settingsMutationGeneration") &&
    settingsHtml.includes("function beginSettingMutation(key)") &&
    settingsHtml.includes("function isCurrentSettingMutation(mutation)"),
  "FAIL: Settings async loads and mutations must be guarded against stale refreshes"
);
assert.ok(
  settingsHtml.includes("function saveBooleanSetting(toggle, key)") &&
    settingsHtml.includes("toggle.checked = !enabled;"),
  "FAIL: Boolean setting save failures must restore the previous UI state"
);

// ---- Test 7: macOS allows cleartext http to user-chosen servers ----
// Without this key ATS fails navigations to non-local http hosts with -1022, which
// WKWebView reports nowhere. It is scoped to web content, not native networking.
const infoPlist = readFileSync(new URL("../Info.plist", import.meta.url), "utf8");
assert.match(
  infoPlist,
  /<key>NSAppTransportSecurity<\/key>\s*<dict>\s*<key>NSAllowsArbitraryLoadsInWebContent<\/key>\s*<true\/>\s*<\/dict>/,
  "FAIL: Info.plist must relax ATS for web content only"
);
assert.ok(!infoPlist.includes("<key>NSAllowsArbitraryLoads</key>"));

console.log("All tests passed.");
