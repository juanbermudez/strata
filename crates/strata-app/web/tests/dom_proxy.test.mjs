import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { createDomProxy } from "../dom_proxy.js";

class Element {
  children = [];
  style = {};
  attributes = new Map();
  listeners = new Map();
  parentNode = null;
  content = "";
  value = "";
  selectionStart = 0;
  selectionEnd = 0;
  selectionDirection = "none";

  constructor(doc, tag) {
    this.ownerDocument = doc;
    this.tag = tag;
  }

  setAttribute(key, value) { this.attributes.set(key, String(value)); }
  getAttribute(key) { return this.attributes.get(key) ?? null; }
  removeAttribute(key) { this.attributes.delete(key); }

  get textContent() {
    return this.content + this.children.map(child => child.textContent).join("");
  }

  set textContent(value) {
    for (const child of [...this.children]) child.remove();
    this.content = String(value);
  }

  get nextSibling() {
    if (!this.parentNode) return null;
    const siblings = this.parentNode.children;
    return siblings[siblings.indexOf(this) + 1] ?? null;
  }

  appendChild(child) { return this.insertBefore(child, null); }

  insertBefore(child, next) {
    child.remove();
    const index = next ? this.children.indexOf(next) : this.children.length;
    assert.ok(index >= 0);
    this.children.splice(index, 0, child);
    child.parentNode = this;
    return child;
  }

  remove() {
    if (!this.parentNode) return;
    const siblings = this.parentNode.children;
    siblings.splice(siblings.indexOf(this), 1);
    this.parentNode = null;
    if (this.all().includes(this.ownerDocument.activeElement)) this.ownerDocument.activeElement = null;
  }

  replaceWith(other) {
    if (!this.parentNode) return;
    this.parentNode.insertBefore(other, this);
    this.remove();
  }

  all() { return [this, ...this.children.flatMap(el => el.all())]; }
  tags(tag) { return this.all().filter(el => el.tag === tag); }
  named(name) { return this.all().find(el => el.getAttribute("aria-label") === name); }

  addEventListener(type, listener) {
    assert.ok(!this.listeners.has(type));
    this.listeners.set(type, listener);
  }

  fire(type, data = {}) { this.listeners.get(type)?.({ type, ...data }); }

  focus() {
    const doc = this.ownerDocument;
    if (this.disabled || doc.activeElement === this || !doc.root.all().includes(this)) return;
    doc.activeElement?.blur();
    doc.activeElement = this;
    this.fire("focus");
  }

  blur() {
    if (this.ownerDocument.activeElement !== this) return;
    this.ownerDocument.activeElement = null;
    this.fire("blur");
  }

  setSelectionRange(start, end, direction = "none") {
    this.selectionStart = Math.min(start, this.value.length);
    this.selectionEnd = Math.min(end, this.value.length);
    this.selectionDirection = direction;
  }
}

function setup(t, options = {}) {
  const doc = { activeElement: null, createElement(tag) { return new Element(this, tag); } };
  const root = doc.root = doc.createElement("div");
  const events = [];
  const proxy = createDomProxy({ root, doc, onEvent: event => events.push(event), ...options });
  t.after(() => proxy.destroy());
  const apply = (revision, ...patches) => proxy.apply({ revision, patches });
  return { root, doc, events, apply, destroy: proxy.destroy };
}

function upsert(id, role, fields = {}) {
  return {
    op: "upsert",
    node: {
      id, parent: null, role, name: "Run", value: null,
      rect_px: { x: 16, y: 24, w: 120, h: 36 }, layer: 10,
      disabled: false, focused: false, modal: false, live_polite: false,
      children: [], table_rows: [], ...fields,
    },
  };
}

const focus = id => ({ op: "focus", id });
const remove = id => ({ op: "remove", id });
const announce = (text, assertive = false) => ({ op: "announce", text, assertive });

