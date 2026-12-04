// Date and time: shows a stored UTC instant in the browser's timezone and, on
// submit, hands the exact UTC instant to the server in the companion input.
// With no script the typed time is read as UTC, which the label says. A field
// fixed to UTC is shown and taken as UTC, and its limits stay as written.
window.lat.widget('datetime', function (root) {
  var input = root.querySelector('input[type=datetime-local]');
  var utc = root.querySelector('input[type=hidden]');
  var zone = root.querySelector('[data-zone]');
  if (!input || !utc) return;
  var fixed = root.getAttribute('data-zone-fixed') === 'utc';
  var pad = function (n) { return (n < 10 ? '0' : '') + n; };
  function local(stamp) {
    var at = new Date(stamp + ':00Z');
    if (isNaN(at)) return '';
    return at.getFullYear() + '-' + pad(at.getMonth() + 1) + '-' + pad(at.getDate()) + 'T' + pad(at.getHours()) + ':' + pad(at.getMinutes());
  }
  if (!fixed) {
    var stored = root.getAttribute('data-utc');
    if (stored && local(stored)) input.value = local(stored);
    ['min', 'max'].forEach(function (end) {
      var limit = root.getAttribute('data-' + end);
      if (limit && local(limit)) input.setAttribute(end, local(limit));
    });
    try { if (zone) zone.textContent = Intl.DateTimeFormat().resolvedOptions().timeZone || ''; } catch (e) {}
  }
  function sync() {
    if (fixed) { utc.value = input.value ? input.value + ':00Z' : ''; return; }
    var at = input.value ? new Date(input.value) : null;
    utc.value = at && !isNaN(at) ? at.toISOString() : '';
  }
  input.addEventListener('input', sync);
  if (input.form) input.form.addEventListener('submit', sync, true);
  sync();
});
