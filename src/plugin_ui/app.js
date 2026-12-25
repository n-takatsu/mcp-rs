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

function api(path, method, body) {
  const headers = { "X-MCP-RS-Token": token };
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
  }
  return fetch(path, {
    method: method || "GET",
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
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
  const plugins = (!answer.error && answer.plugins) || [];
  // What "unverified" means, shown only when the list has such a plugin
  document.getElementById("trust-note").hidden = !plugins.some(
    (plugin) => plugin.trust === "unverified",
  );
  if (answer.error) {
    table.hidden = true;
    empty.hidden = true;
    say(answer.error, true);
    return;
  }
  table.hidden = plugins.length === 0;
  empty.hidden = plugins.length !== 0;
  for (const plugin of plugins) {
    const row = document.createElement("tr");
    row.append(
      cell(plugin.name),
      cell(plugin.enabled ? "enabled" : "disabled"),
      cell(plugin.trust),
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

// Searching the MCP Registry and adding a server. The server asks the same
// questions as `mcp-rs plugin add`, one at a time; the answers stay in
// mcp-rs (secret ones are not shown again).

function element(id) {
  return document.getElementById(id);
}

// Only the answer to the latest search is shown.
let latestSearch = 0;

function search() {
  const words = element("search-words").value.trim();
  const results = element("results");
  if (!words) {
    element("search-message").textContent = "Enter words to search for.";
    return;
  }
  element("search-message").textContent = "Searching…";
  results.replaceChildren();
  const request = ++latestSearch;
  api("/api/registry?q=" + encodeURIComponent(words)).then((answer) => {
    if (request !== latestSearch) {
      return;
    }
    if (answer.error) {
      element("search-message").textContent = answer.error;
      return;
    }
    const servers = answer.servers || [];
    element("search-message").textContent =
      servers.length === 0
        ? "No servers were found."
        : answer.more
          ? "There are more servers: use more words."
          : "";
    for (const server of servers) {
      results.append(result(server));
    }
  });
}

function result(server) {
  const item = document.createElement("li");
  const title = document.createElement("div");
  title.className = "result-title";
  const name = document.createElement("strong");
  name.textContent = server.name;
  title.append(name);
  if (server.version) {
    const version = document.createElement("span");
    version.className = "version";
    version.textContent = " " + server.version;
    title.append(version);
  }
  item.append(title);
  if (server.description) {
    const description = document.createElement("p");
    description.textContent = server.description;
    item.append(description);
  }
  for (const line of server.packages || []) {
    const pkg = document.createElement("p");
    pkg.className = "note";
    pkg.textContent = line;
    item.append(pkg);
  }
  const add = document.createElement("button");
  add.type = "button";
  add.textContent = "Add";
  if (server.remote_only) {
    add.disabled = true;
    add.title = "Remote only: mcp-rs runs only stdio servers as plugins";
  }
  add.className = "add";
  add.disabled = add.disabled || wizardOpen;
  add.addEventListener("click", () => startAdd(server.name));
  item.append(add);
  return item;
}

function showStep(answer) {
  const wizard = element("wizard");
  wizard.hidden = false;
  const log = element("wizard-log");
  const lines = (answer.messages || []).slice();
  if (answer.error) {
    lines.push("Error: " + answer.error);
  }
  if (answer.notice) {
    lines.push(answer.notice);
  }
  if (answer.state === "done") {
    lines.push("Done.");
  }
  log.textContent = lines.join("\n");
  log.scrollTop = log.scrollHeight;
  const question = element("wizard-question");
  const finished = answer.state !== "question";
  question.hidden = finished;
  element("wizard-cancel").hidden = finished;
  element("wizard-close").hidden = !finished;
  if (finished) {
    // Also after a failure: the config file may have been written before
    // storing the secret values failed.
    setWizardOpen(false);
    load();
    currentQuestion = "";
    return;
  }
  currentQuestion = answer.question.id || "";
  element("question-text").textContent = answer.question.text;
  const choice = answer.question.yes_no !== null && answer.question.yes_no !== undefined;
  element("question-choice").hidden = !choice;
  element("question-entry").hidden = choice;
  const input = element("question-input");
  input.value = "";
  input.type = answer.question.hidden ? "password" : "text";
  if (choice) {
    element(answer.question.yes_no ? "question-yes" : "question-no").focus();
  } else {
    input.focus();
  }
}

// The question being answered; the answer is used only for this question.
let currentQuestion = "";
// While a server is being added, the Add buttons are off, so the heading, the
// question and the log always belong to the same server.
let wizardOpen = false;

function setWizardOpen(open) {
  wizardOpen = open;
  for (const add of document.querySelectorAll("#results button.add")) {
    add.disabled = open || add.title !== "";
  }
}
let wizardBusy = false;

function setWizardBusy(busy) {
  wizardBusy = busy;
  for (const id of ["question-send", "question-yes", "question-no", "wizard-cancel", "question-input"]) {
    element(id).disabled = busy;
  }
}

// Each Add is one attempt; answers to requests of an earlier attempt are not
// shown.
let attempt = 0;

function startAdd(server) {
  if (wizardOpen) {
    return;
  }
  setWizardOpen(true);
  const mine = ++attempt;
  element("wizard-server").textContent = server;
  element("wizard-log").textContent = "Reading the server from the registry…";
  element("wizard-question").hidden = true;
  // Close would unlock Add while this attempt is still starting.
  element("wizard-close").hidden = true;
  element("wizard-cancel").hidden = false;
  element("wizard").hidden = false;
  const name = element("plugin-name").value.trim();
  setWizardBusy(true);
  api("/api/add/start", "POST", name ? { server, name } : { server }).then((answer) => {
    if (mine !== attempt) {
      return;
    }
    setWizardBusy(false);
    showStep(answer);
  });
}

function sendAnswer(value) {
  // Enter pressed again while sending would answer the next question.
  if (wizardBusy || !currentQuestion) {
    return;
  }
  const mine = attempt;
  setWizardBusy(true);
  api("/api/add/answer", "POST", { answer: value, question: currentQuestion }).then((answer) => {
    if (mine !== attempt) {
      return;
    }
    setWizardBusy(false);
    showStep(answer);
  });
}

function cancelAdd() {
  // Pressed again while cancelling, it would close a later attempt.
  if (wizardBusy) {
    return;
  }
  const mine = attempt;
  setWizardBusy(true);
  api("/api/add/cancel", "POST", {}).then((answer) => {
    if (mine !== attempt) {
      return;
    }
    setWizardBusy(false);
    // Close only when mcp-rs has dropped the answers given so far.
    if (answer.state !== "cancelled") {
      const log = element("wizard-log");
      log.textContent += "\nCould not cancel: " + (answer.error || "no answer") + ". Try again.";
      return;
    }
    attempt += 1;
    element("wizard").hidden = true;
    currentQuestion = "";
    setWizardOpen(false);
  });
}

document.addEventListener("DOMContentLoaded", () => {
  load();
  element("search-button").addEventListener("click", search);
  element("search-words").addEventListener("keydown", (event) => {
    // Not the Enter that finishes an input method's conversion.
    if (event.key === "Enter" && !event.isComposing && event.keyCode !== 229) {
      search();
    }
  });
  element("question-send").addEventListener("click", () =>
    sendAnswer(element("question-input").value),
  );
  element("question-input").addEventListener("keydown", (event) => {
    // Not the Enter that finishes an input method's conversion.
    if (event.key === "Enter" && !event.isComposing && event.keyCode !== 229) {
      sendAnswer(element("question-input").value);
    }
  });
  element("question-yes").addEventListener("click", () => sendAnswer("y"));
  element("question-no").addEventListener("click", () => sendAnswer("n"));
  element("wizard-cancel").addEventListener("click", cancelAdd);
  element("wizard-close").addEventListener("click", () => {
    element("wizard").hidden = true;
    setWizardOpen(false);
  });
});