test("the raw module fits the budget and keeps the proxy accessible", () => {
  const source = readFileSync(new URL("../dom_proxy.js", import.meta.url));
  assert.ok(source.length <= 15_000, source.length + " raw bytes");
  assert.doesNotMatch(source.toString(), /display["']?\s*[:=]\s*["']?none|visibility["']?\s*[:=]\s*["']?hidden/i);
});

test("applies only newer revisions and preserves the control across edits", t => {
  const { root, doc, events, apply } = setup(t);
  assert.equal(apply(1, upsert(7, "button", { focused: true })), true);
  const button = root.named("Run");
  assert.equal(button.tag, "button");
  assert.equal(button.getAttribute("role"), "button");
  assert.equal(button.getAttribute("tabindex"), "0");
  assert.equal(doc.activeElement, button);
  button.fire("click");
  assert.deepEqual(events, [{ type: "activate", id: 7 }]);

  assert.equal(apply(1, remove(7)), false);
  assert.equal(apply(0, announce("Old"), upsert(9, "text_input"), focus(9)), false);
  assert.equal(root.textContent, "");
  assert.equal(doc.activeElement, button);
  assert.equal(root.tags("input").length, 0);

  apply(3, upsert(7, "button", { name: "Wait", disabled: true }));
  assert.equal(root.named("Wait"), button);
  assert.equal(button.getAttribute("aria-disabled"), "true");
  assert.equal(button.getAttribute("tabindex"), "-1");
  button.fire("click");
  assert.equal(events.length, 1);
  apply(4, focus(7));
  assert.equal(doc.activeElement, null);
  apply(5, remove(7));
  assert.equal(root.tags("button").length, 0);
});

test("parent links, child order, positioning and modal state follow patches", t => {
  const { root, apply } = setup(t);
  const parent = { name: "Options", modal: true, children: [3, 2] };
  apply(1,
    upsert(2, "button", { parent: 1 }),
    upsert(1, "dialog", parent),
    upsert(3, "region", { parent: 1, name: "Details" }),
    upsert(4, "static_text", { parent: 3, name: "A < B" }),
    upsert(5, "window", { name: "Panel" }),
    upsert(6, "generic_container", { name: "List" }),
    upsert(7, "live_region", { name: "Updates", live_polite: true }),
    upsert(8, "text_input", { name: "Name", focused: true }));
  const dialog = root.named("Options");
  const button = root.named("Run");
  assert.equal(dialog.getAttribute("aria-modal"), "true");
  assert.equal(dialog.getAttribute("role"), "dialog");
  assert.equal(root.named("Panel").getAttribute("role"), "dialog");
  assert.equal(root.named("List").getAttribute("role"), "group");
  assert.equal(root.named("Updates").getAttribute("aria-live"), "polite");
  assert.equal(button.parentNode, dialog);
  assert.equal(root.named("Details").nextSibling, button);
  assert.equal(root.named("Details").textContent, "A < B");
  assert.equal(button.style.position, "fixed");
  assert.equal(button.style.left, "16px");
  assert.equal(button.style.top, "24px");
  assert.equal(button.style.width, "120px");
  assert.equal(button.style.height, "36px");
  assert.equal(button.style.zIndex, "10");
  assert.equal(button.style.clipPath, "inset(50%)");
  for (const el of root.all()) {
    assert.notEqual(el.style.display, "none");
    assert.notEqual(el.style.visibility, "hidden");
    assert.notEqual(el.getAttribute("aria-hidden"), "true");
  }

  apply(2, upsert(1, "dialog", { ...parent, children: [2, 3], modal: false }));
  assert.equal(dialog.getAttribute("aria-modal"), null);
  assert.equal(button.nextSibling, root.named("Details"));
  apply(3, upsert(2, "button", { parent: 5 }));
  assert.equal(button.parentNode, root.named("Panel"));
  apply(4, remove(1));
  assert.equal(root.named("Details"), undefined);
  assert.equal(root.named("Run"), button);
});

test("native summary cells remain reachable beside an image and inside a table", t => {
  const { root, apply } = setup(t);
  const table_rows = [["Time", "Reading"], ["2", "<3"]];
  apply(1, upsert(1, "image", { name: "Plot", table_rows }));
  const image = root.named("Plot");
  assert.equal(image.getAttribute("role"), "img");
  const [table] = root.tags("table");
  assert.equal(image.nextSibling, table);
  assert.equal(table.getAttribute("aria-label"), "Plot");
  assert.equal(table.getAttribute("tabindex"), "0");
  assert.deepEqual(table.tags("tr").map(row => row.tags("td").map(cell => cell.textContent)), table_rows);
  const first = table.tags("td")[0];
  apply(2, upsert(1, "image", {
    name: "Plot", table_rows: structuredClone(table_rows), rect_px: { x: 20, y: 80, w: 40, h: 60 },
  }));
  assert.equal(root.tags("table")[0], table);
  assert.equal(table.style.top, "80px");
  assert.equal(table.tags("td")[0], first);
  apply(3, upsert(1, "image", { name: "Plot", table_rows: [["New"]] }));
  assert.equal(table.textContent, "New");
  apply(4, upsert(1, "image", { name: "Plot" }));
  assert.equal(root.tags("table").length, 0);
  apply(5, upsert(1, "table", { table_rows }));
  assert.equal(root.tags("table").length, 1);
  assert.equal(root.tags("td").length, 4);
  apply(6, upsert(1, "table"), upsert(2, "row", { parent: 1 }), upsert(3, "cell", { parent: 2, value: "4" }));
  assert.equal(root.tags("tr")[0].getAttribute("role"), "row");
  assert.equal(root.tags("td")[0].getAttribute("role"), "cell");
  assert.equal(root.tags("table")[0].textContent, "4");
});

test("removing a subtree retires its editor but keeps children moved in the same diff", t => {
  const { root, doc, apply, events } = setup(t);
  apply(1, upsert(1, "dialog", { children: [2, 3], name: "Dialog" }),
    upsert(2, "text_input", { parent: 1, name: "Name", focused: true }),
    upsert(3, "button", { parent: 1 }));
  const input = doc.activeElement;
  const button = root.named("Run");
  apply(2, remove(1), upsert(3, "button"));
  assert.equal(doc.activeElement, null);
  assert.equal(root.named("Run"), button);
  input.fire("compositionend", { data: "字" });
  assert.deepEqual(events, []);
  apply(3, upsert(1, "region", { name: "New" }), focus(2));
  assert.equal(root.named("Name"), undefined);
  assert.equal(root.tags("input").length, 0);
});

test("live bursts coalesce per priority and drain without further diffs", t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1000 });
  const { root, apply, destroy } = setup(t, { now: () => Date.now(), minAnnounceMs: 80 });
  const region = priority => root.all().find(el => el.getAttribute("aria-live") === priority);
  const polite = region("polite");
  const urgent = region("assertive");
  apply(1, announce("Ready"), announce("One"), announce("Two"));
  assert.equal(polite.textContent, "Ready");
  t.mock.timers.tick(30);
  apply(2, announce("Alert", true), announce("Stop", true));
  t.mock.timers.tick(49);
  assert.equal(urgent.textContent, "");
  t.mock.timers.tick(1);
  assert.equal(urgent.textContent, "Stop");
  assert.equal(polite.textContent, "Ready");
  t.mock.timers.tick(80);
  assert.equal(polite.textContent, "Two");
  apply(3, announce("Pending"));
  destroy();
  t.mock.timers.tick(100);
  assert.equal(polite.textContent, "Two");
  assert.equal(root.children.length, 0);
});

