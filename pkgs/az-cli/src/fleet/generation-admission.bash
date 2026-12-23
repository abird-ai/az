# Sent verbatim by both fleet callers. Only the running dispatcher may execute.
reject_generation_admission() {
    printf '[generation-admission] %s\n' "$1" >&2
    echo '[generation-admission] rejected-before-switch' >&2
    exit "${2:-1}"
}

# Retired interfaces are evidence of authority, never fallback validators.
has_agent_evidence() {
    local evidence
    for evidence in "$1/etc/az/agent" "$1/sw/bin/az-agent" "$1/sw/bin/az-agent-generation-preflight" \
        "$1/etc/abird-host-agent" "$1/sw/bin/abird-host-agent" "$1/sw/bin/abird-host-agent-"*; do
        if [ -e "$evidence" ] || [ -L "$evidence" ]; then
            return 0
        fi
    done
    return 1
}

# Compare installed facts, not candidate executables. This exact predicate
# runs across the acquisition barrier and again under the activation lock.
valid_binding() {
    # Command substitution alone silently strips trailing newlines and NULs.
    [[ -e $1 && -f $2 && $(stat -Lc %s -- "$2") == 64 && $(<"$2") =~ ^[0-9a-f]{64}$ ]]
}
check_binding() {
    local owner="etc/az/$1" binding="$2"
    local incoming="$system_path/etc/az/$binding" installed="$current_system/etc/az/$binding"
    if [[ -e $installed || -L $installed ]]; then
        valid_binding "$current_system/$owner" "$installed" &&
            valid_binding "$system_path/$owner" "$incoming" && [[ $(<"$installed") == "$(<"$incoming")" ]] ||
            reject_generation_admission "authority binding changed: $binding"
    elif [[ -e $current_system/$owner || -L $current_system/$owner ]]; then
        reject_generation_admission "predecessor lacks qualified authority binding: $binding"
    elif [[ -e $system_path/$owner || -L $system_path/$owner || -e $incoming || -L $incoming ]]; then
        valid_binding "$system_path/$owner" "$incoming" || reject_generation_admission "invalid candidate binding: $binding"
    fi
}
check_binding agent agent/authority
check_binding controller controller-authority
waiter="$current_system/etc/systemd/user/az-agent-holds-ready.service"
if [[ -e $waiter || -L $waiter ]]; then
    reject_generation_admission 'polling readiness predecessor requires qualified bridge or offline maintenance'
fi
# Neither the caller nor the system manager may suppress candidate checks.
unset AZ_AGENT_CURRENT_SYSTEM NIXOS_NO_CHECK
if [ -f "${current_generation_preflight}" ] && [ -x "${current_generation_preflight}" ]; then
    echo '[generation-admission] checking 1/1 generation' >&2
    if admission_output="$(AZ_AGENT_GENERATION_PREFLIGHT_OUTPUT=quiet "${current_generation_preflight}" "${system_path}" "${goal}" "${admission_mode}")"; then
        echo "[generation-admission] mode=${admission_mode} admitted ${system_path}" >&2
    else
        admission_rc="$?"
        if [ -n "${admission_output}" ]; then
            printf '%s\n' "${admission_output}" >&2
        fi
        reject_generation_admission "validator rejected ${system_path}" "${admission_rc}"
    fi
else
    if has_agent_evidence "${current_system}"; then
        reject_generation_admission "agent evidence exists at ${current_system} but current dispatcher is unavailable"
    fi
    if [ "${admission_mode}" = rollback ]; then
        if [ ! -d "${current_system}" ]; then
            reject_generation_admission 'current generation is unavailable; refusing automatic rollback'
        fi
        if has_agent_evidence "${system_path}"; then
            reject_generation_admission 'target agent exists but current dispatcher is unavailable'
        fi
        for evidence in "${host_agent_config_dir}" "${host_agent_runtime_dir}" \
            "${system_state_dir}/az/agent" "${system_state_dir}/abird-host-agent"; do
            if [ -e "${evidence}" ] || [ -L "${evidence}" ]; then
                reject_generation_admission "host-agent evidence exists at ${evidence}; refusing automatic rollback because projection safety cannot be proven"
            fi
        done
        echo '[rollback-admission] no host-agent authority or state; proceeding with unmanaged-host rollback' >&2
    fi
fi
export AZ_AGENT_GENERATION_ADMISSION_MODE="${admission_mode}"
