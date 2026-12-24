// Laterite admin: shared behaviour and the widget (island) lifecycle.

// Whether a modal dialog is open, which holds the keyboard: page-wide
// shortcuts leave the keys to it.
function latUnderModal() {
  try { return !!document.querySelector('dialog:modal'); } catch (e) { return !!document.querySelector('dialog[open]'); }
}

function latModeGlyph(m) {
  return m === 'light' ? '☀' : m === 'dark' ? '☾' : '◐';
}
// Shows a mode on the button: its glyph, and the label for the tooltip and
// screen readers, read from the button's translated data-label-<mode>.
function latShowMode(m) {
  var b = document.querySelector('[data-lat-cycle-mode]');
  if (!b) return;
  var e = document.getElementById('lat-mode-ico');
  if (e) e.textContent = latModeGlyph(m);
  var label = b.getAttribute('data-label-' + m);
  if (label) {
    b.setAttribute('data-lat-tooltip', label);
    b.setAttribute('aria-label', label);
  }
}
// The admin's own control over the shared mechanism: `laterite_core::theme`
// owns storing and applying a mode, this only decides what the button does next
// and which glyph it shows. A site builds its own control the same way.
function latCycleMode() {
  var o = latMode();
  var n = o === 'light' ? 'dark' : o === 'dark' ? 'auto' : 'light';
  latSetMode(n);
  latShowMode(n);
  var b = document.querySelector('[data-lat-cycle-mode]');
  if (b && window.lat.tooltip && (b.matches(':hover') || b.matches(':focus-visible'))) {
    window.lat.tooltip.show(b);
  }
}

// The drawer: opened by the burger and closed by it, the backdrop or Escape.
// Focus moves to the first link when it opens and back to the burger when it
// closes, and Tab stays inside while it is open.
var latDrawerOpener = null;
function latToggleMenu() {
  var m = document.getElementById('lat-menu');
  if (!m) return;
  var open = !m.classList.contains('is-open');
  m.classList.toggle('is-open', open);
  var burger = document.querySelector('[data-lat-drawer][aria-controls="lat-menu"]');
  if (burger) burger.setAttribute('aria-expanded', open ? 'true' : 'false');
  if (open) {
    latDrawerOpener = document.activeElement;
    var first = m.querySelector('a, button');
    if (first) first.focus();
  } else if (latDrawerOpener && latDrawerOpener.focus) {
    latDrawerOpener.focus();
    latDrawerOpener = null;
  }
}
document.addEventListener('keydown', function (e) {
  var m = document.getElementById('lat-menu');
  if (!m || !m.classList.contains('is-open')) return;
  if (e.key === 'Escape') { e.preventDefault(); latToggleMenu(); return; }
  if (e.key !== 'Tab') return;
  var items = m.querySelectorAll('a, button');
  if (!items.length) return;
  var first = items[0], last = items[items.length - 1];
  if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
});
// The chrome's own controls bind here, never through an inline handler: the
// content security policy allows no inline script.
document.addEventListener('click', function (e) {
  if (!e.target.closest) return;
  var dismiss = e.target.closest('[data-lat-dismiss]');
  if (dismiss) { latDismissFlash(dismiss); return; }
  if (e.target.closest('[data-lat-drawer]')) { latToggleMenu(); return; }
  if (e.target.closest('[data-lat-cycle-mode]')) { latCycleMode(); }
});
function flashText(toast) {
  var label = toast.querySelector('.lat-flash__text');
  return label ? label.textContent : '';
}
function latDismissFlash(btn) {
  var t = btn.closest('.lat-flash');
  if (!t) return;
  window.lat.emit(t, 'flash:dismissed', { text: flashText(t) });
  t.classList.add('is-leaving');
  setTimeout(function () { t.remove(); }, 180);
}

// htmx ignores a non-2xx response by default, so a form that failed validation
// would post and appear to do nothing. A 422 is our "here is the form again,
// with errors": let it swap, into the element that asked.
document.addEventListener('htmx:beforeSwap', function (e) {
  var d = e.detail;
  if (d.xhr.status === 422) {
    d.shouldSwap = true;
    d.isError = false;
  }
  // A whole page never lands inside a part of one (a sign-in page after the
  // session ended, an error page): it takes the window. A request that picks
  // its part out of a page with hx-select is left alone.
  var from = d.requestConfig && d.requestConfig.elt;
  if (d.shouldSwap && d.target !== document.body && !(from && from.closest('[hx-select]')) &&
      /^\s*<!doctype html/i.test(d.serverResponse || '')) {
    d.shouldSwap = false;
    document.open();
    document.write(d.serverResponse);
    document.close();
  }
});

// Widget (island) registry: register an initialiser by name; every element with
// a matching data-lat-widget is initialised exactly once, on first load and
// after an htmx swap (swapped fragments carry their own widgets).
//
// Islands speak through DOM events named `lat:<component>:<event>`, bubbling
// from the island's root with a detail object, and an island may hand back a
// controller (its methods) from its initialiser. Both are public: `lat.on`
// listens, `lat.emit` announces, `lat.get` finds a controller.
(function () {
  var registry = {};
  var controllers = new WeakMap();
  var lat = (window.lat = window.lat || {});
  lat.widget = function (name, init) {
    registry[name] = init;
    scan(document);
  };
  // The controller the island at `el` (or around it) handed back when it
  // started, or undefined for one with none.
  lat.get = function (el) {
    var root = el && el.closest ? el.closest('[data-lat-widget]') : null;
    return root ? controllers.get(root) : undefined;
  };
  // Announces `lat:<name>` from `el`. Returns false when the event was
  // cancelable and a listener called preventDefault(), which is how a
  // `before-` event stops the action it announces.
  lat.emit = function (el, name, detail, cancelable) {
    return (el || document).dispatchEvent(new CustomEvent('lat:' + name, {
      bubbles: true,
      cancelable: !!cancelable,
      detail: detail || {}
    }));
  };
  // Listens for `lat:<name>` anywhere on the page, including content that
  // arrives with a swap. The handler gets the detail, then the event. Returns
  // the function that stops listening.
  lat.on = function (name, handler) {
    function listener(e) { handler(e.detail, e); }
    document.addEventListener('lat:' + name, listener);
    return function () { document.removeEventListener('lat:' + name, listener); };
  };
  lat.assets = {
    // Idempotently load a stylesheet or script (for fragments whose assets are
    // not already on the page).
    ensure: function (url) {
      if (document.querySelector('[data-lat-asset="' + url + '"]')) return;
      var el;
      if (/\.css(\?|$)/.test(url)) {
        el = document.createElement('link');
        el.rel = 'stylesheet';
        el.href = url;
      } else {
        el = document.createElement('script');
        el.src = url;
        el.defer = true;
      }
      el.setAttribute('data-lat-asset', url);
      document.head.appendChild(el);
    }
  };
  var unstarted = '[data-lat-widget]:not([data-lat-ready])';
  function start(el) {
    var init = registry[el.getAttribute('data-lat-widget')];
    if (!init) return;
    el.setAttribute('data-lat-ready', '1');
    var controller = init(el);
    if (!controller) return;
    controllers.set(el, controller);
    // An island that builds markup around its element names that markup as
    // `root`, so `lat.get` finds it from inside the markup too.
    if (controller.root && controller.root !== el) {
      controller.root.setAttribute('data-lat-widget', el.getAttribute('data-lat-widget'));
      controller.root.setAttribute('data-lat-ready', '1');
      controllers.set(controller.root, controller);
    }
  }
  // Starts every island in `root` that has not started, `root` included: a
  // swapped-in fragment is often the island itself.
  function scan(root) {
    var scope = root && root.querySelectorAll ? root : document;
    if (scope.matches && scope.matches(unstarted)) start(scope);
    scope.querySelectorAll(unstarted).forEach(start);
  }
  lat.scan = scan;
  document.addEventListener('DOMContentLoaded', function () {
    scan(document);
    latShowMode(latMode());
  });
  document.addEventListener('htmx:load', function (ev) { scan(ev.target); });
})();

// Tooltips: an element with data-lat-tooltip, or a title, shows that text after
// a short hover, and at once when it takes keyboard focus. data-lat-tooltip-position
// picks the side (top, bottom, left or right; bottom by default), and
// data-lat-tooltip-hotkey lists shortcuts, comma separated, written with Ctrl
// and shown with the Mac symbols on a Mac. One bubble serves the page, bound at
// the document, so a swapped fragment needs nothing. Escape, a press, a scroll
// or a swap hides it; the pointer may rest on the bubble without losing it.
(function () {
  var tip = null, anchor = null, described = null, timer = null, leave = null;
  var mac = /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
  function bubble() {
    if (tip) return tip;
    tip = document.createElement('div');
    tip.className = 'lat-tooltip';
    tip.id = 'lat-tooltip';
    tip.setAttribute('role', 'tooltip');
    tip.hidden = true;
    tip.addEventListener('pointerenter', function () { clearTimeout(leave); });
    tip.addEventListener('pointerleave', function () { hide(); });
    document.body.appendChild(tip);
    return tip;
  }
  function keyLabel(k) {
    k = k.trim();
    if (!mac) return k;
    return k.replace(/\bCtrl\b/g, '⌘').replace(/\bAlt\b/g, '⌥').replace(/\bShift\b/g, '⇧').replace(/\+/g, '');
  }
  // Prefers the side the element asks for (bottom when it names none), takes
  // the opposite side when the preferred one has no room, and keeps the bubble
  // inside the viewport along the other axis.
  function place(el, t) {
    var r = el.getBoundingClientRect(), gap = 6, edge = 8;
    var w = t.offsetWidth, h = t.offsetHeight;
    var vw = document.documentElement.clientWidth, vh = window.innerHeight;
    var room = {
      top: r.top - gap - h >= edge,
      bottom: r.bottom + gap + h <= vh - edge,
      left: r.left - gap - w >= edge,
      right: r.right + gap + w <= vw - edge
    };
    var opposite = { top: 'bottom', bottom: 'top', left: 'right', right: 'left' };
    var side = el.getAttribute('data-lat-tooltip-position');
    if (!room.hasOwnProperty(side)) side = 'bottom';
    if (!room[side] && room[opposite[side]]) side = opposite[side];
    var clamp = function (v, max) { return Math.round(Math.min(Math.max(edge, v), max - edge)); };
    var left, top;
    if (side === 'top' || side === 'bottom') {
      left = clamp(r.left + r.width / 2 - w / 2, vw - w);
      top = side === 'top' ? r.top - gap - h : r.bottom + gap;
    } else {
      top = clamp(r.top + r.height / 2 - h / 2, vh - h);
      left = side === 'left' ? r.left - gap - w : r.right + gap;
    }
    t.style.left = Math.round(left) + 'px';
    t.style.top = Math.round(top) + 'px';
    t.setAttribute('data-side', side);
  }
  function hide() {
    clearTimeout(timer);
    clearTimeout(leave);
    if (anchor && described !== null) {
      if (described) anchor.setAttribute('aria-describedby', described);
      else anchor.removeAttribute('aria-describedby');
    }
    anchor = null;
    described = null;
    if (tip) tip.hidden = true;
  }
  function show(el) {
    var text = el.getAttribute('data-lat-tooltip');
    if (!text) return;
    if (anchor && anchor !== el) hide();
    clearTimeout(timer);
    clearTimeout(leave);
    var t = bubble();
    t.textContent = '';
    var label = document.createElement('span');
    label.textContent = text;
    t.appendChild(label);
    var keys = el.getAttribute('data-lat-tooltip-hotkey');
    if (keys) keys.split(',').forEach(function (k) {
      var kbd = document.createElement('kbd');
      kbd.textContent = keyLabel(k);
      t.appendChild(kbd);
    });
    t.hidden = false;
    place(el, t);
    // A tip that only repeats the accessible name would be read twice.
    if (anchor !== el && el.getAttribute('aria-label') !== text) {
      described = el.getAttribute('aria-describedby') || '';
      el.setAttribute('aria-describedby', (described + ' lat-tooltip').trim());
    }
    anchor = el;
  }
  // A plain title attribute is taken over the first time it is met, so every
  // hint on the page is the same bubble and none shows twice. Where the title
  // was the only name an element had, it stays as the element's label.
  function owner(n) {
    var el = n && n.closest ? n.closest('[data-lat-tooltip],[title]') : null;
    if (!el || el.hasAttribute('data-lat-tooltip')) return el;
    if (!(el instanceof HTMLElement) || el.tagName === 'IFRAME') return null;
    var text = el.getAttribute('title');
    el.removeAttribute('title');
    if (!text) return null;
    el.setAttribute('data-lat-tooltip', text);
    if (!el.hasAttribute('aria-label') && !el.hasAttribute('aria-labelledby') && !el.textContent.trim() && !el.querySelector('img[alt]')) {
      el.setAttribute('aria-label', text);
      if (!el.hasAttribute('role') && !/^(A|BUTTON|INPUT|SELECT|TEXTAREA|SUMMARY|IMG)$/.test(el.tagName)) el.setAttribute('role', 'img');
    }
    return el;
  }
  document.addEventListener('pointerover', function (e) {
    if (e.pointerType === 'touch') return;
    var el = owner(e.target);
    if (!el) return;
    if (el === anchor) { clearTimeout(leave); return; }
    clearTimeout(timer);
    // Moving between controls while a tip is up shows the next one at once.
    timer = setTimeout(function () { show(el); }, tip && !tip.hidden ? 0 : 300);
  });
  document.addEventListener('pointerout', function (e) {
    var el = owner(e.target);
    if (!el || (e.relatedTarget && el.contains(e.relatedTarget))) return;
    clearTimeout(timer);
    if (el === anchor) { clearTimeout(leave); leave = setTimeout(hide, 120); }
  });
  document.addEventListener('focusin', function (e) {
    var el = owner(e.target);
    if (el && el === e.target && el.matches(':focus-visible')) show(el);
  });
  document.addEventListener('focusout', function (e) {
    if (anchor && e.target === anchor) hide();
  });
  document.addEventListener('pointerdown', function (e) {
    if (!tip || !tip.contains(e.target)) hide();
  });
  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape' && anchor) hide();
  });
  window.addEventListener('scroll', hide, true);
  window.addEventListener('resize', hide);
  document.addEventListener('htmx:beforeSwap', hide);
  window.lat.tooltip = { show: show, hide: hide };
})();

// Raises a toast from script, matching the server-rendered flash markup so both
// look and dismiss the same.
// `opts.sticky` keeps the toast until dismissed; `opts.action` ({ label, run })
// adds a button that runs `run` and dismisses the toast. Returns the toast.
window.lat.flash = function (text, level, opts) {
  opts = opts || {};
  var box = document.querySelector('.lat-flashes');
  if (!box) {
    box = document.createElement('div');
    box.className = 'lat-flashes';
    box.setAttribute('role', 'status');
    box.setAttribute('aria-live', 'polite');
    document.body.insertBefore(box, document.body.firstChild);
  }
  var toast = document.createElement('div');
  toast.className = 'lat-flash is-' + (level || 'error');
  toast.setAttribute('data-lat-widget', 'flash');
  if (opts.sticky) toast.setAttribute('data-lat-persist', '');
  var label = document.createElement('span');
  label.className = 'lat-flash__text';
  label.textContent = text;
  var close = document.createElement('button');
  close.type = 'button';
  close.className = 'lat-flash__close';
  close.innerHTML = '&times;';
  close.addEventListener('click', function () { latDismissFlash(close); });
  toast.appendChild(label);
  if (opts.action) {
    var act = document.createElement('button');
    act.type = 'button';
    act.className = 'lat-flash__act';
    act.textContent = opts.action.label;
    act.addEventListener('click', function () { latDismissFlash(act); opts.action.run(); });
    toast.appendChild(act);
  }
  toast.appendChild(close);
  box.appendChild(toast);
  // Started as the island a server-rendered message is, so it announces itself
  // and leaves on the same terms.
  window.lat.scan(toast);
  return toast;
};

// Messages a response raises beside what it swapped in: the server names them
// in `HX-Trigger`, each with its level.
document.addEventListener('lat:flash', function (e) {
  ((e.detail && e.detail.items) || []).forEach(function (m) { window.lat.flash(m.text, m.level); });
});

// Lookup: a resource's own list in a dialog, with its columns, search,
// filters, sorting and paging. A click on a row, or Enter on it, hands its id
// and first cell to `done`. With `opts.several` the rows are ticked instead,
// the ticks are kept from page to page, and `done` gets the ids on Add.
(function () {
  var dialog = null;
  var BOXES = 'tbody input[type="checkbox"][name="id"]';
  window.lat.lookup = function (url, title, done, opts) {
    opts = opts || {};
    if (!dialog) {
      dialog = document.createElement('dialog');
      dialog.className = 'lat-dialog lat-dialog--pick lat-dialog--lookup';
      var cancel = document.body.getAttribute('data-lat-cancel') || 'Cancel';
      dialog.innerHTML =
        '<div class="lat-dialog__head"><h2></h2><button type="button" class="lat-dialog__close" data-lat-dialog-close aria-label="' + cancel + '">&times;</button></div>' +
        '<div class="lat-dialog__body" data-lookup-body></div>' +
        '<div class="lat-dialog__actions" data-lookup-actions hidden><button type="button" class="lat-btn lat-btn--secondary" data-lat-dialog-close>' + cancel + '</button>' +
        '<button type="button" class="lat-btn lat-btn--primary" data-lookup-add disabled></button></div>';
      document.body.appendChild(dialog);
      // What the list swaps in asks to change the address; a dialog has none.
      dialog.addEventListener('htmx:configRequest', function (e) {
        var from = e.detail && e.detail.elt;
        if (from && from.removeAttribute) from.removeAttribute('hx-push-url');
      });
      dialog.addEventListener('htmx:beforeHistoryUpdate', function (e) { e.preventDefault(); });
      dialog.addEventListener('close', function () {
        dialog.querySelector('[data-lookup-body]').innerHTML = '';
      });
    }
    var body = dialog.querySelector('[data-lookup-body]');
    var actions = dialog.querySelector('[data-lookup-actions]');
    var add = dialog.querySelector('[data-lookup-add]');
    var chosen = [];
    dialog.querySelector('h2').textContent = title || '';
    body.innerHTML = '<p class="lat-lookup__wait" aria-busy="true">…</p>';
    actions.hidden = !opts.several;
    add.textContent = opts.add || 'Add';
    function idOf(row) {
      return decodeURIComponent((row.getAttribute('data-lat-href') || '').split('/').pop().split('?')[0]);
    }
    function pick(row) {
      var id = idOf(row);
      if (!id) return;
      var cell = row.querySelector('td:not(.lat-table__pick):not(.lat-table__actions)');
      dialog.close();
      done(id, cell ? cell.textContent.trim() : '');
    }
    // The ticks on show, laid over what was ticked on other pages.
    function gather() {
      Array.prototype.forEach.call(body.querySelectorAll(BOXES), function (box) {
        var at = chosen.indexOf(box.value);
        if (box.checked && at === -1) chosen.push(box.value);
        if (!box.checked && at !== -1) chosen.splice(at, 1);
      });
      add.disabled = !chosen.length;
    }
    function restore() {
      Array.prototype.forEach.call(body.querySelectorAll(BOXES), function (box) {
        box.checked = chosen.indexOf(box.value) !== -1;
      });
      gather();
    }
    // Ahead of the page's own row handling, which would follow the address.
    dialog.onclick = function (e) {
      var row = e.target.closest ? e.target.closest('tr[data-lat-href]') : null;
      if (!row || e.target.closest('a,button,input,select,label')) return;
      e.preventDefault();
      e.stopPropagation();
      if (!opts.several) return pick(row);
      var box = row.querySelector(BOXES);
      if (!box) return;
      box.checked = !box.checked;
      gather();
    };
    dialog.onkeydown = function (e) {
      if (e.key !== 'Enter' || !e.target.matches || !e.target.matches('tr[data-lat-href]')) return;
      e.preventDefault();
      e.stopPropagation();
      if (!opts.several) return pick(e.target);
      var box = e.target.querySelector(BOXES);
      if (box) { box.checked = !box.checked; gather(); }
    };
    dialog.onchange = function () { if (opts.several) setTimeout(gather, 0); };
    if (dialog._latRestore) dialog.removeEventListener('htmx:afterSwap', dialog._latRestore);
    dialog._latRestore = function () { if (opts.several) restore(); };
    dialog.addEventListener('htmx:afterSwap', dialog._latRestore);
    add.onclick = function () {
      gather();
      if (!chosen.length) return;
      dialog.close();
      done(chosen.slice());
    };
    gather();
    if (!dialog.open) dialog.showModal();
    fetch(url, { credentials: 'same-origin', headers: { Accept: 'text/html' } })
      .then(function (resp) { return resp.ok ? resp.text() : Promise.reject(resp.status); })
      .then(function (html) {
        var page = new DOMParser().parseFromString(html, 'text/html');
        var content = page.querySelector('#lat-content');
        if (!content) return Promise.reject('no list');
        var heading = content.querySelector('.lat-toolbar');
        if (heading) heading.remove();
        Array.prototype.forEach.call(content.querySelectorAll('.lat-breadcrumb'), function (b) { b.remove(); });
        body.innerHTML = '';
        while (content.firstChild) body.appendChild(document.adoptNode(content.firstChild));
        Array.prototype.forEach.call(body.querySelectorAll('[hx-push-url]'), function (el) { el.removeAttribute('hx-push-url'); });
        if (window.htmx) window.htmx.process(body);
        if (window.lat.scan) window.lat.scan(body);
        var search = body.querySelector('#lat-list-search');
        if (search) search.focus();
      })
      .catch(function () {
        body.innerHTML = '<p class="lat-lookup__wait">' + (document.body.getAttribute('data-lat-failed') || 'This list could not be opened.') + '</p>';
      });
  };
})();

// A button over a list region: posts the rows ticked there, and the region
// comes back as it now stands. Disabled while nothing is ticked.
window.lat.widget('ticked-post', function (button) {
  var BOXES = 'tbody input[type="checkbox"][name="id"]:checked';
  function region() { return document.getElementById(button.getAttribute('data-region')); }
  function sync() {
    var at = region();
    button.disabled = !(at && at.querySelector(BOXES));
  }
  document.addEventListener('change', function (e) {
    if (e.target.matches && e.target.matches('input[name="id"], [data-lat-widget="pick-all"]')) sync();
  });
  document.addEventListener('htmx:afterSwap', sync);
  button.addEventListener('click', function () {
    var at = region();
    if (!at) return;
    var ids = Array.prototype.map.call(at.querySelectorAll(BOXES), function (box) { return box.value; });
    if (!ids.length) return;
    button.disabled = true;
    button.setAttribute('aria-busy', 'true');
    var done = function () { button.removeAttribute('aria-busy'); sync(); };
    window.htmx.ajax('POST', button.getAttribute('data-post'), {
      target: at,
      swap: 'outerHTML',
      values: { _csrf: button.getAttribute('data-csrf'), id: ids }
    }).then(done, done);
  });
  sync();
});

// A relation's Add: the lookup with several rows ticked, posted to the section,
// which answers with its list as it now stands.
window.lat.widget('lookup-add', function (button) {
  button.addEventListener('click', function () {
    window.lat.lookup(button.getAttribute('data-lookup'), button.getAttribute('data-title'), function (ids) {
      var region = document.getElementById(button.getAttribute('data-region'));
      // No region to redraw: the ticked ids go on to a page that asks more.
      if (!region) {
        window.location.assign(button.getAttribute('data-post') + '?ids=' + encodeURIComponent(ids.join(',')));
        return;
      }
      button.disabled = true;
      button.setAttribute('aria-busy', 'true');
      window.htmx.ajax('POST', button.getAttribute('data-post'), {
        target: region,
        swap: 'outerHTML',
        values: { _csrf: button.getAttribute('data-csrf'), id: ids }
      }).then(function () {
        button.disabled = false;
        button.removeAttribute('aria-busy');
      }, function () {
        button.disabled = false;
        button.removeAttribute('aria-busy');
      });
    }, { several: true, add: button.getAttribute('data-add') });
  });
});

