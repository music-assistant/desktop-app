import { readFileSync } from "node:fs";
import { strict as assert } from "node:assert";
import vm from "node:vm";

const html = readFileSync(new URL("./index.html", import.meta.url), "utf8");
const source = html.slice(
  html.indexOf("      // Settings are used only"),
  html.indexOf("      // Try to auto-connect to last server.")
);
const discoverySource = html.slice(
  html.indexOf("      function renderDiscoveredServers("),
  html.indexOf("      // Escape HTML to prevent XSS")
);
const refreshSource = html.slice(
  html.indexOf("      // Refresh saved and discovered servers independently"),
  html.indexOf("      // Try to auto-connect to last server.")
);
const translations = JSON.parse(readFileSync(new URL("./translations/en.json", import.meta.url)));
for (const key of [
  "saved_servers",
  "no_saved_servers",
  "discovered_servers_already_saved",
  "load_saved_servers_error",
  "remove_saved_server",
  "remove_saved_server_at",
  "remove_saved_server_error",
]) {
  assert.ok(translations.desktop.launcher[key], `Missing English translation: ${key}`);
}
assert.match(html, /id="savedServerList"/);
assert.doesNotMatch(html, /id="lastServerSection"/);

class Element {
  constructor(tagName = "div") {
    this.tagName = tagName;
    this.children = [];
    this.style = {};
    this.attributes = {};
    this.listeners = {};
    this.disabled = false;
    this.parentElement = null;
    this.textContent = "";
    this.innerHTML = "";
    this.dataset = {};
  }
  get lastElementChild() {
    return this.children.at(-1);
  }
  append(...children) {
    for (const child of children) {
      child.parentElement = this;
      this.children.push(child);
    }
  }
  appendChild(child) {
    this.append(child);
  }
  replaceChildren(...children) {
    for (const child of this.children) child.parentElement = null;
    this.children = [];
    this.innerHTML = "";
    this.append(...children);
  }
  setAttribute(name, value) {
    this.attributes[name] = value;
  }
  addEventListener(name, listener) {
    this.listeners[name] = listener;
  }
  querySelectorAll(selector) {
    assert.equal(selector, "[data-server-index]");
    return [...this.innerHTML.matchAll(/data-server-index="(\d+)"/g)].map((match) => {
      const button = new Element("button");
      button.dataset.serverIndex = match[1];
      return button;
    });
  }
  querySelector(selector) {
    if (selector === ".server-item")
      return this.children.find((child) => child.className === "server-item");
    throw new Error(`Unexpected selector ${selector}`);
  }
  focus() {
    focused = this;
  }
}

const elements = new Map();
let focused;
const calls = [];
let reply;
const context = {
  savedServers: [],
  discoveredServers: null,
  discoveryGeneration: 0,
  savedServersGeneration: 0,
  removingSavedServer: false,
  URL,
  document: {
    createElement: (tag) => new Element(tag),
    getElementById(id) {
      if (!elements.has(id)) elements.set(id, new Element());
      return elements.get(id);
    },
  },
  invoke(cmd, args) {
    calls.push({ cmd, args });
    return reply(cmd, args);
  },
  t(key, ...args) {
    return `${key} ${args.join(" ")}`;
  },
  console: { error() {} },
  redactDiagnostic: String,
  escapeHtml(text) {
    return text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
  },
  connectToServer(url, name) {
    calls.push({ cmd: "connect", url, name });
  },
};
vm.createContext(context);
vm.runInContext(source, context);
vm.runInContext(discoverySource, context);
const discoverServers = context.discoverServers;
context.discoverServers = () => {
  calls.push({ cmd: "discover_servers" });
};
vm.runInContext(refreshSource, context);
const list = context.document.getElementById("savedServerList");
const error = context.document.getElementById("savedServerError");
const first = { url: "https://example.test/?x='\"<script>", name: "<img src=x onerror=alert(1)>" };
const second = { url: "http://other.test/", name: "Other" };
reply = (cmd) => {
  assert.equal(cmd, "get_saved_servers");
  return Promise.resolve([first, second]);
};
await context.loadSavedServers();
assert.equal(list.children.length, 2);
const discoveredList = context.document.getElementById("serverList");
context.discoveredServers = [
  first,
  { ...second, url: "http://OTHER.test:80" },
  { url: "http://discovered.test", name: "Found" },
];
reply = async () => ({ last_server_url: second.url });
assert.equal((await context.loadLastServer()).name, null);
context.renderDiscoveredServers(context.discoveredServers);
assert.doesNotMatch(discoveredList.innerHTML, /example\.test/);
assert.match(discoveredList.innerHTML, /discovered\.test/);
assert.equal(discoveredList.querySelectorAll("[data-server-index]").length, 1);
context.renderDiscoveredServers(context.discoveredServers.slice(0, 2));
const status = context.document.getElementById("serverStatus");
assert.match(status.textContent, /discovered_servers_already_saved/);
assert.equal(discoveredList.children[0].textContent, status.textContent);
context.renderDiscoveredServers([]);
assert.match(status.textContent, /no_servers_found/);
const [select, remove] = list.children[0].children;
assert.equal(select.tagName, "button");
assert.equal(remove.tagName, "button");
assert.equal(select.children[1].children[0].textContent, first.name);
assert.equal(select.children[1].children[1].textContent, first.url);
assert.equal(
  select.attributes["aria-label"],
  `desktop.launcher.connect_to_server_at ${first.name} ${first.url}`
);
assert.equal(
  remove.attributes["aria-label"],
  `desktop.launcher.remove_saved_server_at ${first.name} ${first.url}`
);
select.listeners.click();
assert.deepEqual(calls.at(-1), { cmd: "connect", url: first.url, name: first.name });

