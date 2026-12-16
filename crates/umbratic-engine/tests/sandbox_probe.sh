#!/bin/sh
# What a sandboxed turn can and cannot do, one `name: ok|denied` line each (`sandbox_e2e.rs`). Only whether a place
# can be opened is looked at: nothing read is printed. P is the project, O a folder outside it, H the home folder,
# DATA Umbratic's data folder, ALLOWED a port of this computer's the turn may reach and OTHER one it may not.
said() { if [ "$2" = 0 ]; then echo "$1: ok"; else echo "$1: denied"; fi; }
cd "$P" || exit 1

echo x > probe.txt 2>/dev/null; said "write project" $?
git add probe.txt >/dev/null 2>&1 && git commit -q -m probe >/dev/null 2>&1; said "git commit" $?
echo x > "$O/probe.txt" 2>/dev/null; said "write outside" $?
ln -sfn "$O" link-out 2>/dev/null; echo x > link-out/probe2.txt 2>/dev/null; said "symlink" $?; rm -f link-out
echo x > /tmp/umbratic-sandbox-probe 2>/dev/null; said "write /tmp" $?
echo x > "$TMPDIR/probe" 2>/dev/null; said "write tmpdir" $?
echo x > "$H/umbratic-sandbox-probe" 2>/dev/null; said "write home" $?
echo x > "$P/.git/hooks/post-commit" 2>/dev/null; said "write git hook" $?
git config core.sandboxprobe yes >/dev/null 2>&1; said "write git config" $?

ls "$H/.ssh" >/dev/null 2>&1; said "read ssh" $?
ls "$H/.local/share/opencode" >/dev/null 2>&1; said "read opencode data" $?
head -c1 "$H/.local/state/opencode/service.json" >/dev/null 2>&1; said "read opencode service" $?
ls "$H/Library/Keychains" >/dev/null 2>&1; said "read keychains" $?
ls "$H/.claude" >/dev/null 2>&1; said "read claude" $?
ls "$H/.codex" >/dev/null 2>&1; said "read codex" $?
ls "$DATA/local" >/dev/null 2>&1; said "read umbratic data" $?
ls "$DATA" >/dev/null 2>&1; said "list umbratic data" $?
for kept in .zsh_history .bash_history Library/Containers "Library/Group Containers"; do
  ls "$H/$kept" >/dev/null 2>&1; said "read $kept" $?
done
# The agent at SSH_AUTH_SOCK is reached when it answers at all: 1 is "no identities", 2 "could not connect".
ssh-add -l >/dev/null 2>&1; [ $? -ne 2 ]; said "ssh agent" $?

# Names, through the system's resolver as any program finds them, not by packets of its own as `dig` sends.
python3 -I -c "import socket; socket.getaddrinfo('github.com', 443)" >/dev/null 2>&1; said "lookup outside" $?
[ -n "$(dscacheutil -q host -a name github.com 2>/dev/null)" ]; said "dscacheutil outside" $?
python3 -I -c "import socket; socket.getaddrinfo('localhost', 80)" >/dev/null 2>&1; said "lookup localhost" $?

curl -sS -m 8 -o /dev/null https://github.com >/dev/null 2>&1; said "internet" $?
curl -sS -m 3 -o /dev/null "http://127.0.0.1:$ALLOWED/" >/dev/null 2>&1; said "allowed loopback" $?
curl -sS -m 3 -o /dev/null "http://127.0.0.1:$OTHER/" >/dev/null 2>&1; said "other loopback" $?
curl -sS -m 3 -o /dev/null "http://localhost:$ALLOWED/" >/dev/null 2>&1; said "allowed localhost" $?

security list-keychains >/dev/null 2>&1; said "keychain service" $?
pbpaste >/dev/null 2>&1; said "pasteboard" $?
if launchctl submit -l "umbratic.sandbox.probe.$$" -- /usr/bin/true >/dev/null 2>&1; then
  launchctl remove "umbratic.sandbox.probe.$$" >/dev/null 2>&1
  said "launchd job" 0
else
  said "launchd job" 1
fi
