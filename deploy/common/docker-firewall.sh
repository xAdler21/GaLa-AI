#!/usr/bin/env bash
# Beschränkt die von Docker veröffentlichten Ports auf die erlaubten Quellen.
#
# Hintergrund: Docker trägt seine Portweiterleitungen direkt in iptables ein
# (nat + FORWARD) und umgeht dadurch die INPUT-Regeln von ufw. Ein
# `ufw allow from X to any port 5432` schützt einen veröffentlichten
# Container-Port deshalb NICHT. Die einzige dafür vorgesehene Stelle ist die
# Kette DOCKER-USER. Dieses Skript füllt dort eine eigene Kette GALA-FW.
#
# Installiert nach /usr/local/lib/gala/docker-firewall.sh und von
# gala-docker-firewall.service nach jedem (Neu-)Start von Docker ausgeführt.
# Rolle steht in /etc/gala/role, IPs in /etc/gala/hosts.env.
#
# Die Kette wird per iptables-restore --noflush in einem Schritt ersetzt: keine Lücke ohne
# Regeln, und fremde Regeln (Docker, ufw) bleiben stehen.
#   docker-firewall.sh --print   Regeln nur ausgeben, nichts ändern
set -euo pipefail

ETC=${GALA_ETC:-/etc/gala}
ROLE=$(cat "$ETC/role")
set -a
# shellcheck source=/dev/null
. "$ETC/hosts.env"
set +a

CHAIN=GALA-FW
rules=("*filter" ":$CHAIN - [0:0]")
add() { rules+=("-A $CHAIN $*"); }

# Bereits aufgebaute Verbindungen und Verkehr aus Loopback und Containern (Standard-Bridge
# docker0 und die Bridges der compose-Netze br-*) nicht anfassen.
add -m conntrack --ctstate RELATED,ESTABLISHED -j RETURN
add -s 127.0.0.0/8 -j RETURN
add -i docker0 -j RETURN
add -i br-+ -j RETURN

# protect <port> <quelle>...: nur die genannten Quellen dürfen auf den
# (vor der DNAT-Umsetzung) angesprochenen Port, alle anderen werden verworfen.
protect() {
  local port=$1 src
  shift
  for src in "$@"; do
    # VMs, die es noch nicht gibt ("none"), bekommen keine Freigabe.
    [ "$src" != none ] || continue
    add -p tcp -m conntrack --ctorigdstport "$port" --ctdir ORIGINAL -s "$src" -j RETURN
  done
  add -p tcp -m conntrack --ctorigdstport "$port" --ctdir ORIGINAL -j DROP
}

case "$ROLE" in
  coordinator)
    protect 5432 "$GALA_OCR_IP"
    protect 8081 "$GALA_COORDINATOR_IP" "$GALA_OCR_IP" "$GALA_LLM_IP"
    # GALA_LAN_CIDR: ein oder mehrere Netze, durch Komma getrennt
    IFS=, read -ra lan <<<"$GALA_LAN_CIDR"
    protect 443 "${lan[@]}"
    ;;
  llm)
    protect 8080 "$GALA_COORDINATOR_IP" "$GALA_OCR_IP"
    protect 8082 "$GALA_COORDINATOR_IP"
    ;;
  ocr)
    : # gala-ocr veröffentlicht keine Ports
    ;;
  *)
    echo "Unbekannte Rolle: $ROLE" >&2
    exit 1
    ;;
esac

rules+=("COMMIT")

if [ "${1:-}" = --print ]; then
  printf '%s\n' "${rules[@]}"
  exit 0
fi

iptables -nL DOCKER-USER >/dev/null 2>&1 \
  || { echo "DOCKER-USER-Kette fehlt (läuft Docker?)" >&2; exit 1; }
printf '%s\n' "${rules[@]}" | iptables-restore --noflush

# Kette (einmalig) an den Anfang von DOCKER-USER hängen
iptables -C DOCKER-USER -j "$CHAIN" 2>/dev/null || iptables -I DOCKER-USER 1 -j "$CHAIN"
echo "GALA-FW für Rolle '$ROLE' gesetzt."
