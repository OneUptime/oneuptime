#!/bin/sh
#
# Waits until the Android device adb talks to has settled after its boot,
# before the on-device tests time anything on it (#11275).
#
#   sh scripts/wait-for-device-to-settle.sh
#
# An emulator goes on working for minutes after sys.boot_completed: it
# compiles apps, Google Play services sets itself up, packages and media are
# scanned. CI's on-device tests started the moment its Android 15 emulator
# was up, on its two cores, and cardsAreLookedForInTimeInLineWithTheText-
# OnAndroid, which takes 0.5 to 0.75 s on a settled emulator, took 3.2 to
# 7.9 s there: over its 5 s budget in 2 of 7 runs.
#
# Measured on an Android 15 google_apis x86_64 emulator started as CI
# starts it (two cores, no window, swiftshader, no snapshot): 97 to 100%
# busy for the first 70 s after sys.boot_completed, settled by this script
# 101 s after it, and 1 to 12% busy for the minute after that.
#
# Settled is measured, not slept: the share of the device's CPU time that
# was busy, from the first line of /proc/stat, over each window of
# SETTLE_WINDOW_SECONDS, until SETTLE_QUIET_WINDOWS windows in a row are at
# or under SETTLE_MOST_BUSY_PERCENT. Busy is all of the device's own time
# but idle: waiting on its disk and serving interrupts are its post-boot
# work too. Time the host kept from it (steal) counts for neither: no wait
# ends that. Each window's share is printed. A device that has not settled
# after SETTLE_MOST_WINDOWS windows is waited for no longer: a warning says
# so, and the tests run on it as they did before. ADB names the adb to ask,
# adb on the PATH by default.

set -u

adb="${ADB:-adb}"
window_seconds="${SETTLE_WINDOW_SECONDS:-5}"
quiet_windows_needed="${SETTLE_QUIET_WINDOWS:-3}"
most_busy_percent="${SETTLE_MOST_BUSY_PERCENT:-25}"
most_windows="${SETTLE_MOST_WINDOWS:-120}"

# The device's CPU time so far, in ticks: "<busy> <total>". Nothing, and a
# failure, when /proc/stat cannot be read.
cpu_times() {
    # An older adb ends each line with a carriage return.
    stat_line="$("$adb" shell cat /proc/stat 2>/dev/null | tr -d '\r' | head -n 1)"

    # cpu  user nice system idle iowait irq softirq steal [guest guest_nice]
    # shellcheck disable=SC2086 # Split into its fields on purpose.
    set -- $stat_line

    if [ "$#" -lt 9 ] || [ "$1" != "cpu" ]; then
        return 1
    fi

    shift

    for ticks in "$1" "$2" "$3" "$4" "$5" "$6" "$7" "$8"; do
        case "$ticks" in
            "" | *[!0-9]*)
                return 1
                ;;
        esac
    done

    # The device's own time: user (guest time is in it already), nice,
    # system, idle, iowait, irq and softirq - all but the host's steal.
    total=$(($1 + $2 + $3 + $4 + $5 + $6 + $7))
    echo "$((total - $4)) $total"
}

started=$(date +%s)

"$adb" wait-for-device

previous="$(cpu_times)" || previous=""
window=0
quiet=0

echo "Waiting for the device to settle: ${quiet_windows_needed} windows of ${window_seconds} s in a row at or under ${most_busy_percent}% busy, for ${most_windows} windows at most."

while [ "$window" -lt "$most_windows" ]; do
    sleep "$window_seconds"
    window=$((window + 1))
    current="$(cpu_times)" || current=""

    if [ -z "$previous" ] || [ -z "$current" ]; then
        quiet=0
        echo "Window ${window}: the device's CPU time could not be read."
        previous="$current"
        continue
    fi

    # shellcheck disable=SC2086 # Two "<busy> <total>" pairs, split on purpose.
    set -- $previous $current
    spent=$(($4 - $2))

    if [ "$spent" -le 0 ]; then
        quiet=0
        echo "Window ${window}: no CPU time passed on the device."
        previous="$current"
        continue
    fi

    busy_percent=$((100 * ($3 - $1) / spent))

    if [ "$busy_percent" -le "$most_busy_percent" ]; then
        quiet=$((quiet + 1))
    else
        quiet=0
    fi

    echo "Window ${window}: ${busy_percent}% busy (${quiet} of ${quiet_windows_needed} quiet in a row)."
    previous="$current"

    if [ "$quiet" -ge "$quiet_windows_needed" ]; then
        echo "The device settled ${window} windows, $(($(date +%s) - started)) s, after it was asked."
        exit 0
    fi
done

echo "::warning title=The device did not settle::In ${most_windows} windows of ${window_seconds} s it was never at or under ${most_busy_percent}% busy for ${quiet_windows_needed} in a row. The on-device tests run on it all the same, and a timing test may run over."
exit 0
