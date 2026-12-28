#!/usr/bin/env bash
#
# The infrastructure agent as a system service, with the docs' commands
# (packages/App/FeatureSet/Docs/Content/en/monitor/server-monitor.md), on
# Linux (systemd) and macOS (launchd), reporting to a stand-in OneUptime on
# 127.0.0.1 (StandInOneUptime.py). The "Infrastructure Agent Service Test"
# workflow runs it on ubuntu-latest and macos-latest (#14469).
#
# It checks that:
#   - `configure` saves the configuration and installs the service, which
#     does not run until `start`;
#   - `start` runs it, `status` says "Service is running", and the agent
#     sends reports its readers filled in (host name, CPU cores, memory,
#     disks) after verifying its secret key;
#   - the report describes a program this test starts, whose name and folder
#     have blanks, and the disk of `/` as the system does; it is printed;
#   - `logs` shows the agent's own log lines, and the commands' results;
#   - `stop` stops it, and it stays stopped (launchd restarts a job that is
#     only `launchctl stop`ped);
#   - `restart` runs a new process, which reports again;
#   - `uninstall` removes the service and the configuration, and stops it.
#
# Usage: sudo TestServiceLifecycle.sh <agent binary> [<log directory>]
#   Run it as root, on a machine without the agent.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
AGENT_BINARY="${1:?usage: TestServiceLifecycle.sh <agent binary> [<log directory>]}"
LOG_DIRECTORY="${2:-/tmp/agent-service-test}"

PROGRAM=/usr/local/bin/oneuptime-infrastructure-agent
SERVICE=oneuptime-infrastructure-agent
CONFIG_FILE=/etc/oneuptime-infrastructure-agent/config.json
PORT=8087
SECRET_KEY=service-lifecycle-test
REQUESTS="$LOG_DIRECTORY/requests.jsonl"

case "$(uname -s)" in
Linux) SERVICE_FILE="/etc/systemd/system/$SERVICE.service" ;;
Darwin) SERVICE_FILE="/Library/LaunchDaemons/$SERVICE.plist" ;;
*)
	echo "::error::TestServiceLifecycle.sh runs on Linux and macOS, not $(uname -s)." >&2
	exit 1
	;;
esac

fail() {
	echo "::error::$*"
	exit 1
}

[ "$(id -u)" = 0 ] || fail "Run TestServiceLifecycle.sh as root."
[ ! -e "$SERVICE_FILE" ] || fail "$SERVICE_FILE exists before the test starts."
[ ! -e "$CONFIG_FILE" ] || fail "$CONFIG_FILE exists before the test starts."

mkdir -p "$LOG_DIRECTORY"
: >"$REQUESTS"
mkdir -p "$(dirname "$PROGRAM")"
install -m 0755 "$AGENT_BINARY" "$PROGRAM"

# A program with three threads that runs as another user and waits.
WATCHED_NAME="Acme Order Export Worker"
WATCHED_PROGRAM="$LOG_DIRECTORY/Acme Tools/$WATCHED_NAME"
mkdir -p "$(dirname "$WATCHED_PROGRAM")"
cc -pthread -o "$WATCHED_PROGRAM" -x c - <<'EOF_PROGRAM'
#include <pthread.h>
#include <pwd.h>
#include <unistd.h>

static void *wait_forever(void *nothing) {
	for (;;)
		pause();
	return nothing;
}

int main(void) {
	const struct passwd *user = getpwnam("nobody");
	pthread_t threads[2];
	if (!user || setgid(user->pw_gid) || setuid(user->pw_uid))
		return 1;
	for (int i = 0; i < 2; i++)
		if (pthread_create(&threads[i], NULL, wait_forever, NULL))
			return 1;
	wait_forever(NULL);
	return 0;
}
EOF_PROGRAM
"$WATCHED_PROGRAM" --queue "nightly orders" &
WATCHED_PID=$!

python3 "$SCRIPT_DIR/StandInOneUptime.py" serve --port "$PORT" --requests "$REQUESTS" \
	--watch-process "$WATCHED_NAME" &
SERVER_PID=$!
cleanup() {
	kill "$SERVER_PID" "$WATCHED_PID" 2>/dev/null || true
}
trap cleanup EXIT

for _ in $(seq 1 30); do
	if curl -fsS "http://127.0.0.1:$PORT/" >/dev/null 2>&1; then
		break
	fi
	sleep 1
done
curl -fsS "http://127.0.0.1:$PORT/" >/dev/null || fail "The stand-in OneUptime did not answer on port $PORT."

# The agent's process, or nothing when it does not run.
service_pid() {
	local pid=""
	if [ "$(uname -s)" = Linux ]; then
		pid="$(systemctl show --property MainPID --value "$SERVICE" 2>/dev/null || true)"
		if [ "$pid" = 0 ]; then
			pid=""
		fi
	else
		pid="$(launchctl list "$SERVICE" 2>/dev/null | sed -n 's/.*"PID" = \([0-9][0-9]*\);.*/\1/p' || true)"
	fi
	echo "$pid"
}

