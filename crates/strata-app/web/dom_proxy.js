const roles = {
  generic_container: "group",
  window: "dialog",
  region: "region",
  button: "button",
  static_text: null,
  text_input: "textbox",
  table: "table",
  row: "row",
  cell: "cell",
  image: "img",
  dialog: "dialog",
  live_region: "status",
};

const tags = { button: "button", table: "table", row: "tr", cell: "td", static_text: "span" };

function attr(el, name, value) {
  if (value == null) el.removeAttribute(name);
  else el.setAttribute(name, String(value));
}

function position(el, { x, y, w, h }, layer = 0) {
  Object.assign(el.style, {
    position: "fixed", left: x + "px", top: y + "px",
    width: w + "px", height: h + "px", zIndex: String(layer),
    boxSizing: "border-box", margin: "0", padding: "0", border: "0",
    opacity: "0", pointerEvents: "none", clipPath: "inset(50%)",
  });
}

function announcements(root, create, now, interval) {
  const regions = ["polite", "assertive"].map(priority => {
    const el = create("div");
    attr(el, "aria-live", priority);
    attr(el, "aria-atomic", true);
    position(el, { x: 0, y: 0, w: 1, h: 1 });
    root.appendChild(el);
    return el;
  });
  const pending = new Map();
  let last = -Infinity;
  let timer;

  function flush() {
    clearTimeout(timer);
    if (!pending.size) return;
    const time = now();
    const delay = last + interval - time;
    if (delay > 0) {
      timer = setTimeout(flush, delay);
      return;
    }
    const index = pending.has(1) ? 1 : 0;
    regions[index].textContent = pending.get(index);
    pending.delete(index);
    last = time;
    if (pending.size) timer = setTimeout(flush, interval);
  }

  return {
    push({ text, assertive }) {
      pending.set(assertive ? 1 : 0, text);
      flush();
    },
    destroy() {
      clearTimeout(timer);
      for (const el of regions) el.remove();
    },
  };
}

function bindEditor(input, id, onEvent) {
  let composing = false;
  let committed;
  let selection;

  function send(action, text, type = "text_input") {
    const { value, selectionStart, selectionEnd, selectionDirection } = input;
    selection = [selectionStart, selectionEnd, selectionDirection].join("/");
    onEvent({ type, id, action, text, value, selectionStart, selectionEnd, selectionDirection });
  }

  input.addEventListener("compositionstart", () => {
    composing = true;
    committed = undefined;
    send("compositionstart", "");
  });
  input.addEventListener("compositionupdate", e => send("compositionupdate", e.data));
  input.addEventListener("compositionend", e => {
    composing = false;
    committed = input.value;
    send("compositionend", e.data, "ime_commit");
  });
  input.addEventListener("input", e => {
    if (composing || e.isComposing) return;
    const echo = input.value === committed;
    committed = undefined;
    if (!echo) send("input", e.data ?? "");
  });
  function select() {
    const range = [input.selectionStart, input.selectionEnd, input.selectionDirection].join("/");
    if (!composing && range !== selection) send("select", "");
  }
  input.addEventListener("select", select);
  input.addEventListener("selectionchange", select);
  for (const action of ["copy", "cut", "paste"]) {
    input.addEventListener(action, e => {
      const text = action === "paste" ? e.clipboardData?.getData("text/plain") ?? ""
        : input.value.slice(input.selectionStart, input.selectionEnd);
      send(action, text);
    });
  }
  return value => {
    if (composing || value === input.value) return;
    const { selectionStart, selectionEnd, selectionDirection } = input;
    input.value = value;
    input.setSelectionRange(selectionStart, selectionEnd, selectionDirection);
    committed = undefined;
  };
}

