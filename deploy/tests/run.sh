#!/usr/bin/env bash
# Tests der Deploy-Skripte ohne root, systemd und Netz (Befehle wie systemctl, loginctl,
# curl sind durch Attrappen ersetzt). Aufruf: bash deploy/tests/run.sh
set -uo pipefail

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
failed=0

check() { # <beschreibung> <befehl...>
  local what=$1
  shift
  if "$@"; then
    echo "ok   $what"
  else
    echo "FAIL $what"
    failed=1
  fi
}

# Attrappen: protokollieren ihren Aufruf in $T/calls
STUBS="$T/bin"
mkdir -p "$STUBS"
for cmd in systemctl loginctl pkill sleep; do
  printf '#!/bin/sh\necho "%s $*" >>"%s/calls"\n' "$cmd" "$T" >"$STUBS/$cmd"
done
printf '#!/bin/sh\nexit 0\n' >"$STUBS/id"    # Nutzer claude existiert
printf '#!/bin/sh\nexit 0\n' >"$STUBS/pgrep" # und hat Prozesse
# curl: Antwort aus $T/curl-body, fehlt die Datei, ist der Coordinator nicht erreichbar
printf '#!/bin/sh\n[ -f "%s/curl-body" ] || exit 7\ncat "%s/curl-body"\n' "$T" "$T" >"$STUBS/curl"
chmod +x "$STUBS"/*
called() { grep -q "$1" "$T/calls" 2>/dev/null; }
not() { ! "$@"; }

# --- copy-ca.sh legt die Markierung .gala-share an -----------------------------------
mkdir -p "$T/caddy/caddy/pki/authorities/local" "$T/data"
echo cert >"$T/caddy/caddy/pki/authorities/local/root.crt"
cp "$T/caddy/caddy/pki/authorities/local/root.crt" "$T/data/ca.crt" # aktuell: kein install -o gala
CADDY_DATA="$T/caddy" GALA_DATA_DIR="$T/data" bash "$REPO/deploy/coordinator/copy-ca.sh" >/dev/null
check "copy-ca.sh legt .gala-share an" test -f "$T/data/.gala-share"

# --- claude-keys --state -------------------------------------------------------------
keys_state() { PATH="$STUBS:$PATH" bash "$REPO/deploy/common/claude-access/claude-keys" --state; }
rm -f "$T/curl-body"
check "claude-keys: nicht erreichbar" test "$(keys_state)" = "unreachable closed"
echo '{"enabled": false}' >"$T/curl-body"
check "claude-keys: Schalter aus" test "$(keys_state)" = "disabled closed"
echo '{"enabled": true}' >"$T/curl-body"
check "claude-keys: Schalter an" test "$(keys_state)" = "enabled closed"
check "claude-keys: fremder Nutzer bekommt nichts" \
  test -z "$(PATH="$STUBS:$PATH" bash "$REPO/deploy/common/claude-access/claude-keys" root)"

# --- claude-reaper -------------------------------------------------------------------
mkdir -p "$T/lib" "$T/run"
reap() { # <ausgabe von claude-keys --state>
  printf '#!/bin/sh\necho "%s"\n' "$1" >"$T/lib/claude-keys"
  chmod +x "$T/lib/claude-keys"
  rm -f "$T/calls"
  PATH="$STUBS:$PATH" GALA_LIB="$T/lib" GALA_RUN_DIR="$T/run" \
    bash "$REPO/deploy/common/claude-access/claude-reaper" >/dev/null
}
reap "enabled closed"
check "reaper: Schalter an, nichts beendet" not called terminate-user
reap "disabled closed"
check "reaper: Schalter aus, Sitzungen beendet" called terminate-user
reap "unreachable closed"
check "reaper: erster Netzfehler beendet nichts" not called terminate-user
reap "unreachable closed"
check "reaper: nach 30 s noch nichts beendet" not called terminate-user
echo $(($(date +%s) - 150)) >"$T/run/gala-claude-reaper.unreachable"
reap "unreachable closed"
check "reaper: über 2 min nicht erreichbar (closed), beendet" called terminate-user
reap "unreachable open"
check "reaper: nicht erreichbar bei FAIL_MODE=open, nichts beendet" not called terminate-user
reap "enabled closed"
check "reaper: wieder erreichbar, Zeitmarke gelöscht" not test -e "$T/run/gala-claude-reaper.unreachable"

# --- docker-firewall.sh --print ------------------------------------------------------
mkdir -p "$T/etc"
echo coordinator >"$T/etc/role"
cat >"$T/etc/hosts.env" <<'EOF'
GALA_COORDINATOR_IP=10.0.0.5
GALA_OCR_IP=10.0.0.6
GALA_LLM_IP=none
GALA_LAN_CIDR=10.0.0.0/24,192.168.1.0/24
EOF
fw=$(GALA_ETC="$T/etc" bash "$REPO/deploy/common/docker-firewall.sh" --print)
check "firewall: Ausnahme docker0" grep -qx -- '-A GALA-FW -i docker0 -j RETURN' <<<"$fw"
check "firewall: Ausnahme compose-Bridges br-+" grep -qx -- '-A GALA-FW -i br-+ -j RETURN' <<<"$fw"
check "firewall: keine Ausnahme nach Quell-Netz 172.16/12" not grep -q '172\.16' <<<"$fw"
check "firewall: restore-Format (Kette, COMMIT)" \
  test "$(head -n2 <<<"$fw" | tr '\n' ' ')$(tail -n1 <<<"$fw")" = "*filter :GALA-FW - [0:0] COMMIT"
check "firewall: none bekommt keine Freigabe" not grep -q -- '-s none' <<<"$fw"
check "firewall: 443 für beide LAN-Netze" \
  test "$(grep -c -- '--ctorigdstport 443 --ctdir ORIGINAL -s' <<<"$fw")" = 2

# --- sync-host.sh --------------------------------------------------------------------
mkdir -p "$T/slib" "$T/units"
echo alt >"$T/slib/docker-firewall.sh"
cp "$REPO/deploy/common/claude-access/gala-claude-reaper.timer" "$T/units/"
rm -f "$T/calls"
PATH="$STUBS:$PATH" GALA_LIB="$T/slib" GALA_UNIT_DIR="$T/units" \
  bash "$REPO/deploy/common/sync-host.sh" >/dev/null
check "sync-host: geändertes Skript aktualisiert" \
  cmp -s "$REPO/deploy/common/docker-firewall.sh" "$T/slib/docker-firewall.sh"
check "sync-host: Firewall neu gesetzt" called "restart gala-docker-firewall.service"
check "sync-host: nicht installiertes claude-keys bleibt weg" not test -e "$T/slib/claude-keys"
check "sync-host: unveränderte Unit, kein daemon-reload" not called daemon-reload
echo alt >"$T/units/gala-claude-reaper.timer"
rm -f "$T/calls"
PATH="$STUBS:$PATH" GALA_LIB="$T/slib" GALA_UNIT_DIR="$T/units" \
  bash "$REPO/deploy/common/sync-host.sh" >/dev/null
check "sync-host: geänderte Unit, daemon-reload" called daemon-reload

if [ "$failed" -ne 0 ]; then
  echo "Deploy-Tests: FEHLGESCHLAGEN"
  exit 1
fi
echo "Deploy-Tests: alle bestanden"
