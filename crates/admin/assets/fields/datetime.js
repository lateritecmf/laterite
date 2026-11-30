// Date and time: shows a stored UTC instant in the browser's timezone and, on
// submit, hands the exact UTC instant to the server in the companion input.
// With no script the typed time is read as UTC, which the label says.
window.lat.widget('datetime', function (root) {
  var input = root.querySelector('input[type=datetime-local]');
  var utc = root.querySelector('input[type=hidden]');
  var zone = root.querySelector('[data-zone]');
  if (!input || !utc) return;
  var pad = function (n) { return (n < 10 ? '0' : '') + n; };
  var stored = root.getAttribute('data-utc');
  if (stored) {
    var at = new Date(stored + ':00Z');
    if (!isNaN(at)) input.value = at.getFullYear() + '-' + pad(at.getMonth() + 1) + '-' + pad(at.getDate()) + 'T' + pad(at.getHours()) + ':' + pad(at.getMinutes());
  }
  try { if (zone) zone.textContent = Intl.DateTimeFormat().resolvedOptions().timeZone || ''; } catch (e) {}
  function sync() {
    var local = input.value ? new Date(input.value) : null;
    utc.value = local && !isNaN(local) ? local.toISOString() : '';
  }
  input.addEventListener('input', sync);
  if (input.form) input.form.addEventListener('submit', sync, true);
  sync();
});
