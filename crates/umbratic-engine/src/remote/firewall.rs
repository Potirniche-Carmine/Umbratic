//! Windows Defender Firewall and the engine's own relay over Tailscale (`docs/remote.md`, Over Tailscale).
//!
//! Windows blocks every inbound connection to a program it has no rule for. When the engine first listens on the
//! Tailscale address, Windows shows its "Windows Security Alert"; allowing needs an administrator, and dismissing it
//! leaves rules that block the engine for good. Either way the person's other devices never get through and wait at
//! **Connecting…**. Umbratic installs for one person without an administrator, so its Setup cannot add a rule: the
//! engine asks Windows once, the first time it serves on the Tailscale address, to allow TCP in to it on Tailscale's
//! addresses alone (`100.64.0.0/10`), and removes the blocking rules a dismissed alert left.

use std::path::Path;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use sha2::{Digest, Sha256};

/// What the person sees the rule as, under Windows Defender Firewall's inbound rules.
const SHOWN_AS: &str = "Umbratic remote control";
/// Windows' code for an elevation the person declined.
pub const DECLINED: i32 = 1223;

/// The rule's own name: one for each place the engine is run from, so a second copy of Umbratic does not replace it.
pub fn rule_name(program: &Path) -> String {
    let digest = Sha256::digest(program.to_string_lossy().to_lowercase().as_bytes());
    let short: String = digest[..4].iter().map(|byte| format!("{byte:02x}")).collect();
    format!("Umbratic.RemoteControl.{short}")
}

/// A PowerShell string literal: in single quotes, which it reads as they are but for a doubled quote.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// What PowerShell's `-EncodedCommand` takes: the script as UTF-16LE, in base64.
pub fn encoded(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    STANDARD.encode(bytes)
}

/// Whether the rule is there: exit 0 when it is, 1 when not. Reading rules needs no administrator.
pub fn check_script(program: &Path) -> String {
    format!(
        "if (Get-NetFirewallRule -Name {} -ErrorAction SilentlyContinue | Where-Object {{ $_.Enabled -eq 'True' -and $_.Action -eq 'Allow' }}) {{ exit 0 }} else {{ exit 1 }}",
        quoted(&rule_name(program)),
    )
}

/// What runs as administrator: the inbound rules that block the engine go, and the one that allows it on Tailscale's
/// addresses is made again.
pub fn allow_script(program: &Path) -> String {
    let program = program.to_string_lossy();
    [
        "$ErrorActionPreference = 'Stop'".to_owned(),
        format!("$program = {}", quoted(&program)),
        // Rules Windows made from a dismissed alert name the program as it was then, in any case.
        "Get-NetFirewallApplicationFilter | Where-Object { [Environment]::ExpandEnvironmentVariables([string]$_.Program) -ieq $program } | Get-NetFirewallRule | Where-Object { $_.Direction -eq 'Inbound' -and $_.Action -eq 'Block' } | Remove-NetFirewallRule -ErrorAction SilentlyContinue".to_owned(),
        format!("Remove-NetFirewallRule -Name {} -ErrorAction SilentlyContinue", quoted(&rule_name(Path::new(program.as_ref())))),
        format!(
            "New-NetFirewallRule -Name {} -DisplayName {} -Direction Inbound -Action Allow -Program $program -Protocol TCP -LocalAddress 100.64.0.0/10 -Profile Any | Out-Null",
            quoted(&rule_name(Path::new(program.as_ref()))),
            quoted(SHOWN_AS),
        ),
    ]
    .join("\n")
}

/// What runs as the person: Windows asks them to let `inner` run as administrator, and its exit code is this one's,
/// or `DECLINED` when they said no.
pub fn ask_script(powershell: &Path, inner: &str) -> String {
    format!(
        "try {{ $done = Start-Process -FilePath {} -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ArgumentList '-NoProfile -NonInteractive -EncodedCommand {}'; exit $done.ExitCode }} catch {{ exit {DECLINED} }}",
        quoted(&powershell.to_string_lossy()),
        encoded(inner),
    )
}

/// Windows' own PowerShell.
#[cfg(windows)]
fn powershell() -> std::path::PathBuf {
    std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("C:\\Windows"))
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe")
}

