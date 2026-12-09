#!/usr/bin/env bash
# docker compose für eine Rolle mit den richtigen Umgebungsdateien.
#   deploy/common/dc.sh <coordinator|ocr|llm> <compose-Argumente...>
# Beispiel: deploy/common/dc.sh coordinator logs -f coordinator
set -euo pipefail

role=${1:?Aufruf: dc.sh <coordinator|ocr|llm> <compose-Argumente...>}
shift
case "$role" in
  coordinator | ocr | llm) ;;
  *) echo "Unbekannte Rolle: $role" >&2; exit 2 ;;
esac

# VMs, die es noch nicht gibt, stehen in hosts.env als "none". Compose braucht
# für extra_hosts aber eine IP: dann zeigt der Name auf eine nicht belegte
# Loopback-Adresse, Verbindungen scheitern sofort statt zu hängen.
# Variablen der Shell haben in Compose Vorrang vor --env-file.
for v in GALA_OCR_IP GALA_LLM_IP; do
  val=$(sed -n "s/^${v}=//p" /etc/gala/hosts.env | tail -n1 | tr -d '"'"'"'[:space:]')
  if [ "$val" = none ]; then
    export "$v=127.0.0.2"
  fi
done

# Welche Images gelten (Registry + Commit oder lokal gebaut), steht in
# /etc/gala/image.env; die Datei schreibt deploy/common/images.sh. Fehlt sie,
# gelten die lokal gebauten Images gala/<name>:local.
env_files=(--env-file /etc/gala/hosts.env --env-file "/etc/gala/$role.env")
if [ -r /etc/gala/image.env ]; then
  env_files+=(--env-file /etc/gala/image.env)
fi

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
compose=(docker compose -p gala "${env_files[@]}" -f "$repo/deploy/$role/compose.yml")

# gala-ocr: /srv/gala/data ist per NFS mit root_squash eingebunden. dockerd prüft die
# Bind-Quelle als root (= nobody) per stat; bei Rechten 0750 scheiterte das gelegentlich mit
# "permission denied". Seit 0751 (coordinator/install.sh) bleibt der Neuversuch als Absicherung.
if [ "$role" = ocr ] && [ "${1:-}" = up ]; then
  for _ in 1 2; do
    "${compose[@]}" "$@" && exit 0
    echo "[gala] compose up gescheitert, neuer Versuch in 10 s" >&2
    sleep 10
  done
fi
exec "${compose[@]}" "$@"
