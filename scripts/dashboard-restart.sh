#!/usr/bin/env bash
DASHBOARD_PORT=${DASHBOARD_PORT:-8765}
DASHBOARD_WAS_RUNNING=false
DASHBOARD_LEFT_STOPPED=false

dashboard_stop_marker() {
    echo "$HOME/.claude/context-guard/dashboard-stopped"
}

dashboard_stopped_on_purpose() {
    [ -e "$(dashboard_stop_marker)" ]
}

dashboard_on_windows() {
    [ "$(uname -s 2>/dev/null)" = "Windows_NT" ] || [ -n "${MSYSTEM:-}" ]
}

# The pid on the first netstat -ano row that listens on the port; a listening row
# has no remote peer (:0), which holds in every Windows language.
dashboard_netstat_pid() {
    netstat -ano -p TCP 2>/dev/null |
        awk -v s=":$1" 'toupper($1) ~ /^TCP/ && $2 ~ s"$" && $3 ~ /:0$/ { print $NF; exit }'
}

dashboard_listener_pid() {
    if dashboard_on_windows; then
        dashboard_netstat_pid "$1"
        return 0
    fi
    command -v lsof >/dev/null 2>&1 || return 1
    lsof -nP "-iTCP:$1" -sTCP:LISTEN -t 2>/dev/null | head -n 1
}

dashboard_process_command() {
    if dashboard_on_windows; then
        powershell -NoProfile -NonInteractive -Command \
            "(Get-CimInstance Win32_Process -Filter 'ProcessId=$1').CommandLine" 2>/dev/null
        return 0
    fi
    ps -p "$1" -o command= 2>/dev/null
}

dashboard_process_cwd() {
    # Windows has no cheap cwd read, so a bare server.py is never treated as ours.
    dashboard_on_windows && return 0
    command -v lsof >/dev/null 2>&1 || return 0
    lsof -a -p "$1" -d cwd -Fn 2>/dev/null | sed -n 's/^n//p' | head -n 1
}

# A command word as a lower-case path with / separators and no .exe suffix, so
# Windows backslash paths read like the POSIX ones.
dashboard_path_word() {
    local w=${1//\\//}
    w=$(printf '%s' "$w" | tr '[:upper:]' '[:lower:]')
    printf '%s' "${w%.exe}"
}

dashboard_word_is_compiled() {
    local w; w=$(dashboard_path_word "$1")
    case "$w" in
        ctx-guard-dashboard | */ctx-guard-dashboard) return 0 ;;
        *) return 1 ;;
    esac
}

dashboard_word_is_python() {
    local w; w=$(dashboard_path_word "$1")
    case "$w" in
        dashboard/server.py | */dashboard/server.py) return 0 ;;
        *) return 1 ;;
    esac
}

dashboard_word_is_relative_script() {
    case "$1" in
        server.py | ./server.py) return 0 ;;
        *) return 1 ;;
    esac
}

dashboard_command_has_relative_script() {
    local word
    set -f
    for word in $1; do
        if dashboard_word_is_relative_script "$word"; then
            set +f
            return 0
        fi
    done
    set +f
    return 1
}

dashboard_command_is_ours() {
    local word cwd=${2:-}
    set -f
    for word in $1; do
        if dashboard_word_is_compiled "$word" || dashboard_word_is_python "$word"; then
            set +f
            return 0
        fi
    done
    set +f
    dashboard_command_has_relative_script "$1" || return 1
    [ "$(basename "${cwd%/}")" = dashboard ]
}

dashboard_pid_is_ours() {
    local pid=$1 command=$2 cwd=
    if dashboard_command_has_relative_script "$command"; then
        cwd=$(dashboard_process_cwd "$pid")
    fi
    dashboard_command_is_ours "$command" "$cwd"
}

dashboard_our_pid() {
    local pid command
    pid=$(dashboard_listener_pid "$1") || return 1
    [ -n "$pid" ] || return 1
    command=$(dashboard_process_command "$pid") || return 1
    dashboard_pid_is_ours "$pid" "$command" || return 1
    echo "$pid"
}

dashboard_pid_alive() {
    if dashboard_on_windows; then
        # MSYS_NO_PATHCONV keeps Git Bash from turning /NH into a path.
        MSYS_NO_PATHCONV=1 tasklist /NH /FO CSV /FI "PID eq $1" 2>/dev/null |
            grep -q "\"$1\"" && return 0
        return 1
    fi
    kill -0 "$1" 2>/dev/null
}

dashboard_wait_gone() {
    local waited=0
    while [ "$waited" -lt 50 ]; do
        dashboard_pid_alive "$1" || return 0
        sleep 0.1
        waited=$((waited + 1))
    done
    return 1
}

dashboard_stop_for_upgrade() {
    DASHBOARD_WAS_RUNNING=false
    DASHBOARD_LEFT_STOPPED=false
    if dashboard_stopped_on_purpose; then
        DASHBOARD_LEFT_STOPPED=true
        return 0
    fi
    local pid
    pid=$(dashboard_our_pid "$DASHBOARD_PORT") || return 0
    if dashboard_on_windows; then
        # A windowless console program ignores a polite taskkill, so there is no gentle form.
        MSYS_NO_PATHCONV=1 taskkill /PID "$pid" /T /F >/dev/null 2>&1 || true
    else
        kill -TERM "$pid" 2>/dev/null || true
    fi
    if dashboard_wait_gone "$pid"; then
        DASHBOARD_WAS_RUNNING=true
    else
        warn "dashboard server (pid $pid) did not stop; run 'ctx-guard dashboard restart' to load the new files"
    fi
}

dashboard_log_file() {
    echo "$HOME/.claude/context-guard/dashboard.log"
}

dashboard_spawn_detached() {
    local log
    log=$(dashboard_log_file)
    mkdir -p "$(dirname "$log")"
    ( nohup "$@" </dev/null >>"$log" 2>&1 & )
}

dashboard_wait_answers() {
    local waited=0
    while [ "$waited" -lt 50 ]; do
        dashboard_listener_pid "$DASHBOARD_PORT" >/dev/null && return 0
        sleep 0.2
        waited=$((waited + 1))
    done
    return 1
}

dashboard_try_start() {
    local dir="$HOME/.claude/scripts/dashboard"
    if [ "$1" = compiled ]; then
        dashboard_spawn_detached "$HOME/.claude/scripts/bin/ctx-guard-dashboard" --dir "$dir" --port "$DASHBOARD_PORT"
    else
        dashboard_spawn_detached "${PYTHON:-python3}" "$dir/server.py" --port "$DASHBOARD_PORT"
    fi
    dashboard_wait_answers
}

dashboard_start_in_background() {
    if [ -x "$HOME/.claude/scripts/bin/ctx-guard-dashboard" ] && dashboard_try_start compiled; then
        ok "dashboard server: restarted with the new files"
    elif [ -f "$HOME/.claude/scripts/dashboard/server.py" ] && dashboard_try_start python; then
        ok "dashboard server: restarted with the new files"
    else
        warn "dashboard server: stopped the old copy; run 'ctx-guard dashboard start' to start the new one"
    fi
}

dashboard_finish_restart() {
    if $DASHBOARD_LEFT_STOPPED; then
        ok "dashboard server: left stopped, as you stopped it ('ctx-guard dashboard start' starts it)"
        return 0
    fi
    $DASHBOARD_WAS_RUNNING || return 0
    if [ "$1" = true ]; then
        ok "dashboard server: stopped the old copy; the tray app starts the new one"
    else
        dashboard_start_in_background
    fi
}
