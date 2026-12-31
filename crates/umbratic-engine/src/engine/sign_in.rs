//! Interactive CLI sign-in, authentication code submission, and stdout/stderr link/code scanning.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use super::{held, Answer, Engine, STILL_BUSY};
use crate::model::{Busy, ProviderId};
use crate::providers::{self, strip_ansi};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SignInSignal {
    Link(String),
    DeviceCode(String),
    NeedsCode,
}

const CODE_CUES: &[&str] =
    &["user code", "device code", "verification code", "one-time code", "confirm code", "enter code", "enter the code", "shows this code", "code:"];
const PROMPT_CUES: &[&str] = &["paste code", "paste the code", "enter code", "enter the code", "authentication code", "verification code"];

fn unframe(text: &str) -> &str {
    text.trim().trim_matches(|ch: char| {
        ch.is_whitespace() || matches!(ch, '│' | '┃' | '|' | '─' | '•' | '>' | '"' | '\'' | '`' | '*' | '[' | ']' | '(' | ')' | ':' | ',' | '.' | ';')
    })
}

fn is_hyphenated(token: &str, strict: bool) -> bool {
    let mut parts = 0usize;
    for part in token.split('-') {
        parts += 1;
        let len_ok = if strict { (4..=5).contains(&part.len()) } else { (3..=6).contains(&part.len()) };
        if !len_ok || !part.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
            return false;
        }
    }
    (2..=3).contains(&parts) && (strict || token.len() >= 7)
}

fn user_code_param(word: &str) -> Option<String> {
    let link = word.trim_end_matches(['.', ',', ')', ']', '>', '\'', '"']);
    let query = link.split_once('?')?.1.split('#').next().unwrap_or("");
    for (k, v) in query.split('&').filter_map(|pair| pair.split_once('=')) {
        let valid = (4..=20).contains(&v.len())
            && v.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
            && v.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
            && v.bytes().last().is_some_and(|b| b.is_ascii_alphanumeric())
            && !v.contains("--");
        if k.eq_ignore_ascii_case("user_code") && valid {
            return Some(v.to_owned());
        }
    }
    None
}

fn device_code(clean: &str) -> Option<String> {
    if let Some(code) = clean.split_whitespace().filter(|w| w.starts_with("https://")).find_map(user_code_param) {
        return Some(code);
    }
    // 2. Standalone hyphenated device code on its own line.
    let trimmed = unframe(clean);
    if is_hyphenated(trimmed, true) {
        return Some(trimmed.to_owned());
    }
    // 3. Code following an explicit cue phrase.
    let lower = clean.to_ascii_lowercase();
    for cue in CODE_CUES {
        if let Some(index) = lower.find(cue) {
            for word in clean[index + cue.len()..].split_whitespace() {
                let candidate = unframe(word);
                let labelled = is_hyphenated(candidate, false)
                    || ((6..=12).contains(&candidate.len())
                        && candidate.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                        && candidate.bytes().any(|b| b.is_ascii_digit()));
                if labelled {
                    return Some(candidate.to_owned());
                }
            }
        }
    }
    None
}

pub(super) fn sign_in_signals(buffer: &mut String, eof: bool) -> Vec<SignInSignal> {
    let mut out = Vec::new();
    let scan = |clean: &str, out: &mut Vec<SignInSignal>, include_link: bool| {
        if include_link {
            if let Some(link) = clean.split_whitespace().find(|w| w.starts_with("https://")) {
                out.push(SignInSignal::Link(link.trim_end_matches(['.', ',', ')', ']', '>', '\'', '"']).to_owned()));
            }
        }
        if let Some(code) = device_code(clean) {
            out.push(SignInSignal::DeviceCode(code));
        } else {
            let lower = clean.to_ascii_lowercase();
            if PROMPT_CUES.iter().any(|cue| lower.contains(cue)) {
                out.push(SignInSignal::NeedsCode);
            }
        }
    };
    while let Some(pos) = buffer.find(['\n', '\r']) {
        let line = buffer[..pos].to_owned();
        buffer.drain(..=pos);
        scan(&strip_ansi(&line), &mut out, true);
    }
    if !buffer.is_empty() {
        scan(&strip_ansi(buffer), &mut out, eof);
        if eof {
            buffer.clear();
        }
    }
    out
}

/// Reads chunks of sign-in output so sign-in URLs, device verification codes, and interactive code prompts are seen.
fn watch_sign_in(output: Option<impl AsyncRead + Unpin + Send + 'static>, found: mpsc::UnboundedSender<SignInSignal>) {
    let Some(mut output) = output else { return };
    tokio::spawn(async move {
        let mut chunk = [0u8; 1024];
        let mut buffer = String::new();
        let (mut last_link, mut last_code, mut sent_code) = (None::<String>, None::<String>, false);
        let mut emit = |signals: Vec<SignInSignal>| {
            for signal in signals {
                match signal {
                    SignInSignal::Link(link) if last_link.as_deref() != Some(link.as_str()) => {
                        last_link = Some(link.clone());
                        let _ = found.send(SignInSignal::Link(link));
                    }
                    SignInSignal::DeviceCode(code) if last_code.as_deref() != Some(code.as_str()) => {
                        last_code = Some(code.clone());
                        let _ = found.send(SignInSignal::DeviceCode(code));
                    }
                    SignInSignal::NeedsCode if !sent_code && last_code.is_none() => {
                        sent_code = true;
                        let _ = found.send(SignInSignal::NeedsCode);
                    }
                    SignInSignal::Link(_) | SignInSignal::DeviceCode(_) | SignInSignal::NeedsCode => {}
                }
            }
        };
        loop {
            match output.read(&mut chunk).await {
                Ok(0) | Err(_) => {
                    emit(sign_in_signals(&mut buffer, true));
                    break;
                }
                Ok(count) => {
                    buffer.push_str(&String::from_utf8_lossy(&chunk[..count]));
                    emit(sign_in_signals(&mut buffer, false));
                }
            }
        }
    });
}

