# Host-local maintenance only. Ordinary fleet deploys never move state.
set -euo pipefail
fail() {
	echo "az-agent-relocate: $*" >&2
	exit 1
}
[[ $# == 1 && $EUID == 0 ]] || fail 'usage: sudo az-agent-relocate NEW_SYSTEM'
unset NIXOS_NO_CHECK AZ_AGENT_CURRENT_SYSTEM AZ_AGENT_HANDOFF_FD
profile=/nix/var/nix/profiles/system
current=$(realpath -e /run/current-system)
next=$(realpath -e -- "$1")
[[ $current -ef $profile && $current/sw/bin/az-agent-relocate -ef $0 ]] || fail 'use the installed helper with matching system and profile'
[[ $next == /nix/store/* && -x $next/bin/switch-to-configuration && -x $next/sw/bin/az-agent-relocate ]] || fail 'expected a relocation-aware NixOS system'
old=$current/etc/az/agent
new=$next/etc/az/agent
from=$(<"$old/state-directory")
to=$(<"$new/state-directory")
[[ $from == /* && $to == /* && ! -e $to && ! -L $to ]] || fail 'expected a different, absent destination'
[[ $(<"$current/etc/hostname") == "$(<"$next/etc/hostname")" ]] || fail 'different host'
# In-tree backups travel with the directory. Never rebind a separate store.
before=$(jq -er .backup_root "$old/resources.json")
after=$(jq -er .backup_root "$new/resources.json")
[[ ($before == "$from/backups" && $after == "$to/backups") ||
	($before == "$after" && $before != "$from/"* && $after != "$to/"*) ]] || fail 'unrelated backup root change'
for manifest in "$old" "$new"; do
	jq -e '.resources == []' "$manifest/desired-resource-states.json" >/dev/null || fail 'drain desired operations first'
done

# Serialize with both deployed launchers. A worker already holding the
# directory or a store mutex vetoes the move; never interrupt active work.
lock=@hostLock@
if [[ ! -e $lock ]]; then mkdir -m755 "$lock"; fi
[[ -d $lock && ! -L $lock ]] || fail 'invalid host activation lock'
exec {lease}<"$lock"
flock -n "$lease" || fail 'another host operation is running'
# A detached activation supervisor can outlive its launcher.
if [[ -d /var/lib/nixbot/activation-results ]]; then
	exec {results}</var/lib/nixbot/activation-results
	flock -n "$results" || fail 'another activation is running'
fi
[[ $current -ef /run/current-system && $current -ef $profile && $old/authority -ef /etc/az/agent/authority ]] || fail 'running generation changed'
[[ /run/az/agent-ready/current -ef /run/az/agent-ready/ready && ! -e /run/az/agent-ready/pending ]] || fail 'agent not ready'
exec {tree}<"$from"
original=/proc/self/fd/$tree
agent=$current/sw/bin/az-agent
watchers=(az-agent-jobs.path az-agent-desired-resource-states.path)
if systemctl is-active --quiet az-agent-jobs.timer; then watchers+=(az-agent-jobs.timer); fi
restore() {
	# Only undo an unconsumed move. Never reverse over a partial activation
	# or state written by the successor.
	if [[ ! $current -ef /run/current-system || ! $current -ef $profile ||
		! $old/authority -ef /etc/az/agent/authority || -e /run/az/agent-ready/pending ]]; then
		fail 'activation changed the system; inspect current system, profile and state before recovery'
	fi
	if [[ ! -e $from && ! -L $from && $to -ef $original ]]; then
		"$agent" --state-dir "$to" _reconcile relocate-state "$from" || fail 'could not return state to the predecessor'
	fi
	[[ $from -ef $original ]] || fail 'original state unavailable; watchers remain stopped'
	systemctl start "${watchers[@]}"
}
trap restore EXIT
systemctl stop "${watchers[@]}"
for unit in az-agent-jobs.service az-agent-desired-resource-states.service; do
	[[ $(systemctl show -p ActiveState --value "$unit") == inactive && -z $(systemctl show -p Job --value "$unit") ]] || fail "drain $unit first"
done
(
	umask 022
	"$agent" _reconcile relocate-state "$to"
)
[[ $to -ef $original ]] || fail 'state identity changed'
"$current/sw/bin/az-agent-generation-preflight" --quiet "$next" switch
AZ_AGENT_HANDOFF_FD=$tree NIXOS_INSTALL_BOOTLOADER=0 "$next/bin/switch-to-configuration" switch
[[ $next -ef /run/current-system && $new/authority -ef /etc/az/agent/authority ]] || fail 'new generation not active'
trap - EXIT
systemctl start "${watchers[@]}"
for unit in az-agent-holds.service "${watchers[@]}"; do systemctl is-active --quiet "$unit"; done
"$next/sw/bin/nix-env" -p "$profile" --set "$next"
if [[ ! -e $next/etc/is-container ]]; then
	NIXOS_INSTALL_BOOTLOADER=1 "$next/bin/switch-to-configuration" boot
fi
[[ $next -ef $profile && ! -e $from && ! -L $from && $to -ef $original ]] || fail 'state or profile changed'
"$next/sw/bin/az-agent" status --json
