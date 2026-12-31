#!/bin/bash
# cloudflared for sandboxes-domain.mts: keeps "Cloudflare" in files next to it. Never goes online.
#   approve   the owner agreed to the sign-in      taken    names with a record of somebody else's
#   cloud/    tunnels: <id> holds the name         records  "<id> <name> <target>" per DNS record
#   edge/     <host> holds the port that answers   calls    how it was called, with its HOME
root="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
echo "$HOME $*" >> "$root/calls"
mkdir -p "$root/cloud" "$root/edge"
answer() {
  echo "$2" > "$root/edge/$1"
  trap 'rm -f "$root/edge/$1"; exit 0' TERM INT
}
case "$*" in
  *"tunnel login"*)
    echo "https://dash.cloudflare.com/argotunnel?aud=&callback=LINK-SECRET" >&2
    while [ ! -e "$root/approve" ]; do sleep 0.1; done
    cp "$root/cert.pem" "$HOME/.cloudflared/cert.pem" ;;
  *" create "*)
    while [ $# -gt 1 ]; do [ "$1" = --credentials-file ] && file="$2"; shift; done
    id="$(cat /proc/sys/kernel/random/uuid)"
    echo "{\"TunnelSecret\":\"TUNNEL-SECRET\",\"TunnelID\":\"$id\"}" > "$file"
    echo "$1" > "$root/cloud/$id" ;;
  *" route dns "*)
    name="${@: -1}"; id="${@: -2:1}"
    if grep -qsx "$name" "$root/taken"; then
      echo "ERR Failed to add route: code: 1003, reason: A record with that host already exists." >&2
      exit 1
    fi
    echo "rec$RANDOM $name $id.cfargotunnel.com" >> "$root/records"
    echo "INF Added CNAME $name which will route to this tunnel tunnelID=$id" >&2 ;;
  *" delete "*) rm "$root/cloud/${@: -1}" ;;
  *" run "*)
    while [ $# -gt 1 ]; do [ "$1" = --config ] && config="$2"; shift; done
    host="$(sed 's/.*"hostname":"\([^"]*\)".*/\1/' "$config")"
    port="$(sed 's/.*127\.0\.0\.1:\([0-9]*\).*/\1/' "$config")"
    [ -e "$root/cloud/$1" ] || { echo "ERR Unauthorized: Tunnel not found" >&2; exit 1; }
    answer "$host" "$port"
    echo "INF Registered tunnel connection connIndex=0" >&2
    while :; do sleep 1 & wait; done ;;
  *" --url "*)
    host="quick-$RANDOM$RANDOM.trycloudflare.com"
    answer "$host" "$(echo "$*" | sed 's/.*://')"
    echo "INF |  https://$host  |" >&2
    while :; do sleep 1 & wait; done ;;
esac