// A response htmx will not swap is otherwise swallowed, so a 500 or a dropped
// connection leaves the click with no outcome. The 422 above marks itself
// not-an-error, so a form's own validation errors never reach this.
function latRequestFailed() {
  window.lat.flash(document.body.getAttribute('data-lat-request-error') || 'Request failed.', 'error');
}
document.addEventListener('htmx:responseError', latRequestFailed);
document.addEventListener('htmx:sendError', latRequestFailed);

// Top progress bar: shown while any htmx request is in flight. The bar creeps
// toward the right while waiting, since the real duration is unknown.
(function () {
  var inflight = 0;
  var bar = null;
  var timer = null;
  function element() {
    if (!bar) {
      bar = document.createElement('div');
      bar.className = 'lat-progress';
      // A decoration for sighted readers; the busy state is announced on the
      // document while a request is in flight.
      bar.setAttribute('aria-hidden', 'true');
      document.body.appendChild(bar);
    }
    return bar;
  }
  function start() {
    inflight++;
    clearTimeout(timer);
    var b = element();
    b.classList.remove('is-done');
    b.classList.add('is-active');
    document.body.setAttribute('aria-busy', 'true');
  }
  function stop() {
    inflight = Math.max(0, inflight - 1);
    if (inflight > 0) return;
    var b = element();
    b.classList.add('is-done');
    document.body.removeAttribute('aria-busy');
    timer = setTimeout(function () { b.classList.remove('is-active', 'is-done'); }, 220);
  }
  document.addEventListener('htmx:beforeRequest', start);
  document.addEventListener('htmx:afterRequest', stop);
  // A request made outside htmx shows the same bar: start(), then stop().
  window.lat.progress = { start: start, stop: stop };
})();

