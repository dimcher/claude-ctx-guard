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

dashboard_listener_pid() {
    command -v lsof >/dev/null 2>&1 || return 1
    lsof -nP "-iTCP:$1" -sTCP:LISTEN -t 2>/dev/null | head -n 1
}

dashboard_process_cwd() {
    command -v lsof >/dev/null 2>&1 || return 0
    lsof -a -p "$1" -d cwd -Fn 2>/dev/null | sed -n 's/^n//p' | head -n 1
}

dashboard_word_is_compiled() {
    case "$1" in
        ctx-guard-dashboard | */ctx-guard-dashboard) return 0 ;;
        *) return 1 ;;
    esac
}

dashboard_word_is_python() {
    case "$1" in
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
    command=$(ps -p "$pid" -o command= 2>/dev/null) || return 1
    dashboard_pid_is_ours "$pid" "$command" || return 1
    echo "$pid"
}

dashboard_wait_gone() {
    local waited=0
    while [ "$waited" -lt 50 ]; do
        kill -0 "$1" 2>/dev/null || return 0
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
    kill -TERM "$pid" 2>/dev/null || true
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
