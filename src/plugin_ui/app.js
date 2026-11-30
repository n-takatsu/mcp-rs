// mcp-rs plugin ui: lists the plugins and enables, disables or removes them.
// The one-time address that mcp-rs printed gives this page the session token
// once, in a meta tag. The page keeps it in sessionStorage (per origin, port
// included; not a cookie, which other ports of 127.0.0.1 would also get),
// changes the address to /ui/, and sends the token in the X-MCP-RS-Token
// header. Text from the config file is shown with textContent only, never as
// HTML.
"use strict";

const SESSION_KEY = "mcp-rs-session";

function sessionToken() {
  const meta = document.querySelector('meta[name="mcp-rs-session"]');
  let token = "";
  if (meta) {
    token = meta.getAttribute("content") || "";
    meta.remove();
    try {
      sessionStorage.setItem(SESSION_KEY, token);
    } catch (_) {
      // Without sessionStorage, the page works until it is reloaded.
    }
    history.replaceState(null, "", "/ui/");
    return token;
  }
  try {
    token = sessionStorage.getItem(SESSION_KEY) || "";
  } catch (_) {
    token = "";
  }
  return token;
}

const token = sessionToken();

function api(path, method) {
  return fetch(path, {
    method: method || "GET",
    headers: { "X-MCP-RS-Token": token },
    cache: "no-store",
    credentials: "omit",
  }).then(async (response) => {
    let body = {};
    try {
      body = await response.json();
    } catch (_) {
      body = { error: "The screen answered " + response.status + ". Is mcp-rs plugin ui still running?" };
    }
    if (!response.ok && !body.error) {
      body.error = "The screen answered " + response.status + ".";
    }
    return body;
  }, () => ({ error: "Cannot reach the screen. Is mcp-rs plugin ui still running?" }));
}

function say(text, isError) {
  const message = document.getElementById("message");
  message.textContent = text || "";
  message.className = isError ? "error" : "";
}

function button(label, action, plugin, danger) {
  const element = document.createElement("button");
  element.type = "button";
  element.textContent = label;
  if (danger) {
    element.className = "danger";
  }
  element.addEventListener("click", () => change(action, plugin));
  return element;
}

function cell(text) {
  const element = document.createElement("td");
  element.textContent = text;
  return element;
}

// The revision of the config file that the shown list was read from. A change
// is made only if the file is still the same, so a click never changes an
// entry that was replaced after the list was shown.
let shownRevision = "";

function render(answer) {
  document.getElementById("config").textContent = answer.config || "";
  shownRevision = answer.revision || "";
  const table = document.getElementById("plugins");
  const empty = document.getElementById("empty");
  const body = table.querySelector("tbody");
  body.replaceChildren();
  if (answer.error) {
    table.hidden = true;
    empty.hidden = true;
    say(answer.error, true);
    return;
  }
  const plugins = answer.plugins || [];
  table.hidden = plugins.length === 0;
  empty.hidden = plugins.length !== 0;
  for (const plugin of plugins) {
    const row = document.createElement("tr");
    row.append(
      cell(plugin.name),
      cell(plugin.enabled ? "enabled" : "disabled"),
      cell(plugin.runs_in),
      cell(plugin.what),
    );
    const actions = document.createElement("td");
    actions.className = "actions";
    // A row without a name cannot be changed here: "(no name)" is only shown,
    // and could be the name of another entry. Fix it in the config file.
    if (plugin.named) {
      actions.append(
        plugin.enabled
          ? button("Disable", "disable", plugin.name)
          : button("Enable", "enable", plugin.name),
        button("Remove", "remove", plugin.name, true),
      );
    } else {
      actions.textContent = "Add name = \"...\" in the config file";
    }
    row.append(actions);
    body.append(row);
  }
}

// Only the answer to the latest request for the list is shown, so an older
// answer that arrives later does not overwrite it.
let latestLoad = 0;

function load() {
  if (!token) {
    render({
      config: "",
      error: "Open the address that mcp-rs plugin ui printed in its terminal. Each address works once: run mcp-rs plugin ui again to open the page in another tab or browser.",
    });
    return Promise.resolve({ error: "no session" });
  }
  const request = ++latestLoad;
  return api("/api/plugins").then((answer) => {
    if (request === latestLoad) {
      render(answer);
    }
    return answer;
  });
}

function setBusy(busy) {
  for (const element of document.querySelectorAll("#plugins button")) {
    element.disabled = busy;
  }
}

function change(action, plugin) {
  if (action === "remove" && !confirm("Remove the plugin '" + plugin + "' from the config file?")) {
    return;
  }
  // The name goes in the query: in the path, the browser would turn "." and
  // ".." into other paths.
  const path =
    "/api/plugins/" +
    action +
    "?name=" +
    encodeURIComponent(plugin) +
    "&revision=" +
    encodeURIComponent(shownRevision);
  setBusy(true);
  api(path, "POST").then((answer) =>
    load().then((list) => {
      setBusy(false);
      // Keep the error about reading the list, if there is one.
      if (list.error) {
        return;
      }
      say(answer.error || answer.message, Boolean(answer.error));
    }),
  );
}

document.addEventListener("DOMContentLoaded", load);