expect_status() {
	local expected="$1" when="$2" printed
	printed="$("$PROGRAM" status 2>&1 || true)"
	[ "$printed" = "$expected" ] || fail "$when, status printed '$printed', not '$expected'."
}

wait_status() {
	local expected="$1" when="$2" printed=""
	for _ in $(seq 1 60); do
		printed="$("$PROGRAM" status 2>&1 || true)"
		if [ "$printed" = "$expected" ]; then
			return 0
		fi
		sleep 1
	done
	fail "$when, status printed '$printed', not '$expected', for a minute."
}

request_count() {
	python3 "$SCRIPT_DIR/StandInOneUptime.py" count --requests "$REQUESTS"
}

# A report the host's readers filled in, among the requests after the first
# $1, that passes the other checks named behind. The agent waits up to 10
# seconds before its first report.
wait_report() {
	local after="$1" when="$2" last=""
	shift 2
	for _ in $(seq 1 90); do
		if last="$(python3 "$SCRIPT_DIR/StandInOneUptime.py" check-report --requests "$REQUESTS" \
			--secret-key "$SECRET_KEY" --after "$after" "$@")"; then
			echo "$when: $last"
			return 0
		fi
		sleep 1
	done
	fail "$when, no report came in 90 seconds: $last"
}

echo "--- configure"
"$PROGRAM" configure --secret-key="$SECRET_KEY" --oneuptime-url="http://127.0.0.1:$PORT"
[ -f "$CONFIG_FILE" ] || fail "configure did not save $CONFIG_FILE."
[ -f "$SERVICE_FILE" ] || fail "configure did not install $SERVICE_FILE."
grep -q "$PROGRAM" "$SERVICE_FILE" || fail "$SERVICE_FILE does not run $PROGRAM: $(cat "$SERVICE_FILE")"
sleep 3
[ -z "$(service_pid)" ] || fail "The agent runs after configure, before start."
expect_status "Service is stopped" "After configure"

echo "--- start"
"$PROGRAM" start
wait_status "Service is running" "After start"
first_pid="$(service_pid)"
[ -n "$first_pid" ] || fail "status says the agent runs, but the service manager has no process for it."
wait_report 0 "After start"
grep -q "^GET /server-monitor/secret-key/verify/$SECRET_KEY" <(python3 -c '
import json, sys
for line in open(sys.argv[1]):
    request = json.loads(line)
    print(request["method"], request["path"])
' "$REQUESTS") || fail "The agent reported without verifying its secret key."

echo "--- what the report says"
wait_report 0 "The report" --process "{
	\"pid\": $WATCHED_PID,
	\"name\": \"$WATCHED_NAME\",
	\"command\": \"$WATCHED_PROGRAM --queue nightly orders\",
	\"username\": \"nobody\",
	\"threads\": 3
}"

echo "--- logs"
logs="$("$PROGRAM" logs -n 200)"
for line in "starting oneuptime-agent" "Metrics successfully pushed to OneUptime server" "start: "; do
	grep -qF "$line" <<<"$logs" || fail "logs does not show '$line':
$logs"
done

echo "--- stop"
"$PROGRAM" stop
wait_status "Service is stopped" "After stop"
sleep 15
[ -z "$(service_pid)" ] || fail "The agent runs again 15 seconds after stop."
expect_status "Service is stopped" "15 seconds after stop"
count_after_stop="$(request_count)"

echo "--- start, then restart"
"$PROGRAM" start
wait_status "Service is running" "After start again"
wait_report "$count_after_stop" "After start again"
before_restart="$(service_pid)"
count_before_restart="$(request_count)"
"$PROGRAM" restart
wait_status "Service is running" "After restart"
after_restart="$(service_pid)"
[ -n "$after_restart" ] && [ "$after_restart" != "$before_restart" ] ||
	fail "restart did not run a new process (before: $before_restart, after: $after_restart)."
wait_report "$count_before_restart" "After restart"

echo "--- uninstall"
"$PROGRAM" uninstall
[ ! -e "$SERVICE_FILE" ] || fail "uninstall left $SERVICE_FILE."
[ ! -e "$CONFIG_FILE" ] || fail "uninstall left $CONFIG_FILE."
sleep 3
[ -z "$(service_pid)" ] || fail "The agent still runs after uninstall."
if "$PROGRAM" status >/dev/null 2>&1; then
	fail "status succeeds after uninstall: $("$PROGRAM" status 2>&1)"
fi

echo "PASS: on $(uname -s), the agent's service installs, starts, reports, logs, stops, restarts and uninstalls with the docs' commands."
