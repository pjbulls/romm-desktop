#!/bin/bash
export RUST_BACKTRACE=0
ROMM=${ROMM:-$(dirname "$0")/../../target/debug/romm}
FAKES=$(cd "$(dirname "$0")" && pwd)/fake-emulators
# Which RomM this run pretends to talk to: `legacy` (before 5.5: save slots, device-sync negotiation) or
# `snapshots` (5.5: channels and snapshots). The fake server reads the same variable (tests/fake_romm.py);
# run the script once with each to cover both.
PROTO=${FAKE_ROMM_PROTOCOL:-legacy}; export FAKE_ROMM_PROTOCOL=$PROTO
case $PROTO in
  legacy)    UPLOAD="SAVE-UPLOAD slot=autosave" ;;
  snapshots) UPLOAD="SNAPSHOT-UPLOAD" ;;
  *) echo "FAKE_ROMM_PROTOCOL must be legacy or snapshots, not '$PROTO'"; exit 2 ;;
esac
mkdir -p /tmp/smoke; SRV=127.0.0.1:18765
SMOKE_GAME=psp setsid python3 "$(dirname "$0")/mock_romm.py" >/tmp/smoke/server.out 2>&1 &
SP=$!; sleep 1
FAIL=0
ok()  { echo "  ok   $*"; }
bad() { echo "  FAIL $*"; FAIL=1; }
dev() { export HOME=/tmp/smoke/$1 ROMM_DESKTOP_HOME=/tmp/smoke/$1/rommhome FAKE_DEVICE=$1
        export XDG_DATA_HOME=$HOME/.local/share XDG_CONFIG_HOME=$HOME/.config PATH=$FAKES:/usr/bin:/bin; }
dat() { cat "/tmp/smoke/$1/.config/ppsspp/PSP/SAVEDATA/ULUS10064DATA00/DATA.BIN" 2>/dev/null || echo '<none>'; }
hr()  { echo; echo "━━ $*"; }
# `in_backups TEXT DIR`: succeeds if TEXT is in a file under DIR, or in an entry of a zip under DIR. A plain grep
# can't see into a zip whose entries are deflated, and a PSP backup is a zip built by sigil, which compresses.
in_backups() {
  python3 - "$1" "$2" <<'PY'
import pathlib, sys, zipfile
needle, root = sys.argv[1].encode(), pathlib.Path(sys.argv[2])
for p in root.rglob("*"):
    if not p.is_file():
        continue
    if needle in p.read_bytes():
        sys.exit(0)
    if zipfile.is_zipfile(p):
        with zipfile.ZipFile(p) as z:
            if any(needle in z.read(n) for n in z.namelist()):
                sys.exit(0)
sys.exit(1)
PY
}
rm -rf /tmp/smoke/A /tmp/smoke/B; mkdir -p /tmp/smoke/A /tmp/smoke/B

dev A; hr "A: login, install, play (the fake emulator writes a PSP save)"
$ROMM login --server $SRV --code 12345678 --device-name "Device A" >/dev/null
$ROMM install 7 2>&1 | tr '\r' '\n' | tail -1
$ROMM play 7
[ "$(dat A)" = "progress-from-A" ] && ok "A has its save" || bad "A's save: $(dat A)"

hr "what the server received from A"
UP=$(grep "$UPLOAD" /tmp/smoke/server.log | tail -1); echo "  $UP" | cut -c1-260
echo "$UP" | grep -q "emu=ppsspp"                  && ok "labelled with the emulator's id"         || bad "emulator label"
echo "$UP" | grep -q "name=Crisis Core.zip"        && ok "named <rom>.zip"                         || bad "file name"
echo "$UP" | grep -q "'ULUS10064DATA00/DATA.BIN'"  && ok "folder entries under their own names"    || bad "entries"
echo "$UP" | grep -q "'ULUS10064SETTINGS/OPT.BIN'" && ok "every folder of the game is in it"       || bad "settings folder missing"
echo "$UP" | grep -q "SAVEDATA/\|romm-bundle"      && bad "found a SAVEDATA/ prefix or a manifest" || ok "no SAVEDATA/ prefix, no manifest"

