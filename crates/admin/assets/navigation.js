// The Navigation page: the admin's menus as lanes of cards, dragged or moved
// with buttons, previewed in the real top bar, and saved for a scope.
(function () {
  "use strict";
  var host = document.querySelector(".lat-navboard");
  if (!host) return;
  var base = host.getAttribute("data-base");
  var words = JSON.parse(host.querySelector("[data-navboard-words]").textContent);
  var root = host.querySelector("[data-navboard-root]");
  var nav = document.querySelector(".lat-topnav__nav");
  var navOriginal = nav ? nav.innerHTML : "";
  var data, state, saved, dirty = false, resetArmed = false;

  function csrf() {
    try { return JSON.parse(document.body.getAttribute("hx-headers") || "{}")["X-CSRF-Token"] || ""; } catch (e) { return ""; }
  }
  function flash(text, level) {
    if (window.lat && window.lat.flash) window.lat.flash(text, level); else window.status = text;
  }
  function el(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  }

  // The board's own copy of the lists: top entries with their children, and
  // groups with their items, each entry a card object from the server.
  function load(d) {
    data = d;
    state = {
      top: d.top.map(function (c) { return { card: c, children: c.children.slice() }; }),
      groups: d.groups.map(function (g) { return { name: g.name, items: g.items.slice() }; })
    };
    saved = JSON.stringify(posted());
    dirty = false;
    resetArmed = false;
    draw();
  }

  function posted() {
    return {
      top: state.top.map(function (t) { return { key: t.card.key, children: t.children.map(function (c) { return c.key; }) }; }),
      groups: state.groups.map(function (g) { return { name: g.name, items: g.items.map(function (c) { return c.key; }) }; })
    };
  }

  function changed() {
    dirty = JSON.stringify(posted()) !== saved;
    draw();
    preview();
  }

  // Every list a card can sit in, as [id, label, array].
  function lists() {
    var out = [["top", words.topBar, null]];
    state.top.forEach(function (t, i) {
      if (t.children.length || t.card.kind === "section") out.push(["section:" + i, words.topBar + " › " + t.card.label, t.children]);
    });
    state.groups.forEach(function (g, i) { out.push(["group:" + i, words.settings + " › " + g.name, g.items]); });
    return out;
  }

  function isSection(entry) { return entry && entry.children && entry.children.length > 0; }

  // Takes the card `key` out of wherever it is: answers [card, children].
  function take(key) {
    for (var i = 0; i < state.top.length; i++) {
      if (state.top[i].card.key === key) { var t = state.top.splice(i, 1)[0]; return [t.card, t.children]; }
      var ci = indexOf(state.top[i].children, key);
      if (ci >= 0) return [state.top[i].children.splice(ci, 1)[0], []];
    }
    for (var g = 0; g < state.groups.length; g++) {
      var gi = indexOf(state.groups[g].items, key);
      if (gi >= 0) return [state.groups[g].items.splice(gi, 1)[0], []];
    }
    return [null, []];
  }
  function indexOf(arr, key) {
    for (var i = 0; i < arr.length; i++) if (arr[i].key === key) return i;
    return -1;
  }
  function find(key) {
    for (var i = 0; i < state.top.length; i++) {
      if (state.top[i].card.key === key) return { list: "top", index: i };
      var ci = indexOf(state.top[i].children, key);
      if (ci >= 0) return { list: "section:" + i, index: ci };
    }
    for (var g = 0; g < state.groups.length; g++) {
      var gi = indexOf(state.groups[g].items, key);
      if (gi >= 0) return { list: "group:" + g, index: gi };
    }
    return null;
  }

  // Puts `key` into list `target` at `at` (the end when left out), keeping
  // Dashboard first and Settings last, and a section out of other lists.
  function put(key, target, at) {
    var from = find(key);
    if (!from) return;
    var entry = from.list === "top" ? state.top[from.index] : null;
    var card = entry ? entry.card : null;
    if ((card && card.fixed) || (target !== "top" && target.indexOf("section:") === 0 && isSection(entry))) return;
    var cardAt = from.list === "top" ? state.top[from.index].card
      : from.list.indexOf("section:") === 0 ? state.top[+from.list.split(":")[1]].children[from.index]
      : state.groups[+from.list.split(":")[1]].items[from.index];
    if (cardAt.kind !== "link" && target !== from.list) return;
    // A section moved to Settings becomes one entry there.
    var sectionKey = target.indexOf("section:") === 0 ? state.top[+target.split(":")[1]].card.key : null;
    var took = take(key);
    var arr;
    if (target === "top") {
      arr = state.top;
      var item = { card: took[0], children: took[1] };
      var max = arr.length - (arr.length && arr[arr.length - 1].card.key === "settings" ? 1 : 0);
      var min = arr.length && arr[0].card.key === "dashboard" ? 1 : 0;
      at = at == null ? max : Math.max(min, Math.min(at, max));
      arr.splice(at, 0, item);
      return;
    }
    if (target.indexOf("section:") === 0) {
      var s = -1;
      for (var i = 0; i < state.top.length; i++) if (state.top[i].card.key === sectionKey) s = i;
      arr = s >= 0 ? state.top[s].children : null;
    } else {
      arr = state.groups[+target.split(":")[1]].items;
    }
    if (!arr) return;
    at = at == null ? arr.length : Math.max(0, Math.min(at, arr.length));
    arr.splice(at, 0, took[0]);
  }

  function step(key, by) {
    var at = find(key);
    if (!at) return;
    put(key, at.list, at.index + by);
    changed();
  }

  // ---- Drawing ----------------------------------------------------------
  var dragKey = null;

  function chip(source) {
    var text = source === "here" && data.scope !== "site" ? words.hereRole : words[source] || source;
    return el("span", "lat-navboard__chip lat-navboard__chip--" + source, text);
  }

  // A card's opens. A section's tab is counted on every page opened in it,
  // so its own count already holds its entries'.
  function opensOf(card) {
    return data.opens[card.key] || 0;
  }

  function cardNode(card, listId, children) {
    var li = el("li", "lat-navboard__card" + (card.fixed ? " is-fixed" : "") + (card.kind !== "link" ? " is-" + card.kind : ""));
    li.setAttribute("data-key", card.key);
    if (!card.fixed && !data.locked) {
      li.draggable = true;
      li.addEventListener("dragstart", function (e) { dragKey = card.key; e.dataTransfer.effectAllowed = "move"; e.dataTransfer.setData("text/plain", card.key); li.classList.add("is-dragging"); e.stopPropagation(); });
      li.addEventListener("dragend", function () { dragKey = null; li.classList.remove("is-dragging"); clearMarks(); });
    }
    var row = el("div", "lat-navboard__row");
    var ico = el("span", "lat-navboard__ico");
    ico.innerHTML = card.icon || "";
    row.appendChild(ico);
    row.appendChild(el("span", "lat-navboard__label", card.kind === "ruler" ? "—" : card.label));
    row.appendChild(chip(card.source));
    var count = opensOf(card);
    if (card.kind === "link" && !card.fixed) {
      var oc = el("span", "lat-navboard__opens", count + " " + (count === 1 ? words.open : words.opens));
      oc.title = words.opensTitle;
      row.appendChild(oc);
      if (listId === "top" && data.counted_days >= 14 && count < 3 && !data.locked) {
        var hint = el("button", "lat-navboard__chip lat-navboard__chip--seldom", words.seldom);
        hint.type = "button"; hint.title = words.seldomTitle;
        hint.addEventListener("click", function () { var s = li.querySelector(".lat-navboard__move"); if (s) s.focus(); });
        row.appendChild(hint);
      }
    }
    if (card.fixed) { row.title = words.fixed; row.appendChild(el("span", "lat-navboard__chip", words.fixed)); }
    if (!card.fixed && !data.locked) {
      var tools = el("span", "lat-navboard__tools");
      var up = el("button", "lat-btn lat-btn--secondary lat-btn--sm lat-navboard__arrow", "↑");
      up.type = "button"; up.title = words.up; up.setAttribute("aria-label", words.up + ": " + card.label);
      up.addEventListener("click", function () { step(card.key, -1); });
      var down = el("button", "lat-btn lat-btn--secondary lat-btn--sm lat-navboard__arrow", "↓");
      down.type = "button"; down.title = words.down; down.setAttribute("aria-label", words.down + ": " + card.label);
      down.addEventListener("click", function () { step(card.key, 1); });
      tools.appendChild(up); tools.appendChild(down);
      if (card.kind === "link") {
        var sel = el("select", "lat-input lat-navboard__move");
        sel.setAttribute("aria-label", words.moveTo + ": " + card.label);
        var first = el("option", null, words.moveTo + "…"); first.value = ""; sel.appendChild(first);
        lists().forEach(function (l) {
          if (l[0] === listId) return;
          if (children && children.length && l[0].indexOf("section:") === 0) return;
          var o = el("option", null, l[1]); o.value = l[0]; sel.appendChild(o);
        });
        sel.addEventListener("change", function () { if (sel.value) { put(card.key, sel.value); changed(); } });
        tools.appendChild(sel);
      }
      row.appendChild(tools);
    }
    li.appendChild(row);
    return li;
  }

  function listNode(listId, cards, nested) {
    var ul = el("ul", "lat-navboard__list" + (nested ? " lat-navboard__list--nested" : ""));
    ul.setAttribute("data-list", listId);
    cards.forEach(function (c) { ul.appendChild(c); });
    if (!data.locked) {
      ul.addEventListener("dragover", function (e) {
        if (!dragKey) return;
        e.preventDefault(); e.stopPropagation();
        e.dataTransfer.dropEffect = "move";
        clearMarks();
        var before = beforeCard(ul, e.clientY);
        if (before) before.classList.add("is-drop-before"); else ul.classList.add("is-drop-end");
      });
      ul.addEventListener("drop", function (e) {
        if (!dragKey) return;
        e.preventDefault(); e.stopPropagation();
        var before = beforeCard(ul, e.clientY);
        var at = before ? indexIn(ul, before) : null;
        var from = find(dragKey);
        if (from && from.list === listId && at != null && at > from.index) at -= 1;
        put(dragKey, listId, at);
        dragKey = null;
        changed();
      });
    }
    return ul;
  }
  function beforeCard(ul, y) {
    var cards = Array.prototype.filter.call(ul.children, function (c) { return c.classList.contains("lat-navboard__card") && !c.classList.contains("is-dragging"); });
    for (var i = 0; i < cards.length; i++) {
      var r = cards[i].firstChild.getBoundingClientRect();
      if (y < r.top + r.height / 2) return cards[i];
    }
    return null;
  }
  function indexIn(ul, card) {
    var cards = Array.prototype.filter.call(ul.children, function (c) { return c.classList.contains("lat-navboard__card"); });
    return cards.indexOf(card);
  }
  function clearMarks() {
    root.querySelectorAll(".is-drop-before").forEach(function (n) { n.classList.remove("is-drop-before"); });
    root.querySelectorAll(".is-drop-end").forEach(function (n) { n.classList.remove("is-drop-end"); });
  }

  function laneHead(title, list) {
    var h = el("div", "lat-navboard__lanehead");
    h.appendChild(el("h2", null, title));
    var who = data.orders[list];
    if (who && who !== "installed") h.appendChild(chip(who));
    return h;
  }

  function draw() {
    root.innerHTML = "";
    // Bar: scope, status, actions.
    var bar = el("div", "lat-navboard__bar");
    var scope = el("select", "lat-input lat-navboard__scope");
    scope.setAttribute("aria-label", words.everyone);
    data.scopes.forEach(function (s) { var o = el("option", null, s.label); o.value = s.key; if (s.key === data.scope) o.selected = true; scope.appendChild(o); });
    scope.addEventListener("change", function () { fetchBoard(scope.value); });
    bar.appendChild(scope);
    var status = el("span", "lat-help lat-navboard__status", data.locked ? words.locked : dirty ? words.unsaved : "");
    status.setAttribute("role", "status");
    bar.appendChild(status);
    if (!data.locked) {
      var actions = el("span", "lat-navboard__actions");
      var discard = el("button", "lat-btn lat-btn--secondary lat-btn--sm", words.discard);
      discard.type = "button"; discard.disabled = !dirty;
      discard.addEventListener("click", function () { load(data); if (nav) nav.innerHTML = navOriginal; });
      var reset = el("button", "lat-btn lat-btn--secondary lat-btn--sm", resetArmed ? words.resetAsk : words.reset);
      reset.type = "button";
      reset.addEventListener("click", function () {
        if (!resetArmed) { resetArmed = true; draw(); return; }
        send("reset", { scope: data.scope });
      });
      var save = el("button", "lat-btn lat-btn--primary lat-btn--sm", words.save);
      save.type = "button"; save.disabled = !dirty;
      save.addEventListener("click", function () { send("save", { scope: data.scope, arrangement: JSON.stringify(posted()) }); });
      actions.appendChild(discard); actions.appendChild(reset); actions.appendChild(save);
      bar.appendChild(actions);
    }
    root.appendChild(bar);

    var lanes = el("div", "lat-navboard__lanes");
    // The top bar, with each section's entries under it.
    var topLane = el("section", "lat-navboard__lane");
    topLane.appendChild(laneHead(words.topBar, "backend.nav"));
    var topCards = state.top.map(function (t, i) {
      var li = cardNode(t.card, "top", t.children);
      if (t.children.length) {
        var nested = listNode("section:" + i, t.children.map(function (c) { return cardNode(c, "section:" + i, null); }), true);
        li.appendChild(nested);
      }
      return li;
    });
    topLane.appendChild(listNode("top", topCards, false));
    lanes.appendChild(topLane);
    // Settings, group by group.
    var setLane = el("section", "lat-navboard__lane");
    setLane.appendChild(laneHead(words.settings, "backend.settings.groups"));
    state.groups.forEach(function (g, i) {
      var head = el("div", "lat-navboard__grouphead");
      head.appendChild(el("h3", null, g.name));
      if (!data.locked) {
        var gu = el("button", "lat-btn lat-btn--secondary lat-btn--sm lat-navboard__arrow", "↑");
        gu.type = "button"; gu.setAttribute("aria-label", words.up + ": " + g.name);
        gu.addEventListener("click", function () { if (i > 0) { var x = state.groups.splice(i, 1)[0]; state.groups.splice(i - 1, 0, x); changed(); } });
        var gd = el("button", "lat-btn lat-btn--secondary lat-btn--sm lat-navboard__arrow", "↓");
        gd.type = "button"; gd.setAttribute("aria-label", words.down + ": " + g.name);
        gd.addEventListener("click", function () { if (i < state.groups.length - 1) { var x = state.groups.splice(i, 1)[0]; state.groups.splice(i + 1, 0, x); changed(); } });
        head.appendChild(gu); head.appendChild(gd);
      }
      setLane.appendChild(head);
      setLane.appendChild(listNode("group:" + i, g.items.map(function (c) { return cardNode(c, "group:" + i, null); }), false));
    });
    if (!data.locked) {
      var add = el("form", "lat-navboard__newgroup");
      var name = el("input", "lat-input"); name.placeholder = words.groupName; name.setAttribute("aria-label", words.groupName); name.maxLength = 60;
      var addBtn = el("button", "lat-btn lat-btn--secondary lat-btn--sm", words.newGroup); addBtn.type = "submit";
      add.appendChild(name); add.appendChild(addBtn);
      add.addEventListener("submit", function (e) {
        e.preventDefault();
        var n = name.value.trim();
        if (!n || state.groups.some(function (g) { return g.name === n; })) return;
        state.groups.push({ name: n, items: [] });
        changed();
      });
      setLane.appendChild(add);
    }
    lanes.appendChild(setLane);
    root.appendChild(lanes);

    // History.
    var hist = el("details", "lat-navboard__history");
    hist.appendChild(el("summary", null, words.history));
    if (!data.versions.length) hist.appendChild(el("p", "lat-help", words.nothing));
    var hl = el("ul", "lat-navboard__versions");
    data.versions.forEach(function (v, i) {
      var li = el("li");
      li.appendChild(el("span", null, v.at + (v.by ? " · " + v.by : "") + (v.empty ? " · " + words.reset : "")));
      if (i > 0 && !data.locked) {
        var b = el("button", "lat-btn lat-btn--ghost lat-btn--sm", words.restore); b.type = "button";
        b.addEventListener("click", function () { send("restore", { id: v.id }); });
        li.appendChild(b);
      }
      hl.appendChild(li);
    });
    hist.appendChild(hl);
    root.appendChild(hist);
  }

  // ---- The real top bar as a preview -------------------------------------
  function preview() {
    if (!nav) return;
    if (!dirty) { nav.innerHTML = navOriginal; return; }
    var have = {};
    Array.prototype.forEach.call(nav.querySelectorAll("[data-lat-key]"), function (a) { have[a.getAttribute("data-lat-key")] = a; });
    var frag = document.createDocumentFragment();
    state.top.forEach(function (t) {
      var a = have[t.card.key];
      if (a) { a = a.cloneNode(true); } else {
        a = el("a", "lat-topnav__section");
        a.setAttribute("data-lat-key", t.card.key);
        a.href = t.card.href || (t.children[0] && t.children[0].href) || "#";
        if (t.card.icon) { var s = el("span", "lat-topnav__ico"); s.innerHTML = t.card.icon; a.appendChild(s); }
        a.appendChild(el("span", null, t.card.label));
      }
      a.classList.add("is-preview");
      frag.appendChild(a);
    });
    nav.innerHTML = "";
    nav.appendChild(frag);
  }

  // ---- Talking to the server ---------------------------------------------
  function send(action, values) {
    var body = new URLSearchParams();
    Object.keys(values).forEach(function (k) { body.append(k, values[k]); });
    fetch(base + "/" + action, {
      method: "POST",
      credentials: "same-origin",
      headers: { "X-CSRF-Token": csrf(), "Accept": "application/json", "Content-Type": "application/x-www-form-urlencoded" },
      body: body.toString()
    }).then(function (r) { return r.json(); }).then(function (a) {
      flash(a.message, a.ok ? "success" : "error");
      if (a.ok) fetchBoard(data.scope, true);
    }).catch(function () { flash(words.failed, "error"); });
  }

  function fetchBoard(scope, keepPreview) {
    fetch(base + "/data?scope=" + encodeURIComponent(scope), { credentials: "same-origin", headers: { "Accept": "application/json" } })
      .then(function (r) { return r.json(); })
      .then(function (d) {
        if (!keepPreview && nav) nav.innerHTML = navOriginal;
        if (keepPreview && nav) navOriginal = nav.innerHTML;
        load(d);
      })
      .catch(function () { flash(words.failed, "error"); });
  }

  window.addEventListener("beforeunload", function (e) { if (dirty) { e.preventDefault(); e.returnValue = ""; } });

  load(JSON.parse(host.querySelector("[data-navboard-data]").textContent));
})();