test("IME preedit survives repositioning and produces a single committed edit", t => {
  const { root, doc, events, apply } = setup(t);
  const field = { name: "Name", value: "A" };
  apply(1, upsert(0, "text_input", field));
  assert.equal(root.tags("input").length, 0);
  assert.equal(root.named("Name").getAttribute("role"), "textbox");
  apply(2, focus(0));
  const [input] = root.tags("input");
  assert.equal(doc.activeElement, input);
  assert.equal(input.value, "A");
  assert.equal(input.getAttribute("aria-label"), "Name");
  assert.equal(input.style.left, "16px");
  input.fire("compositionstart");
  input.value = "Aか";
  input.fire("compositionupdate", { data: "か" });
  input.fire("input", { data: "か", isComposing: true });
  const rect_px = { x: -2.25, y: 11.5, w: 201, h: 47 };
  apply(3, upsert(0, "text_input", { ...field, rect_px }));
  assert.equal(doc.activeElement, input);
  assert.equal(input.value, "Aか");
  assert.equal(input.style.left, "-2.25px");
  assert.equal(input.style.top, "11.5px");
  assert.equal(input.style.width, "201px");
  assert.equal(input.style.height, "47px");
  input.value = "A漢字";
  input.setSelectionRange(3, 3);
  input.fire("compositionend", { data: "漢字" });
  input.fire("input", { data: "漢字" });
  assert.deepEqual(events.map(e => e.action), ["compositionstart", "compositionupdate", "compositionend"]);
  assert.equal(events[1].text, "か");
  assert.deepEqual(events[2], {
    type: "ime_commit", id: 0, action: "compositionend", text: "漢字", value: "A漢字",
    selectionStart: 3, selectionEnd: 3, selectionDirection: "none",
  });
  input.value += "!";
  input.fire("input", { data: "!" });
  assert.equal(events[3].type, "text_input");
  assert.equal(events[3].value, "A漢字!");
  apply(4, remove(0));
  assert.equal(root.tags("input").length, 0);
  assert.equal(doc.activeElement, null);
  input.fire("input", { data: "?" });
  assert.equal(events.length, 4);
});