/// What PowerShell is given of the engine's environment: what Windows and PowerShell need, and nothing of Umbratic's.
#[cfg(windows)]
const KEPT: [&str; 22] = [
    "SystemRoot",
    "windir",
    "SystemDrive",
    "PATH",
    "PATHEXT",
    "ComSpec",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "ProgramW6432",
    "ProgramFiles(x86)",
    "CommonProgramFiles",
    "COMPUTERNAME",
    "USERNAME",
    "USERDOMAIN",
    "PSModulePath",
    "PROCESSOR_ARCHITECTURE",
    "NUMBER_OF_PROCESSORS",
];

/// Runs `script` in PowerShell, with no window, and says how it exited.
#[cfg(windows)]
async fn run(script: &str, within: std::time::Duration) -> Option<i32> {
    use std::ffi::OsString;
    use std::process::Stdio;
    let arguments: Vec<OsString> = ["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded(script)].into_iter().map(OsString::from).collect();
    let environment: Vec<(String, OsString)> = KEPT.into_iter().filter_map(|key| Some((key.to_owned(), std::env::var_os(key)?))).collect();
    let mut running = match crate::providers::start_process_fed(&powershell(), &arguments, &environment, None, Stdio::null(), Stdio::null(), Stdio::null()) {
        Ok(running) => running,
        Err(error) => {
            crate::log_warn!("remote", "PowerShell could not be started for Windows Firewall: {error}");
            return None;
        }
    };
    let status = tokio::time::timeout(within, running.child.wait()).await;
    running.ended();
    match status {
        Ok(Ok(status)) => status.code(),
        _ => None,
    }
}

/// Lets other devices reach the engine on the Tailscale address through Windows Defender Firewall, asking the person
/// for an administrator's consent the one time the rule is not there yet. `Err(true)` when they declined.
#[cfg(windows)]
pub async fn allow() -> Result<(), bool> {
    use std::time::Duration;
    let program = std::env::current_exe().map_err(|_| false)?;
    if run(&check_script(&program), Duration::from_secs(30)).await == Some(0) {
        return Ok(());
    }
    match run(&ask_script(&powershell(), &allow_script(&program)), Duration::from_secs(15 * 60)).await {
        Some(0) => {
            crate::log_info!("remote", "Windows Firewall now lets other devices reach this computer over Tailscale");
            Ok(())
        }
        Some(DECLINED) => Err(true),
        other => {
            crate::log_warn!("remote", "Windows Firewall's rule for remote control could not be made (exit {other:?})");
            Err(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGINE: &str = "C:\\Users\\O'Brien\\AppData\\Local\\Programs\\Umbratic\\app\\Umbratic\\umbratic-engine.exe";

    #[test]
    fn the_rule_is_one_per_place_and_the_same_in_any_case() {
        let here = rule_name(Path::new(ENGINE));
        assert!(here.starts_with("Umbratic.RemoteControl.") && here.len() == "Umbratic.RemoteControl.".len() + 8, "{here}");
        assert_eq!(here, rule_name(Path::new(&ENGINE.to_uppercase())));
        assert_ne!(here, rule_name(Path::new("D:\\Umbratic\\umbratic-engine.exe")));
    }

    #[test]
    fn the_rule_allows_tcp_on_tailscale_addresses_alone_and_removes_blocks() {
        let script = allow_script(Path::new(ENGINE));
        assert!(script.contains("$program = 'C:\\Users\\O''Brien\\AppData"), "a quote in the path is doubled: {script}");
        assert!(script.contains("-Direction Inbound -Action Allow -Program $program -Protocol TCP -LocalAddress 100.64.0.0/10 -Profile Any"), "{script}");
        assert!(script.contains("$_.Action -eq 'Block' } | Remove-NetFirewallRule"), "{script}");
        assert!(script.contains(&format!("-Name '{}'", rule_name(Path::new(ENGINE)))), "{script}");
        assert!(check_script(Path::new(ENGINE)).contains(&format!("-Name '{}'", rule_name(Path::new(ENGINE)))));
    }

    #[test]
    fn the_elevated_script_travels_encoded_and_a_refusal_is_told() {
        let inner = allow_script(Path::new(ENGINE));
        let outer = ask_script(Path::new("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"), &inner);
        assert!(outer.contains("-Verb RunAs") && outer.contains("catch { exit 1223 }"), "{outer}");
        assert!(outer.contains(&encoded(&inner)));
        // What PowerShell decodes is the script as it was written.
        let bytes = STANDARD.decode(encoded("é'x")).unwrap();
        let units: Vec<u16> = bytes.chunks(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        assert_eq!(String::from_utf16(&units).unwrap(), "é'x");
    }
}
