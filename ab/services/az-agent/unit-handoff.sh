# Read-only collision guard, including template instances and queued jobs.
set -Eeuo pipefail

reject() {
	printf '%s\n' "$1" >&2
	exit 1
}

inspect_units() {
	local loaded jobs unit _load active sub legacy _rest _id
	loaded=$(systemctl list-units --all --plain --full --no-legend --no-pager "$@") ||
		reject 'Cannot verify retired AZ unit state'
	while read -r unit _load active sub _rest; do
		[[ -n $unit && $active != inactive ]] || continue
		for legacy in "$@"; do
			# shellcheck disable=SC2053 # installed unit template pattern
			[[ $unit == $legacy ]] || continue
			reject "Fence submissions and stop retired AZ unit before switching: $unit ($active/$sub)"
		done
	done <<<"$loaded"
	jobs=$(systemctl list-jobs --full --no-legend --no-pager) || reject 'Cannot verify pending systemd jobs'
	while read -r _id unit _rest; do
		for legacy in "$@"; do
			# shellcheck disable=SC2053 # installed unit template pattern
			if [[ $unit == $legacy ]]; then
				reject "Pending retired AZ unit job blocks switching: $unit"
			fi
		done
	done <<<"$jobs"
}

if (($# == 0)); then
	set -- \
		abird-host-agent-holds.service \
		abird-host-agent-jobs.service \
		abird-host-agent-desired-resource-states.service \
		abird-host-agent-jobs.path \
		abird-host-agent-desired-resource-states.path \
		abird-host-agent-jobs.timer
fi
inspect_units "$@"
