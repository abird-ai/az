#!/usr/bin/env bash
set -Eeuo pipefail

# Run in the publication check's scratch directory, never in an operator checkout.
main() {
	local package=$1 runtime_path=$2 worker=$1/libexec/az entry status=0
	[[ -x $worker && ! -L $worker && ! $package/bin/az -ef $worker ]]
	printf '\177ELF' | cmp -n 4 - "$worker"
	for entry in "$package"/bin/* "$package"/libexec/*; do
		[[ $entry == "$package/bin/az" || $entry == "$worker" || $entry == "$package/libexec/libaz-nix.so" ]]
	done

	"$package/bin/az" --help >az.help
	grep -Fq 'Usage: az ' az.help
	"$package/bin/az" fleet --help >az.fleet
	grep -Fq 'Usage: az fleet' az.fleet
	"$package/bin/az" agent relocate --help >az.relocate
	grep -Fq 'Usage: az agent relocate' az.relocate
	grep -Fq '<NEW_SYSTEM>' az.relocate
	# Clap pins the display name: inspect the actual wrapper exec for PATH and argv0.
	PATH=/caller-only "$BASH" -x "$package/bin/az" --version >az.version 2>wrapper.trace
	grep -Fq "PATH=$runtime_path:/caller-only" wrapper.trace
	grep -Fq "exec -a $package/bin/az $worker --version" wrapper.trace
	grep -q '^az ' az.version
	"$package/bin/az" --json --controller local --state-dir "$PWD/journal" transaction list >az.json 2>az.stderr
	printf '[]\n' | cmp - az.json
	[[ ! -s az.stderr && ! -e journal ]]
	"$package/bin/az" --not-an-az-option >az.invalid 2>az.stderr || status=$?
	[[ $status == 2 ]]
}

main "$@"