let finishRemoval;
reply = (cmd, args) => {
  assert.equal(cmd, "remove_saved_server");
  assert.equal(args.url, first.url);
  return new Promise((resolve) => (finishRemoval = resolve));
};
const pendingRemoval = remove.listeners.click();
const otherRemove = list.children[1].children[1];
assert.equal(otherRemove.disabled, true);
await otherRemove.listeners.click();
finishRemoval([second]);
await pendingRemoval;
assert.equal(list.children.length, 1);
assert.equal(list.children[0].children[0].children[1].children[0].textContent, second.name);
assert.equal(focused, list.children[0].children[0]);

const remainingRemove = list.children[0].children[1];
reply = () => Promise.reject(new Error("failure"));
await remainingRemove.listeners.click();
assert.equal(remainingRemove.disabled, false);
assert.equal(error.style.display, "block");
assert.match(error.textContent, /remove_saved_server_error/);
assert.equal(focused, remainingRemove);
assert.equal(list.children.length, 1);

reply = () => Promise.resolve([]);
await remainingRemove.listeners.click();
assert.equal(list.children.length, 1);
assert.match(list.children[0].textContent, /no_saved_servers/);
assert.equal(focused, context.document.getElementById("manualAddress"));

reply = () => Promise.reject(new Error("load failure"));
await context.loadSavedServers();
assert.equal(error.style.display, "block");
assert.match(error.textContent, /load_saved_servers_error/);
await context.refreshServerLists();
assert.equal(calls.at(-1).cmd, "discover_servers");
assert.equal(error.style.display, "block", "a failed saved-list retry remains visible");
reply = () => Promise.resolve([second]);
await context.refreshServerLists();
assert.equal(calls.at(-1).cmd, "discover_servers");
assert.equal(error.style.display, "none", "only a successful saved-list retry clears its error");
assert.equal(list.children.length, 1);
const urlOnly = { url: "http://manual.test/", name: "http://manual.test/" };
reply = async () => [urlOnly];
await context.loadSavedServers();
const urlOnlySelect = list.children[0].children[0];
assert.equal(urlOnlySelect.children[1].children.length, 1);
assert.equal(urlOnlySelect.children[1].children[0].textContent, urlOnly.url);
assert.equal(urlOnlySelect.attributes["aria-label"], undefined);

const latest = { url: "http://latest.test/", name: "Latest scan" };
for (const olderFails of [false, true]) {
  const scans = [];
  reply = (cmd) =>
    cmd === "get_saved_servers"
      ? Promise.resolve([urlOnly])
      : new Promise((resolve, reject) => scans.push({ resolve, reject }));
  context.discoveredServers = [second];
  const older = discoverServers();
  await context.loadSavedServers();
  assert.match(discoveredList.innerHTML, /loadingState/);
  assert.match(status.textContent, /searching_for_servers/);

  const newer = discoverServers();
  scans[1].resolve([latest]);
  await newer;
  const latestStatus = status.textContent;
  if (olderFails) scans[0].reject(new Error("Older scan failed"));
  else scans[0].resolve([second]);
  await older;
  assert.match(discoveredList.innerHTML, /Latest scan/);
  assert.equal(status.textContent, latestStatus);
  assert.deepEqual(context.discoveredServers, [latest]);
}
console.log("Saved server launcher tests passed.");