dev B; hr "B: login, install, play (must receive A's save BEFORE the emulator starts)"
$ROMM login --server $SRV --code 12345678 --device-name "Device B" >/dev/null
$ROMM install 7 2>&1 | tr '\r' '\n' | tail -1
OUT=$($ROMM play 7); echo "$OUT"
echo "$OUT" | grep -q "save at launch: progress-from-A" && ok "B's emulator found A's save at launch" || bad "B did not get A's save"
[ "$(dat B)" = "progress-from-B" ] && ok "B then saved its own progress" || bad "B's save: $(dat B)"

dev A; hr "A: sync (should pick up B's progress)"
$ROMM sync 7
[ "$(dat A)" = "progress-from-B" ] && ok "A received B's save" || bad "A's save after sync: $(dat A)"

hr "A: sync again with nothing changed (must not upload)"
N1=$(grep -c "$UPLOAD" /tmp/smoke/server.log); $ROMM sync 7 >/dev/null; N2=$(grep -c "$UPLOAD" /tmp/smoke/server.log)
[ "$N1" -ge 1 ] || bad "counted no uploads at all, so this check would pass for nothing: '$UPLOAD' is not what this protocol logs"
[ "$N1" = "$N2" ] && ok "no upload when nothing changed" || bad "uploaded again ($N1 -> $N2)"

hr "B saves again, A edits offline, A syncs (default: keep both)"
dev B; FAKE_DEVICE=B2 $ROMM play 7 >/dev/null
[ "$(dat B)" = "progress-from-B2" ] && ok "B saved again" || bad "B's second save: $(dat B)"
dev A; printf "offline-A-progress" > "/tmp/smoke/A/.config/ppsspp/PSP/SAVEDATA/ULUS10064DATA00/DATA.BIN"
$ROMM sync 7
[ "$(dat A)" = "progress-from-B2" ] && ok "A holds the server's save after the conflict" || bad "A's save after the conflict: $(dat A)"
in_backups offline-A-progress /tmp/smoke/A/rommhome/data/backups 2>/dev/null && ok "A's offline edit is kept in a backup" || bad "A's offline edit was lost"

hr "which protocol the client spoke, as the server saw it"
[ "$(head -1 /tmp/smoke/server.log)" = "PROTOCOL $PROTO" ] && ok "the server was serving $PROTO" || bad "the server was not serving $PROTO"
grep -q "GET /api/heartbeat" /tmp/smoke/server.log && ok "the client asked what the server can do" || bad "no heartbeat"
if [ $PROTO = legacy ]; then
  grep -q "NEGOTIATE" /tmp/smoke/server.log && ok "synced through device-sync negotiation" || bad "never negotiated"
  grep -qE "SNAPSHOT-|/api/channels|/api/snapshots" /tmp/smoke/server.log && bad "touched snapshot routes of a server that has none" || ok "left the snapshot routes alone"
  grep -E "NEGOTIATE" /tmp/smoke/server.log | cut -c1-120
else
  grep -q "SNAPSHOT-UPLOAD" /tmp/smoke/server.log && ok "synced through snapshots" || bad "never pushed a snapshot"
  grep -q "NEGOTIATE" /tmp/smoke/server.log && bad "used the older engine against a 5.5 server" || ok "did not fall back to the older engine"
  grep -qE "PLAY-SESSIONS" /tmp/smoke/server.log && ok "reported play time" || bad "reported no play time"
  grep -E "SNAPSHOT-|PLAY-SESSIONS" /tmp/smoke/server.log | cut -c1-120
fi
kill $SP 2>/dev/null
echo; [ $FAIL = 0 ] && echo "PSP smoke: all checks passed" || echo "PSP smoke: FAILED"
exit $FAIL
