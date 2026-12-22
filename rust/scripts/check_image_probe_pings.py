#!/usr/bin/env python3
"""The oneuptime image's probe pings a Ping monitor rather than checking it over TCP port 80.

Starts the image (rust/Dockerfile.oneuptime) as a probe, against a stand-in for OneUptime's
probe ingest on this machine, and waits, for at most four minutes, for:

  - a heartbeat saying the probe pings, in the Node probe's fields: icmpCapable true,
    icmpError null and icmpFallbackActive false;
  - then the result of a Ping monitor of the container's own non-loopback bridge IP (an
    RFC-1918 address permitted with PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true, whereas
    loopback 127.0.0.1 is always refused by the probe's SSRF guard since #16106), which the
    stand-in hands out only after that heartbeat, when the probe has decided whether it
    pings: online, and without the pingFallback that a check over TCP port 80 carries.

Usage: check_image_probe_pings.py IMAGE [DOCKER_RUN_FLAG ...]

The flags after the image go to `docker run`, to run the probe as a platform does: with
unprivileged ICMP sockets shut, or without any capability. Needs Docker and Python 3.8 or
later. The container is removed afterwards, and its log printed when the check fails.
"""

import gzip
import json
import secrets
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# The probe's first heartbeat comes a minute after it starts.
WAIT_SECONDS = 240

EMPTY_LIST = {"data": [], "count": 0, "skip": 0, "limit": 50}

def ping_monitor_for(target_ip):
    return {
        "_id": {"_type": "ObjectID", "value": "ping-monitor"},
        "projectId": {"_type": "ObjectID", "value": "ping-project"},
        "monitorType": "Ping",
        "monitorSteps": {
            "value": {
                "monitorStepsInstanceArray": [
                    {
                        "value": {
                            "id": "ping-step",
                            "monitorDestination": {"_type": "IP", "value": target_ip},
                        }
                    }
                ]
            }
        },
    }

PINGS = {"icmpCapable": True, "icmpError": None, "icmpFallbackActive": False}


class StandIn:
    """What the probe told OneUptime's stand-in, and whether it was handed the monitor."""

    def __init__(self):
        self.lock = threading.Lock()
        self.diagnostics = []
        self.results = []
        self.monitor_handed_out = False
        self.target_ip = None

    def set_target_ip(self, target_ip):
        with self.lock:
            self.target_ip = target_ip

    def answer(self, path, payload):
        with self.lock:
            if path == "/probe-ingest/alive":
                # The check-in at start has none: each heartbeat after it has them.
                if "diagnostics" in payload:
                    self.diagnostics.append(payload["diagnostics"])
                return {"status": "ok"}
            if path == "/probe-ingest/monitor/list":
                if self.diagnostics and self.target_ip and not self.monitor_handed_out:
                    self.monitor_handed_out = True
                    return {**EMPTY_LIST, "data": [ping_monitor_for(self.target_ip)], "count": 1}
                return EMPTY_LIST
            if path == "/probe-ingest/monitor-test/list":
                return EMPTY_LIST
            if path == "/probe-ingest/probe/response/ingest-batch":
                self.results.extend(payload.get("probeMonitorResponses") or [])
            return {}

    def seen(self):
        with self.lock:
            return list(self.diagnostics), list(self.results)


def handler_for(stand_in):
    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            if self.headers.get("Content-Encoding") == "gzip":
                body = gzip.decompress(body)
            try:
                payload = json.loads(body or b"{}")
            except ValueError:
                payload = {}
            answer = json.dumps(stand_in.answer(self.path, payload)).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(answer)))
            self.end_headers()
            self.wfile.write(answer)

        def log_message(self, *args):
            pass

    return Handler


def docker(*args):
    return subprocess.run(["docker", *args], capture_output=True, text=True, timeout=120)


def is_running(name):
    state = docker("inspect", "--format", "{{.State.Running}}", name)
    return state.stdout.strip() == "true"


