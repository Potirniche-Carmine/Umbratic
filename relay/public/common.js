// What both pages share: requests to the relay, showing one view at a time, and signing in with an emailed code (with
// Cloudflare Turnstile when the relay has it on). The session is the relay's own cookie; nothing is stored here.
(function () {
  'use strict';
  var main = document.querySelector('main');
  var $ = function (s) { return main.querySelector(s); };
  var message = $('.message');

  function view(name) {
    Array.prototype.forEach.call(main.querySelectorAll('[data-view]'), function (v) {
      v.hidden = v.getAttribute('data-view') !== name;
    });
  }
  function say(text) { message.textContent = text || ''; message.hidden = !text; }
  function request(method, path, body) {
    var init = { method: method, credentials: 'same-origin', cache: 'no-store', headers: {} };
    if (body !== undefined) { init.headers['Content-Type'] = 'application/json'; init.body = JSON.stringify(body); }
    return fetch(path, init);
  }
  async function errorText(r, fallback) {
    try { var m = (await r.json()).error.message; return typeof m === 'string' && m ? m : fallback; } catch (e) { return fallback; }
  }
  /** The signed-in account's email, or null when nobody is signed in. Throws when the relay cannot be reached. */
  async function account() {
    var r = await request('GET', '/api/me');
    if (r.status === 401) return null;
    if (!r.ok) throw new Error('unavailable');
    return (await r.json()).email;
  }

  // ---------- signing in ----------
  var siteKey = (document.querySelector('meta[name="turnstile-site-key"]') || {}).content || '';
  var box = $('.turnstile'), token = '', widget = null, loading = false;
  function turnstile() {
    if (!siteKey) return;
    box.hidden = false;
    if (widget !== null) { try { window.turnstile.reset(widget); } catch (e) {} token = ''; return; }
    var render = function () {
      widget = window.turnstile.render(box, {
        sitekey: siteKey, theme: 'auto',
        callback: function (t) { token = typeof t === 'string' ? t : ''; },
        'expired-callback': function () { token = ''; },
        'error-callback': function () { token = ''; }
      });
    };
    if (window.turnstile) { render(); return; }
    if (loading) return;
    loading = true;
    var s = document.createElement('script');
    s.src = 'https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit';
    s.async = true;
    s.onload = function () { loading = false; render(); };
    s.onerror = function () { loading = false; };
    document.head.appendChild(s);
  }

  function signIn(done) {
    var emailInput = $('#email'), codeInput = $('#code');
    var emailStep = $('[data-step="email"]'), codeStep = $('[data-step="code"]');
    var sendButton = $('[data-action="send"]'), verifyButton = $('[data-action="verify"]'), resendButton = $('[data-action="resend"]');
    var email = '', busy = false, waitTimer = null;
    view('signin');
    emailStep.hidden = false; codeStep.hidden = true;
    turnstile();
    emailInput.focus();

    function wait(seconds) {
      clearInterval(waitTimer);
      var until = Date.now() + seconds * 1000;
      var tick = function () {
        var left = Math.ceil((until - Date.now()) / 1000);
        if (left > 0) { resendButton.disabled = true; resendButton.textContent = 'Send a new code in ' + Math.floor(left / 60) + ':' + ('0' + left % 60).slice(-2); return; }
        clearInterval(waitTimer);
        resendButton.disabled = false;
        resendButton.textContent = 'Send a new code';
      };
      waitTimer = setInterval(tick, 1000);
      tick();
    }
    async function send() {
      if (busy) return;
      var value = emailInput.value.trim();
      if (!value) { say('Enter your email address.'); return; }
      if (siteKey && !token && emailStep.hidden === false) { say('Please complete the verification check.'); return; }
      busy = true; sendButton.disabled = true; resendButton.disabled = true; say('');
      try {
        var body = { email: value, type: 'sign-in' };
        if (token) body.turnstile_token = token;
        var r = await request('POST', '/api/auth/email-otp/send-verification-otp', body);
        if (!r.ok) { say(await errorText(r, 'The code could not be sent. Try again in a moment.')); turnstile(); return; }
        var data = await r.json();
        email = value;
        $('.sent-to').textContent = value;
        emailStep.hidden = true; codeStep.hidden = false;
        codeInput.value = '';
        codeInput.focus();
        wait(typeof data.resend_in === 'number' ? Math.min(600, Math.ceil(data.resend_in)) : 120);
      } catch (e) { say('The code could not be sent. Check your connection and try again.'); }
      finally { busy = false; sendButton.disabled = false; }
    }
    async function verify() {
      if (busy) return;
      var code = codeInput.value.replace(/\D/g, '');
      if (code.length !== 6) { say('Enter the six digits from the email.'); return; }
      busy = true; verifyButton.disabled = true; say('');
      try {
        var r = await request('POST', '/api/auth/sign-in/email-otp', { email: email, otp: code });
        if (!r.ok) { say(r.status === 429 ? 'Too many attempts. Wait a few minutes and try again.' : 'That code is not right, or it has expired.'); codeInput.select(); return; }
        clearInterval(waitTimer);
        done();
      } catch (e) { say('That did not work. Check your connection and try again.'); }
      finally { busy = false; verifyButton.disabled = false; }
    }
    sendButton.onclick = send;
    resendButton.onclick = function () { emailInput.value = email; send(); };
    verifyButton.onclick = verify;
    $('[data-action="other"]').onclick = function () { clearInterval(waitTimer); say(''); emailStep.hidden = false; codeStep.hidden = true; turnstile(); emailInput.focus(); };
    emailInput.onkeydown = function (e) { if (e.key === 'Enter') send(); };
    codeInput.onkeydown = function (e) { if (e.key === 'Enter') verify(); };
  }

  window.Relay = { $: $, view: view, say: say, request: request, errorText: errorText, account: account, signIn: signIn };
})();
