// SPDX-License-Identifier: GPL-3.0-or-later
// A very small DOM for the tests: enough HTML parsing and selectors to run the episode adapters (episodes.js) on saved
// pages without a browser or a dependency. Tags, attributes, text, comments skipped; selectors: tag, #id, .class,
// [attr], [attr=v], [attr*=v], [attr^=v], [attr$=v], :not(simple), descendant and child combinators, comma lists.
"use strict";

// Like the browser's NodeList / HTMLCollection: index access, length, item(), iteration (and forEach for NodeList),
// but none of Array's map, find, filter, findIndex… so code that treats them as arrays fails here as it would there.
function collection(items, kind) {
  const c = Object.create(kind === "NodeList" ? NodeListProto : HTMLCollectionProto);
  items.forEach((n, i) => { c[i] = n; });
  Object.defineProperty(c, "length", { value: items.length });
  return c;
}
const HTMLCollectionProto = {
  item(i) { return this[i] || null; },
  *[Symbol.iterator]() { for (let i = 0; i < this.length; i++) yield this[i]; },
};
const NodeListProto = Object.assign(Object.create(HTMLCollectionProto), {
  forEach(fn, self) { for (let i = 0; i < this.length; i++) fn.call(self, this[i], i, this); },
});

const VOID = new Set(["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"]);
const RAW = new Set(["script", "style", "textarea", "title"]);

class Node {
  constructor(tagName, attrs, doc) {
    this.tagName = tagName ? tagName.toUpperCase() : null;
    this.attrs = attrs || {};
    this.kids = [];
    this.nodes = [];
    this.parentElement = null;
    this.ownerDocument = doc;
    this.text = "";
    this.clicked = 0;
  }
  get children() { return collection(this.kids, "HTMLCollection"); }
  get childNodes() { return collection(this.nodes, "NodeList"); }
  get id() { return this.attrs.id || ""; }
  get className() { return this.attrs.class || ""; }
  get classList() {
    const list = this.className.split(/\s+/).filter(Boolean);
    return { contains: (c) => list.includes(c) };
  }
  get dataset() {
    const out = {};
    for (const [k, v] of Object.entries(this.attrs)) {
      if (k.startsWith("data-")) out[k.slice(5).replace(/-([a-z])/g, (m, c) => c.toUpperCase())] = v;
    }
    return out;
  }
  getAttribute(k) { return k in this.attrs ? this.attrs[k] : null; }
  hasAttribute(k) { return k in this.attrs; }
  setAttribute(k, v) { this.attrs[k] = String(v); }
  get textContent() {
    if (this.tagName === null) return this.text;
    return this.nodes.map((c) => c.textContent).join("");
  }
  get innerText() { return this.textContent; }
  get selected() { return this.hasAttribute("selected"); }
  get value() { return this.getAttribute("value") || ""; }
  get href() { return this.resolve(this.getAttribute("href")); }
  get src() { return this.resolve(this.getAttribute("src")); }
  resolve(v) {
    if (v == null) return "";
    try { return new URL(v, this.ownerDocument.baseURI).href; } catch (e) { return v; }
  }
  get nextElementSibling() { return this.sibling(1); }
  get previousElementSibling() { return this.sibling(-1); }
  sibling(step) {
    const p = this.parentElement;
    if (!p) return null;
    const i = p.kids.indexOf(this);
    return p.kids[i + step] || null;
  }
  click() {
    this.clicked++;
    if (this.ownerDocument.onclick) this.ownerDocument.onclick(this);
  }
  closest(sel) {
    for (let n = this; n && n.tagName; n = n.parentElement) if (matches(n, parse(sel))) return n;
    return null;
  }
  matches(sel) { return matches(this, parse(sel)); }
  querySelectorAll(sel) {
    const groups = parse(sel);
    const out = [];
    const walk = (n) => {
      for (const c of n.kids) {
        if (matches(c, groups)) out.push(c);
        walk(c);
      }
    };
    walk(this);
    return collection(out, "NodeList");
  }
  querySelector(sel) { return this.querySelectorAll(sel)[0] || null; }
}

/** Selector groups: [[{comb, simple}], …], each simple {tag, id, classes, attrs, not}. */
function parse(sel) {
  return sel.split(",").map((part) => {
    const steps = [];
    const re = /\s*(>)?\s*([^\s>]+)/g;
    let m;
    while ((m = re.exec(part.trim()))) steps.push({ comb: m[1] ? ">" : " ", simple: simple(m[2]) });
    return steps;
  });
}