impl Engine {
    /// Starts the CLI's own sign-in, which opens the browser, and waits for it to take.
    pub(super) fn sign_in(self: &Arc<Self>, id: ProviderId) -> Answer<()> {
        // Held until the job is in the list, so the job cannot end before it is there.
        let mut jobs = held(&self.jobs);
        if jobs.busy(id) {
            return Err(STILL_BUSY.to_owned());
        }
        let known = held(&self.providers).iter().find(|known| known.id == id).cloned().ok_or("Umbratic does not know that CLI.")?;
        let (Some(arguments), Some(program)) = (providers::sign_in_arguments(id), self.paths().find(&known.cli)) else {
            return Err(format!("Run `{}` in a terminal to sign in to {}.", known.sign_in, known.name));
        };
        let was_signed_in = known.connection.signed_in;
        let mut child = self.paths().spawn(&program, arguments).map_err(|error| format!("{} could not be started: {error}.", known.name))?;
        let mut stdin = child.stdin.take();
        let (code_tx, mut code_rx) = mpsc::unbounded_channel::<String>();
        self.provider(id, |known| {
            (known.busy, known.link, known.needs_code, known.sign_in_code, known.error) = (Some(Busy::SigningIn), None, false, None, None);
        });
        let engine = self.clone();
        let sign_in = tokio::spawn(async move {
            let (found, mut signals) = mpsc::unbounded_channel();
            watch_sign_in(child.stdout.take(), found.clone());
            watch_sign_in(child.stderr.take(), found);
            let started = Instant::now();
            let (mut signals_open, mut codes_open, mut saw_code) = (true, true, false);
            // Device-code / interactive flows and Grok Build must run until the login process itself exits after browser
            // confirmation; polling `signed_in` early would mistake stale credentials on disk for completion.
            let allow_early_poll = id != ProviderId::Grok && !was_signed_in;
            let mut child_status: Option<std::process::ExitStatus> = None;
            loop {
                tokio::select! {
                    exited = child.wait() => {
                        child_status = exited.ok();
                        break;
                    }
                    signal = signals.recv(), if signals_open => match signal {
                        Some(SignInSignal::Link(link)) => engine.provider(id, |known| known.link = Some(link)),
                        Some(SignInSignal::DeviceCode(code)) => {
                            saw_code = true;
                            engine.provider(id, |known| {
                                known.sign_in_code = Some(code);
                                known.needs_code = false;
                            });
                        }
                        Some(SignInSignal::NeedsCode) => {
                            saw_code = true;
                            engine.provider(id, |known| {
                                if known.sign_in_code.is_none() {
                                    known.needs_code = true;
                                }
                            });
                        }
                        None => signals_open = false,
                    },
                    code = code_rx.recv(), if codes_open => match code {
                        Some(code) => {
                            if let Some(input) = stdin.as_mut() {
                                let _ = input.write_all(format!("{code}\n").as_bytes()).await;
                                let _ = input.flush().await;
                            }
                        }
                        None => codes_open = false,
                    },
                    _ = tokio::time::sleep(Duration::from_secs(3)) => {
                        if started.elapsed() > Duration::from_secs(600)
                            || (allow_early_poll && !saw_code && providers::signed_in(id, engine.paths()).await)
                        {
                            break;
                        }
                    }
                }
            }
            drop(stdin);
            drop(child);
            let mut found = providers::detect(id, engine.paths()).await;
            let failed_exit = child_status.is_some_and(|status| !status.success());
            if !found.connection.signed_in || (failed_exit && (!was_signed_in || id == ProviderId::Grok || saw_code)) {
                if failed_exit && id == ProviderId::Grok && !was_signed_in {
                    found.connection.signed_in = false;
                }
                found.error = Some(format!("The sign-in did not finish. Try again, or run `{}` in a terminal.", found.sign_in));
            }
            held(&engine.jobs).end(id);
            engine.found(found);
            engine.ask_limits(id);
        });
        jobs.sign_in_inputs.insert(id, code_tx);
        jobs.start(id, sign_in);
        Ok(())
    }

    /// Forwards an authentication code copied from the browser to a sign-in command's stdin without logging or storing it.
    pub(super) fn submit_code(&self, id: ProviderId, code: &str) -> Answer<()> {
        let code = code.trim();
        if code.is_empty() {
            return Err("Paste the code from your browser.".to_owned());
        }
        let sender = held(&self.jobs).sign_in_inputs.get(&id).cloned().ok_or_else(|| "That sign-in is no longer waiting for a code.".to_owned())?;
        sender.send(code.to_owned()).map_err(|_| "That sign-in is no longer waiting for a code.".to_owned())
    }
}
