// mcp-rs plugin ui: lists the plugins and enables, disables or removes them.
// The page's address holds a one-time token (/ui/<token>/); the API needs it
// in the X-MCP-RS-Token header. Text from the config file is shown with
// textContent only, never as HTML.
"use strict";

const token = location.pathname.split("/")[2] || "";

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

function load() {
  return api("/api/plugins").then(render);
}

function change(action, plugin) {
  if (action === "remove" && !confirm("Remove the plugin '" + plugin + "' from the config file?")) {
    return;
  }
  const path = "/api/plugins/" + encodeURIComponent(plugin) + "/" + action;
  api(path, "POST").then((answer) => {
    if (answer.error) {
      say(answer.error, true);
    } else {
      say(answer.message, false);
    }
    return load().then(() => {
      if (answer.error) {
        say(answer.error, true);
      } else {
        say(answer.message, false);
      }
    });
  });
}

document.addEventListener("DOMContentLoaded", load);