test("selection, native clipboard actions and focus changes use only the current editor", t => {
  const { root, doc, events, apply } = setup(t);
  apply(1,
    upsert(1, "text_input", { name: "First", value: "ab文字" }),
    upsert(2, "text_input", { name: "Second" }),
    upsert(3, "button"));
  root.named("First").focus();
  const input = doc.activeElement;
  assert.equal(input.tag, "input");
  input.setSelectionRange(2, 4, "backward");
  input.fire("select");
  input.fire("selectionchange");
  input.fire("copy");
  input.fire("cut");
  input.fire("paste", { clipboardData: { getData: format => format === "text/plain" ? "貼付" : "" } });
  assert.deepEqual(events.map(e => [e.action, e.text]),
    [["select", ""], ["copy", "文字"], ["cut", "文字"], ["paste", "貼付"]]);
  for (const e of events) {
    assert.equal(e.id, 1);
    assert.equal(e.type, "text_input");
    assert.deepEqual([e.selectionStart, e.selectionEnd, e.selectionDirection], [2, 4, "backward"]);
  }
  apply(2, upsert(1, "text_input", { name: "First", value: "12345" }));
  assert.equal(input.value, "12345");
  assert.deepEqual([input.selectionStart, input.selectionEnd], [2, 4]);
  apply(3, focus(2));
  assert.equal(root.tags("input").length, 1);
  assert.equal(doc.activeElement, root.named("Second"));
  apply(4, focus(null));
  assert.equal(doc.activeElement, null);
  assert.equal(root.tags("input").length, 0);
  apply(5, focus(1));
  apply(6, focus(3));
  assert.equal(doc.activeElement, root.named("Run"));
  assert.equal(root.tags("input").length, 0);
  root.named("Second").focus();
  doc.activeElement.blur();
  assert.equal(root.tags("input").length, 0);
});
