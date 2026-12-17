// Approving a computer's sign-in (the device flow): the page shows the code from its address, to be compared with what
// the computer shows, and the account it would sign in to. Nothing happens until Approve or Deny is chosen.
(function () {
  'use strict';
  var R = window.Relay, $ = R.$;
  var kept = null;
  try { kept = history.state && typeof history.state.code === 'string' ? history.state.code : null; } catch (e) { kept = null; }
  var code = (new URLSearchParams(location.search).get('code') || kept || '').toUpperCase().replace(/[^A-Z0-9]/g, '');
  // The code leaves the address once read, so it stays out of the browser's history; a reload finds it in the entry.
  history.replaceState({ code: code }, '', location.pathname);
  var busy = false;

  async function load() {
    R.say('');
    if (!/^[A-Z0-9]{8}$/.test(code)) { R.view('invalid'); return; }
    var email;
    try { email = await R.account(); } catch (e) { R.view(null); R.say('The relay could not be reached. Try again in a moment.'); return; }
    if (email === null) { R.signIn(load); return; }
    var r;
    try { r = await R.request('GET', '/api/auth/device?user_code=' + encodeURIComponent(code)); } catch (e) { R.say('The relay could not be reached. Try again in a moment.'); return; }
    var status = null;
    try { status = r.ok ? (await r.json()).status : null; } catch (e) { status = null; }
    if (status !== 'pending') { R.view('invalid'); return; }
    $('.address').textContent = email;
    $('.code').textContent = code.slice(0, 4) + '-' + code.slice(4);
    R.view('approve');
  }
  async function answer(approve) {
    if (busy) return;
    busy = true; R.say('');
    try {
      var r = await R.request('POST', approve ? '/api/auth/device/approve' : '/api/auth/device/deny', { userCode: code });
      if (r.status === 429) { R.say('Too many attempts. Wait a few minutes and try again.'); return; }
      if (!r.ok) { R.view('invalid'); return; }
      R.view(approve ? 'approved' : 'denied');
    } catch (e) { R.say('That did not work. Check your connection and try again.'); }
    finally { busy = false; }
  }
  $('[data-action="approve"]').onclick = function () { answer(true); };
  $('[data-action="deny"]').onclick = function () { answer(false); };
  load();
})();