export function createDomProxy({
  root, doc = root.ownerDocument, now = () => performance.now(),
  onEvent = () => {}, minAnnounceMs = 250,
}) {
  const create = tag => doc.createElement(tag);
  const tree = create("div");
  root.appendChild(tree);
  const live = announcements(root, create, now, minAnnounceMs);
  const nodes = new Map();
  const children = new Map();
  const dirty = new Set();
  let revision = -1;
  let focused = null;

  function updateTable(entry, previous) {
    const { node, el } = entry;
    const { table_rows: rows, role, parent, name, rect_px, layer, disabled } = node;
    if (!rows.length) {
      entry.body?.remove();
      entry.summary?.remove();
      entry.body = entry.summary = null;
      return;
    }
    if (role !== "table") {
      if (!entry.summary) {
        entry.summary = create("table");
        dirty.add(parent);
      }
      position(entry.summary, rect_px, layer);
      attr(entry.summary, "aria-label", name);
      attr(entry.summary, "tabindex", disabled ? -1 : 0);
    }
    if (rows.length === previous?.length && rows.every((row, i) =>
      row.length === previous[i].length && row.every((cell, j) => cell === previous[i][j])
    )) return;
    const table = entry.summary ?? el;
    const body = create("tbody");
    for (const row of rows) {
      const tr = body.appendChild(create("tr"));
      for (const cell of row) tr.appendChild(create("td")).textContent = cell;
    }
    if (entry.body) entry.body.replaceWith(body);
    else table.appendChild(body);
    entry.body = body;
  }

  function update(entry) {
    const { node, el, sync } = entry;
    const { role, name, value, disabled, modal, rect_px, layer, table_rows } = node;
    const interactive = role === "button" || role === "text_input";
    position(el, rect_px, layer);
    attr(el, "role", roles[role]);
    attr(el, "aria-label", role === "static_text" ? null : name);
    attr(el, "aria-disabled", disabled);
    attr(el, "aria-modal", modal && roles[role] === "dialog" ? true : null);
    attr(el, "aria-live", node.live_polite ? "polite" : role === "live_region" ? "assertive" : null);
    const navigable = interactive || (role === "table" && table_rows.length);
    attr(el, "tabindex", !disabled && navigable ? 0 : -1);
    if (role === "button" || sync) el.disabled = disabled;
    if (sync) {
      el.style.clipPath = "none";
      sync(value ?? "");
    } else if (entry.text) {
      const content = value ?? (role === "static_text" ? name : "");
      if (entry.text.textContent !== content) entry.text.textContent = content;
    }
  }

  function closeEditor(entry) {
    if (!entry.sync) return;
    const input = entry.el;
    entry.sync = null;
    entry.el = entry.standby;
    update(entry);
    input.replaceWith(entry.el);
  }

  function focus(id) {
    const entry = nodes.get(id);
    if (!entry || entry.node.disabled) return;
    if (entry.node.role === "text_input" && !entry.sync) {
      const input = create("input");
      input.type = "text";
      input.value = entry.node.value ?? "";
      entry.standby = entry.el;
      entry.el = input;
      const current = () => nodes.get(id) === entry && entry.el === input;
      entry.sync = bindEditor(input, id, event => {
        if (current()) onEvent(event);
      });
      input.addEventListener("blur", () => {
        if (current()) {
          if (focused === id) focused = null;
          closeEditor(entry);
        }
      });
      update(entry);
      entry.standby.replaceWith(input);
    }
    focused = id;
    if (doc.activeElement !== entry.el) entry.el.focus({ preventScroll: true });
  }

  function upsert(node) {
    const { id, role, parent } = node;
    let entry = nodes.get(id);
    if (entry && entry.node.role !== role) {
      remove(id);
      entry = null;
    }
    if (!entry || entry.node.parent !== parent) {
      if (entry) {
        unlink(entry.node);
        entry.el.remove();
        entry.summary?.remove();
      }
      if (!children.has(parent)) children.set(parent, new Set());
      children.get(parent).add(id);
      dirty.add(parent);
    }
    if (!entry) {
      const el = create(tags[role] ?? "div");
      entry = { el };
      nodes.set(id, entry);
      if (role !== "table" && role !== "row") entry.text = el.appendChild(create("span"));
      if (role === "button") {
        el.type = "button";
        el.addEventListener("click", () => {
          if (nodes.get(id) === entry && !entry.node.disabled) onEvent({ type: "activate", id });
        });
      }
      el.addEventListener("focus", () => focus(id));
      el.addEventListener("blur", () => {
        if (focused === id && !entry.sync) focused = null;
      });
    }
    const previous = entry.node?.table_rows;
    entry.node = node;
    update(entry);
    if (node.table_rows.length || entry.body) updateTable(entry, previous);
    dirty.add(id);
  }

  function unlink({ id, parent }) {
    const group = children.get(parent);
    group.delete(id);
    if (!group.size) children.delete(parent);
  }

  function remove(id) {
    const entry = nodes.get(id);
    if (!entry) return;
    if (focused === id) focused = null;
    unlink(entry.node);
    nodes.delete(id);
    entry.el.remove();
    entry.summary?.remove();
  }

  function removeDescendants(id) {
    for (const child of children.get(id) ?? []) {
      remove(child);
      removeDescendants(child);
    }
  }

  function order(parent) {
    const group = children.get(parent);
    if (!group) return;
    const container = parent == null ? tree : nodes.get(parent)?.el;
    const ids = new Set(nodes.get(parent)?.node.children);
    for (const id of group) ids.add(id);
    let next = null;
    for (const id of [...ids].reverse()) {
      if (!group.has(id)) continue;
      const { el, summary } = nodes.get(id);
      for (const item of [summary, el]) {
        if (!item) continue;
        if (!container) item.remove();
        else if (item.parentNode !== container || item.nextSibling !== next) {
          container.insertBefore(item, next);
        }
        next = item;
      }
    }
  }

  function apply(diff) {
    if (diff.revision <= revision) return false;
    revision = diff.revision;
    let target = focused;
    const removed = [];
    for (const patch of diff.patches) {
      const { op, node, id } = patch;
      if (op === "upsert") {
        if (node.focused && !node.disabled) target = node.id;
        else if (target === node.id && (node.disabled || nodes.get(node.id)?.node.focused)) {
          target = null;
        }
        upsert(node);
      } else if (op === "remove") {
        if (target === id) target = null;
        remove(id);
        removed.push(id);
      } else if (op === "focus") {
        target = id;
      } else if (op === "announce") {
        live.push(patch);
      }
    }
    for (const id of removed) {
      if (!nodes.has(id)) removeDescendants(id);
    }
    for (const id of dirty) order(id);
    dirty.clear();
    if (target == null) nodes.get(focused)?.el.blur();
    else focus(target);
    return true;
  }

  function destroy() {
    live.destroy();
    tree.remove();
    nodes.clear();
    children.clear();
    revision = Infinity;
  }

  return { apply, destroy };
}
