// mcp-rs plugin ui: lists the plugins and enables, disables or removes them.
// The session is in an HttpOnly cookie, set when the one-time address that
// mcp-rs printed was opened. The API also needs the X-MCP-RS-UI header, which
// pages of other origins cannot send without a CORS preflight. Text from the
// config file is shown with textContent only, never as HTML.
"use strict";

function api(path, method) {
  return fetch(path, {
    method: method || "GET",
    headers: { "X-MCP-RS-UI": "1" },
    cache: "no-store",
    credentials: "same-origin",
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

function render(answer) {
  document.getElementById("config").textContent = answer.config || "";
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
    actions.append(
      plugin.enabled
        ? button("Disable", "disable", plugin.name)
        : button("Enable", "enable", plugin.name),
      button("Remove", "remove", plugin.name, true),
    );
    row.append(actions);
    body.append(row);
  }
}

// Only the answer to the latest request for the list is shown, so an older
// answer that arrives later does not overwrite it.
let latestLoad = 0;

function load() {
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
  const path = "/api/plugins/" + action + "?name=" + encodeURIComponent(plugin);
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