function simple(s) {
  const out = { tag: null, id: null, classes: [], attrs: [], not: [] };
  const re = /(:not\(([^)]*)\))|(#[\w-]+)|(\.[\w-]+)|(\[([\w-]+)(?:([*^$]?=)"?([^"\]]*)"?)?\])|([\w-]+|\*)/g;
  let m;
  while ((m = re.exec(s))) {
    if (m[1]) out.not.push(simple(m[2]));
    else if (m[3]) out.id = m[3].slice(1);
    else if (m[4]) out.classes.push(m[4].slice(1));
    else if (m[5]) out.attrs.push({ name: m[6], op: m[7] || null, value: m[8] });
    else if (m[9] && m[9] !== "*") out.tag = m[9].toUpperCase();
  }
  return out;
}

function one(n, s) {
  if (s.tag && n.tagName !== s.tag) return false;
  if (s.id && n.id !== s.id) return false;
  for (const c of s.classes) if (!n.classList.contains(c)) return false;
  for (const a of s.attrs) {
    const v = n.getAttribute(a.name);
    if (v === null) return false;
    if (a.op === "=" && v !== a.value) return false;
    if (a.op === "*=" && !v.includes(a.value)) return false;
    if (a.op === "^=" && !v.startsWith(a.value)) return false;
    if (a.op === "$=" && !v.endsWith(a.value)) return false;
  }
  for (const x of s.not) if (one(n, x)) return false;
  return true;
}

function matches(n, groups) {
  return groups.some((steps) => chain(n, steps, steps.length - 1));
}

function chain(n, steps, i) {
  if (!one(n, steps[i].simple)) return false;
  if (i === 0) return true;
  if (steps[i].comb === ">") return !!n.parentElement && n.parentElement.tagName && chain(n.parentElement, steps, i - 1);
  for (let p = n.parentElement; p && p.tagName; p = p.parentElement) if (chain(p, steps, i - 1)) return true;
  return false;
}

function decode(s) {
  return s.replace(/&(#x?[0-9a-f]+|amp|lt|gt|quot|apos|nbsp);/gi, (m, e) => {
    const named = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " " }[e.toLowerCase()];
    if (named) return named;
    return String.fromCodePoint(e[1].toLowerCase() === "x" ? parseInt(e.slice(2), 16) : parseInt(e.slice(1), 10));
  });
}

/** A document from HTML, at `url` (for links and location). */
function parseHTML(html, url = "https://example.com/") {
  const doc = new Node("#document", {}, null);
  doc.tagName = null;
  doc.ownerDocument = doc;
  doc.baseURI = url;
  doc.location = new URL(url);
  const stack = [doc];
  const top = () => stack[stack.length - 1];
  const add = (n) => {
    const p = top();
    n.parentElement = p === doc ? null : p;
    n.parent = p;
    if (n.tagName) p.kids.push(n);
    p.nodes.push(n);
  };
  const re = /<!--[\s\S]*?-->|<!DOCTYPE[^>]*>|<\/([a-zA-Z][\w-]*)\s*>|<([a-zA-Z][\w-]*)((?:\s+[^\s=>\/]+(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+))?)*)\s*(\/?)>|([^<]+|<)/g;
  let m;
  while ((m = re.exec(html))) {
    if (m[1]) {
      const tag = m[1].toUpperCase();
      for (let i = stack.length - 1; i > 0; i--) {
        if (stack[i].tagName === tag) {
          stack.length = i;
          break;
        }
      }
    } else if (m[2]) {
      const tag = m[2].toLowerCase();
      const attrs = {};
      const ar = /([^\s=>\/]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?/g;
      let a;
      while ((a = ar.exec(m[3] || ""))) attrs[a[1].toLowerCase()] = decode(a[2] ?? a[3] ?? a[4] ?? "");
      const n = new Node(tag, attrs, doc);
      add(n);
      if (RAW.has(tag)) {
        const end = html.toLowerCase().indexOf(`</${tag}`, re.lastIndex);
        const stop = end < 0 ? html.length : end;
        const t = new Node(null, null, doc);
        t.text = tag === "title" || tag === "textarea" ? decode(html.slice(re.lastIndex, stop)) : html.slice(re.lastIndex, stop);
        n.nodes.push(t);
        re.lastIndex = stop;
      } else if (!VOID.has(tag) && !m[4]) {
        stack.push(n);
      }
    } else if (m[5] !== undefined && !m[0].startsWith("<!")) {
      const t = new Node(null, null, doc);
      t.text = decode(m[5]);
      add(t);
    }
  }
  doc.documentElement = doc.kids[0] || null;
  doc.body = doc.querySelector("body");
  doc.head = doc.querySelector("head");
  Object.defineProperty(doc, "title", { get: () => { const t = doc.querySelector("title"); return t ? t.textContent.trim() : ""; } });
  return doc;
}

module.exports = { parseHTML };
