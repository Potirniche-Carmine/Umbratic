// The account page: the paired phones with Remove, Sign out, and Delete account.
(function () {
  'use strict';
  var R = window.Relay, $ = R.$;

  function date(ms) {
    try { return new Date(ms).toLocaleDateString(undefined, { year: 'numeric', month: 'long', day: 'numeric' }); }
    catch (e) { return new Date(ms).toDateString(); }
  }
  async function load() {
    R.say('');
    var email;
    try { email = await R.account(); } catch (e) { R.view(null); R.say('Your account could not be loaded. Try again in a moment.'); return; }
    if (email === null) { R.signIn(load); return; }
    $('.address').textContent = email;
    askDelete(false);
    R.view('account');
    await phones();
  }
  async function phones() {
    var list = $('.phones');
    var r;
    try { r = await R.request('GET', '/api/pairings'); } catch (e) { R.say('Your phones could not be loaded. Check your connection.'); return; }
    if (r.status === 401) { R.signIn(load); return; }
    if (!r.ok) { R.say(await R.errorText(r, 'Your phones could not be loaded.')); return; }
    var data = await r.json();
    list.textContent = '';
    data.pairings.forEach(function (p) {
      var li = document.createElement('li');
      var text = document.createElement('div');
      var name = document.createElement('div');
      name.className = 'name';
      name.textContent = p.phoneName;
      var sub = document.createElement('div');
      sub.className = 'sub';
      sub.textContent = (p.deviceName ? p.deviceName + ' · ' : '') + 'Paired ' + date(p.pairedAt);
      text.appendChild(name); text.appendChild(sub);
      var remove = document.createElement('button');
      remove.textContent = 'Remove';
      remove.onclick = function () { removePhone(p.pairingId, remove); };
      li.appendChild(text); li.appendChild(remove);
      list.appendChild(li);
    });
    list.hidden = data.pairings.length === 0;
    $('.no-phones').hidden = data.pairings.length !== 0;
  }
  async function removePhone(id, button) {
    button.disabled = true; R.say('');
    try {
      var r = await R.request('DELETE', '/api/pairings/' + encodeURIComponent(id));
      if (!r.ok && r.status !== 404) { R.say(await R.errorText(r, 'The phone could not be removed. Try again.')); button.disabled = false; return; }
      await phones();
    } catch (e) { R.say('The phone could not be removed. Check your connection.'); button.disabled = false; }
  }
  function askDelete(on) {
    $('.confirm-delete').hidden = !on;
    $('.end').hidden = on;
  }
  $('[data-action="sign-out"]').onclick = async function () {
    try { await R.request('POST', '/api/auth/sign-out', {}); } catch (e) {}
    load();
  };
  $('[data-action="delete"]').onclick = function () { askDelete(true); };
  $('[data-action="cancel-delete"]').onclick = function () { askDelete(false); };
  $('[data-action="confirm-delete"]').onclick = async function () {
    var b = this;
    b.disabled = true; R.say('');
    try {
      var r = await R.request('DELETE', '/api/account');
      if (!r.ok) { R.say(await R.errorText(r, 'Your account could not be deleted. Try again in a moment.')); return; }
      R.view('deleted');
    } catch (e) { R.say('Your account could not be deleted. Check your connection and try again.'); }
    finally { b.disabled = false; }
  };
  load();
})();