def wait_for_result(stand_in, name):
    """Waits for a monitor result, as long as the probe runs: what it said, and why not."""
    deadline = time.monotonic() + WAIT_SECONDS
    while time.monotonic() < deadline:
        diagnostics, results = stand_in.seen()
        if results:
            return diagnostics, results, None
        if not is_running(name):
            return diagnostics, results, "the probe stopped"
        time.sleep(1)
    diagnostics, results = stand_in.seen()
    return diagnostics, results, f"no result came within {WAIT_SECONDS} seconds"


def container_ip(name):
    res = docker(
        "inspect",
        "--format",
        "{{range .NetworkSettings.Networks}}{{if .IPAddress}}{{.IPAddress}} {{end}}{{end}}",
        name,
    )
    ips = res.stdout.split()
    return ips[0] if ips else None


def problems_with(diagnostics, results, target_ip):
    problems = []
    if not diagnostics:
        problems.append("no heartbeat said whether the probe pings")
    else:
        said = {field: diagnostics[0].get(field, "(missing)") for field in PINGS}
        if said != PINGS:
            problems.append(f"its heartbeat says {json.dumps(said)}, not {json.dumps(PINGS)}")
    for result in results:
        if "pingFallback" in result:
            problems.append(
                "the Ping monitor was checked over TCP port 80, not pinged: "
                + json.dumps(result["pingFallback"])
            )
        if result.get("isOnline") is not True:
            problems.append(
                f"the Ping monitor of {target_ip} is not online: "
                + json.dumps(result.get("failureCause"))
            )
    return problems


def main(argv):
    if len(argv) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    image, run_flags = argv[1], argv[2:]

    stand_in = StandIn()
    server = ThreadingHTTPServer(("0.0.0.0", 0), handler_for(stand_in))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    name = f"oneuptime-probe-pings-{secrets.token_hex(4)}"
    started = docker(
        "run",
        "-d",
        "--name",
        name,
        "--add-host",
        "host.docker.internal:host-gateway",
        "-e",
        "APP_ROLE=probe",
        "-e",
        f"ONEUPTIME_URL=http://host.docker.internal:{server.server_address[1]}",
        "-e",
        "PROBE_ID=probe-pings-check",
        "-e",
        f"PROBE_KEY={secrets.token_hex(16)}",
        "-e",
        "PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true",
        "-e",
        "PROBE_SNMP_TRAP_RECEIVER_ENABLED=false",
        "-e",
        "PROBE_SYSLOG_RECEIVER_ENABLED=false",
        "-e",
        "PROBE_NETFLOW_RECEIVER_ENABLED=false",
        *run_flags,
        image,
    )
    if started.returncode != 0:
        server.shutdown()
        print(f"The probe did not start: {started.stderr.strip()}", file=sys.stderr)
        return 1
    try:
        target_ip = container_ip(name)
        if not target_ip:
            logs = docker("logs", name)
            print(
                f"The probe in {image} has no non-loopback bridge IP to ping.\n"
                f"Its log:\n{logs.stdout}{logs.stderr}",
                file=sys.stderr,
            )
            return 1
        stand_in.set_target_ip(target_ip)
        diagnostics, results, why_not = wait_for_result(stand_in, name)
        logs = docker("logs", name)
    finally:
        docker("rm", "-f", "-v", name)
        server.shutdown()

    problems = problems_with(diagnostics, results, target_ip)
    if why_not:
        problems.append(why_not)
    flags = " ".join(run_flags) or "(none)"
    if problems:
        print(f"The probe in {image}, run with {flags}:", file=sys.stderr)
        for problem in problems:
            print(f"  - {problem}", file=sys.stderr)
        print(f"Its log:\n{logs.stdout}{logs.stderr}", file=sys.stderr)
        return 1
    took = results[0].get("responseTimeInMs")
    print(f"The probe in {image}, run with {flags}, pings: {target_ip} answered in {took} ms.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
