#!/usr/bin/env bash
# Run the verified standalone ELF without a store, credentials or host tools.
set -Eeuo pipefail

root=${2:-}
box=(bwrap --unshare-all --die-with-parent --clearenv --proc /proc --dev /dev
	--ro-bind "$1" /az --tmpfs /tmp --dir /work --chdir /work --setenv HOME /work)
for lib in /lib64/ld-linux-x86-64.so.2 /lib/x86_64-linux-gnu/{libc.so.6,libgcc_s.so.1}; do
	box+=(--ro-bind "$root$lib" "$lib")
done
# A non-system test loader may have a different compiled-in search path.
[[ -z $root ]] || box+=(--setenv LD_LIBRARY_PATH /lib/x86_64-linux-gnu)

"${box[@]}" /az --version >&2
"${box[@]}" /az fleet version
list=(/az --json --controller local --config /work/hosts.json host list)
"${box[@]}" --file 0 /work/hosts.json "${list[@]}" <<'JSON' |
{"schema_version":1,"ssh":{"program":"/absent"},"hosts":{"plain":{"address":"192.0.2.1"}}}
JSON
	jq -e 'map([.name,.address]) == [["plain","192.0.2.1"]]' >/dev/null

# A Nix inventory must use the selected evaluator, not an implicit wrapper.
box+=(--setenv NIXBOT_ROUTE default --file 3 /work/hosts.nix)
list=(/az --json --controller local --config /work/hosts.nix host list)
if error=$("${box[@]}" --setenv AZ_NIX /missing "${list[@]}" 3<<<'{}' 2>&1); then
	echo "Unexpected success without the selected evaluator" >&2
	exit 1
fi
[[ $error == */missing* ]] || {
	echo "$error" >&2
	exit 1
}

"${box[@]}" --ro-bind "$root/bin/dash" /bin/sh --perms 0555 --file 0 /chosen \
	--setenv AZ_NIX /chosen "${list[@]}" 3<<<'{}' <<'SH' |
#!/bin/sh
[ "$1 $2 $3 $4" = "eval --json --file /work/hosts.nix" ] || exit 1
printf '%s\n' '{"hosts":{"evaluated":{"target":"192.0.2.2"}}}'
SH
	jq -e 'map([.name,.address]) == [["evaluated","192.0.2.2"]]' >/dev/null
