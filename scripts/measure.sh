#!/usr/bin/env bash
#
# measure.sh - repeatable resource benchmark for the kramaviz binary.
#
# Usage:
#   scripts/measure.sh                # build release, measure binary size + max RSS of `--list`
#   scripts/measure.sh --dist         # same, but build the `dist` profile and measure target/dist/kramaviz
#   scripts/measure.sh --live [SECS]   # additionally run the TUI in tmux for SECS seconds (default 6)
#                                     # and sample RSS/threads from /proc
#   scripts/measure.sh --tone FILE     # wav to play during --live (default: no tone)
#   scripts/measure.sh --live 10 --tone tone.wav
#
# Examples:
#   scripts/measure.sh
#   scripts/measure.sh --dist
#   scripts/measure.sh --live 8 --tone /tmp/tone.wav
#
# Requirements: bash, cargo, /usr/bin/time (optional, for RSS), tmux + aplay (only for --live).
#
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

PROFILE="release"
BIN="target/release/kramaviz"
CARGO_ARGS=(build --release -p kramaviz)
LIVE=0
LIVE_SECS=6
TONE=""

while [ $# -gt 0 ]; do
    case "$1" in
        --dist)
            PROFILE="dist"
            BIN="target/dist/kramaviz"
            CARGO_ARGS=(build --profile dist -p kramaviz)
            ;;
        --live)
            LIVE=1
            if [ $# -ge 2 ] && [[ "$2" =~ ^[0-9]+$ ]]; then
                LIVE_SECS="$2"
                shift
            fi
            ;;
        --tone)
            if [ $# -lt 2 ]; then
                echo "--tone requires a wav file path" >&2
                exit 2
            fi
            TONE="$2"
            shift
            ;;
        -h|--help)
            sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "unknown option: $1 (try --help)" >&2
            exit 2
            ;;
    esac
    shift
done

echo "==> building kramaviz ($PROFILE)"
cargo "${CARGO_ARGS[@]}"

if [ ! -x "$BIN" ]; then
    # fall back to whatever cargo actually produced
    alt="target/$PROFILE/kramaviz"
    if [ -x "$alt" ]; then
        BIN="$alt"
    else
        echo "error: binary not found at $BIN" >&2
        exit 1
    fi
fi

echo
echo "==> binary: $BIN"
ls -l "$BIN"
if command -v size >/dev/null 2>&1; then
    size "$BIN" || true
fi

echo
echo "==> max RSS: $BIN --list"

max_rss=""
if command -v /usr/bin/time >/dev/null 2>&1 && [ -x /usr/bin/time ]; then
    tmp="$(mktemp)"
    # /usr/bin/time -v writes its report to stderr; keep the program's own stderr too.
    /usr/bin/time -v "$BIN" --list >/dev/null 2>"$tmp" || true
    max_rss="$(grep -i 'Maximum resident set size' "$tmp" | sed 's/.*: *//' || true)"
    if [ -z "$max_rss" ]; then
        echo "warning: could not parse 'Maximum resident set size' from /usr/bin/time output" >&2
        sed -n '1,40p' "$tmp" >&2 || true
    fi
    rm -f "$tmp"
else
    echo "warning: /usr/bin/time not found; falling back to /proc sampling" >&2
    if [ -r /proc/self/status ]; then
        "$BIN" --list >/dev/null 2>&1 &
        pid=$!
        peak=0
        while kill -0 "$pid" 2>/dev/null; do
            if [ -r "/proc/$pid/status" ]; then
                hwm="$(awk '/^VmHWM:/ {print $2}' "/proc/$pid/status" 2>/dev/null || true)"
                [ -n "$hwm" ] && [ "$hwm" -gt "$peak" ] 2>/dev/null && peak="$hwm"
            fi
        done
        wait "$pid" || true
        if [ "$peak" -gt 0 ]; then
            max_rss="$peak"
        else
            echo "error: process finished too quickly to sample VmHWM" >&2
        fi
    else
        echo "error: /proc is unavailable; cannot measure RSS" >&2
    fi
fi

if [ -n "$max_rss" ]; then
    echo "max RSS: ${max_rss} kB"
fi

# ---- live TUI sampling -------------------------------------------------------
if [ "$LIVE" -eq 1 ]; then
    echo
    echo "==> live: $BIN in tmux for ${LIVE_SECS}s"
    if ! command -v tmux >/dev/null 2>&1; then
        echo "skip: tmux not found"
    elif [ -n "$TONE" ] && ! command -v aplay >/dev/null 2>&1; then
        echo "skip: aplay not found (needed for --tone)"
    elif [ -n "$TONE" ] && [ ! -r "$TONE" ]; then
        echo "skip: tone file not readable: $TONE"
    else
        sess="kramaviz-measure-$$"
        tmux new-session -d -s "$sess" -x 120 -y 40 "$BIN" || {
            echo "skip: could not start tmux session"
            LIVE=0
        }
        if [ "$LIVE" -eq 1 ]; then
            pid="$(tmux list-panes -t "$sess" -F '#{pane_pid}' 2>/dev/null | head -n1 || true)"
            if [ -z "$pid" ]; then
                echo "skip: could not get pid from tmux"
            else
                if [ -n "$TONE" ]; then
                    aplay -q "$TONE" >/dev/null 2>&1 &
                    tone_pid=$!
                fi
                max_rss_live=0
                max_hwm_live=0
                max_threads=0
                i=0
                while [ "$i" -lt "$LIVE_SECS" ]; do
                    sleep 1
                    i=$((i + 1))
                    st="/proc/$pid/status"
                    [ -r "$st" ] || break
                    rss="$(awk '/^VmRSS:/ {print $2}' "$st" 2>/dev/null || echo 0)"
                    hwm="$(awk '/^VmHWM:/ {print $2}' "$st" 2>/dev/null || echo 0)"
                    thr="$(awk '/^Threads:/ {print $2}' "$st" 2>/dev/null || echo 0)"
                    rss="${rss:-0}"; hwm="${hwm:-0}"; thr="${thr:-0}"
                    [ "$rss" -gt "$max_rss_live" ] && max_rss_live="$rss"
                    [ "$hwm" -gt "$max_hwm_live" ] && max_hwm_live="$hwm"
                    [ "$thr" -gt "$max_threads" ] && max_threads="$thr"
                    printf '  t=%2ds  VmRSS=%7s kB  VmHWM=%7s kB  Threads=%s\n' \
                        "$i" "$rss" "$hwm" "$thr"
                done
                [ -n "${tone_pid:-}" ] && kill "$tone_pid" 2>/dev/null || true
                echo "live max: VmRSS=${max_rss_live} kB  VmHWM=${max_hwm_live} kB  Threads=${max_threads}"
            fi
            tmux send-keys -t "$sess" q 2>/dev/null || true
            sleep 0.5
            tmux kill-session -t "$sess" 2>/dev/null || true
        fi
    fi
fi
