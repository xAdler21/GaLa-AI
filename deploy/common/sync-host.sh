#!/usr/bin/env bash
# Gleicht bei jedem Update die Host-Dateien außerhalb von /opt/gala mit dem Repo ab:
#   - docker-firewall.sh + gala-docker-firewall.service (danach Firewall neu setzen)
#   - claude-keys, claude-reaper + gala-claude-reaper.{service,timer}
#   - gala-llm: Regel für automatische Updates und Neustart (52gala-auto-reboot, gala-nachts.conf)
# Es wird nur aktualisiert, was install.sh bzw. claude-access/install.sh schon installiert
# hat, und nur, wenn sich die Datei geändert hat. Aufgerufen (als root) von den update.sh der
# drei VMs nach dem git checkout, als eigener Prozess: so läuft immer der neue Stand.
set -euo pipefail

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
LIB=${GALA_LIB:-/usr/local/lib/gala}
UNITS=${GALA_UNIT_DIR:-/etc/systemd/system}

changed=() # geänderte Ziele

# sync <quelle im repo> <ziel> <modus>: nur vorhandene Ziele, nur bei Änderung
sync() {
  local src="$REPO/$1" dst=$2 mode=$3
  [ -e "$dst" ] || return 0
  cmp -s "$src" "$dst" && return 0
  install -m "$mode" "$src" "$dst" # läuft als root: Besitzer root
  echo "[gala] aktualisiert: $dst"
  changed+=("$dst")
}

sync deploy/common/docker-firewall.sh "$LIB/docker-firewall.sh" 0755
sync deploy/common/gala-docker-firewall.service "$UNITS/gala-docker-firewall.service" 0644
sync deploy/common/claude-access/claude-keys "$LIB/claude-keys" 0755
sync deploy/common/claude-access/claude-reaper "$LIB/claude-reaper" 0755
sync deploy/common/claude-access/gala-claude-reaper.service "$UNITS/gala-claude-reaper.service" 0644
sync deploy/common/claude-access/gala-claude-reaper.timer "$UNITS/gala-claude-reaper.timer" 0644
# nur gala-llm (deploy/llm/install.sh)
sync deploy/llm/52gala-auto-reboot /etc/apt/apt.conf.d/52gala-auto-reboot 0644
sync deploy/llm/gala-nachts.conf "$UNITS/apt-daily-upgrade.timer.d/gala-nachts.conf" 0644

[ "${#changed[@]}" -gt 0 ] || exit 0
if printf '%s\n' "${changed[@]}" | grep -q '\.service$\|\.timer$\|\.timer\.d/'; then
  systemctl daemon-reload
fi
if printf '%s\n' "${changed[@]}" | grep -q 'docker-firewall'; then
  systemctl restart gala-docker-firewall.service
fi