// Actions in place. A click that changes something never loads a new
// document when it lands back on the page it came from:
//   - a plain <form method="post"> inside the page's content posts in the
//     background, and the content is redrawn from the page the server
//     redirects to, with its messages;
//   - an htmx request answered with HX-Redirect to the page it came from
//     redraws the content the same way.
// The pressed button is disabled and marked busy until the answer arrives, for
// these and for every htmx request that is not a read. An answer that leads to
// another page goes there, carrying its messages; a file comes down as a file.
// `data-lat-reload` on a form, or on an element around it, keeps the browser's
// own submit (an action that changes the shell around the content).
(function () {
  var KEPT = 'lat-flash-carry';
  function content() { return document.getElementById('lat-content'); }
  function here(url) {
    var to = new URL(url, location.href);
    return to.origin === location.origin && to.pathname === location.pathname;
  }
  function busy(el, on) {
    if (!el || !el.classList) return;
    if (on) {
      if (el.disabled) return;
      el.setAttribute('data-lat-was-enabled', '1');
      el.classList.add('is-busy');
      el.setAttribute('aria-busy', 'true');
      // After this turn, so the button's own name and value still post.
      setTimeout(function () { if (el.classList.contains('is-busy')) el.disabled = true; }, 0);
    } else if (el.hasAttribute('data-lat-was-enabled')) {
      el.removeAttribute('data-lat-was-enabled');
      el.classList.remove('is-busy');
      el.removeAttribute('aria-busy');
      el.disabled = false;
    }
  }
  function flashes(doc) {
    return Array.prototype.map.call(doc.querySelectorAll('.lat-flashes .lat-flash'), function (f) {
      var level = (f.className.match(/\bis-([a-z]+)/) || [])[1] || 'success';
      var text = f.querySelector('.lat-flash__text');
      return { text: text ? text.textContent : '', level: level, sticky: f.hasAttribute('data-lat-persist') };
    });
  }
  function say(list) {
    list.forEach(function (f) { if (f.text) window.lat.flash(f.text, f.level, { sticky: f.sticky }); });
  }
  // Messages carried over a move to another page.
  try {
    var carried = JSON.parse(sessionStorage.getItem(KEPT) || '[]');
    sessionStorage.removeItem(KEPT);
    if (carried.length) document.addEventListener('DOMContentLoaded', function () { say(carried); });
  } catch (e) { /* no storage: the messages are lost, the move still happens */ }

  // Whether the page around the content is still the one on screen: the
  // brand, the browser icon, the stylesheet the brand writes and the menu.
  // An action that changed any of them (branding, a plugin switched on, a
  // language) needs the whole page.
  function sameShell(doc) {
    function text(root, selector) {
      var el = root.querySelector(selector);
      return el ? el.innerHTML.replace(/\s+/g, ' ').trim() : '';
    }
    function menu(root) {
      return Array.prototype.map.call(
        root.querySelectorAll('.lat-topnav__nav a, .lat-sidebar a'),
        function (a) { return a.getAttribute('href'); }
      ).sort().join('\n');
    }
    function icon(root) {
      var el = root.querySelector('link[rel="icon"]');
      return el ? el.getAttribute('href') : '';
    }
    var live = Array.prototype.map.call(document.head.querySelectorAll('style'), function (st) { return st.textContent; });
    var styles = Array.prototype.every.call(doc.head.querySelectorAll('style'), function (st) {
      return live.indexOf(st.textContent) >= 0;
    });
    return styles && icon(doc) === icon(document) && menu(doc) === menu(document) &&
      text(doc, '.lat-topnav__brand') === text(document, '.lat-topnav__brand') &&
      doc.documentElement.getAttribute('lang') === document.documentElement.getAttribute('lang');
  }

  // Redraws the content from a whole page of this admin. False when the text
  // is not one (a sign-in page, an error page from elsewhere) or the page
  // around the content changed too.
  function redraw(html) {
    var doc = new DOMParser().parseFromString(html, 'text/html');
    var fresh = doc.getElementById('lat-content');
    var mine = content();
    if (!fresh || !mine || !sameShell(doc)) return false;
    var x = window.scrollX, y = window.scrollY;
    mine.innerHTML = fresh.innerHTML;
    // A script set through innerHTML does not run: put each back as its own.
    mine.querySelectorAll('script').forEach(function (old) {
      var s = document.createElement('script');
      Array.prototype.forEach.call(old.attributes, function (a) { s.setAttribute(a.name, a.value); });
      s.textContent = old.textContent;
      old.parentNode.replaceChild(s, old);
    });
    if (doc.title) document.title = doc.title;
    if (window.htmx) {
      window.htmx.process(mine);
      window.htmx.trigger(mine, 'htmx:load', {});
    }
    window.scrollTo(x, y);
    say(flashes(doc));
    window.lat.emit(mine, 'content:redrawn', {});
    return true;
  }
  function land(response, html) {
    if (here(response.url) && redraw(html)) return;
    try {
      var doc = new DOMParser().parseFromString(html, 'text/html');
      sessionStorage.setItem(KEPT, JSON.stringify(flashes(doc)));
    } catch (e) { /* see above */ }
    location.assign(response.url);
  }
  function download(response) {
    var name = (/filename\*?=(?:UTF-8'')?"?([^";]+)"?/i.exec(response.headers.get('content-disposition') || '') || [])[1];
    return response.blob().then(function (blob) {
      var a = document.createElement('a');
      a.href = URL.createObjectURL(blob);
      a.download = name ? decodeURIComponent(name) : '';
      document.body.appendChild(a);
      a.click();
      a.remove();
      setTimeout(function () { URL.revokeObjectURL(a.href); }, 1000);
    });
  }
  function answer(response) {
    var type = response.headers.get('content-type') || '';
    if (type.indexOf('text/html') < 0) return download(response);
    return response.text().then(function (html) { land(response, html); });
  }

  document.addEventListener('submit', function (e) {
    var form = e.target;
    var by = e.submitter || null;
    if (e.defaultPrevented || !form || form.tagName !== 'FORM') return;
    if ((form.getAttribute('method') || '').toLowerCase() !== 'post') return;
    var mine = content();
    if (!mine || !mine.contains(form) || form.closest('[data-lat-reload]')) return;
    if (form.target && form.target !== '_self') return;
    var own = ['hx-post', 'hx-put', 'hx-patch', 'hx-delete'];
    if (own.some(function (a) { return form.hasAttribute(a) || (by && by.hasAttribute(a)); })) return;
    if (form.closest('[hx-boost="true"]') || !window.fetch || !window.FormData) return;
    e.preventDefault();
    if (form.hasAttribute('data-lat-sending')) return;
    var button = by || form.querySelector('button[type="submit"], button:not([type])');
    var data = new FormData(form);
    if (by && by.name) data.append(by.name, by.value);
    var files = (form.getAttribute('enctype') || '').toLowerCase() === 'multipart/form-data';
    var body = files ? data : new URLSearchParams(data);
    var action = (by && by.getAttribute('formaction')) || form.getAttribute('action') || location.href;
    form.setAttribute('data-lat-sending', '1');
    busy(button, true);
    window.lat.progress.start();
    fetch(action, { method: 'POST', body: body, credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
      .then(answer)
      .catch(function () { latRequestFailed(); })
      .then(function () {
        form.removeAttribute('data-lat-sending');
        busy(button, false);
        window.lat.progress.stop();
      });
  });

  // A form saved inside a region marked data-lat-inline-save stays where it
  // is: the answer's "go elsewhere" is not followed, its messages show here,
  // and `lat:inline-saved` is announced from the region so whatever holds it
  // can draw itself again (hx-trigger="lat:inline-saved").
  document.addEventListener('htmx:beforeOnLoad', function (e) {
    var xhr = e.detail.xhr;
    var to = xhr && xhr.getResponseHeader('HX-Redirect');
    var region = e.target && e.target.closest ? e.target.closest('[data-lat-inline-save]') : null;
    if (!to || !region || !window.fetch) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    window.lat.progress.start();
    fetch(to, { credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
      .then(function (r) { return r.text(); })
      .then(function (html) { say(flashes(new DOMParser().parseFromString(html, 'text/html'))); })
      .catch(function () { /* the save itself went through */ })
      .then(function () {
        window.lat.progress.stop();
        window.lat.emit(region, 'inline-saved', { to: to });
      });
  });

  // An htmx action answered with "go to the page you are on" redraws it.
  document.addEventListener('htmx:beforeOnLoad', function (e) {
    if (e.defaultPrevented) return;
    var xhr = e.detail.xhr;
    var to = xhr && xhr.getResponseHeader('HX-Redirect');
    if (!to || !here(to) || !content() || !window.fetch) return;
    e.preventDefault();
    window.lat.progress.start();
    fetch(to, { credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
      .then(answer)
      .catch(function () { location.assign(to); })
      .then(function () { window.lat.progress.stop(); });
  });

  // Every htmx request that is not a read holds its button until it is answered.
  function pressed(detail) {
    var config = detail.requestConfig || {};
    if ((config.verb || 'get') === 'get') return null;
    var event = config.triggeringEvent;
    var el = (event && event.submitter) || detail.elt;
    if (el && el.tagName === 'FORM') el = el.querySelector('button[type="submit"], button:not([type])');
    return el && el.tagName === 'BUTTON' ? el : null;
  }
  document.addEventListener('htmx:beforeRequest', function (e) {
    var el = pressed(e.detail);
    if (el) { e.detail.latPressed = el; busy(el, true); }
  });
  document.addEventListener('htmx:afterRequest', function (e) {
    busy(pressed(e.detail), false);
  });
})();

// Confirm dialog: a control carrying data-lat-confirm asks before it acts. A
// modal rather than window.confirm, because a native dialog blocks the page and
// cannot be styled or localized with the rest of the admin.
(function () {
  var pending = null;
  // The callback of a question asked from script, while it is open.
  var asked = null;

  function box() {
    var el = document.getElementById('lat-confirm');
    if (el) return el;
    el = document.createElement('div');
    el.id = 'lat-confirm';
    el.className = 'lat-modal';
    el.setAttribute('role', 'dialog');
    el.setAttribute('aria-modal', 'true');
    el.innerHTML =
      '<div class="lat-modal__backdrop" data-lat-close></div>' +
      '<div class="lat-modal__panel">' +
      '<p class="lat-modal__text"></p>' +
      '<div class="lat-modal__actions">' +
      '<button type="button" class="lat-btn lat-btn--ghost" data-lat-close></button>' +
      '<button type="button" class="lat-btn lat-btn--danger" data-lat-go></button>' +
      '</div></div>';
    document.body.appendChild(el);
    el.addEventListener('click', function (e) {
      if (e.target.hasAttribute('data-lat-close')) close();
      if (e.target.hasAttribute('data-lat-go')) go();
    });
    return el;
  }

  function close() {
    if (answer(false)) return;
    if (pending) window.lat.emit(pending, 'confirm:cancelled', {});
    hide();
  }

  function hide() {
    pending = null;
    var el = document.getElementById('lat-confirm');
    if (el) el.classList.remove('is-open');
  }

  // Asks from script, with no control behind the question: `done` hears true
  // or false. `labels.go` and `labels.cancel` name the two buttons, and
  // `labels.focus: 'cancel'` puts the cursor on the one that changes nothing.
  window.lat.confirm = function (text, labels, done) {
    labels = labels || {};
    asked = done;
    pending = null;
    var modal = box();
    modal.querySelector('.lat-modal__text').textContent = text;
    modal.querySelector('[data-lat-go]').textContent = labels.go || 'OK';
    modal.querySelector('[data-lat-close]:not(.lat-modal__backdrop)').textContent =
      labels.cancel || document.body.getAttribute('data-lat-cancel') || 'Cancel';
    modal.classList.add('is-open');
    modal.querySelector(
      labels.focus === 'cancel' ? '.lat-modal__actions [data-lat-close]' : '[data-lat-go]'
    ).focus();
    window.lat.emit(document, 'confirm:opened', { text: text });
  };

  function answer(yes) {
    var done = asked;
    asked = null;
    if (!done) return false;
    hide();
    window.lat.emit(document, yes ? 'confirm:confirmed' : 'confirm:cancelled', {});
    done(yes);
    return true;
  }

  function go() {
    if (answer(true)) return;
    var el = pending;
    hide();
    if (!el) return;
    window.lat.emit(el, 'confirm:confirmed', {});
    // Marked so the second pass through the handler lets it through.
    el.setAttribute('data-lat-confirmed', '1');
    el.click();
    el.removeAttribute('data-lat-confirmed');
  }

  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape') close();
  });

  // Capture phase, so the click never reaches htmx or the form until confirmed.
  document.addEventListener('click', function (e) {
    var el = e.target.closest ? e.target.closest('[data-lat-confirm]') : null;
    if (!el || el.hasAttribute('data-lat-confirmed')) return;
    e.preventDefault();
    e.stopPropagation();
    pending = el;
    var modal = box();
    modal.querySelector('.lat-modal__text').textContent = el.getAttribute('data-lat-confirm');
    modal.querySelector('[data-lat-go]').textContent = el.textContent.trim() || 'OK';
    modal.querySelector('[data-lat-close]:not(.lat-modal__backdrop)').textContent =
      document.body.getAttribute('data-lat-cancel') || 'Cancel';
    modal.classList.add('is-open');
    modal.querySelector('[data-lat-go]').focus();
    window.lat.emit(el, 'confirm:opened', { text: el.getAttribute('data-lat-confirm') });
  }, true);
})();

// Dialogs: a control carrying data-lat-dialog opens the <dialog> it names,
// one carrying data-lat-dialog-close closes the dialog it sits in, and a click
// on the backdrop closes too. Native, so Escape and focus containment need no
// code here. `data-lat-dialog-set="field=value"` fills a field before opening,
// so one dialog serves several openers (a New button per group).
(function () {
  document.addEventListener('click', function (e) {
    if (!e.target.closest) return;
    var opener = e.target.closest('[data-lat-dialog]');
    if (opener) {
      var dialog = document.getElementById(opener.getAttribute('data-lat-dialog'));
      if (!dialog || typeof dialog.showModal !== 'function') return;
      e.preventDefault();
      (opener.getAttribute('data-lat-dialog-set') || '').split(';').forEach(function (pair) {
        var at = pair.indexOf('=');
        if (at < 1) return;
        var field = dialog.querySelector('[name="' + pair.slice(0, at).trim() + '"]');
        if (field) field.value = pair.slice(at + 1).trim();
      });
      dialog.showModal();
      var first = dialog.querySelector('[autofocus], input:not([type=hidden]):not([readonly]), select, textarea');
      if (first) first.focus();
      window.lat.emit(dialog, 'dialog:opened', {});
      return;
    }
    var closer = e.target.closest('[data-lat-dialog-close]');
    if (closer) {
      var open = closer.closest('dialog');
      if (open) open.close();
      return;
    }
    // With no padding of its own, a click that lands on the dialog element
    // itself landed on the backdrop.
    if (e.target.matches && e.target.matches('dialog.lat-dialog')) e.target.close();
  });
})();

// Pictures: a link carrying data-lat-view opens the picture it points at over
// the page, with a close button in the corner; Escape and a click outside the
// picture close it too. With several on the page (or inside one
// data-lat-view-group), the arrows and the arrow keys move between them. With
// scripting off the link opens the picture as any link does.
(function () {
  var dialog = null, img, cap, prev, next, group = [], at = 0;
  function button(cls, label, text, run) {
    var b = document.createElement('button');
    b.type = 'button';
    b.className = 'lat-view__btn ' + cls;
    b.setAttribute('aria-label', label);
    b.setAttribute('data-lat-tooltip', label);
    b.textContent = text;
    b.addEventListener('click', function (e) { e.stopPropagation(); run(); });
    dialog.appendChild(b);
    return b;
  }
  function show(i) {
    at = (i + group.length) % group.length;
    var link = group[at], inner = link.querySelector('img');
    img.src = link.href;
    img.alt = (inner && inner.alt) || link.getAttribute('aria-label') || '';
    cap.textContent = group.length > 1 ? (at + 1) + ' / ' + group.length + (img.alt ? '  ·  ' + img.alt : '') : img.alt;
    prev.hidden = next.hidden = group.length < 2;
  }
  function build() {
    if (dialog) return;
    var body = document.body;
    dialog = document.createElement('dialog');
    dialog.className = 'lat-dialog lat-view';
    img = document.createElement('img');
    cap = document.createElement('p');
    cap.className = 'lat-view__cap';
    dialog.appendChild(img);
    dialog.appendChild(cap);
    prev = button('lat-view__prev', body.getAttribute('data-lat-view-prev') || 'Previous', '\u2039', function () { show(at - 1); });
    next = button('lat-view__next', body.getAttribute('data-lat-view-next') || 'Next', '\u203A', function () { show(at + 1); });
    button('lat-view__close', body.getAttribute('data-lat-view-close') || 'Close', '\u00D7', function () { dialog.close(); });
    dialog.addEventListener('keydown', function (e) {
      if (group.length < 2) return;
      if (e.key === 'ArrowLeft') show(at - 1);
      if (e.key === 'ArrowRight') show(at + 1);
    });
    dialog.addEventListener('close', function () { img.removeAttribute('src'); });
    body.appendChild(dialog);
  }
  document.addEventListener('click', function (e) {
    var link = e.target.closest ? e.target.closest('a[data-lat-view]') : null;
    if (!link || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    if (typeof HTMLDialogElement === 'undefined') return;
    e.preventDefault();
    var scope = link.closest('[data-lat-view-group]') || document;
    group = Array.prototype.slice.call(scope.querySelectorAll('a[data-lat-view]'));
    build();
    show(group.indexOf(link));
    dialog.showModal();
    dialog.querySelector('.lat-view__close').focus();
  });
})();

// Session expiry: the body carries when the session ends; a toast two minutes
// before offers to stay signed in (a request, which renews it), and once it has
// ended the re-login dialog opens over the page. An htmx request that finds the
// session gone is answered 401 with the lat:session-expired trigger: the dialog
// opens, and a sign-in retries it with the new request token. A plain form
// submitted after the deadline waits for the sign-in the same way. Every
// guarded response carries the deadline, so renewals the page earns count.
(function () {
  var body = document.body;
  var dialog = document.getElementById('lat-session');
  if (!dialog || !body.hasAttribute('data-lat-session-ends') || typeof dialog.showModal !== 'function') return;
  var WARN = 2 * 60 * 1000;
  var ends = parseInt(body.getAttribute('data-lat-session-ends'), 10) * 1000;
  var form = dialog.querySelector('form');
  var password = dialog.querySelector('input[name="password"]');
  var error = dialog.querySelector('.lat-session__error');
  var warning = null;
  var warned = false;
  var pending = [];

  function expired() { return Date.now() >= ends; }
  function dropWarning() {
    if (warning && warning.parentNode) latDismissFlash(warning.querySelector('.lat-flash__close'));
    warning = null;
  }
  function setEnds(unix) {
    if (!unix) return;
    ends = unix * 1000;
    if (ends - Date.now() > WARN) { warned = false; dropWarning(); }
  }
  function csrf() {
    try { return JSON.parse(body.getAttribute('hx-headers') || '{}')['X-CSRF-Token'] || ''; } catch (e) { return ''; }
  }
  // GET reports the deadline; POST is the operator asking to stay, and renews.
  function status(renew) {
    return fetch(body.getAttribute('data-lat-session-url'), {
      method: renew ? 'POST' : 'GET',
      credentials: 'same-origin',
      headers: { 'X-Requested-With': 'fetch', 'Accept': 'application/json', 'X-CSRF-Token': csrf() }
    }).then(function (r) { return r.ok ? r.json() : Promise.reject(r.status); });
  }
  function stay() {
    status(true).then(function (d) { setEnds(d.ends); }).catch(function () { prompt(); });
  }
  function warn() {
    warned = true;
    warning = window.lat.flash(body.getAttribute('data-lat-session-soon') || 'Your session ends in a few minutes.', 'info', {
      sticky: true,
      action: { label: body.getAttribute('data-lat-session-stay') || 'Stay signed in', run: stay }
    });
  }
  function prompt() {
    if (dialog.open) return;
    dropWarning();
    error.hidden = true;
    dialog.showModal();
    password.focus();
    window.lat.emit(dialog, 'session:expired', {});
  }
  // The deadline is the page's to act on; Escape has nowhere better to go.
  dialog.addEventListener('cancel', function (e) { e.preventDefault(); });

  // The request token changed with the session: the header htmx sends, every
  // rendered form's field, and the islands that carry their own copy.
  function applyCsrf(token) {
    body.setAttribute('hx-headers', JSON.stringify({ 'X-CSRF-Token': token }));
    document.querySelectorAll('input[name="_csrf"]').forEach(function (i) { i.value = token; });
    document.querySelectorAll('[data-menu-csrf]').forEach(function (el) { el.setAttribute('data-menu-csrf', token); });
    document.querySelectorAll('[data-csrf]').forEach(function (el) { el.setAttribute('data-csrf', token); });
  }
  function replay() {
    var queue = pending;
    pending = [];
    queue.forEach(function (run) { run(); });
  }
  // The username is an ordinary field, which is what a password manager
  // fills: one marked read-only is passed over, and the saved password with
  // it. Signing in as someone else is a new page, not this one carried on.
  var username = dialog.querySelector('input[name="username"]');
  form.addEventListener('submit', function (e) {
    if (username && username.value.trim() !== username.getAttribute('data-lat-user')) return;
    e.preventDefault();
    error.hidden = true;
    fetch(form.action, {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'X-Requested-With': 'fetch', 'Accept': 'application/json' },
      body: new URLSearchParams(new FormData(form))
    })
      .then(function (r) { return r.json().then(function (d) { return { ok: r.ok && d.ok, d: d }; }); })
      .then(function (res) {
        if (!res.ok) {
          error.textContent = res.d.error || body.getAttribute('data-lat-request-error') || 'Request failed.';
          error.hidden = false;
          password.select();
          return;
        }
        applyCsrf(res.d.csrf);
        setEnds(res.d.ends);
        password.value = '';
        dialog.close();
        window.lat.emit(dialog, 'session:renewed', {});
        replay();
      })
      .catch(function () {
        error.textContent = body.getAttribute('data-lat-request-error') || 'Request failed.';
        error.hidden = false;
      });
  });

  // An htmx request the session ran out under: held, not failed.
  document.addEventListener('htmx:beforeSwap', function (e) {
    var xhr = e.detail.xhr;
    if (!xhr || xhr.status !== 401 || xhr.getResponseHeader('HX-Trigger') !== 'lat:session-expired') return;
    e.detail.shouldSwap = false;
    e.detail.isError = false;
    var cfg = e.detail.requestConfig;
    var target = e.detail.target;
    pending.push(function () {
      htmx.ajax(cfg.verb.toUpperCase(), cfg.path, { source: cfg.elt, target: target });
    });
    prompt();
  });
  // A plain form past the deadline: asked to wait, then submitted as it was.
  document.addEventListener('submit', function (e) {
    var f = e.target;
    if (!(f instanceof HTMLFormElement) || f === form || !expired()) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    var submitter = e.submitter;
    pending.push(function () { f.requestSubmit(submitter); });
    // Another tab may have kept the session alive; ask before asking the operator.
    status().then(function (d) { setEnds(d.ends); replay(); }).catch(function () { prompt(); });
  }, true);
  // Each guarded response says when the session now ends.
  document.addEventListener('htmx:afterRequest', function (e) {
    var h = e.detail.xhr && e.detail.xhr.getResponseHeader('X-Lat-Session-Ends');
    if (h) setEnds(parseInt(h, 10));
  });
  setInterval(function () {
    if (dialog.open) return;
    var left = ends - Date.now();
    if (left <= 0) { status().then(function (d) { setEnds(d.ends); }).catch(function () { prompt(); }); return; }
    if (left <= WARN && !warned) warn();
  }, 15000);
})();

// The uploader: a drop zone over a file input. Given data-upload-url it sends
// each picked or dropped file itself, one request per file, with the request
// token first in the body as the upload guard requires and data-upload-fields
// ("folder=3") before the file; a row per file shows progress and the outcome,
// and the page reloads once every file is stored, unless the uploader sits in
// a `[data-upload-stay]` container (the picker), which takes the `upload:done`
// event and its `stored` ids instead. Without the URL it is the
// styled field of an ordinary form: it names what was picked and the form
// submits as it always did.
window.lat.widget('upload', function (root) {
  var input = root.querySelector('input[type=file]');
  var list = root.querySelector('.lat-upload__list');
  var url = root.getAttribute('data-upload-url');
  var form = root.closest('form');
  if (!input || !list) return;
  var words = {
    uploading: root.getAttribute('data-lat-uploading') || 'Uploading',
    stored: root.getAttribute('data-lat-stored') || 'Stored',
    failed: root.getAttribute('data-lat-failed') || 'Could not be stored',
  };
  var pending = 0;
  var failures = 0;
  var storedIds = [];
  var stay = !!root.closest('[data-upload-stay]');

  function size(n) {
    if (n < 1024) return n + ' B';
    if (n < 1048576) return (n / 1024).toFixed(0) + ' KB';
    return (n / 1048576).toFixed(1) + ' MB';
  }

  function row(file) {
    var li = document.createElement('li');
    li.className = 'lat-upload__item';
    li.innerHTML =
      '<span class="lat-upload__name"></span><span class="lat-upload__size"></span>' +
      (url ? '<span class="lat-upload__bar"><i></i></span><span class="lat-upload__status"></span>' : '');
    li.querySelector('.lat-upload__name').textContent = file.name;
    li.querySelector('.lat-upload__size').textContent = size(file.size);
    list.appendChild(li);
    return li;
  }

  function finish(li, ok, text, id) {
    if (ok && id) storedIds.push(String(id));
    li.classList.add(ok ? 'is-done' : 'is-failed');
    li.querySelector('.lat-upload__status').textContent = text;
    if (!ok) failures += 1;
    pending -= 1;
    window.lat.emit(root, ok ? 'upload:stored' : 'upload:failed', { name: li.querySelector('.lat-upload__name').textContent, reason: text });
    if (pending === 0) {
      window.lat.emit(root, 'upload:done', { failed: failures, stored: storedIds.slice() });
      if (failures === 0 && !stay) setTimeout(function () { location.reload(); }, 350);
      storedIds = [];
      failures = 0;
    }
  }

  // The ordinary path: the file in a multipart POST to the upload URL.
  // Inputs in the form marked data-upload-field travel with each file: a
  // checkbox only when ticked.
  function chosen() {
    var out = [];
    if (!form) return out;
    form.querySelectorAll('[data-upload-field]').forEach(function (el) {
      if ((el.type === 'checkbox' || el.type === 'radio') && !el.checked) return;
      out.push([el.name, el.value]);
    });
    return out;
  }

  function post(file, li, bar, status) {
    var body = new FormData();
    var token = form && form.querySelector('input[name="_csrf"]');
    if (token) body.append('_csrf', token.value);
    (root.getAttribute('data-upload-fields') || '').split(';').forEach(function (pair) {
      var at = pair.indexOf('=');
      if (at > 0) body.append(pair.slice(0, at).trim(), pair.slice(at + 1).trim());
    });
    chosen().forEach(function (f) { body.append(f[0], f[1]); });
    body.append(input.name || 'file', file, file.name);
    var xhr = new XMLHttpRequest();
    xhr.upload.addEventListener('progress', function (e) {
      if (e.lengthComputable) bar.style.width = Math.round((e.loaded / e.total) * 100) + '%';
    });
    xhr.addEventListener('load', function () {
      var out = null;
      try { out = JSON.parse(xhr.responseText); } catch (e) { out = null; }
      var stored = out && out.stored && out.stored[0];
      var refused = out && out.refused && out.refused[0];
      if (xhr.status === 200 && stored) finish(li, true, words.stored, stored.id);
      else finish(li, false, (refused && refused.reason) || words.failed);
    });
    xhr.addEventListener('error', function () { finish(li, false, words.failed); });
    xhr.open('POST', url);
    xhr.setRequestHeader('X-Requested-With', 'fetch');
    xhr.send(body);
  }

  // The direct path: the server hands out a PUT URL under a quarantine prefix,
  // the browser puts the bytes there with progress, and the server is told to
  // hash, promote and record them. A disk that cannot presign says so and the
  // file takes the ordinary path.
  function direct(file, li, bar, status, ask) {
    var token = form && form.querySelector('input[name="_csrf"]');
    var fields = {};
    (root.getAttribute('data-upload-fields') || '').split(';').forEach(function (pair) {
      var at = pair.indexOf('=');
      if (at > 0) fields[pair.slice(0, at).trim()] = pair.slice(at + 1).trim();
    });
    var start = new FormData();
    if (token) start.append('_csrf', token.value);
    start.append('name', file.name);
    start.append('content_type', file.type || 'application/octet-stream');
    start.append('size', String(file.size));
    fetch(ask, { method: 'POST', body: start, credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
      .then(function (r) { return r.ok ? r.json() : { direct: false }; })
      .catch(function () { return { direct: false }; })
      .then(function (plan) {
        if (!plan || !plan.direct || !plan.url) { post(file, li, bar, status); return; }
        var xhr = new XMLHttpRequest();
        xhr.upload.addEventListener('progress', function (e) {
          if (e.lengthComputable) bar.style.width = Math.round((e.loaded / e.total) * 95) + '%';
        });
        xhr.addEventListener('load', function () {
          if (xhr.status < 200 || xhr.status >= 300) { finish(li, false, words.failed); return; }
          var done = new FormData();
          if (token) done.append('_csrf', token.value);
          done.append('path', plan.path);
          done.append('name', file.name);
          Object.keys(fields).forEach(function (k) { done.append(k, fields[k]); });
          fetch(ask + '/complete', { method: 'POST', body: done, credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
            .then(function (r) { return r.json(); })
            .then(function (out) {
              var stored = out && out.stored && out.stored[0];
              var refused = out && out.refused && out.refused[0];
              if (stored) finish(li, true, words.stored, stored.id);
              else finish(li, false, (refused && refused.reason) || words.failed);
            })
            .catch(function () { finish(li, false, words.failed); });
        });
        xhr.addEventListener('error', function () { finish(li, false, words.failed); });
        xhr.open('PUT', plan.url);
        Object.keys(plan.headers || {}).forEach(function (h) { xhr.setRequestHeader(h, plan.headers[h]); });
        xhr.send(file);
      });
  }

  function send(file, li) {
    var bar = li.querySelector('.lat-upload__bar i');
    var status = li.querySelector('.lat-upload__status');
    status.textContent = words.uploading;
    var ask = root.getAttribute('data-upload-direct');
    // A chosen field (a protected upload) is honoured by the ordinary path alone.
    if (ask && chosen().length === 0) direct(file, li, bar, status, ask); else post(file, li, bar, status);
  }

  function take(files) {
    var picked = Array.prototype.slice.call(files || []);
    if (!picked.length) return;
    if (!url) {
      list.innerHTML = '';
      picked.forEach(row);
      window.lat.emit(root, 'upload:picked', { count: picked.length });
      return;
    }
    if (!window.lat.emit(root, 'upload:before-send', { count: picked.length }, true)) return;
    picked.forEach(function (file) {
      pending += 1;
      send(file, row(file));
    });
  }

  if (url) {
    // The zone sends, so the form's own button and requirement step aside.
    input.required = false;
    var submit = form && form.querySelector('[data-upload-submit]');
    if (submit) submit.hidden = true;
  }
  input.addEventListener('change', function () {
    take(input.files);
    if (url) input.value = '';
  });
  ['dragenter', 'dragover'].forEach(function (name) {
    root.addEventListener(name, function (e) { e.preventDefault(); root.classList.add('is-dragging'); });
  });
  ['dragleave', 'drop'].forEach(function (name) {
    root.addEventListener(name, function (e) { e.preventDefault(); root.classList.remove('is-dragging'); });
  });
  root.addEventListener('drop', function (e) {
    var files = e.dataTransfer && e.dataTransfer.files;
    if (!files || !files.length) return;
    if (url) {
      take(files);
    } else {
      // Dropped into the field: the form submits them as if picked.
      try { input.files = files; } catch (err) { /* an older engine: pick instead */ }
      take(input.files);
    }
  });
  return { take: take };
});

// The media field: a hidden input of ids, tiles drawn from the resolve
// endpoint, and a picker dialog that loads the library's browser as a
// fragment. Folder links and the search inside the fragment refetch it; a
// tile click chooses (one file closes the dialog, several toggle and a
// footer button confirms). With no script the hidden input keeps its ids.
// The editors' Insert menu (`/editor/menu?surface=...`): asked once a page per
// surface, so every editor on it learns whether there is anything to insert
// from one request. The Insert button stays hidden while the menu is empty.
(function () {
  var asked = {};
  window.lat.editorMenu = function (url) {
    if (!url) return Promise.resolve({ commands: [], snippets: [] });
    asked[url] = asked[url] || fetch(url, { credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
      .then(function (r) { return r.ok ? r.json() : {}; })
      .catch(function () { return {}; });
    return asked[url];
  };
  window.lat.revealInsert = function (root, button) {
    if (!button) return;
    window.lat.editorMenu(root.getAttribute('data-menu')).then(function (menu) {
      var any = (menu.commands && menu.commands.length) || (menu.snippets && menu.snippets.length);
      button.hidden = !any;
    });
  };
})();

// The library picker: a dialog that browses the media library through the
// `/media/pick` fragments (folders, search, kind) and hands the chosen files
// to `onDone(items)`, each `{ id, name, kind, thumb, url, is_image }`. One
// click chooses in single mode; in multiple mode tiles toggle and "Use
// selected" finishes. Shared by the media field and the rich editor's image
// button, so there is one way to choose a file.
window.lat.mediaPicker = function (opts) {
  var multiple = !!opts.multiple;
  var words = {
    title: opts.words.title || 'Choose from the library',
    use: opts.words.use || 'Use selected',
    cancel: opts.words.cancel || document.body.getAttribute('data-lat-cancel') || 'Cancel'
  };
  var dialog = null;
  var chosen = [];

  function box() {
    if (dialog) return dialog;
    dialog = document.createElement('dialog');
    dialog.className = 'lat-dialog lat-dialog--pick';
    dialog.innerHTML =
      '<div class="lat-dialog__head"><h2></h2><button type="button" class="lat-dialog__close" data-lat-dialog-close aria-label="' + words.cancel + '">&times;</button></div>' +
      '<div class="lat-dialog__body lat-dialog__body--flush" data-pick-body></div>' +
      '<div class="lat-dialog__actions"><button type="button" class="lat-btn lat-btn--ghost" data-lat-dialog-close></button><button type="button" class="lat-btn lat-btn--primary" data-pick-use hidden></button></div>';
    dialog.querySelector('h2').textContent = words.title;
    dialog.querySelector('.lat-dialog__actions [data-lat-dialog-close]').textContent = words.cancel;
    var use = dialog.querySelector('[data-pick-use]');
    use.textContent = words.use;
    use.hidden = !multiple;
    use.addEventListener('click', function () { finish(chosen); });
    document.body.appendChild(dialog);
    dialog.addEventListener('click', function (e) {
      if (!e.target.closest) return;
      var toggle = e.target.closest('[data-pick-upload-toggle]');
      if (toggle) {
        var panel = dialog.querySelector('#lat-pick-upload');
        if (!panel) return;
        panel.hidden = !panel.hidden;
        toggle.setAttribute('aria-expanded', panel.hidden ? 'false' : 'true');
        if (!panel.hidden) { var input = panel.querySelector('input[type=file]'); if (input) input.click(); }
        return;
      }
      var go = e.target.closest('[data-pick-go]');
      if (go) { e.preventDefault(); show(go.getAttribute('href')); return; }
      var file = e.target.closest('[data-pick-file]');
      if (file) {
        var item = {
          id: file.getAttribute('data-id'),
          name: file.getAttribute('data-name'),
          kind: file.getAttribute('data-kind'),
          thumb: file.getAttribute('data-thumb'),
          url: file.getAttribute('data-url'),
          is_image: file.getAttribute('data-is-image') === '1',
        };
        if (!multiple) { finish([item]); return; }
        var on = file.getAttribute('aria-pressed') === 'true';
        file.setAttribute('aria-pressed', on ? 'false' : 'true');
        chosen = on ? chosen.filter(function (c) { return c.id !== item.id; }) : chosen.concat([item]);
      }
    });
    // Files uploaded from the picker: the folder is shown again with the new
    // files marked and the first one focused, ready to be chosen.
    dialog.addEventListener('lat:upload:done', function (e) {
      var ids = (e.detail && e.detail.stored) || [];
      if (!ids.length) return;
      show(current, ids);
    });
    dialog.addEventListener('submit', function (e) {
      var form = e.target.closest ? e.target.closest('[data-pick-search]') : null;
      if (!form) return;
      e.preventDefault();
      var params = new URLSearchParams(new FormData(form));
      show(form.getAttribute('action') + '?' + params.toString());
    });
    return dialog;
  }
  var current = null;
  function show(url, fresh) {
    var body = box().querySelector('[data-pick-body]');
    current = url;
    fetch(url, { credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
      .then(function (r) { return r.text(); })
      .then(function (html) {
        body.innerHTML = html;
        if (window.lat.scan) window.lat.scan(body);
        (fresh || []).forEach(function (id, i) {
          var tile = body.querySelector('[data-pick-file][data-id="' + id + '"]');
          if (!tile) return;
          tile.classList.add('is-new');
          if (i === 0) { tile.focus(); tile.scrollIntoView({ block: 'nearest' }); }
        });
        // Tiles already chosen stay marked across folder changes.
        chosen.forEach(function (c) {
          var el = body.querySelector('[data-pick-file][data-id="' + c.id + '"]');
          if (el) el.setAttribute('aria-pressed', 'true');
        });
        if (!dialog.open) dialog.showModal();
      });
  }
  function finish(items) {
    if (items.length) opts.onDone(items);
    chosen = [];
    if (dialog) dialog.close();
  }
  return {
    open: function (url) { chosen = []; show(url); },
    close: function () { if (dialog) dialog.close(); }
  };
};

// A number or date filter whose user picks the condition: the condition and
// its one or two values gathered into the single value the list's query carries.
window.lat.widget('range-filter', function (root) {
  var condition = root.querySelector('[data-range-condition]');
  var first = root.querySelector('[data-range-first]');
  var second = root.querySelector('[data-range-second]');
  var and = root.querySelector('[data-range-and]');
  var value = root.querySelector('[data-range-value]');
  if (!condition || !first || !second || !value) return;
  function show() {
    var two = condition.value === 'between';
    second.hidden = !two;
    if (and) and.hidden = !two;
  }
  function gather() {
    show();
    var a = first.value.trim();
    var b = condition.value === 'between' ? second.value.trim() : '';
    var out = '';
    if (condition.value === 'between') { if (a || b) out = 'between:' + a + '..' + b; }
    else if (a) out = condition.value + ':' + a;
    value.value = out;
    value.setAttribute('value', out);
  }
  // Before the list's own listener, so the query it sends holds the new value.
  root.addEventListener('change', gather, true);
  show();
});

// A list filter taking several values: ticks gathered into one value the
// list's query carries, a search over the choices, and a button that says
// what is chosen.
window.lat.widget('group-filter', function (root) {
  var box = root.querySelector('details');
  var value = root.querySelector('[data-group-value]');
  var summary = root.querySelector('[data-group-summary]');
  var search = root.querySelector('[data-group-search]');
  if (!box || !value || !summary) return;
  function options() { return root.querySelectorAll('[data-group-option]'); }
  function gather() {
    var chosen = [];
    options().forEach(function (o) { if (o.checked) chosen.push(o); });
    value.value = chosen.map(function (o) { return o.value; }).join(',');
    summary.textContent = !chosen.length ? root.getAttribute('data-any')
      : chosen.length === 1 ? chosen[0].parentNode.textContent.trim()
      : root.getAttribute('data-many').replace('{n}', chosen.length);
  }
  // Before the list's own listener on the tick, so the query it sends
  // already holds the new value.
  root.addEventListener('change', function (e) {
    if (e.target === search) { e.stopPropagation(); return; }
    if (e.target.hasAttribute('data-group-option')) gather();
  }, true);
  // Fresh choices came for a filter this one follows: what is still ticked
  // is what it holds.
  root.addEventListener('htmx:oobAfterSwap', gather);
  if (search) {
    search.addEventListener('input', function () {
      var term = search.value.trim().toLowerCase();
      options().forEach(function (o) {
        var row = o.closest('li');
        row.hidden = !!term && row.textContent.toLowerCase().indexOf(term) < 0;
      });
    });
    search.addEventListener('keydown', function (e) { if (e.key === 'Enter') e.preventDefault(); });
    box.addEventListener('toggle', function () { if (box.open) search.focus(); });
  }
  root.addEventListener('keydown', function (e) {
    if (e.key === 'Escape' && box.open) { box.open = false; summary.focus(); e.stopPropagation(); }
  });
  document.addEventListener('click', function (e) {
    if (box.open && !root.contains(e.target)) box.open = false;
  });
});

// A related record's field, locked until asked for: Edit opens every field
// of that record on the form.
window.lat.widget('related-lock', function (root) {
  var edit = root.querySelector('[data-related-edit]');
  if (!edit) return;
  function all() {
    var scope = root.closest('form') || document;
    return scope.querySelectorAll('[data-lat-widget="related-lock"][data-related="' + root.getAttribute('data-related') + '"]');
  }
  function controls(body) {
    return body ? body.querySelectorAll('input:not([type=hidden]),select,textarea') : [];
  }
  // Unlocks or locks every field of the record; `back` puts the first values back.
  function set(open, back) {
    all().forEach(function (one) {
      var body = one.querySelector('[data-related-body]');
      var button = one.querySelector('[data-related-edit]');
      if (!body || !button) return;
      controls(body).forEach(function (c) {
        if (open) c.setAttribute('data-related-was', c.value);
        else if (back && c.hasAttribute('data-related-was')) {
          c.value = c.getAttribute('data-related-was');
          c.dispatchEvent(new Event('change', { bubbles: true }));
        }
      });
      if (open) { body.removeAttribute('inert'); body.removeAttribute('aria-disabled'); }
      else { body.setAttribute('inert', ''); body.setAttribute('aria-disabled', 'true'); }
      body.classList.toggle('lat-field__locked', !open);
      one.classList.toggle('is-editing', open);
      button.setAttribute('aria-pressed', open ? 'true' : 'false');
      var label = button.getAttribute(open ? 'data-label-done' : 'data-label-edit');
      button.setAttribute('aria-label', label);
      button.setAttribute('data-lat-tooltip', label);
      button.querySelector('[data-related-pencil]').hidden = open;
      button.querySelector('[data-related-tick]').hidden = !open;
    });
    window.lat.emit(root, open ? 'related:unlocked' : 'related:locked', { name: root.getAttribute('data-related') });
  }
  edit.addEventListener('click', function () {
    var open = !root.classList.contains('is-editing');
    set(open, false);
    if (open) {
      var first = controls(root.querySelector('[data-related-body]'))[0];
      if (first) first.focus();
    }
  });
  // Escape gives the edit up: the first values come back and the fields lock.
  root.addEventListener('keydown', function (e) {
    if (e.key !== 'Escape' || !root.classList.contains('is-editing')) return;
    e.stopPropagation();
    set(false, true);
    edit.focus();
  });
});

window.lat.widget('media-field', function (root) {
  var input = root.querySelector('[data-mediafield-value]');
  var tiles = root.querySelector('[data-mediafield-tiles]');
  var pickBtn = root.querySelector('[data-mediafield-pick]');
  var clearBtn = root.querySelector('[data-mediafield-clear]');
  if (!input || !tiles || !pickBtn) return;
  var max = parseInt(root.getAttribute('data-max') || '1', 10);
  var multiple = max !== 1;
  var words = {
    select: root.getAttribute('data-lat-select') || 'Select',
    replace: root.getAttribute('data-lat-replace') || 'Replace',
    use: root.getAttribute('data-lat-use') || 'Use selected',
    title: root.getAttribute('data-lat-title') || 'Choose from the library',
    cancel: document.body.getAttribute('data-lat-cancel') || 'Cancel',
  };

  function ids() {
    return input.value.split(',').map(function (s) { return s.trim(); }).filter(Boolean);
  }
  function write(list) {
    input.value = list.join(',');
    input.dispatchEvent(new Event('change', { bubbles: true }));
    pickBtn.textContent = list.length && !multiple ? words.replace : words.select;
    if (clearBtn) clearBtn.hidden = list.length === 0;
    window.lat.emit(root, 'media:changed', { ids: list.slice() });
  }
  function tile(item) {
    var el = document.createElement('div');
    el.className = 'lat-mediafield__tile';
    el.setAttribute('data-id', item.id);
    if (multiple) el.draggable = true;
    el.innerHTML =
      '<a class="lat-mediafield__open" target="_blank" rel="noopener">' +
      '<span class="lat-media-card__thumb"></span>' +
      '<span class="lat-media-card__name"></span></a>' +
      '<button type="button" class="lat-mediafield__remove">&times;</button>';
    el.querySelector('.lat-mediafield__remove').setAttribute('aria-label', root.getAttribute('data-lat-remove') || 'Remove');
    if (item.url) el.querySelector('.lat-mediafield__open').href = item.url;
    var thumb = el.querySelector('.lat-media-card__thumb');
    if (item.is_image) {
      var img = document.createElement('img');
      img.src = item.thumb;
      img.alt = '';
      thumb.appendChild(img);
    } else {
      var kind = document.createElement('span');
      kind.className = 'lat-media-card__kind';
      var ext = /\.([A-Za-z0-9]{1,4})$/.exec(item.name || '');
      kind.textContent = root.getAttribute('data-upload') && ext ? ext[1].toUpperCase() : item.kind;
      thumb.appendChild(kind);
    }
    el.querySelector('.lat-media-card__name').textContent = item.name;
    el.querySelector('.lat-media-card__name').title = item.name;
    if (item.size && root.getAttribute('data-upload')) {
      var size = document.createElement('span');
      size.className = 'lat-mediafield__size';
      size.textContent = item.size;
      el.querySelector('.lat-mediafield__open').appendChild(size);
    }
    el.querySelector('.lat-mediafield__remove').addEventListener('click', function () {
      el.remove();
      write(ids().filter(function (id) { return id !== String(item.id); }));
      if (root.getAttribute('data-upload')) root.dispatchEvent(new CustomEvent('lat-mediafield-dropped', { detail: [String(item.id)] }));
    });
    return el;
  }
  function draw(items) {
    tiles.innerHTML = '';
    items.forEach(function (item) { tiles.appendChild(tile(item)); });
  }
  function order() {
    return Array.prototype.map.call(tiles.querySelectorAll('[data-id]'), function (t) { return t.getAttribute('data-id'); });
  }
  // Several files are put in order by dragging a tile onto another.
  var dragged = null;
  if (multiple) {
    tiles.addEventListener('dragstart', function (e) {
      dragged = e.target.closest && e.target.closest('.lat-mediafield__tile[data-id]');
      if (dragged && e.dataTransfer) { e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('text/plain', dragged.getAttribute('data-id')); }
    });
    tiles.addEventListener('dragover', function (e) {
      if (!dragged) return;
      e.preventDefault();
      var over = e.target.closest && e.target.closest('.lat-mediafield__tile[data-id]');
      if (!over || over === dragged) return;
      var box = over.getBoundingClientRect();
      var listed = getComputedStyle(tiles).flexDirection === 'column';
      var after = listed ? (e.clientY - box.top) > box.height / 2 : (e.clientX - box.left) > box.width / 2;
      tiles.insertBefore(dragged, after ? over.nextSibling : over);
    });
    tiles.addEventListener('dragend', function () {
      if (dragged) { dragged = null; write(order()); }
    });
  }
  function load() {
    var list = ids();
    if (!list.length) { draw([]); return; }
    fetch(root.getAttribute('data-resolve') + '?ids=' + encodeURIComponent(list.join(',')), { credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
      .then(function (r) { return r.ok ? r.json() : []; })
      .then(draw)
      .catch(function () { draw([]); });
  }

  function finish(items) {
    var current = multiple ? ids() : [];
    var merged = current.slice();
    var existing = {};
    tiles.querySelectorAll('[data-id]').forEach(function (t) { existing[t.getAttribute('data-id')] = true; });
    items.forEach(function (item) {
      if (merged.indexOf(String(item.id)) === -1) {
        if (max > 1 && merged.length >= max) return;
        merged.push(String(item.id));
      }
      if (!existing[String(item.id)]) tiles.appendChild(tile(item));
    });
    if (!multiple) {
      tiles.innerHTML = '';
      tiles.appendChild(tile(items[0]));
    }
    write(merged);
  }
  var picker = window.lat.mediaPicker({
    multiple: multiple,
    words: { title: words.title, use: words.use, cancel: words.cancel },
    onDone: finish
  });

  // A field that uploads: files go from the device onto the record, one
  // request each, and never through the library.
  var uploadUrl = root.getAttribute('data-upload');
  var fileInput = root.querySelector('[data-mediafield-file]');
  var drop = root.querySelector('[data-mediafield-drop]');
  var limit = parseInt(root.getAttribute('data-max-size') || '0', 10) * 1024 * 1024;
  // What this page uploaded and its form has not saved: taken back when a
  // file is removed or replaced, and when the page is left unsaved.
  var unsaved = [];
  function release(list, leaving) {
    list = list.filter(function (id) { return unsaved.indexOf(String(id)) !== -1; });
    if (!list.length) return;
    unsaved = unsaved.filter(function (id) { return list.indexOf(id) === -1; });
    var body = new FormData();
    var form = root.closest('form');
    var token = form && form.querySelector('input[name="_csrf"]');
    var page = '';
    try { page = JSON.parse(document.body.getAttribute('hx-headers') || '{}')['X-CSRF-Token'] || ''; } catch (e) { page = ''; }
    body.append('_csrf', token ? token.value : page);
    body.append('ids', list.join(','));
    var url = uploadUrl.replace(/attach$/, 'release');
    if (leaving && navigator.sendBeacon) { navigator.sendBeacon(url, body); return; }
    fetch(url, { method: 'POST', body: body, credentials: 'same-origin', keepalive: true, headers: { 'X-Requested-With': 'fetch', 'X-CSRF-Token': page } }).catch(function () {});
  }
  function room() {
    if (!multiple) return 1;
    var waiting = tiles.querySelectorAll('.lat-mediafield__tile--busy').length;
    return max > 1 ? max - ids().length - waiting : Infinity;
  }
  function pending(file) {
    var el = document.createElement('div');
    el.className = 'lat-mediafield__tile lat-mediafield__tile--busy';
    el.innerHTML =
      '<span class="lat-media-card__name"></span>' +
      '<span class="lat-mediafield__bar"><span></span></span>' +
      '<span class="lat-mediafield__why" role="alert" hidden></span>' +
      '<button type="button" class="lat-mediafield__remove" hidden>&times;</button>';
    el.querySelector('.lat-media-card__name').textContent = file.name;
    var remove = el.querySelector('.lat-mediafield__remove');
    remove.setAttribute('aria-label', root.getAttribute('data-lat-remove') || 'Remove');
    remove.addEventListener('click', function () { el.remove(); });
    if (!multiple) tiles.querySelectorAll('.lat-mediafield__tile--failed').forEach(function (t) { t.remove(); });
    tiles.appendChild(el);
    return el;
  }
  function fail(el, why) {
    el.className = 'lat-mediafield__tile lat-mediafield__tile--failed';
    el.querySelector('.lat-mediafield__bar').hidden = true;
    var say = el.querySelector('.lat-mediafield__why');
    say.textContent = why;
    say.hidden = false;
    el.querySelector('.lat-mediafield__remove').hidden = false;
  }
  function stored(el, id) {
    return fetch(root.getAttribute('data-resolve') + '?ids=' + id, { credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
      .then(function (r) { return r.ok ? r.json() : []; })
      .then(function (items) {
        if (!items.length) { fail(el, root.getAttribute('data-lat-failed') || ''); return; }
        var made = tile(items[0]);
        unsaved.push(String(items[0].id));
        if (multiple) {
          tiles.replaceChild(made, el);
          write(order());
        } else {
          var replaced = ids();
          tiles.innerHTML = '';
          tiles.appendChild(made);
          write([String(items[0].id)]);
          release(replaced);
        }
      });
  }
  function send(file) {
    var el = pending(file);
    var failed = root.getAttribute('data-lat-failed') || 'Could not be uploaded.';
    if (limit && file.size > limit) {
      fail(el, root.getAttribute('data-lat-too-large') || failed);
      return Promise.resolve();
    }
    var body = new FormData();
    var form = root.closest('form');
    var token = form && form.querySelector('input[name="_csrf"]');
    if (token) body.append('_csrf', token.value);
    body.append('profile', root.getAttribute('data-profile') || '');
    body.append('file', file, file.name);
    return new Promise(function (done) {
      var xhr = new XMLHttpRequest();
      var bar = el.querySelector('.lat-mediafield__bar span');
      xhr.upload.addEventListener('progress', function (e) {
        if (e.lengthComputable) bar.style.width = Math.round((e.loaded / e.total) * 100) + '%';
      });
      xhr.addEventListener('load', function () {
        var out = null;
        try { out = JSON.parse(xhr.responseText); } catch (e) { out = null; }
        var kept = out && out.stored && out.stored[0];
        var refused = out && out.refused && out.refused[0];
        if (xhr.status === 200 && kept) stored(el, kept.id).then(done);
        else { fail(el, (refused && refused.reason) || failed); done(); }
      });
      xhr.addEventListener('error', function () { fail(el, failed); done(); });
      xhr.open('POST', uploadUrl);
      xhr.setRequestHeader('X-Requested-With', 'fetch');
      try {
        var page = JSON.parse(document.body.getAttribute('hx-headers') || '{}')['X-CSRF-Token'];
        if (page) xhr.setRequestHeader('X-CSRF-Token', page);
      } catch (e) { /* no page token */ }
      xhr.send(body);
    });
  }
  function uploadAll(files) {
    var list = Array.prototype.slice.call(files || []);
    list = list.slice(0, Math.max(Math.min(room(), list.length), 0));
    list.reduce(function (chain, file) {
      return chain.then(function () { return send(file); });
    }, Promise.resolve());
  }
  function hasFiles(e) {
    return e.dataTransfer && Array.prototype.indexOf.call(e.dataTransfer.types || [], 'Files') !== -1;
  }
  if (uploadUrl && fileInput) {
    fileInput.addEventListener('change', function () {
      uploadAll(fileInput.files);
      fileInput.value = '';
    });
    root.addEventListener('dragover', function (e) {
      if (!hasFiles(e)) return;
      e.preventDefault();
      root.classList.add('lat-mediafield--over');
    });
    root.addEventListener('dragleave', function (e) {
      if (!root.contains(e.relatedTarget)) root.classList.remove('lat-mediafield--over');
    });
    root.addEventListener('drop', function (e) {
      if (!hasFiles(e)) return;
      e.preventDefault();
      root.classList.remove('lat-mediafield--over');
      uploadAll(e.dataTransfer.files);
    });
    root.addEventListener('paste', function (e) {
      var files = e.clipboardData && e.clipboardData.files;
      if (files && files.length) { e.preventDefault(); uploadAll(files); }
    });
    // Saving keeps the files; leaving without saving takes them back.
    var saving = false;
    var owner = root.closest('form');
    if (owner) owner.addEventListener('submit', function () { saving = true; setTimeout(function () { saving = false; }, 4000); });
    window.addEventListener('pagehide', function () { if (!saving) release(unsaved.slice(), true); });
    if (drop) {
      drop.addEventListener('keydown', function (e) {
        if (e.target === drop && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); fileInput.click(); }
      });
    }
  }

  pickBtn.addEventListener('click', function () {
    if (uploadUrl && fileInput) { fileInput.click(); return; }
    var mode = root.getAttribute('data-mode');
    var ask = [];
    if (mode && mode !== 'file') ask.push('mode=' + mode);
    if (root.getAttribute('data-public')) ask.push('public=1');
    picker.open(root.getAttribute('data-pick') + (ask.length ? '?' + ask.join('&') : ''));
  });
  if (clearBtn) {
    clearBtn.addEventListener('click', function () {
      var held = ids();
      draw([]); write([]);
      if (uploadUrl) release(held);
    });
  }
  root.addEventListener('lat-mediafield-dropped', function (e) { if (uploadUrl) release(e.detail || []); });
  load();
  return { ids: ids, set: write };
});

// The crop tool: a box over the image that is dragged to move and pulled by
// its handle to resize, kept inside the image and to the chosen aspect. The
// box lives in displayed pixels; the hidden inputs carry the rectangle in the
// image's own pixels, which is what the server crops.
window.lat.widget('crop', function (root) {
  var stage = root.querySelector('[data-crop-stage]');
  var img = root.querySelector('[data-crop-image]');
  var box = root.querySelector('[data-crop-box]');
  var handle = root.querySelector('[data-crop-handle]');
  var aspectSel = root.querySelector('[data-crop-aspect]');
  var reset = root.querySelector('[data-crop-reset]');
  var size = root.querySelector('[data-crop-size]');
  var inputs = {
    x: root.querySelector('[data-crop-x]'), y: root.querySelector('[data-crop-y]'),
    w: root.querySelector('[data-crop-w]'), h: root.querySelector('[data-crop-h]'),
  };
  if (!stage || !img || !box) return;
  var full = { w: parseInt(root.getAttribute('data-width') || '0', 10), h: parseInt(root.getAttribute('data-height') || '0', 10) };
  var sel = { x: 0, y: 0, w: 0, h: 0 };
  var aspect = 0;

  function frame() {
    var r = img.getBoundingClientRect();
    var s = stage.getBoundingClientRect();
    return { left: r.left - s.left, top: r.top - s.top, w: r.width, h: r.height };
  }
  function scale() {
    var f = frame();
    return f.w ? full.w / f.w : 1;
  }
  function clamp() {
    var f = frame();
    sel.w = Math.max(8, Math.min(sel.w, f.w));
    sel.h = Math.max(8, Math.min(sel.h, f.h));
    if (aspect) {
      if (sel.w / sel.h > aspect) sel.w = sel.h * aspect; else sel.h = sel.w / aspect;
    }
    sel.x = Math.max(0, Math.min(sel.x, f.w - sel.w));
    sel.y = Math.max(0, Math.min(sel.y, f.h - sel.h));
  }
  function draw() {
    clamp();
    var f = frame();
    box.style.left = (f.left + sel.x) + 'px';
    box.style.top = (f.top + sel.y) + 'px';
    box.style.width = sel.w + 'px';
    box.style.height = sel.h + 'px';
    var k = scale();
    var out = {
      x: Math.round(sel.x * k), y: Math.round(sel.y * k),
      w: Math.max(1, Math.round(sel.w * k)), h: Math.max(1, Math.round(sel.h * k)),
    };
    if (out.x + out.w > full.w) out.w = full.w - out.x;
    if (out.y + out.h > full.h) out.h = full.h - out.y;
    Object.keys(out).forEach(function (key) { if (inputs[key]) inputs[key].value = out[key]; });
    if (size) size.textContent = out.w + ' \u00d7 ' + out.h;
    window.lat.emit(root, 'crop:changed', out);
  }
  function whole() {
    // A record measured before sizes were kept reads its size from the image.
    if (!full.w || !full.h) full = { w: img.naturalWidth, h: img.naturalHeight };
    var f = frame();
    sel = { x: 0, y: 0, w: f.w, h: f.h };
    if (aspect) {
      if (f.w / f.h > aspect) { sel.w = f.h * aspect; sel.x = (f.w - sel.w) / 2; }
      else { sel.h = f.w / aspect; sel.y = (f.h - sel.h) / 2; }
    }
    draw();
  }

  var drag = null;
  function point(e) {
    var s = stage.getBoundingClientRect();
    return { x: e.clientX - s.left, y: e.clientY - s.top };
  }
  box.addEventListener('pointerdown', function (e) {
    var p = point(e);
    var f = frame();
    drag = e.target === handle
      ? { mode: 'size', px: p.x, py: p.y, w: sel.w, h: sel.h }
      : { mode: 'move', px: p.x, py: p.y, x: sel.x, y: sel.y, f: f };
    box.setPointerCapture(e.pointerId);
    e.preventDefault();
  });
  box.addEventListener('pointermove', function (e) {
    if (!drag) return;
    var p = point(e);
    if (drag.mode === 'move') {
      sel.x = drag.x + (p.x - drag.px);
      sel.y = drag.y + (p.y - drag.py);
    } else {
      sel.w = drag.w + (p.x - drag.px);
      sel.h = drag.h + (p.y - drag.py);
    }
    draw();
  });
  ['pointerup', 'pointercancel'].forEach(function (name) {
    box.addEventListener(name, function () { drag = null; });
  });
  // A new box drawn on the bare image.
  stage.addEventListener('pointerdown', function (e) {
    if (e.target !== stage && e.target !== img) return;
    var p = point(e);
    var f = frame();
    sel = { x: p.x - f.left, y: p.y - f.top, w: 8, h: 8 };
    drag = { mode: 'size', px: p.x, py: p.y, w: 8, h: 8 };
    box.setPointerCapture(e.pointerId);
    draw();
    e.preventDefault();
  });
  if (aspectSel) {
    aspectSel.addEventListener('change', function () {
      var v = aspectSel.value;
      aspect = v === 'original' ? (full.h ? full.w / full.h : 0) : parseFloat(v) || 0;
      whole();
    });
  }
  if (reset) reset.addEventListener('click', whole);
  // The stage lays out once the dialog is open, so the box is placed then.
  var dialog = root.closest('dialog');
  if (dialog) dialog.addEventListener('lat:dialog:opened', function () { setTimeout(whole, 0); });
  if (img.complete) setTimeout(whole, 0); else img.addEventListener('load', whole);
  window.addEventListener('resize', draw);
  return { selection: function () { return sel; }, whole: whole };
});

// Dropdown dismissal. A <details> stays open until its own summary is clicked
// again, which is not what a dropdown is expected to do: choosing an item or
// clicking away should close it. Bound once at the document, so a menu that
// arrives with a swap is covered without re-binding.
//
// A menu that must survive a click declares data-lat-keep-open.
(function () {
  function closeAll(except) {
    document.querySelectorAll('details.lat-menu[open]').forEach(function (m) {
      if (m !== except && !m.hasAttribute('data-lat-keep-open')) m.open = false;
    });
  }

  document.addEventListener('click', function (e) {
    if (!e.target.closest) return;
    var menu = e.target.closest('details.lat-menu');
    // Inside a panel only a link ends the interaction. Ticking a box in the
    // column picker is the operator still choosing, so it must stay open.
    var chose = menu && e.target.closest('.lat-menu__panel') && e.target.closest('a,button');
    closeAll(chose ? null : menu);
  });

  // Escape closes the open menu and hands focus back to what opened it, which
  // is where the keyboard was before.
  document.addEventListener('keydown', function (e) {
    if (e.key !== 'Escape') return;
    var open = document.querySelector('details.lat-menu[open]');
    if (!open || open.hasAttribute('data-lat-keep-open')) return;
    open.open = false;
    var summary = open.querySelector('summary');
    if (summary) summary.focus();
  });
})();

// Flash toasts: auto-dismiss non-error messages after a few seconds.
window.lat.widget('flash', function (el) {
  var level = (el.className.match(/is-(success|error|info)/) || [])[1] || 'info';
  window.lat.emit(el, 'flash:shown', { text: flashText(el), level: level });
  // Errors stay until dismissed, and so does anything marked to persist.
  if (el.classList.contains('is-error') || el.hasAttribute('data-lat-persist')) return;
  setTimeout(function () { latDismissFlash(el); }, 5000);
});

// Repeater: add and remove rows. Rows are renumbered after every change so the
// submitted indices read 0,1,2; the server sorts the indices it finds rather
// than counting, so this is tidiness, not correctness.
window.lat.widget('repeater', function (root) {
  var rows = root.querySelector('.lat-repeater__rows');
  var blank = root.querySelector('.lat-repeater__blank');
  var add = root.querySelector('.lat-repeater__add');
  if (!rows || !blank || !add) return;
  var reorder = root.getAttribute('data-lat-reorder') !== 'off';
  var duplicate = root.getAttribute('data-lat-duplicate') !== 'off';
  var compact = root.classList.contains('lat-repeater--compact');
  var max = parseInt(root.getAttribute('data-lat-max'), 10) || 0;
  // The fewest rows: `min_items`, and a compact list always keeps one line.
  var min = Math.max(parseInt(root.getAttribute('data-lat-min'), 10) || 0, compact ? 1 : 0);
  function full() { return max > 0 && all().length >= max; }
  // The placeholder a row with no name shows, as the server wrote it.
  var untitled = blank.content.querySelector('.lat-repeater__untitled');
  untitled = untitled ? untitled.textContent : 'Untitled';

  function all() {
    return Array.prototype.slice.call(rows.querySelectorAll(':scope > .lat-repeater__row'));
  }

  // Indices read 0,1,2 after every change, and the first row cannot move up
  // nor the last down.
  function renumber() {
    var list = all();
    list.forEach(function (row, index) {
      row.querySelectorAll('[name]').forEach(function (control) {
        control.name = control.name.replace(/\[[^\]]*\]/, '[' + index + ']');
      });
      // A label finds its control by id, so the ids follow the names.
      ['id', 'for', 'aria-describedby', 'aria-labelledby'].forEach(function (attr) {
        row.querySelectorAll('[' + attr + '*="["]').forEach(function (el) {
          el.setAttribute(attr, el.getAttribute(attr).replace(/\[[^\]]*\]/, '[' + index + ']'));
        });
      });
      var up = row.querySelector('.lat-repeater__up');
      var down = row.querySelector('.lat-repeater__down');
      if (up) up.disabled = index === 0;
      if (down) down.disabled = index === list.length - 1;
      // At the limits the controls switch off: no adding past `max_items`, no
      // removing below `min_items`.
      var insert = row.querySelector('.lat-repeater__insert');
      if (insert) insert.disabled = max > 0 && list.length >= max;
      var copy = row.querySelector('.lat-repeater__duplicate');
      if (copy) copy.disabled = max > 0 && list.length >= max;
      var remove = row.querySelector('.lat-repeater__remove');
      if (remove) remove.disabled = list.length <= min;
    });
    add.disabled = max > 0 && list.length >= max;
  }

  // The line that names a collapsed row, kept current as the operator types.
  // Without this a new row would read as untitled until the page reloaded.
  var summaryIndex = parseInt(add.getAttribute('data-lat-summary-index'), 10) || 0;

  function retitle(row) {
    var title = row.querySelector('.lat-repeater__title');
    if (!title) return;
    var control = row.querySelectorAll('.lat-repeater__fields [name]')[summaryIndex];
    var text = control ? String(control.value || '').split('\n')[0].trim() : '';
    if (text) {
      title.textContent = text;
    } else {
      title.textContent = '';
      var span = document.createElement('span');
      span.className = 'lat-repeater__untitled';
      span.textContent = untitled;
      title.appendChild(span);
    }
  }

  // The controls that need the script, shown once it runs.
  function reveal(scope) {
    scope.querySelectorAll('.lat-repeater__up, .lat-repeater__down, .lat-repeater__duplicate').forEach(function (b) {
      b.hidden = false;
    });
  }

  // A grouped list keeps a blank per kind of row.
  function blankFor(group) {
    var found = group && root.querySelector('.lat-repeater__blank[data-group="' + group + '"]');
    return found || blank;
  }
  function fresh(after, group) {
    var row = blankFor(group).content.cloneNode(true).firstElementChild;
    if (after) after.insertAdjacentElement('afterend', row); else rows.appendChild(row);
    renumber();
    reveal(row);
    window.lat.scan(row);
    return row;
  }

  function addRow(group) {
    if (full()) return null;
    if (!window.lat.emit(root, 'repeater:before-add', { count: all().length }, true)) return null;
    var added = fresh(null, typeof group === 'string' ? group : null);
    // A details row is added open, so focus lands where the operator is looking.
    var first = added.querySelector('.lat-repeater__fields [name], [name]');
    if (first) first.focus();
    var list = all();
    window.lat.emit(root, 'repeater:added', { row: added, index: list.length - 1, count: list.length });
    return added;
  }

  // A new line beneath `row`, focused, in a compact list.
  function insertAfter(row) {
    var list = all();
    if (full()) return null;
    if (!window.lat.emit(root, 'repeater:before-add', { count: list.length }, true)) return null;
    var added = fresh(row);
    var first = added.querySelector('[name]');
    if (first) first.focus();
    window.lat.emit(root, 'repeater:added', { row: added, index: all().indexOf(added), count: all().length });
    return added;
  }

  function removeRow(row) {
    var index = all().indexOf(row);
    if (index < 0) return false;
    if (all().length <= min) return false;
    if (!window.lat.emit(root, 'repeater:before-remove', { row: row, index: index, count: all().length }, true)) {
      return false;
    }
    // Focus moves to the line that takes its place, so the keyboard stays put.
    var next = row.nextElementSibling || row.previousElementSibling;
    row.remove();
    renumber();
    if (compact && next) {
      var control = next.querySelector('[name]');
      if (control) control.focus();
    }
    window.lat.emit(root, 'repeater:removed', { index: index, count: all().length });
    return true;
  }

  function moveRow(from, to) {
    var list = all();
    var row = list[from];
    var target = list[to];
    if (!row || !target || from === to) return false;
    if (to > from) target.insertAdjacentElement('afterend', row);
    else target.insertAdjacentElement('beforebegin', row);
    renumber();
    var focus = row.querySelector(to > from ? '.lat-repeater__down' : '.lat-repeater__up');
    if (focus && !focus.disabled) focus.focus();
    window.lat.emit(root, 'repeater:moved', { row: row, from: from, to: to, count: list.length });
    return true;
  }

  // Values by position: a fresh row has the same controls in the same order,
  // so a picker's hidden id and its box both copy across.
  function copyValues(from, to) {
    var sources = from.querySelectorAll('input, select, textarea');
    var targets = to.querySelectorAll('input, select, textarea');
    sources.forEach(function (source, i) {
      var target = targets[i];
      if (!target || target.tagName !== source.tagName || target.type !== source.type) return;
      if (source.type === 'checkbox' || source.type === 'radio') target.checked = source.checked;
      else target.value = source.value;
      target.dispatchEvent(new Event('input', { bubbles: true }));
      target.dispatchEvent(new Event('change', { bubbles: true }));
    });
    // A picker keeps its choice in its island as well as its inputs.
    var pickers = from.querySelectorAll('[data-lat-widget="ref-picker"]');
    to.querySelectorAll('[data-lat-widget="ref-picker"]').forEach(function (picker, i) {
      var origin = pickers[i] && window.lat.get(pickers[i]);
      var mine = window.lat.get(picker);
      if (origin && mine && origin.value()) mine.choose({ id: origin.value(), label: origin.label() });
    });
  }

  function duplicateRow(index) {
    var list = all();
    var source = list[index];
    if (!source || full()) return null;
    if (!window.lat.emit(root, 'repeater:before-add', { count: list.length }, true)) return null;
    var row = fresh(source, source.getAttribute('data-group'));
    copyValues(source, row);
    if (row.tagName === 'DETAILS') {
      retitle(row);
      row.open = true;
    }
    var first = row.querySelector('.lat-repeater__fields [name], [name]');
    if (first) first.focus();
    window.lat.emit(root, 'repeater:duplicated', { row: row, index: index + 1, count: all().length });
    return row;
  }

  add.addEventListener('click', addRow);
  // A grouped list's Add is a menu of its kinds.
  var menu = root.querySelector(':scope > .lat-repeater__menu');
  if (menu) {
    menu.addEventListener('click', function (e) {
      var choice = e.target.closest('[data-repeater-group]');
      if (!choice) return;
      menu.open = false;
      addRow(choice.getAttribute('data-repeater-group'));
    });
  }

  root.addEventListener('input', function (e) {
    var row = e.target.closest('.lat-repeater__row');
    if (row && row.tagName === 'DETAILS') retitle(row);
  });

  root.addEventListener('click', function (e) {
    var button = e.target.closest('button');
    var row = button && button.closest('.lat-repeater__row');
    if (!row || !rows.contains(row)) return;
    var index = all().indexOf(row);
    if (button.classList.contains('lat-repeater__remove')) removeRow(row);
    else if (button.classList.contains('lat-repeater__insert')) insertAfter(row);
    else if (reorder && button.classList.contains('lat-repeater__up')) moveRow(index, index - 1);
    else if (reorder && button.classList.contains('lat-repeater__down')) moveRow(index, index + 1);
    else if (duplicate && button.classList.contains('lat-repeater__duplicate')) duplicateRow(index);
    else return;
    // A button in a summary must not toggle the row.
    e.preventDefault();
  });

  if (reorder || duplicate) reveal(rows);
  renumber();

  return {
    add: addRow,
    remove: function (index) {
      var row = all()[index];
      return row ? removeRow(row) : false;
    },
    move: moveRow,
    duplicate: duplicateRow,
    count: function () { return all().length; }
  };
});

// Checklist: boxes in groups. The markup submits and the groups open and close
// without this; the island adds what needs a script. A group's box is ticked
// when all of its boxes are, clear when none is and in between otherwise, and
// ticking it ticks the group. Counts follow the ticks. Select all, select none
// and a group's box act on what the search is showing, so narrowing the list
// and ticking what is left is two steps. Every change is announced once as
// `checklist:changed`, with the ticked values.
window.lat.widget('checklist', function (root) {
  var pattern = root.getAttribute('data-lat-count') || '{n} / {total}';
  var bar = root.querySelector('.lat-checklist__bar');
  var search = root.querySelector('[data-lat-checklist-search]');
  var total = root.querySelector('[data-lat-checklist-total]');
  var empty = root.querySelector('.lat-checklist__empty');

  function list(scope, selector) {
    return Array.prototype.slice.call(scope.querySelectorAll(selector));
  }
  function boxes(scope) { return list(scope || root, '.lat-checklist__item input[type="checkbox"]'); }
  function groups() { return list(root, '.lat-checklist__group'); }
  function shown(box) { return !box.closest('.lat-checklist__item').hidden; }
  function own(group, selector) {
    var summary = group.firstElementChild;
    return summary ? summary.querySelector(selector) : null;
  }
  function ticked(all) { return all.filter(function (b) { return b.checked; }); }
  function values() { return ticked(boxes()).map(function (b) { return b.value; }); }
  function count(n, of) { return pattern.replace('{n}', n).replace('{total}', of); }

  function refresh() {
    groups().forEach(function (group) {
      var all = boxes(group);
      var on = ticked(all).length;
      var parent = own(group, '.lat-checklist__parent');
      var label = own(group, '.lat-checklist__count');
      if (parent) {
        parent.checked = all.length > 0 && on === all.length;
        parent.indeterminate = on > 0 && on < all.length;
        parent.disabled = !all.some(function (b) { return !b.disabled; });
      }
      if (label) label.textContent = count(on, all.length);
    });
    if (total) total.textContent = count(ticked(boxes()).length, boxes().length);
  }

  function changed() {
    refresh();
    var on = values();
    window.lat.emit(root, 'checklist:changed', { values: on, count: on.length, total: boxes().length });
  }

  // Ticks or clears every box that may change. True when any did.
  function put(all, on) {
    var moved = false;
    all.forEach(function (box) {
      if (box.disabled || box.checked === on) return;
      box.checked = on;
      moved = true;
    });
    return moved;
  }

  function filter(text) {
    var query = (text || '').trim().toLowerCase();
    boxes().forEach(function (box) {
      var item = box.closest('.lat-checklist__item');
      item.hidden = query !== '' && item.textContent.toLowerCase().indexOf(query) === -1;
    });
    var any = false;
    groups().forEach(function (group) {
      var matches = boxes(group).some(shown);
      any = any || matches;
      group.hidden = !matches;
      if (query === '') {
        // Back to how the group stood before the search opened it.
        if (group.hasAttribute('data-lat-was')) {
          group.open = group.getAttribute('data-lat-was') === 'open';
          group.removeAttribute('data-lat-was');
        }
      } else {
        if (!group.hasAttribute('data-lat-was')) {
          group.setAttribute('data-lat-was', group.open ? 'open' : 'closed');
        }
        group.open = matches;
      }
    });
    any = any || boxes().some(shown);
    if (empty) empty.hidden = any || boxes().length === 0;
  }

  root.addEventListener('change', function (e) {
    var target = e.target;
    if (target.classList.contains('lat-checklist__parent')) {
      put(boxes(target.closest('.lat-checklist__group')).filter(shown), target.checked);
      changed();
    } else if (target.matches('.lat-checklist__item input[type="checkbox"]')) {
      changed();
    }
  });

  root.addEventListener('click', function (e) {
    var all = e.target.closest('[data-lat-checklist-all]');
    var none = e.target.closest('[data-lat-checklist-none]');
    if (!all && !none) return;
    if (put(boxes().filter(shown), !!all)) changed();
  });

  if (search) {
    search.addEventListener('input', function () { filter(search.value); });
    // Escape clears the search first, and only then reaches anything outside.
    search.addEventListener('keydown', function (e) {
      if (e.key !== 'Escape' || search.value === '') return;
      e.stopPropagation();
      search.value = '';
      filter('');
    });
  }

  list(root, '.lat-checklist__parent').forEach(function (parent) { parent.hidden = false; });
  if (bar) bar.hidden = false;
  refresh();

  return {
    values: values,
    count: function () { return values().length; },
    // Ticks exactly `wanted`, leaving locked boxes as they are.
    set: function (wanted) {
      var moved = false;
      boxes().forEach(function (box) {
        var on = wanted.indexOf(box.value) !== -1;
        if (box.disabled || box.checked === on) return;
        box.checked = on;
        moved = true;
      });
      if (moved) changed();
    },
    all: function () { if (put(boxes(), true)) changed(); },
    none: function () { if (put(boxes(), false)) changed(); },
    search: function (text) {
      if (search) search.value = text || '';
      filter(text);
    }
  };
});

// Select-all checkbox in a list header: ticks every row box in its table. Bound
// by structure, and re-bound after a swap because the header comes back with it.
window.lat.widget('pick-all', function (box) {
  var table = box.closest('table');
  if (!table) return;
  box.addEventListener('change', function () {
    table.querySelectorAll('tbody input[type="checkbox"][name="id"]').forEach(function (row) {
      row.checked = box.checked;
    });
    latSelectionChanged(table);
  });
});

// A click on a row box with Shift held ticks, or clears, every box between it
// and the box clicked before it, to the state of the one just clicked. The
// click runs before the change the browser fires for the clicked box, so that
// change announces the whole range once.
document.addEventListener('click', function (e) {
  var box = e.target;
  if (!box.matches || !box.matches('tbody input[type="checkbox"][name="id"]')) return;
  var table = box.closest('table');
  if (!table) return;
  var all = Array.prototype.slice.call(table.querySelectorAll('tbody input[type="checkbox"][name="id"]'));
  var last = table._latLastPick;
  var from = all.indexOf(last);
  if (e.shiftKey && from !== -1 && last !== box) {
    var to = all.indexOf(box);
    all.slice(Math.min(from, to), Math.max(from, to) + 1).forEach(function (other) {
      other.checked = box.checked;
    });
  }
  table._latLastPick = box;
});

// The rows ticked in a list, announced whenever they change.
function latSelectionChanged(table) {
  var ids = Array.prototype.map.call(
    table.querySelectorAll('tbody input[type="checkbox"][name="id"]:checked'),
    function (box) { return box.value; }
  );
  window.lat.emit(table, 'selection:changed', { ids: ids, count: ids.length });
}
document.addEventListener('change', function (e) {
  if (!e.target.matches || !e.target.matches('tbody input[type="checkbox"][name="id"]')) return;
  var table = e.target.closest('table');
  if (table) latSelectionChanged(table);
});

// Bulk Delete: it sits in the action row, outside the table it acts on, so no
// markup can tell it whether anything is selected. It starts disabled and
// follows the row checkboxes, which come back fresh with every swap.
window.lat.widget('bulk-delete', function (btn) {
  function sync() {
    btn.disabled = !document.querySelector('input[type="checkbox"][name="id"]:checked');
  }
  // The select-all box ticks rows without firing their change events, so listen
  // for it too rather than for the rows alone.
  document.addEventListener('change', function (e) {
    if (e.target.matches('input[name="id"], [data-lat-widget="pick-all"]')) sync();
  });
  document.addEventListener('htmx:load', sync);
  sync();
});

// Media view: shows the library's files as tiles or as a list, and keeps the
// choice in this browser. With no script the tiles show and the switch stays
// hidden.
window.lat.widget('media-view', function (bar) {
  var grid = bar.parentNode && bar.parentNode.querySelector('[data-media-grid]');
  if (!grid) return;
  var buttons = Array.prototype.slice.call(bar.querySelectorAll('[data-view]'));
  function show(view, keep) {
    grid.classList.toggle('is-list', view === 'list');
    buttons.forEach(function (b) { b.setAttribute('aria-pressed', b.getAttribute('data-view') === view ? 'true' : 'false'); });
    if (keep) { try { localStorage.setItem('lat-media-view', view); } catch (e) {} }
    window.lat.emit(bar, 'media-view:changed', { view: view });
  }
  buttons.forEach(function (b) {
    b.addEventListener('click', function () { show(b.getAttribute('data-view'), true); });
  });
  var saved = 'grid';
  try { saved = localStorage.getItem('lat-media-view') || 'grid'; } catch (e) {}
  bar.hidden = false;
  show(saved === 'list' ? 'list' : 'grid', false);
});

// The media library's selection: ticking files and folders enables the bar's
// actions and counts them; Select all ticks the page, shift-click a range.
window.lat.widget('media-select', function (bar) {
  var grid = bar.parentNode.querySelector('.lat-media-grid');
  if (!grid) return;
  var all = bar.querySelector('[data-media-all]');
  var count = bar.querySelector('[data-media-count]');
  var last = null;
  function boxes() { return Array.prototype.slice.call(grid.querySelectorAll('.lat-media-item__pick')); }
  function sync() {
    var found = boxes();
    var n = found.filter(function (b) { return b.checked; }).length;
    var acts = bar.querySelectorAll('[data-media-act]');
    for (var i = 0; i < acts.length; i++) acts[i].disabled = n === 0;
    if (count) {
      count.hidden = n === 0;
      count.textContent = (count.getAttribute('data-count-one') || '{n}').replace('{n}', n);
    }
    if (all) {
      all.checked = n > 0 && n === found.length;
      all.indeterminate = n > 0 && n < found.length;
    }
    grid.classList.toggle('is-picking', n > 0);
  }
  grid.addEventListener('click', function (e) {
    var box = e.target.closest && e.target.closest('.lat-media-item__pick');
    if (!box) return;
    var found = boxes();
    if (e.shiftKey && last && found.indexOf(last) >= 0) {
      var a = found.indexOf(last), b = found.indexOf(box);
      for (var i = Math.min(a, b); i <= Math.max(a, b); i++) found[i].checked = box.checked;
    }
    last = box;
    sync();
  });
  if (all) all.addEventListener('change', function () {
    boxes().forEach(function (b) { b.checked = all.checked; });
    sync();
  });
  sync();
});

// A nested choice of a checklist follows the one it sits under: it can be
// ticked only while that one is, and is cleared when that one is.
(function () {
  function sync(root) {
    var nested = root.querySelectorAll('[data-lat-needs]');
    for (var i = 0; i < nested.length; i++) {
      var need = nested[i].getAttribute('data-lat-needs');
      var box = nested[i].querySelector('input[type="checkbox"]');
      var boxes = root.querySelectorAll('input[type="checkbox"]');
      var parent = null;
      for (var j = 0; j < boxes.length; j++) if (boxes[j].value === need) parent = boxes[j];
      if (!box || !parent) continue;
      if (!parent.checked) box.checked = false;
      box.disabled = !parent.checked || nested[i].classList.contains('is-locked');
    }
  }
  function all() {
    var lists = document.querySelectorAll('.lat-checklist');
    for (var i = 0; i < lists.length; i++) sync(lists[i]);
  }
  document.addEventListener('change', function (e) {
    var root = e.target.closest && e.target.closest('.lat-checklist');
    if (root) sync(root);
  });
  document.addEventListener('click', function (e) {
    if (e.target.closest && e.target.closest('[data-lat-checklist-all],[data-lat-checklist-none]')) setTimeout(all, 0);
  });
  document.addEventListener('htmx:load', all);
  all();
})();

// A dropdown of bulk actions: it opens only while a row is ticked.
window.lat.widget('bulk-menu', function (menu) {
  var summary = menu.querySelector('summary');
  function sync() {
    var any = !!document.querySelector('input[type="checkbox"][name="id"]:checked');
    summary.setAttribute('aria-disabled', any ? 'false' : 'true');
    if (!any) menu.open = false;
  }
  summary.addEventListener('click', function (e) {
    if (summary.getAttribute('aria-disabled') === 'true') e.preventDefault();
  });
  document.addEventListener('change', function (e) {
    if (e.target.matches('input[name="id"], [data-lat-widget="pick-all"]')) sync();
  });
  document.addEventListener('htmx:load', sync);
  sync();
});

// How many rows are ticked, beside the list's actions; hidden at none.
window.lat.widget('checked-count', function (el) {
  var text = el.getAttribute('data-count-one') || '{n}';
  function sync() {
    var n = document.querySelectorAll('input[type="checkbox"][name="id"]:checked').length;
    el.hidden = n === 0;
    el.textContent = text.replace('{n}', n);
  }
  document.addEventListener('change', function (e) {
    if (e.target.matches('input[name="id"], [data-lat-widget="pick-all"]')) sync();
  });
  document.addEventListener('htmx:load', sync);
  sync();
});

// Copy button: copies its input group's value, with brief confirmation. Binds by
// structure (closest group), so it survives repeater path-ids.
window.lat.widget('copy', function (btn) {
  var label = btn.textContent;
  btn.addEventListener('click', function () {
    var group = btn.closest('.lat-input-group');
    var input = group && group.querySelector('input, textarea');
    if (!input || !navigator.clipboard) return;
    navigator.clipboard.writeText(input.value).then(function () {
      window.lat.emit(btn, 'copy:copied', { value: input.value });
      btn.classList.add('is-copied');
      btn.textContent = 'Copied';
      setTimeout(function () {
        btn.classList.remove('is-copied');
        btn.textContent = label;
      }, 1200);
    });
  });
});

// Enter policy. One rule per scope, framework-wide, so every form behaves the
// way people expect without each screen wiring it:
//   * a single-line field: Enter submits (the browser's implicit submission;
//     every rendered form carries a submit button, which that needs);
//   * a textarea: Enter is a newline, Cmd/Ctrl+Enter submits;
//   * inside `[data-lat-enter-scope]` (a picker, a repeater): Enter acts there
//     and never submits the form around it;
//   * `data-lat-enter="off"` on a form or a field stops Enter submitting;
//     `data-lat-enter="next"` on a field moves focus to the next one.
(function () {
  var NOT_TEXT = /^(checkbox|radio|file|button|submit|reset|image|range|color)$/;
  function isSingleLine(el) {
    return el.tagName === 'INPUT' && !NOT_TEXT.test(el.type);
  }
  function rule(el) {
    var carrier = el.closest('[data-lat-enter]');
    return carrier ? carrier.getAttribute('data-lat-enter') : 'submit';
  }
  function focusables(root) {
    return Array.prototype.filter.call(
      root.querySelectorAll('input, select, textarea, button, [tabindex]'),
      function (f) { return !f.disabled && f.type !== 'hidden' && f.offsetParent !== null; }
    );
  }
  function focusNext(el, root) {
    var list = focusables(root);
    var i = list.indexOf(el);
    if (i < 0 || i + 1 >= list.length) return false;
    list[i + 1].focus();
    return true;
  }
  // A repeater: the next field in the row, or a new row from the last one.
  function withinRows(el, scope) {
    var row = el.closest('.lat-repeater__row');
    // A compact line: Enter adds the next line beneath it.
    var insert = row && row.querySelector('.lat-repeater__insert');
    if (insert) { if (!insert.disabled) insert.click(); return; }
    if (row && focusNext(el, row)) return;
    var add = scope.querySelector(':scope > .lat-repeater__add');
    if (add) add.click();
  }
  document.addEventListener('keydown', function (e) {
    if (e.key !== 'Enter' || e.isComposing || e.defaultPrevented) return;
    var el = e.target;
    if (!el || !el.closest) return;
    var form = el.form || el.closest('form');
    if (e.metaKey || e.ctrlKey) {
      if (!form) return;
      e.preventDefault();
      form.requestSubmit();
      return;
    }
    if (!isSingleLine(el)) return;
    var scope = el.closest('[data-lat-enter-scope]');
    if (scope && form && form.contains(scope)) {
      e.preventDefault();
      var kind = scope.getAttribute('data-lat-enter-scope');
      var target = scope.getAttribute('data-lat-enter-target');
      if (kind === 'rows') withinRows(el, scope);
      else if (target) { var t = scope.querySelector(target); if (t) t.click(); }
      return;
    }
    var what = rule(el);
    if (what === 'off') e.preventDefault();
    else if (what === 'next') { e.preventDefault(); focusNext(el, form || document); }
  }, true);
})();

// Form: two things every content form does. It asks before the operator leaves
// with changes unsaved, and it puts the cursor where they will type next: the
// first field of a new record, or the first field a save refused.
//
// Changed means different from how the form opened, so typing and undoing it
// is not a change. A form that came back refused (`data-lat-refused`) opens
// changed, since what it holds was never saved.
// `data-lat-confirm-leave="off"` stops the question;
// `data-lat-focus="off"` leaves the cursor alone. It also keeps what is typed
// and not saved, and puts it back: see Unsaved values below.
(function () {
  var guarded = [];
  var leaving = false;

  function snapshot(form) {
    var parts = [];
    new FormData(form).forEach(function (value, key) {
      if (key === '_csrf') return;
      parts.push(key + '=' + (typeof value === 'string' ? value : value.name));
    });
    return parts.join('&');
  }

  function changed() {
    return guarded.some(function (g) {
      return document.body.contains(g.form) && !g.sent && (g.refused || (g.opened !== null && snapshot(g.form) !== g.opened));
    });
  }

  window.lat.widget('form', function (form) {
    var refused = form.hasAttribute('data-lat-refused');
    // The opened state is read once the page's other islands have settled:
    // a trigger hiding a field at load drops it from the submission, which is
    // not a change the user made.
    var state = { form: form, opened: null, refused: refused, sent: false };
    var take = function () { setTimeout(function () { state.opened = snapshot(form); }, 0); };
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', take);
    else take();
    if (form.getAttribute('data-lat-confirm-leave') !== 'off') {
      guarded = guarded.filter(function (g) { return document.body.contains(g.form); });
      guarded.push(state);
    }
    form.addEventListener('submit', function () { state.sent = true; });
    // A request that never arrived leaves the form as unsaved as it was.
    form.addEventListener('htmx:sendError', function () { state.sent = false; });
    form.addEventListener('htmx:responseError', function () { state.sent = false; });

    var focus = form.getAttribute('data-lat-focus');
    if (focus !== 'off') {
      var field = refused ? form.querySelector('.lat-field__error') : null;
      var scope = field ? field.closest('.lat-field') : (refused || focus === 'first' ? form : null);
      var control = scope && scope.querySelector(
        'input:not([type="hidden"]):not([disabled]):not([readonly]), select:not([disabled]), textarea:not([disabled]):not([readonly])'
      );
      if (control) {
        control.focus({ preventScroll: !refused });
        if (refused && control.scrollIntoView) control.scrollIntoView({ block: 'center' });
      }
    }

    return {
      changed: function () { return !state.sent && (state.refused || (state.opened !== null && snapshot(form) !== state.opened)); },
      // Takes the form as it stands for saved, so leaving asks nothing.
      settle: function () { state.refused = false; state.opened = snapshot(form); }
    };
  });


  // Unsaved values: what is typed into a form and not saved is kept in the
  // tab's own storage, under the operator and the page, and put back when
  // they return: after signing in again, a reload, a tab the browser dropped.
  // A password, a file and anything inside `data-lat-keep="off"` is never
  // kept. The copy goes when the form is saved or discarded, on a sign-out
  // and with the tab. `data-lat-keep="off"` on the form or the body stops it.
  (function () {
    var body = document.body;
    var user = body.getAttribute('data-lat-user');
    var store = null;
    try { store = window.sessionStorage; store.getItem('lat-keep'); } catch (e) { store = null; }
    var PREFIX = 'lat-keep:';
    var LIMIT = 400000;
    var DAY = 24 * 60 * 60 * 1000;
    var tracked = [];

    function wipe(mine) {
      if (!store) return;
      for (var i = store.length - 1; i >= 0; i--) {
        var k = store.key(i);
        if (k && k.indexOf(PREFIX) === 0 && mine(k)) store.removeItem(k);
      }
    }
    // Signing out on purpose ends the tab's copies with the session.
    document.addEventListener('submit', function (e) {
      var action = e.target.getAttribute ? e.target.getAttribute('action') || '' : '';
      if (/\/logout$/.test(action)) wipe(function () { return true; });
    }, true);
    if (!store || !user || body.getAttribute('data-lat-keep') === 'off') return;

    function typed(el) {
      if (el.tagName === 'TEXTAREA' || el.tagName === 'SELECT') return true;
      return el.tagName === 'INPUT' && !/^(hidden|submit|button|reset|image|checkbox|radio|file|password)$/.test(el.type);
    }
    function secret(el) {
      if (el.type === 'password' || el.type === 'file') return true;
      if (/password|one-time-code|^cc-/.test(el.getAttribute('autocomplete') || '')) return true;
      return !!(el.closest && el.closest('[data-lat-keep="off"]'));
    }
    function wanted(form) {
      if ((form.getAttribute('method') || '').toLowerCase() !== 'post' || form.hasAttribute('hidden') || form.hasAttribute('data-lat-discards')) return false;
      if (form.getAttribute('data-lat-keep') === 'off' || form.closest('dialog') || !form.closest('main')) return false;
      // A form in a table row belongs to a row, and rows move; one that saves
      // itself on a change has nothing unsaved to keep.
      if (form.closest('td') || /change/.test(form.getAttribute('hx-trigger') || '')) return false;
      if (form.getAttribute('data-lat-widget') === 'form') return true;
      return Array.prototype.some.call(form.elements, function (el) { return el.name && typed(el) && !secret(el); });
    }
    function pairs(form) {
      var skip = {};
      Array.prototype.forEach.call(form.elements, function (el) { if (el.name && secret(el)) skip[el.name] = true; });
      var out = [];
      new FormData(form).forEach(function (value, key) {
        if (typeof value === 'string' && key !== '_csrf' && !skip[key]) out.push([key, value]);
      });
      return out;
    }
    // The form as the server drew it, in the shape `pairs` gives: read from
    // each control's default, which neither typing nor a browser putting its
    // own remembered values back can move.
    function served(form) {
      var out = [];
      Array.prototype.forEach.call(form.elements, function (el) {
        if (!el.name || el.name === '_csrf' || el.disabled || secret(el)) return;
        if (/^(submit|button|reset|image)$/.test(el.type) || el.tagName === 'FIELDSET' || el.tagName === 'OUTPUT') return;
        if (el.type === 'checkbox' || el.type === 'radio') {
          if (el.defaultChecked) out.push([el.name, el.value]);
        } else if (el.tagName === 'SELECT') {
          var picked = Array.prototype.filter.call(el.options, function (o) { return o.defaultSelected; });
          if (!picked.length && !el.multiple && el.options.length) picked = [el.options[0]];
          picked.forEach(function (o) { out.push([el.name, o.value]); });
        } else {
          out.push([el.name, el.defaultValue]);
        }
      });
      return JSON.stringify(out);
    }
    function keyOf(form) {
      var action = form.getAttribute('action') || '';
      var same = Array.prototype.filter.call(document.querySelectorAll('main form'), function (f) {
        return (f.getAttribute('action') || '') === action;
      });
      return PREFIX + user + '|' + location.pathname + '|' + action + '|' + same.indexOf(form);
    }
    function read(key) {
      try {
        var kept = JSON.parse(store.getItem(key) || 'null');
        if (kept && Date.now() - kept.at < DAY) return kept;
        if (kept) store.removeItem(key);
      } catch (e) {}
      return null;
    }
    function write(t, sent) {
      if (!document.body.contains(t.form) || t.opened === null || t.asking) return;
      var now = JSON.stringify(pairs(t.form));
      try {
        if (now === t.opened || now.length > LIMIT) { store.removeItem(t.key); return; }
        store.setItem(t.key, JSON.stringify({ at: Date.now(), opened: t.opened, served: t.served, fields: now, sent: !!sent }));
      } catch (e) {}
    }
    function drop(t) { try { store.removeItem(t.key); } catch (e) {} }

    // Puts values back by name: what a hand-built form gets, and what the
    // fields a redraw does not cover get.
    function fill(form, fields) {
      var by = {};
      fields.forEach(function (p) { (by[p[0]] = by[p[0]] || []).push(p[1]); });
      var taken = {};
      Array.prototype.forEach.call(form.elements, function (el) {
        if (!el.name || el.name === '_csrf' || secret(el) || /^(submit|button|reset|image)$/.test(el.type)) return;
        var values = by[el.name] || [];
        var before, after;
        if (el.type === 'checkbox' || el.type === 'radio') {
          before = el.checked;
          el.checked = values.indexOf(el.value) !== -1;
          after = el.checked;
        } else if (el.tagName === 'SELECT' && el.multiple) {
          before = after = '';
          Array.prototype.forEach.call(el.options, function (o) {
            before += o.selected ? '1' : '0';
            o.selected = values.indexOf(o.value) !== -1;
            after += o.selected ? '1' : '0';
          });
        } else {
          var n = taken[el.name] = (taken[el.name] || 0) + 1;
          if (values.length < n) return;
          before = el.value;
          el.value = values[n - 1];
          after = el.value;
        }
        if (before !== after) {
          el.dispatchEvent(new Event('input', { bubbles: true }));
          el.dispatchEvent(new Event('change', { bubbles: true }));
        }
      });
    }
    // A descriptor's form is drawn again by the server from the kept values,
    // so a repeater, a tag list or a picker comes back whole.
    function redraw(form, fields, done) {
      var wrappers = Array.prototype.slice.call(form.querySelectorAll('[data-lat-field]'));
      var action = form.getAttribute('action');
      var token = form.querySelector('input[name="_csrf"]');
      if (!wrappers.length || !action || !token) return done(false);
      var names = wrappers.map(function (w) { return w.getAttribute('data-lat-field'); });
      var data = new URLSearchParams();
      fields.forEach(function (p) { data.append(p[0], p[1]); });
      data.set('_csrf', token.value);
      data.set('_fields', names.join(','));
      fetch(action + '/refresh', {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'X-Requested-With': 'fetch', 'X-CSRF-Token': token.value, 'Content-Type': 'application/x-www-form-urlencoded' },
        body: data.toString()
      })
        .then(function (r) { if (!r.ok) throw new Error(String(r.status)); return r.text(); })
        .then(function (html) {
          var box = document.createElement('template');
          box.innerHTML = html;
          names.forEach(function (name) {
            var pick = function (root) {
              return Array.prototype.filter.call(root.querySelectorAll('[data-lat-field]'), function (w) {
                return w.getAttribute('data-lat-field') === name;
              })[0];
            };
            var fresh = pick(box.content), old = pick(form);
            if (!fresh || !old) return;
            old.parentNode.replaceChild(fresh, old);
            if (window.htmx) window.htmx.process(fresh);
            window.lat.scan(fresh);
          });
          done(true);
        })
        .catch(function () { done(false); });
    }
    function put(t, fields, done) {
      t.asking = true;
      redraw(t.form, fields, function () {
        fill(t.form, fields);
        t.asking = false;
        done();
      });
    }
    function restore(t, kept) {
      t.opened = kept.opened;
      t.served = kept.served;
      put(t, JSON.parse(kept.fields), function () {
        write(t, false);
        window.lat.flash(body.getAttribute('data-lat-kept') || 'Restored what you had not saved.', 'info', {
          sticky: true,
          // Back to how the form opened, in place: a reload would let the
          // browser put the discarded values in again.
          action: {
            label: body.getAttribute('data-lat-kept-discard') || 'Discard',
            run: function () { put(t, JSON.parse(kept.opened), function () { drop(t); }); }
          }
        });
      });
    }
    function open(form) {
      if (!wanted(form) || tracked.some(function (t) { return t.form === form; })) return;
      var t = { form: form, key: keyOf(form), opened: null, served: served(form), asking: false, timer: null };
      tracked = tracked.filter(function (x) { return document.body.contains(x.form); });
      tracked.push(t);
      // Read once the page's other islands have settled, as the leave
      // question's own snapshot is.
      setTimeout(function () {
        var now = JSON.stringify(pairs(form));
        var kept = read(t.key);
        if (!kept) { t.opened = now; return; }
        // A refused save came back holding the values: they are still unsaved.
        if (form.hasAttribute('data-lat-refused')) {
          t.opened = kept.opened;
          t.served = kept.served;
          write(t, false);
          return;
        }
        // Drawn as it was when the values were typed: nothing saved them.
        if (t.served === kept.served) return restore(t, kept);
        // Drawn differently. Sent, the save went through; otherwise the
        // record moved underneath, and the operator chooses.
        t.opened = now;
        if (kept.sent) { drop(t); return; }
        t.asking = true;
        window.lat.confirm(
          body.getAttribute('data-lat-kept-ask') || 'This page changed since you were last here. Put back what you had not saved?',
          {
            go: body.getAttribute('data-lat-kept-use') || 'Put back',
            cancel: body.getAttribute('data-lat-kept-discard') || 'Discard'
          },
          function (yes) {
            t.asking = false;
            if (!yes) { drop(t); return; }
            kept.opened = now;
            kept.served = t.served;
            restore(t, kept);
          }
        );
      }, 0);
    }
    function find(el) {
      var form = el && (el.form || (el.closest && el.closest('form')));
      return form ? tracked.filter(function (t) { return t.form === form; })[0] : null;
    }
    function later(e) {
      var t = find(e.target);
      if (!t) return;
      clearTimeout(t.timer);
      t.timer = setTimeout(function () { write(t, false); }, 400);
    }
    function sweep(root) {
      if (root.tagName === 'FORM') open(root);
      Array.prototype.forEach.call(root.querySelectorAll ? root.querySelectorAll('form') : [], open);
    }
    document.addEventListener('input', later);
    document.addEventListener('change', later);
    document.addEventListener('submit', function (e) {
      var t = find(e.target);
      if (t) { clearTimeout(t.timer); write(t, true); }
    });
    window.addEventListener('pagehide', function () {
      tracked.forEach(function (t) {
        var kept = read(t.key);
        if (!(kept && kept.sent)) write(t, false);
      });
    });
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', function () { sweep(document); });
    else sweep(document);
    document.addEventListener('htmx:load', function (e) { sweep(e.target); });
  })();

  // A form that discards the page's record (its Delete) has already asked.
  document.addEventListener('submit', function (e) {
    if (e.target.hasAttribute && e.target.hasAttribute('data-lat-discards')) leaving = true;
  });

  // Closing the tab, reloading and the back button: only the browser can ask.
  window.addEventListener('beforeunload', function (e) {
    if (leaving || !changed()) return;
    e.preventDefault();
    e.returnValue = '';
  });

  // A link inside the admin: the admin asks, in its own dialog.
  document.addEventListener('click', function (e) {
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    var link = e.target.closest ? e.target.closest('a[href]') : null;
    if (!link || link.target === '_blank' || link.hasAttribute('download')) return;
    var href = link.getAttribute('href');
    if (!href || href.charAt(0) === '#' || /^javascript:/i.test(href)) return;
    if (!changed()) return;
    e.preventDefault();
    var body = document.body;
    window.lat.confirm(
      body.getAttribute('data-lat-leave') || 'You have unsaved changes. Leave without saving?',
      {
        go: body.getAttribute('data-lat-leave-go') || 'Leave',
        cancel: body.getAttribute('data-lat-leave-stay') || 'Stay',
        // Enter on a question about losing work should keep the work.
        focus: 'cancel'
      },
      function (yes) {
        if (!yes) return;
        leaving = true;
        window.location.href = link.href;
      }
    );
  });
})();

// Colour: a colour control cannot be empty, so one that opened with no value
// is sent empty until a colour is picked in it.
(function () {
  document.addEventListener('input', function (e) {
    var el = e.target;
    if (el && el.type === 'color') el.setAttribute('data-lat-picked', '');
  });
  document.addEventListener('submit', function (e) {
    if (!e.target.querySelectorAll) return;
    e.target.querySelectorAll('input[type="color"]').forEach(function (el) {
      if (el.getAttribute('value') || el.hasAttribute('data-lat-picked')) return;
      el.type = 'text';
      el.value = '';
      el.hidden = true;
      // The submission is read by now; a form that stays gets its control back.
      setTimeout(function () { el.hidden = false; el.type = 'color'; }, 0);
    });
  }, true);
})();

// Counter: a field a rule limits shows how much of the limit is used. With
// `data-lat-counter="auto"` it appears once four fifths are used, which is when
// the limit starts to matter; with `on` it is always there.
(function () {
  function counter(control) {
    var next = control.closest('.lat-input-group') || control;
    var el = next.nextElementSibling;
    if (el && el.classList.contains('lat-counter')) return el;
    el = document.createElement('p');
    el.className = 'lat-counter';
    el.setAttribute('aria-live', 'polite');
    next.parentNode.insertBefore(el, next.nextSibling);
    return el;
  }
  function update(control) {
    var max = parseInt(control.getAttribute('maxlength'), 10);
    if (!max) return;
    var used = control.value.length;
    var el = counter(control);
    el.textContent = used + ' / ' + max;
    el.classList.toggle('is-full', used >= max);
    el.hidden = control.getAttribute('data-lat-counter') === 'auto' && used < max * 0.8;
  }
  function all(root) {
    var scope = root && root.querySelectorAll ? root : document;
    scope.querySelectorAll('[data-lat-counter]').forEach(update);
  }
  document.addEventListener('input', function (e) {
    if (e.target.hasAttribute && e.target.hasAttribute('data-lat-counter')) update(e.target);
  });
  document.addEventListener('DOMContentLoaded', function () { all(document); });
  document.addEventListener('htmx:load', function (e) { all(e.target); });
})();

// Textarea: grows with what is typed, up to the height the stylesheet allows,
// so nothing is read through a slot. The stylesheet does this alone where the
// browser can; this is for the ones that cannot. `data-lat-grow="off"` keeps
// the height it was given.
(function () {
  if (window.CSS && CSS.supports && CSS.supports('field-sizing', 'content')) return;
  function fit(area) {
    if (area.getAttribute('data-lat-grow') === 'off') return;
    area.style.height = 'auto';
    area.style.height = (area.scrollHeight + 2) + 'px';
  }
  function all(root) {
    var scope = root && root.querySelectorAll ? root : document;
    scope.querySelectorAll('textarea.lat-input').forEach(fit);
  }
  document.addEventListener('input', function (e) {
    if (e.target.matches && e.target.matches('textarea.lat-input')) fit(e.target);
  });
  document.addEventListener('DOMContentLoaded', function () { all(document); });
  document.addEventListener('htmx:load', function (e) { all(e.target); });
})();

// Reveal: shows what was typed into a password field, and hides it again. The
// button starts hidden, so a page with no script has no button that does
// nothing. What is shown is hidden again when the form is sent.
window.lat.widget('reveal', function (btn) {
  var group = btn.closest('.lat-input-group');
  var input = group && group.querySelector('input');
  if (!input) return;
  function show(on) {
    input.type = on ? 'text' : 'password';
    btn.setAttribute('aria-pressed', on ? 'true' : 'false');
    window.lat.emit(btn, on ? 'reveal:shown' : 'reveal:hidden', {});
  }
  btn.hidden = false;
  btn.addEventListener('click', function () { show(input.type === 'password'); });
  if (input.form) {
    input.form.addEventListener('submit', function () {
      if (input.type !== 'password') show(false);
    });
  }
  return { show: function () { show(true); }, hide: function () { show(false); } };
});

// Colour: a `#rrggbb` text input with the browser's picker beside it. Picking
// writes the text; typing a full colour moves the picker; an empty text is
// no colour, which the picker alone could not say.
window.lat.widget('colour', function (root) {
  var pick = root.querySelector('input[type=color]');
  var text = root.querySelector('input[type=text]');
  if (!pick || !text) return;
  function shown() { root.classList.toggle('is-empty', !/^#[0-9a-f]{6}$/i.test(text.value)); }
  pick.addEventListener('input', function () {
    text.value = pick.value.toUpperCase();
    shown();
    text.dispatchEvent(new Event('input', { bubbles: true }));
  });
  text.addEventListener('input', function () {
    if (/^#[0-9a-f]{6}$/i.test(text.value)) pick.value = text.value;
    shown();
  });
  shown();
});

// Wizards: a link carrying data-lat-wizard opens its steps in a dialog, each
// step posted and swapped in place; with no script the link opens the steps
// as a page. Closing the dialog drops what was entered.
document.addEventListener('click', function (e) {
  var link = e.target.closest && e.target.closest('a[data-lat-wizard]');
  if (!link || !window.htmx || e.metaKey || e.ctrlKey || e.shiftKey) return;
  var dialog = document.getElementById('lat-wizard-dialog');
  if (!dialog) {
    dialog = document.createElement('dialog');
    dialog.id = 'lat-wizard-dialog';
    dialog.className = 'lat-dialog lat-dialog--wide';
    dialog.innerHTML = '<div class="lat-dialog__head"><h2></h2><button type="button" class="lat-dialog__close" data-lat-dialog-close>&times;</button></div><div class="lat-dialog__body" data-wizard-body></div>';
    dialog.querySelector('.lat-dialog__close').setAttribute('aria-label', document.body.getAttribute('data-lat-cancel') || 'Close');
    dialog.addEventListener('close', function () { dialog.querySelector('[data-wizard-body]').innerHTML = ''; });
    document.body.appendChild(dialog);
  }
  if (typeof dialog.showModal !== 'function') return;
  e.preventDefault();
  dialog.querySelector('h2').textContent = link.textContent.trim();
  var body = dialog.querySelector('[data-wizard-body]');
  body.innerHTML = '';
  window.htmx.ajax('GET', link.getAttribute('href'), { target: body, swap: 'innerHTML' });
  dialog.showModal();
});

// Form tabs: one pane of a form's tab set shows at a time. A tab opens on a
// click, on the arrow keys from the strip, and by the address's fragment when
// the set carries `data-linkable`, which then keeps the fragment in step. A
// pane holding a field the browser refuses on submit opens to show it. With
// no script every pane shows, each under its tab's name.
window.lat.widget('formtabs', function (root) {
  var tabs = Array.prototype.slice.call(root.querySelectorAll(':scope > [role=tablist] > [role=tab]'));
  var panes = tabs.map(function (tab) { return document.getElementById(tab.getAttribute('aria-controls')); });
  if (!tabs.length) return;
  var linkable = root.hasAttribute('data-linkable');
  function open(index, quiet) {
    tabs.forEach(function (tab, i) {
      var on = i === index;
      tab.classList.toggle('is-active', on);
      tab.setAttribute('aria-selected', on ? 'true' : 'false');
      if (on) tab.removeAttribute('tabindex'); else tab.setAttribute('tabindex', '-1');
      if (panes[i]) { panes[i].hidden = !on; panes[i].classList.toggle('is-active', on); }
    });
    if (!quiet) {
      if (linkable && window.history && history.replaceState) history.replaceState(history.state, '', '#' + tabs[index].id);
      window.lat.emit(root, 'formtabs:opened', { tab: tabs[index].id, index: index });
    }
  }
  function named(hash) {
    var id = (hash || '').replace(/^#/, '');
    for (var i = 0; i < tabs.length; i++) if (tabs[i].id === id) return i;
    return -1;
  }
  tabs.forEach(function (tab, i) {
    tab.addEventListener('click', function () { open(i); });
    tab.addEventListener('keydown', function (e) {
      var to = e.key === 'ArrowRight' ? i + 1 : e.key === 'ArrowLeft' ? i - 1 : e.key === 'Home' ? 0 : e.key === 'End' ? tabs.length - 1 : -1;
      if (to < 0 && e.key !== 'ArrowLeft') return;
      e.preventDefault();
      to = (to + tabs.length) % tabs.length;
      open(to);
      tabs[to].focus();
    });
  });
  // A refused field in a pane that is not showing cannot take the focus the
  // browser wants to give it, so its pane opens first.
  root.addEventListener('invalid', function (e) {
    for (var i = 0; i < panes.length; i++) {
      if (panes[i] && panes[i].hidden && panes[i].contains(e.target)) { open(i, true); break; }
    }
  }, true);
  root.classList.add('is-on');
  var first = tabs.findIndex(function (tab) { return tab.classList.contains('is-active'); });
  var fromHash = linkable ? named(location.hash) : -1;
  // A refused save says which tab to show; otherwise the address may.
  var refused = !!root.querySelector('.lat-field__error');
  open(!refused && fromHash >= 0 ? fromHash : Math.max(first, 0), true);
  if (linkable) window.addEventListener('hashchange', function () {
    var i = named(location.hash);
    if (i >= 0) open(i, true);
  });
  return { open: function (id) { var i = typeof id === 'number' ? id : named(id); if (i >= 0) open(i); } };
});

// Tag list: draws each tag held by the field's input as a chip, with an entry
// to type the next. Enter or a comma adds what is typed, Backspace on an empty
// entry takes the last tag back to edit, and a pasted list is split. The
// field's own input keeps the tags between commas, which is what is sent, so
// a page with no script still has a working text input.
window.lat.widget('taglist', function (root) {
  var input = root.querySelector('input');
  if (!input || root.querySelector('.lat-taglist__entry')) return;
  var required = input.required;
  var tags = [];
  var list = document.createElement('span');
  list.className = 'lat-taglist__tags';
  var entry = document.createElement('input');
  entry.type = 'text';
  entry.className = 'lat-taglist__entry';
  entry.autocomplete = 'off';
  entry.placeholder = input.placeholder;
  if (input.id) { entry.id = input.id; input.removeAttribute('id'); }
  input.hidden = true;
  input.required = false;
  root.classList.add('lat-taglist--on');
  root.appendChild(list);
  root.appendChild(entry);

  function split(text) {
    return text.split(/[,\n]/).map(function (t) { return t.trim(); }).filter(Boolean);
  }
  function draw() {
    list.textContent = '';
    tags.forEach(function (tag, i) {
      var chip = document.createElement('span');
      chip.className = 'lat-taglist__tag';
      chip.appendChild(document.createTextNode(tag));
      var x = document.createElement('button');
      x.type = 'button';
      x.className = 'lat-taglist__remove';
      x.setAttribute('aria-label', (root.getAttribute('data-remove') || 'Remove') + ' ' + tag);
      x.textContent = '\u00d7';
      x.addEventListener('click', function () { tags.splice(i, 1); sync(true); entry.focus(); });
      chip.appendChild(x);
      list.appendChild(chip);
    });
    entry.required = required && tags.length === 0;
    entry.placeholder = tags.length ? '' : input.placeholder;
  }
  function sync(changed) {
    input.value = tags.join(', ');
    draw();
    if (changed) {
      input.dispatchEvent(new Event('input', { bubbles: true }));
      input.dispatchEvent(new Event('change', { bubbles: true }));
      window.lat.emit(root, 'taglist:changed', { tags: tags.slice() });
    }
  }
  // While something is typed, Enter belongs to the entry: it adds the tag.
  // With the entry empty, Enter does what it does in any other field.
  function claim() {
    if (entry.value.trim()) root.setAttribute('data-lat-enter-scope', 'taglist');
    else root.removeAttribute('data-lat-enter-scope');
  }
  function add(text) {
    var before = tags.length;
    split(text).forEach(function (tag) { if (tags.indexOf(tag) === -1) tags.push(tag); });
    entry.value = '';
    claim();
    sync(tags.length !== before);
  }
  entry.addEventListener('input', claim);

  entry.addEventListener('keydown', function (e) {
    if ((e.key === 'Enter' || e.key === ',') && entry.value.trim()) {
      e.preventDefault();
      add(entry.value);
    } else if (e.key === ',') {
      e.preventDefault();
    } else if (e.key === 'Backspace' && !entry.value && tags.length) {
      e.preventDefault();
      entry.value = tags.pop();
      claim();
      sync(true);
    }
  });
  entry.addEventListener('paste', function (e) {
    var text = (e.clipboardData || window.clipboardData).getData('text');
    if (!/[,\n]/.test(text)) return;
    e.preventDefault();
    add(entry.value + text);
  });
  entry.addEventListener('blur', function () { if (entry.value.trim()) add(entry.value); });
  root.addEventListener('click', function (e) { if (e.target === root || e.target === list) entry.focus(); });

  tags = split(input.value);
  sync(false);
  return {
    tags: function () { return tags.slice(); },
    set: function (next) { tags = []; add((next || []).join(',')); }
  };
});

// Preset: a field follows another as it is typed, shaped on the way (a slug
// from a title), until the operator edits it. Clearing it hands it back to
// the source. The wrapper carries `data-lat-preset="<field>"` and
// `data-lat-preset-type="exact|slug|url|file"`.
(function () {
  var LETTERS = { 'ß': 'ss', 'æ': 'ae', 'ø': 'o', 'œ': 'oe', 'đ': 'd', 'ł': 'l', 'þ': 'th' };
  function slug(text) {
    return text
      .toLowerCase()
      .replace(/[ßæøœđłþ]/g, function (c) { return LETTERS[c]; })
      .normalize('NFD').replace(/[\u0300-\u036f]/g, '')
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-+|-+$/g, '');
  }
  function shape(text, kind) {
    if (text.trim() === '') return '';
    if (kind === 'exact') return text;
    if (kind === 'url') return '/' + slug(text);
    if (kind === 'file') return text.trim().replace(/\s+/g, '-');
    return slug(text);
  }
  function control(wrapper) {
    return wrapper.querySelector('input:not([type="hidden"]), textarea');
  }
  function followers(form, name) {
    return Array.prototype.filter.call(form.querySelectorAll('[data-lat-preset]'), function (w) {
      return w.getAttribute('data-lat-preset') === name;
    });
  }
  document.addEventListener('input', function (e) {
    var source = e.target;
    var form = source.form;
    if (!form || !source.name) return;
    // Editing a follower takes it over; emptying it hands it back.
    var own = source.closest('[data-lat-preset]');
    if (own && control(own) === source && !source._latPreset) {
      own._latTaken = source.value !== '';
    }
    followers(form, source.name).forEach(function (wrapper) {
      var target = control(wrapper);
      if (!target || wrapper._latTaken) return;
      var value = shape(source.value, wrapper.getAttribute('data-lat-preset-type'));
      if (target.value === value) return;
      target.value = value;
      target._latPreset = true;
      target.dispatchEvent(new Event('input', { bubbles: true }));
      target._latPreset = false;
      window.lat.emit(target, 'preset:filled', { from: source.name, value: value });
    });
  });
  // A follower that opens with a value of its own is already taken.
  function settle(root) {
    var scope = root && root.querySelectorAll ? root : document;
    scope.querySelectorAll('[data-lat-preset]').forEach(function (wrapper) {
      var target = control(wrapper);
      if (target && target.value !== '') wrapper._latTaken = true;
    });
  }
  document.addEventListener('DOMContentLoaded', function () { settle(document); });
  document.addEventListener('htmx:load', function (e) { settle(e.target); });
})();

// Trigger: a field changes when another field's state meets a condition. The
// wrapper carries `data-lat-trigger-action` (`show`, `hide`, `enable`,
// `disable`, `empty`, `fill[value]`, joined by `|`), `data-lat-trigger-field`
// (`name`, or `name[]` for every value of a checklist) and
// `data-lat-trigger-condition` (`checked`, `unchecked`, `value[..]`).
(function () {
  function values(form, field) {
    var many = /\[\]$/.test(field);
    var name = field.replace(/\[\]$/, '');
    var out = [];
    var controls = form.querySelectorAll('[name]');
    Array.prototype.forEach.call(controls, function (c) {
      var mine = many ? (c.name === name || c.name.indexOf(name + '[') === 0) : c.name === name;
      if (!mine) return;
      if (c.type === 'checkbox' || c.type === 'radio') {
        if (c.checked) out.push(c.value);
      } else if (c.tagName === 'SELECT' && c.multiple) {
        Array.prototype.forEach.call(c.selectedOptions, function (o) { out.push(o.value); });
      } else {
        out.push(c.value);
      }
    });
    return out;
  }
  function ticked(form, field) {
    var name = field.replace(/\[\]$/, '');
    return Array.prototype.some.call(form.querySelectorAll('[name]'), function (c) {
      return (c.type === 'checkbox' || c.type === 'radio') && (c.name === name || c.name.indexOf(name + '[') === 0) && c.checked;
    });
  }
  // `value[a][b*]` lists what counts; `value[]` is empty and `value[*]` anything.
  function wanted(condition) {
    var list = [];
    var re = /\[([^\]]*)\]/g, m;
    while ((m = re.exec(condition))) list.push(m[1]);
    return list;
  }
  function matches(want, have) {
    if (want === '*') return have !== '';
    if (want.indexOf('*') === -1) return want === have;
    var head = want.split('*')[0], tail = want.split('*').slice(1).join('*');
    return have.indexOf(head) === 0 && (tail === '' || have.slice(-tail.length) === tail);
  }
  function met(form, wrapper) {
    var field = wrapper.getAttribute('data-lat-trigger-field');
    var condition = wrapper.getAttribute('data-lat-trigger-condition');
    if (condition === 'checked') return ticked(form, field);
    if (condition === 'unchecked') return !ticked(form, field);
    var have = values(form, field);
    var want = wanted(condition);
    if (want.length === 0 || (want.length === 1 && want[0] === '')) return have.every(function (v) { return v === ''; });
    return have.some(function (v) { return want.some(function (w) { return matches(w, v); }); });
  }
  // A hidden field is left out of the submission, so a required one cannot
  // hold the form back from behind its own trigger.
  function conceal(wrapper, controls, hidden) {
    wrapper.hidden = hidden;
    controls.forEach(function (c) {
      if (hidden && !c.disabled) { c.disabled = true; c._latConcealed = true; }
      else if (!hidden && c._latConcealed) { c.disabled = false; c._latConcealed = false; }
    });
  }
  function apply(form, wrapper) {
    var on = met(form, wrapper);
    var controls = wrapper.querySelectorAll('input:not([type="hidden"]), select, textarea, button');
    wrapper.getAttribute('data-lat-trigger-action').split('|').forEach(function (action) {
      if (action === 'show') conceal(wrapper, controls, !on);
      else if (action === 'hide') conceal(wrapper, controls, on);
      else if (action === 'enable') controls.forEach(function (c) { c.disabled = !on; });
      else if (action === 'disable') controls.forEach(function (c) { c.disabled = on; });
      else if (on && action === 'empty') controls.forEach(function (c) {
        if (c.type === 'checkbox' || c.type === 'radio') c.checked = false;
        else if (c.tagName !== 'BUTTON') c.value = '';
      });
      else if (on && action.indexOf('fill[') === 0) {
        var value = action.slice(5, -1);
        controls.forEach(function (c) {
          if (c.type === 'checkbox' || c.type === 'radio') c.checked = c.value === value;
          else if (c.tagName !== 'BUTTON') c.value = value;
        });
      }
    });
    if (wrapper._latMet !== on) {
      wrapper._latMet = on;
      window.lat.emit(wrapper, 'trigger:changed', { field: wrapper.getAttribute('data-lat-trigger-field'), met: on });
    }
  }
  function all(form) {
    form.querySelectorAll('[data-lat-trigger-field]').forEach(function (w) { apply(form, w); });
  }
  function watching(e) {
    var form = e.target.form || (e.target.closest && e.target.closest('form'));
    if (form && form.querySelector('[data-lat-trigger-field]')) all(form);
  }
  document.addEventListener('change', watching);
  document.addEventListener('input', watching);
  function start(root) {
    var scope = root && root.querySelectorAll ? root : document;
    var forms = Array.prototype.slice.call(scope.querySelectorAll('form'));
    // A swapped-in fragment is often the form itself.
    if (scope.matches && scope.matches('form')) forms.push(scope);
    forms.forEach(function (form) {
      if (form.querySelector('[data-lat-trigger-field]')) all(form);
    });
  }
  document.addEventListener('DOMContentLoaded', function () { start(document); });
  document.addEventListener('htmx:load', function (e) { start(e.target); });
})();

// Depends: a field follows others. Its wrapper carries `data-lat-depends`
// (field names joined by commas). When one of them changes, the form's values
// go to `<action>/refresh` and the wrappers that come back replace the ones
// here. A replaced field whose value moved counts as changed in its turn, so
// a chain of followers settles link by link.
(function () {
  function wrapper(form, name) {
    return Array.prototype.filter.call(form.querySelectorAll('[data-lat-field]'), function (w) {
      return w.getAttribute('data-lat-field') === name;
    })[0];
  }
  function followers(form, name) {
    return Array.prototype.filter.call(form.querySelectorAll('[data-lat-depends]'), function (w) {
      return w.getAttribute('data-lat-depends').split(',').indexOf(name) !== -1;
    });
  }
  function pairs(form) {
    var out = [];
    new FormData(form).forEach(function (value, key) {
      if (typeof value === 'string') out.push([key, value]);
    });
    return out;
  }
  function held(form, name) {
    return pairs(form).filter(function (p) { return p[0] === name || p[0].indexOf(name + '[') === 0; })
      .map(function (p) { return p[0] + '=' + p[1]; }).join('&');
  }
  function refresh(form, wrappers) {
    var names = wrappers.map(function (w) { return w.getAttribute('data-lat-field'); });
    var before = {};
    names.forEach(function (n) { before[n] = held(form, n); });
    var body = new URLSearchParams();
    var token = '';
    pairs(form).forEach(function (p) {
      body.append(p[0], p[1]);
      if (p[0] === '_csrf') token = p[1];
    });
    body.set('_fields', names.join(','));
    var seq = form._latRefresh = (form._latRefresh || 0) + 1;
    wrappers.forEach(function (w) { w.setAttribute('aria-busy', 'true'); });
    fetch(form.getAttribute('action') + '/refresh', {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'X-Requested-With': 'fetch', 'X-CSRF-Token': token, 'Content-Type': 'application/x-www-form-urlencoded' },
      body: body.toString()
    })
      .then(function (r) { if (!r.ok) throw new Error(String(r.status)); return r.text(); })
      .then(function (html) {
        if (seq !== form._latRefresh) return;
        var box = document.createElement('template');
        box.innerHTML = html;
        var moved = [];
        names.forEach(function (n) {
          var fresh = wrapper(box.content, n);
          var old = wrapper(form, n);
          if (!fresh || !old) return;
          old.parentNode.replaceChild(fresh, old);
          if (window.htmx) window.htmx.process(fresh);
          window.lat.scan(fresh);
          fresh.dispatchEvent(new Event('input', { bubbles: true }));
          if (held(form, n) !== before[n]) moved.push(fresh);
        });
        moved.forEach(function (w) { w.dispatchEvent(new Event('change', { bubbles: true })); });
      })
      .catch(function () {
        wrappers.forEach(function (w) { w.removeAttribute('aria-busy'); });
      });
  }
  // A relation's section changed: the fields following `relations.<name>`
  // are asked again.
  document.addEventListener('lat:relation-changed', function (e) {
    var name = e.detail && e.detail.relation;
    if (!name) return;
    Array.prototype.forEach.call(document.querySelectorAll('form[data-lat-widget="form"]'), function (form) {
      var found = followers(form, 'relations.' + name);
      if (found.length) refresh(form, found);
    });
  });
  document.addEventListener('change', function (e) {
    var t = e.target;
    if (!t || !t.closest) return;
    var form = t.form || t.closest('form');
    if (!form || !form.querySelector('[data-lat-depends]')) return;
    var name = t.name ? t.name.replace(/\[.*$/, '') : t.getAttribute('data-lat-field');
    if (!name) return;
    var found = followers(form, name);
    if (found.length) refresh(form, found);
  });
})();

// A filter that follows another gets fresh choices beside the rows. A browser
// keeps its own idea of the selection across that swap, so the one the
// response marks is put back: the first when it marks none.
document.addEventListener('htmx:oobAfterSwap', function (e) {
  var select = e.detail && e.detail.target;
  if (!select || select.tagName !== 'SELECT' || select.id.indexOf('lat-filter-') !== 0) return;
  var marked = select.querySelector('option[selected]');
  select.selectedIndex = marked ? marked.index : 0;
});

// Rows: a row that names its record (`data-lat-href`) opens it on a click or
// Enter, as its Edit link would. A click on a control in the row is that
// control's, and text being selected is left to be copied. A modified click
// or a middle click opens the record in a new tab. `row_click: none` on the
// list renders rows without the attribute.
(function () {
  function target(e) {
    var row = e.target.closest ? e.target.closest('tr[data-lat-href]') : null;
    if (!row) return null;
    if (e.target.closest('a, button, input, select, textarea, label, form, [data-lat-widget], [data-lat-noclick]')) return null;
    return row;
  }
  function open(url, newTab) {
    if (newTab) window.open(url, '_blank', 'noopener');
    else window.location.href = url;
  }
  // A list whose form opens in a dialog: a record's or a new one's.
  function popup(from, url, newTab) {
    var host = from.closest('[data-lat-popup]');
    if (!host || newTab || !window.lat.formPopup) return false;
    var path = url.split('?')[0].split('#')[0];
    if (!/\/(edit|new)$/.test(path)) return false;
    window.lat.formPopup(url, parseInt(host.getAttribute('data-lat-popup'), 10) || 0);
    return true;
  }
  document.addEventListener('click', function (e) {
    if (e.defaultPrevented || e.button !== 0) return;
    var link = e.target.closest ? e.target.closest('[data-lat-popup] a[href]') : null;
    if (link && !link.target && popup(link, link.getAttribute('href'), e.metaKey || e.ctrlKey || e.shiftKey)) {
      e.preventDefault();
      return;
    }
    var row = target(e);
    if (!row) return;
    var selection = window.getSelection ? window.getSelection() : null;
    if (selection && String(selection) !== '' && row.contains(selection.anchorNode)) return;
    var url = row.getAttribute('data-lat-href');
    if (popup(row, url, e.metaKey || e.ctrlKey)) return;
    open(url, e.metaKey || e.ctrlKey);
  });
  document.addEventListener('auxclick', function (e) {
    if (e.button !== 1) return;
    var row = target(e);
    if (!row) return;
    e.preventDefault();
    open(row.getAttribute('data-lat-href'), true);
  });
  document.addEventListener('keydown', function (e) {
    var row = e.target;
    if (e.key !== 'Enter' || !row.matches || !row.matches('tr[data-lat-href]')) return;
    e.preventDefault();
    if (popup(row, row.getAttribute('data-lat-href'), e.metaKey || e.ctrlKey)) return;
    open(row.getAttribute('data-lat-href'), e.metaKey || e.ctrlKey);
  });
})();

// A form in a dialog over the list it was opened from: the page the address
// serves, drawn in place. A save keeps the list on screen and draws its rows
// again; Cancel and Escape close the dialog. What the form's fields need
// (their scripts and styles) is brought from that page first.
(function () {
  var dialog = null;
  function brought(doc) {
    var waits = [];
    Array.prototype.forEach.call(doc.head.querySelectorAll('link[rel="stylesheet"][href], script[src]'), function (el) {
      var attr = el.tagName === 'LINK' ? 'href' : 'src';
      var address = el.getAttribute(attr);
      var have = Array.prototype.some.call(document.querySelectorAll(el.tagName.toLowerCase() + '[' + attr + ']'), function (mine) {
        return mine.getAttribute(attr) === address;
      });
      if (have) return;
      var fresh = document.createElement(el.tagName.toLowerCase());
      Array.prototype.forEach.call(el.attributes, function (a) { fresh.setAttribute(a.name, a.value); });
      if (el.tagName === 'SCRIPT') {
        fresh.async = false;
        waits.push(new Promise(function (done) { fresh.onload = fresh.onerror = done; }));
      }
      document.head.appendChild(fresh);
    });
    return Promise.all(waits);
  }
  window.lat.formPopup = function (url, size) {
    if (!dialog) {
      dialog = document.createElement('dialog');
      dialog.className = 'lat-dialog lat-dialog--form';
      var cancel = document.body.getAttribute('data-lat-cancel') || 'Cancel';
      dialog.innerHTML =
        '<div class="lat-dialog__head"><h2></h2><button type="button" class="lat-dialog__close" data-lat-dialog-close aria-label="' + cancel + '">&times;</button></div>' +
        '<div class="lat-dialog__body" data-popup-body data-lat-inline-save></div>';
      document.body.appendChild(dialog);
      dialog.addEventListener('close', function () {
        dialog.querySelector('[data-popup-body]').innerHTML = '';
      });
      // Saved: the list behind draws its rows again.
      dialog.addEventListener('lat:inline-saved', function () {
        dialog.close();
        var list = document.getElementById('lat-list');
        if (list && window.htmx) {
          window.htmx.ajax('GET', location.pathname + location.search, { target: list, swap: 'outerHTML' });
        }
      });
      // Cancel leaves the dialog, not the page.
      dialog.addEventListener('click', function (e) {
        var back = e.target.closest ? e.target.closest('.lat-actions a.lat-btn--ghost') : null;
        if (!back) return;
        e.preventDefault();
        dialog.close();
      });
    }
    var body = dialog.querySelector('[data-popup-body]');
    dialog.style.width = size ? 'min(' + (size + 40) + 'px, calc(100vw - 32px))' : '';
    dialog.querySelector('h2').textContent = '';
    body.innerHTML = '<p class="lat-lookup__wait" aria-busy="true">…</p>';
    if (!dialog.open) dialog.showModal();
    fetch(url, { credentials: 'same-origin', headers: { Accept: 'text/html' } })
      .then(function (resp) { return resp.ok ? resp.text() : Promise.reject(resp.status); })
      .then(function (html) {
        var page = new DOMParser().parseFromString(html, 'text/html');
        var content = page.querySelector('#lat-content');
        if (!content) return Promise.reject('no form');
        return brought(page).then(function () {
          var heading = content.querySelector('.lat-toolbar h1');
          dialog.querySelector('h2').textContent = heading ? heading.textContent : '';
          Array.prototype.forEach.call(content.querySelectorAll('.lat-breadcrumb, .lat-toolbar'), function (el) { el.remove(); });
          body.innerHTML = '';
          while (content.firstChild) body.appendChild(document.adoptNode(content.firstChild));
          if (window.htmx) window.htmx.process(body);
          window.lat.scan(body);
          var first = body.querySelector('input:not([type="hidden"]), select, textarea');
          if (first) first.focus();
        });
      })
      .catch(function () {
        body.innerHTML = '<p class="lat-lookup__wait">' + (document.body.getAttribute('data-lat-failed') || 'This form could not be opened.') + '</p>';
      });
  };
})();

// Reorder: a list in its own order carries a grip on every row. Dragging a
// row drops it before or after another and posts the move; the arrows beside
// the grip are the keyboard path and post the same way. The island sits on
// the header cell, outside the rows, so a row click stays the row's. After
// the region swaps back in, focus returns to the arrow that was pressed.
(function () {
  var pending = null;
  window.lat.widget('reorder', function (th) {
    var table = th.closest('table');
    var path = th.getAttribute('data-reorder-path');
    var region = th.getAttribute('data-reorder-region');
    if (!table || !path || !window.htmx) return;
    var dragging = null;
    function rows() { return Array.prototype.slice.call(table.querySelectorAll('tbody tr[data-lat-id]')); }
    function clear() {
      rows().forEach(function (r) { r.classList.remove('is-drop-before', 'is-drop-after'); });
    }
    // Under a tree, a child's siblings come back as rows: the old ones go
    // and the response lands after the parent, which stays expanded.
    function siblings(row) {
      var parent = row.getAttribute('data-lat-parent');
      if (!parent) return null;
      var parentRow = table.querySelector('tr[data-lat-id="' + parent + '"]');
      if (!parentRow) return null;
      var depth = +parentRow.getAttribute('data-lat-depth') || 0;
      var next = parentRow.nextElementSibling;
      while (next && (+next.getAttribute('data-lat-depth') || 0) > depth) {
        var gone = next;
        next = next.nextElementSibling;
        gone.remove();
      }
      return parentRow;
    }
    function post(values, row) {
      values._csrf = th.getAttribute('data-reorder-csrf');
      values.page = th.getAttribute('data-reorder-page');
      values.parent = row.getAttribute('data-lat-parent') || '';
      values.depth = row.getAttribute('data-lat-depth') || '';
      var parentRow = siblings(row);
      if (parentRow) {
        window.htmx.ajax('POST', path, { target: parentRow, swap: 'afterend', values: values });
      } else {
        window.htmx.ajax('POST', path, { target: '#' + region, swap: 'outerHTML', values: values });
      }
    }
    table.addEventListener('dragstart', function (e) {
      var grip = e.target.closest ? e.target.closest('.lat-grip') : null;
      var row = grip && grip.closest('tr[data-lat-id]');
      if (!row) return;
      dragging = row;
      row.classList.add('is-dragging');
      e.dataTransfer.effectAllowed = 'move';
      e.dataTransfer.setData('text/plain', row.getAttribute('data-lat-id'));
    });
    table.addEventListener('dragover', function (e) {
      if (!dragging) return;
      var row = e.target.closest ? e.target.closest('tr[data-lat-id]') : null;
      if (!row || row === dragging) return;
      e.preventDefault();
      var box = row.getBoundingClientRect();
      var before = e.clientY < box.top + box.height / 2;
      clear();
      row.classList.add(before ? 'is-drop-before' : 'is-drop-after');
    });
    table.addEventListener('drop', function (e) {
      if (!dragging) return;
      var row = e.target.closest ? e.target.closest('tr[data-lat-id]') : null;
      e.preventDefault();
      if (row && row !== dragging && row.getAttribute('data-lat-parent') === dragging.getAttribute('data-lat-parent')) {
        var before = row.classList.contains('is-drop-before');
        var values = { id: dragging.getAttribute('data-lat-id') };
        values[before ? 'before' : 'after'] = row.getAttribute('data-lat-id');
        post(values, dragging);
      }
      clear();
    });
    table.addEventListener('dragend', function () {
      if (dragging) dragging.classList.remove('is-dragging');
      dragging = null;
      clear();
    });
    // Remember which arrow was pressed, to focus it again after the swap. An
    // arrow under a tree parent posts through the island, so the response
    // replaces the siblings rather than the whole region.
    table.addEventListener('submit', function (e) {
      var form = e.target;
      if (!form.classList.contains('lat-grip__moves')) return;
      var button = form.querySelector('.lat-grip__move:focus') || e.submitter;
      var row = form.closest('tr[data-lat-id]');
      if (button && row) pending = { id: row.getAttribute('data-lat-id'), move: button.value };
      if (row && row.getAttribute('data-lat-parent') && button) {
        e.preventDefault();
        post({ id: row.getAttribute('data-lat-id'), move: button.value }, row);
      }
    });
    if (pending) {
      var row = table.querySelector('tr[data-lat-id="' + pending.id + '"]');
      var button = row && row.querySelector('.lat-grip__move[value="' + pending.move + '"]');
      pending = null;
      if (button) (button.disabled ? button.form.querySelector('.lat-grip__move:not(:disabled)') : button).focus();
    }
  });
})();

// Tree: a row with children carries a toggle that loads them in place; the
// same toggle takes them out again. The toggle is a link, so with scripting
// off it opens the children as a page of their own. The island sits on the
// first header cell, outside the rows, so a row click stays the row's.
(function () {
  window.lat.widget('tree', function (th) {
    var table = th.closest('table');
    if (!table || !window.htmx) return;
    table.addEventListener('click', function (e) {
      var toggle = e.target.closest ? e.target.closest('.lat-tree__toggle') : null;
      if (!toggle || !table.contains(toggle)) return;
      e.preventDefault();
      var row = toggle.closest('tr[data-lat-id]');
      if (!row) return;
      var depth = +row.getAttribute('data-lat-depth') || 0;
      if (toggle.getAttribute('aria-expanded') === 'true') {
        var next = row.nextElementSibling;
        while (next && (+next.getAttribute('data-lat-depth') || 0) > depth) {
          var gone = next;
          next = next.nextElementSibling;
          gone.remove();
        }
        toggle.setAttribute('aria-expanded', 'false');
        toggle.classList.remove('is-expanded');
        return;
      }
      toggle.setAttribute('aria-expanded', 'true');
      toggle.classList.add('is-expanded');
      window.htmx.ajax('GET', toggle.getAttribute('href'), { source: toggle, target: row, swap: 'afterend' });
    });
  });
})();

// Editable cell: the form saves itself on change, so the Save button is for
// a page without scripting. Starting the island marks the form ready, and the
// stylesheet hides the button on a ready cell; the button's own display rule
// would beat the hidden attribute.
window.lat.widget('cell', function () {});

// Menu order: the top bar's tabs drag into the order the operator wants, and
// the order is kept with their preferences, so it follows them. Dashboard and
// Settings stay put; the others move among themselves.
window.lat.widget('menu-order', function (nav) {
  // A sidebar title cut short by the width limit shows in full on hover.
  Array.prototype.forEach.call(nav.querySelectorAll('.lat-sidebar__title'), function (t) {
    if (t.scrollWidth > t.clientWidth) t.closest('a').title = t.textContent;
  });
  var post = nav.getAttribute('data-menu-post');
  if (!post) return;
  // A folded group stays folded: the toggle posts the folded set, so the next
  // page renders it closed. The toggle event does not bubble, so capture it.
  nav.addEventListener('toggle', function (e) {
    var group = e.target;
    if (!group.matches || !group.matches('details[data-lat-group]')) return;
    var folded = Array.prototype.slice.call(nav.querySelectorAll('details[data-lat-group]:not([open])'))
      .map(function (d) { return d.getAttribute('data-lat-group'); }).join(',');
    var body = new URLSearchParams();
    body.set('_csrf', nav.getAttribute('data-menu-csrf') || '');
    body.set('collapsed', folded);
    if (nav.getAttribute('data-menu-hierarchy')) body.set('hierarchy', nav.getAttribute('data-menu-hierarchy'));
    fetch(post, { method: 'POST', body: body, credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
      .catch(function () {});
  }, true);
  var dragging = null;
  function tabs() { return Array.prototype.slice.call(nav.querySelectorAll('[data-lat-key]')); }
  function clear() { tabs().forEach(function (t) { t.classList.remove('is-drop-before', 'is-drop-after'); }); }
  nav.addEventListener('dragstart', function (e) {
    var tab = e.target.closest ? e.target.closest('[draggable="true"]') : null;
    if (!tab) return;
    dragging = tab;
    tab.classList.add('is-dragging');
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('text/plain', tab.getAttribute('data-lat-key'));
  });
  nav.addEventListener('dragover', function (e) {
    if (!dragging) return;
    var tab = e.target.closest ? e.target.closest('[draggable="true"]') : null;
    if (!tab || tab === dragging) return;
    e.preventDefault();
    var box = tab.getBoundingClientRect();
    clear();
    var before = nav.hasAttribute('data-menu-vertical')
      ? e.clientY < box.top + box.height / 2
      : e.clientX < box.left + box.width / 2;
    tab.classList.add(before ? 'is-drop-before' : 'is-drop-after');
  });
  nav.addEventListener('drop', function (e) {
    if (!dragging) return;
    var tab = e.target.closest ? e.target.closest('[draggable="true"]') : null;
    e.preventDefault();
    if (tab && tab !== dragging) {
      tab.insertAdjacentElement(tab.classList.contains('is-drop-before') ? 'beforebegin' : 'afterend', dragging);
      var order = tabs().map(function (t) { return t.getAttribute('data-lat-key'); }).join(',');
      var body = new URLSearchParams();
      body.set('_csrf', nav.getAttribute('data-menu-csrf') || '');
      body.set('order', order);
      if (nav.getAttribute('data-menu-hierarchy')) body.set('hierarchy', nav.getAttribute('data-menu-hierarchy'));
      fetch(post, { method: 'POST', body: body, credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
        .catch(function () { window.lat.flash && window.lat.flash('The menu order could not be saved.', 'error'); });
    }
    clear();
  });
  nav.addEventListener('dragend', function () {
    if (dragging) dragging.classList.remove('is-dragging');
    dragging = null;
    clear();
  });
});

// Top bar overflow: when the sections are wider than the bar, the bar scrolls
// sideways (trackpad, wheel, touch), a shade marks each edge with more beyond
// it, and the chevron there pages across. The current section is brought into
// view on load. Dragging stays the menu-order gesture, so there is no drag-scroll.
window.lat.widget('topnav-scroll', function (rail) {
  var nav = rail.querySelector('.lat-topnav__nav');
  if (!nav) return;
  var still = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  function update() {
    var max = nav.scrollWidth - nav.clientWidth;
    rail.classList.toggle('is-scroll-before', max > 1 && nav.scrollLeft > 1);
    rail.classList.toggle('is-scroll-after', max > 1 && nav.scrollLeft < max - 1);
  }
  nav.addEventListener('scroll', update, { passive: true });
  nav.addEventListener('wheel', function (e) {
    if (nav.scrollWidth <= nav.clientWidth || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
    e.preventDefault();
    nav.scrollLeft += e.deltaY;
  }, { passive: false });
  rail.addEventListener('click', function (e) {
    var step = e.target.closest ? e.target.closest('[data-step]') : null;
    if (!step) return;
    var by = Number(step.getAttribute('data-step')) * nav.clientWidth * 0.8;
    nav.scrollBy({ left: by, behavior: still ? 'auto' : 'smooth' });
  });
  nav.addEventListener('focusin', function (e) {
    if (e.target.scrollIntoView) e.target.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  });
  if (window.ResizeObserver) new ResizeObserver(update).observe(nav);
  else window.addEventListener('resize', update);
  var active = nav.querySelector('.is-active');
  if (active && nav.scrollWidth > nav.clientWidth) {
    nav.scrollLeft = active.offsetLeft - (nav.clientWidth - active.offsetWidth) / 2;
  }
  update();
});

// Command palette: one box that finds a page, a setting or a record, offers
// what can be done by name, and sends what is typed to whoever answers. The
// search button opens it, as does Ctrl+K (Cmd+K on a Mac); the arrows move,
// Enter takes the marked row, Escape closes. Without scripting the button is
// a link to the same finder as a page.
//
// Its modes are fetched when it first opens. A live mode is posted what is
// typed and its hits join the list; the first mode that is not live is sent
// what is typed, from the last row, the send button or Ctrl+Enter. The markup
// that answers fills the canvas under the box; an answer carrying
// data-palette-raise moves the palette to the top of the screen and widens it.
window.lat.widget('palette', function (button) {
  var url = button.getAttribute('data-palette-url');
  if (!url) return;
  var overlay = document.createElement('div');
  overlay.className = 'lat-palette';
  overlay.setAttribute('role', 'dialog');
  overlay.setAttribute('aria-modal', 'true');
  overlay.innerHTML =
    '<div class="lat-palette__backdrop" data-palette-close></div>' +
    '<div class="lat-palette__panel">' +
    '<div class="lat-palette__bar">' +
    '<input class="lat-palette__input" type="text" autocomplete="off" role="combobox" aria-expanded="true" aria-autocomplete="list" aria-controls="lat-palette-list">' +
    '<button class="lat-palette__send" type="button" hidden><svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 19V5"/><path d="m5 12 7-7 7 7"/></svg></button>' +
    '</div>' +
    '<div class="lat-palette__progress" hidden></div>' +
    '<ul class="lat-palette__list" id="lat-palette-list" role="listbox"></ul>' +
    '<div class="lat-palette__canvas" hidden></div>' +
    '<p class="lat-palette__status" role="status" aria-live="polite"></p>' +
    '</div>';
  document.body.appendChild(overlay);
  var input = overlay.querySelector('input');
  var list = overlay.querySelector('ul');
  var send = overlay.querySelector('.lat-palette__send');
  var progress = overlay.querySelector('.lat-palette__progress');
  var status = overlay.querySelector('.lat-palette__status');
  var canvas = overlay.querySelector('.lat-palette__canvas');
  var label = button.getAttribute('aria-label') || '';
  var working = button.getAttribute('data-palette-working') || '';
  var suggesters = [];
  var asker = null;
  var loaded = false;
  // Whether the canvas shows, and whether what it shows is the asker's answer.
  var showing = false;
  var talking = false;
  var active = -1;
  var timer = null;
  var latest = 0;
  var found = { pages: [], more: {} };
  var pending = 0;
  input.placeholder = button.getAttribute('data-palette-placeholder') || '';
  input.setAttribute('aria-label', label);
  list.setAttribute('aria-label', label);
  // A mode's prefix, typed first, keeps the box to that mode: what was typed
  // without it, and the mode.
  function typed() {
    var q = input.value;
    var only = q && suggesters.concat(asker ? [asker] : []).filter(function (m) { return m.prefix === q.charAt(0); })[0];
    return { q: only ? q.slice(1) : q, only: only || null };
  }
  function csrf() {
    try { return JSON.parse(document.body.getAttribute('hx-headers') || '{}')['X-CSRF-Token'] || ''; } catch (e) { return ''; }
  }
  function headers(post) {
    var h = { 'X-Requested-With': 'fetch', 'HX-Request': 'true' };
    if (post) { h['X-CSRF-Token'] = csrf(); h['Content-Type'] = 'application/x-www-form-urlencoded'; }
    return h;
  }
  function busy(on) {
    pending = Math.max(0, pending + (on ? 1 : -1));
    var is = pending > 0;
    overlay.classList.toggle('is-busy', is);
    progress.hidden = !is;
    send.disabled = is;
    input.setAttribute('aria-busy', is ? 'true' : 'false');
    status.textContent = is ? working : '';
  }
  function items() {
    var from = showing ? canvas : list;
    return Array.prototype.slice.call(from.querySelectorAll('.lat-palette__hit'));
  }
  function mark(index) {
    var all = items();
    if (!all.length) { active = -1; input.removeAttribute('aria-activedescendant'); return; }
    active = (index + all.length) % all.length;
    all.forEach(function (a, i) {
      a.classList.toggle('is-active', i === active);
      if (a.getAttribute('role') !== 'option') return;
      a.id = 'lat-palette-hit-' + i;
      a.setAttribute('aria-selected', i === active ? 'true' : 'false');
    });
    // The box keeps the focus, so it names the marked hit for a screen reader.
    if (all[active].id) input.setAttribute('aria-activedescendant', all[active].id);
    else input.removeAttribute('aria-activedescendant');
    all[active].scrollIntoView({ block: 'nearest' });
  }
  function row(hit) {
    var li = document.createElement('li');
    li.setAttribute('role', 'presentation');
    var a = document.createElement('a');
    a.className = 'lat-palette__hit';
    a.href = hit.href;
    a.setAttribute('role', 'option');
    var name = document.createElement('span');
    name.className = 'lat-palette__label';
    name.textContent = hit.label;
    a.appendChild(name);
    if (hit.hint) {
      var hint = document.createElement('span');
      hint.className = 'lat-palette__hint';
      hint.textContent = hit.hint;
      a.appendChild(hint);
    }
    if (hit.into) a.setAttribute('data-palette-into', hit.into);
    li.appendChild(a);
    return li;
  }
  // The list: pages and records, then what can be done, then the row that
  // sends what was typed. A sentence, or a query nothing matches, marks the
  // last row; anything else marks the first hit.
  function draw() {
    var now = typed();
    var q = now.q.trim();
    var hits = now.only ? [] : found.pages.slice();
    suggesters.forEach(function (m) { if (!now.only || now.only === m) hits = hits.concat(found.more[m.code] || []); });
    list.innerHTML = '';
    hits.forEach(function (hit) { list.appendChild(row(hit)); });
    var asks = !!asker && !!q;
    if (asks) {
      var li = row({ href: '#', label: q, hint: asker.label });
      li.firstChild.classList.add('lat-palette__hit--ask');
      li.firstChild.setAttribute('data-palette-ask', '');
      list.appendChild(li);
    }
    if (!hits.length && !asks) {
      var empty = document.createElement('li');
      empty.className = 'lat-palette__empty';
      empty.setAttribute('role', 'option');
      empty.setAttribute('aria-disabled', 'true');
      empty.setAttribute('aria-selected', 'false');
      empty.textContent = button.getAttribute('data-palette-empty') || '';
      list.appendChild(empty);
      active = -1;
      input.removeAttribute('aria-activedescendant');
      return;
    }
    var sentence = q.split(/\s+/).length > 3;
    mark(asks && (sentence || !hits.length || now.only === asker) ? hits.length : 0);
  }
  function search() {
    var seq = ++latest;
    var q = typed().q;
    fetch(url + '?q=' + encodeURIComponent(q), { credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
      .then(function (r) { return r.json(); })
      .then(function (data) { if (seq === latest) { found.pages = data.items || []; draw(); } })
      .catch(function () { if (seq === latest) { found.pages = []; draw(); } });
    suggesters.forEach(function (m) {
      if (!q.trim()) { found.more[m.code] = []; return; }
      fetch(m.url, { method: 'POST', credentials: 'same-origin', headers: headers(true), body: 'q=' + encodeURIComponent(q) })
        .then(function (r) { return r.ok ? r.text() : ''; })
        .then(function (html) {
          if (seq !== latest) return;
          var box = document.createElement('div');
          box.innerHTML = html;
          found.more[m.code] = Array.prototype.map.call(box.querySelectorAll('a.lat-palette__hit'), function (a) {
            var name = a.querySelector('.lat-palette__label');
            var hint = a.querySelector('.lat-palette__hint');
            return { href: a.getAttribute('href'), label: (name || a).textContent, hint: hint ? hint.textContent : '', into: a.hasAttribute('hx-get') ? 'canvas' : '' };
          });
          draw();
        })
        .catch(function () {});
    });
  }
  // What the canvas holds decides where the palette sits and what has focus.
  function settle(focus) {
    overlay.classList.toggle('is-raised', showing && canvas.children.length > 0);
    mark(0);
    var wanted = focus && canvas.querySelector('[data-palette-focus]');
    if (wanted) wanted.focus();
  }
  function view(canvasShows, answer) {
    showing = canvasShows;
    talking = canvasShows && !!answer;
    canvas.hidden = !canvasShows;
    list.hidden = canvasShows;
    if (!canvasShows) { canvas.innerHTML = ''; overlay.classList.remove('is-raised'); }
    active = -1;
  }
  // Puts what `request` answers in the canvas, busy until it has.
  function fill(request, answer, focus) {
    var seq = ++latest;
    busy(true);
    request
      .then(function (r) {
        var go = r.headers.get('HX-Redirect');
        if (go) { window.location.assign(go); return null; }
        return r.text();
      })
      .then(function (html) {
        busy(false);
        if (html === null || seq !== latest) return;
        view(true, answer);
        canvas.innerHTML = html;
        if (window.htmx) window.htmx.process(canvas);
        settle(focus);
      })
      .catch(function () {
        busy(false);
        if (seq !== latest) return;
        view(true, answer);
        var failed = document.createElement('p');
        failed.className = 'lat-palette__empty';
        failed.setAttribute('role', 'alert');
        failed.textContent = document.body.getAttribute('data-lat-request-error') || '';
        canvas.appendChild(failed);
        settle(false);
      });
  }
  function ask() {
    var q = typed().q.trim();
    if (!asker || !q || pending) return;
    fill(fetch(asker.url, { method: 'POST', credentials: 'same-origin', headers: headers(true), body: 'q=' + encodeURIComponent(q) }), true, true);
    input.select();
  }
  function take(hit) {
    if (hit.hasAttribute('data-palette-ask')) { ask(); return; }
    if (hit.getAttribute('data-palette-into') === 'canvas') {
      fill(fetch(hit.getAttribute('href'), { credentials: 'same-origin', headers: headers(false) }), false, true);
      return;
    }
    hit.click();
  }
  function loadModes() {
    if (loaded) return;
    loaded = true;
    fetch(url + '/modes', { credentials: 'same-origin', headers: { 'X-Requested-With': 'fetch' } })
      .then(function (r) { return r.ok ? r.json() : []; })
      .then(function (modes) {
        (modes || []).forEach(function (m) {
          if (m.live) suggesters.push(m); else if (!asker) asker = m;
        });
        if (asker) {
          send.hidden = false;
          send.setAttribute('aria-label', asker.label);
          send.title = asker.label;
          if (asker.placeholder) input.placeholder = asker.placeholder;
        }
        if (!showing) search();
      })
      .catch(function () {});
  }
  function open() {
    overlay.classList.add('is-open');
    input.value = '';
    view(false);
    loadModes();
    search();
    input.focus();
  }
  function close() {
    overlay.classList.remove('is-open');
    button.focus();
  }
  button.addEventListener('click', function (e) { e.preventDefault(); open(); });
  send.addEventListener('click', function () { ask(); input.focus(); });
  overlay.addEventListener('click', function (e) {
    if (e.target.closest('[data-palette-close]')) { close(); return; }
    var hit = e.target.closest('.lat-palette__list .lat-palette__hit');
    if (hit && (hit.hasAttribute('data-palette-ask') || hit.hasAttribute('data-palette-into'))) {
      e.preventDefault();
      take(hit);
    }
  });
  canvas.addEventListener('htmx:beforeRequest', function () { busy(true); });
  canvas.addEventListener('htmx:afterRequest', function () { busy(false); });
  canvas.addEventListener('htmx:afterSwap', function () {
    // An emptied canvas ends what it showed: back to the list.
    if (!canvas.children.length) { view(false); search(); input.focus(); return; }
    settle(true);
  });
  input.addEventListener('input', function () {
    // While an answer shows, what is typed is the next thing to send.
    if (talking) return;
    if (showing) view(false);
    clearTimeout(timer);
    timer = setTimeout(search, 150);
  });
  input.addEventListener('keydown', function (e) {
    if (e.key === 'ArrowDown') { e.preventDefault(); mark(active + 1); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); mark(active - 1); }
    else if (e.key === 'Enter') {
      e.preventDefault();
      var all = items();
      if (e.metaKey || e.ctrlKey || talking) ask();
      else if (active >= 0 && all[active]) { if (showing) all[active].click(); else take(all[active]); }
    } else if (e.key === 'Backspace' && showing && input.value === '') {
      e.preventDefault();
      view(false);
      search();
    }
  });
  overlay.addEventListener('keydown', function (e) {
    if (e.key === 'Escape') { e.preventDefault(); close(); }
  });
  document.addEventListener('keydown', function (e) {
    if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && (e.key === 'k' || e.key === 'K')) {
      // A dialog holds the keyboard: the palette would open beneath it.
      if (latUnderModal()) return;
      e.preventDefault();
      if (overlay.classList.contains('is-open')) close(); else open();
    }
  });
});

// Toolbars: one tab stop each, the arrow keys moving between controls, Home
// and End jumping to the ends, so a long toolbar is not a long row of stops.
(function () {
  function controls(bar) {
    return Array.prototype.filter.call(bar.querySelectorAll('button, select, a[href], input'), function (c) {
      return !c.disabled && !c.hidden && c.offsetParent !== null;
    });
  }
  function arm(bar) {
    if (bar.getAttribute('data-lat-toolbar') === '1') return;
    bar.setAttribute('data-lat-toolbar', '1');
    var items = controls(bar);
    items.forEach(function (c, i) { c.setAttribute('tabindex', i === 0 ? '0' : '-1'); });
    bar.addEventListener('focusin', function (e) {
      controls(bar).forEach(function (c) { c.setAttribute('tabindex', c === e.target ? '0' : '-1'); });
    });
    bar.addEventListener('keydown', function (e) {
      if (['ArrowRight', 'ArrowLeft', 'Home', 'End'].indexOf(e.key) === -1) return;
      if (e.target.tagName === 'SELECT' && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) return;
      var list = controls(bar);
      var at = list.indexOf(e.target);
      if (at === -1) return;
      e.preventDefault();
      var next = e.key === 'Home' ? 0 : e.key === 'End' ? list.length - 1
        : e.key === 'ArrowRight' ? (at + 1) % list.length : (at - 1 + list.length) % list.length;
      list[next].focus();
    });
  }
  function all(root) {
    var scope = root && root.querySelectorAll ? root : document;
    scope.querySelectorAll('[role="toolbar"]').forEach(arm);
  }
  document.addEventListener('DOMContentLoaded', function () { all(document); });
  document.addEventListener('htmx:load', function (e) { all(e.target); });
  document.addEventListener('lat:richeditor:ready', function (e) { all(e.target); });
  document.addEventListener('lat:markdown:ready', function (e) { all(e.target); });
})();

// The context side panel: open beside the body, folded under its label below
// the tablet width, following the viewport either way.
window.lat.widget('aside', function (root) {
  var fold = root.querySelector('.lat-aside__fold');
  if (!fold || !window.matchMedia) return;
  var small = window.matchMedia('(max-width: 992px)');
  function apply() { fold.open = !small.matches; }
  apply();
  if (small.addEventListener) small.addEventListener('change', apply);
  else if (small.addListener) small.addListener(apply);
});


// Menu counters: the number beside a menu entry or a settings item. A page
// script sets one by the entry's key; after an action the chrome asks the
// server for them all again.
window.lat.menu = (function () {
  function each(key, fn) {
    var found = document.querySelectorAll('.lat-menucount[data-lat-count]');
    for (var i = 0; i < found.length; i++) {
      if (found[i].getAttribute('data-lat-count') === key) fn(found[i]);
    }
  }
  function show(el, count) {
    count = Math.max(0, parseInt(count, 10) || 0);
    el.setAttribute('data-count', count);
    el.textContent = count > 99 ? '99+' : String(count);
    el.hidden = count === 0;
  }
  function read(el) {
    var held = el.getAttribute('data-count');
    return parseInt(held === null ? el.textContent : held, 10) || 0;
  }
  var timer = null;
  var api = {
    setCounter: function (key, count) { each(key, function (el) { show(el, count); }); },
    increaseCounter: function (key, by) {
      each(key, function (el) { show(el, read(el) + (by === undefined ? 1 : by)); });
    },
    dropCounter: function (key) { api.setCounter(key, 0); },
    refreshCounters: function () {
      var bar = document.querySelector('[data-lat-counters]');
      if (!bar || !document.querySelector('.lat-menucount')) return;
      fetch(bar.getAttribute('data-lat-counters'), { credentials: 'same-origin', headers: { Accept: 'application/json' } })
        .then(function (r) { return r.ok ? r.json() : null; })
        .then(function (counts) {
          if (!counts) return;
          var found = document.querySelectorAll('.lat-menucount[data-lat-count]');
          for (var i = 0; i < found.length; i++) {
            var key = found[i].getAttribute('data-lat-count');
            if (Object.prototype.hasOwnProperty.call(counts, key)) show(found[i], counts[key]);
          }
        })
        .catch(function () {});
    }
  };
  document.addEventListener('htmx:afterRequest', function (e) {
    var config = e.detail && e.detail.requestConfig;
    if (!config || String(config.verb).toLowerCase() === 'get' || !e.detail.successful) return;
    clearTimeout(timer);
    timer = setTimeout(api.refreshCounters, 250);
  });
  return api;
})();
