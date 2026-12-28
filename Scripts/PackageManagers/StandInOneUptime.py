#!/usr/bin/env python3
"""A stand-in OneUptime for the infrastructure agent's service tests.

    StandInOneUptime.py serve --port <port> --requests <file>
            [--watch-process <name>]
        Answers every request 200 with `{}`, as OneUptime answers a secret
        key it accepts and a report it takes, and appends each request to
        <file> as a line of JSON: method, path, the agent version header and
        the body (gunzipped, as the agent sends its reports). With
        --watch-process it asks for that process, as OneUptime does when a
        monitor watches it.

    StandInOneUptime.py check-report --requests <file> --secret-key <key>
            [--agent-version <version>] [--after <count>] [--process <json>]
        Exits 0 when one of the requests after the first <count> is a report
        for <key> - from <version>, when given - whose values the host's
        readers filled in: its host name, CPU cores, total memory and at
        least one disk. Otherwise it prints why the latest report does not
        do, or that none came, and exits 1.
        With --process, the report must also describe that process, of which
        <json> has some of the report's own fields, and give `/` the size and
        the usage this system gives it. The report is then printed.

    StandInOneUptime.py count --requests <file>
        Prints how many requests there are so far.

TestServiceLifecycle.sh runs it on Linux and macOS (Scripts/PackageManagers/README.md).
"""

import argparse
import gzip
import http.server
import json
import os
import sys
import time

INGEST_PATH = "/server-monitor/response/ingest/"


def serve(port, requests_file, watch_process):
    answer = {"watchedProcesses": {"names": [watch_process]}} if watch_process else {}

    class Handler(http.server.BaseHTTPRequestHandler):
        def _answer(self):
            length = int(self.headers.get("Content-Length") or 0)
            body = self.rfile.read(length) if length else b""
            if self.headers.get("Content-Encoding", "").lower() == "gzip":
                body = gzip.decompress(body)
            with open(requests_file, "a", encoding="utf-8") as out:
                out.write(
                    json.dumps(
                        {
                            "method": self.command,
                            "path": self.path,
                            "agentVersion": self.headers.get(
                                "X-OneUptime-Agent-Version", ""
                            ),
                            "body": body.decode("utf-8", "replace"),
                        }
                    )
                    + "\n"
                )
            payload = json.dumps(answer).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        do_GET = _answer
        do_POST = _answer

        def log_message(self, *_args):
            pass

    http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()


def read_requests(requests_file):
    if not os.path.exists(requests_file):
        return []
    with open(requests_file, encoding="utf-8") as lines:
        return [json.loads(line) for line in lines if line.strip()]


def why_not_a_full_report(request, secret_key, agent_version):
    """None when `request` is a full report, else what is missing."""
    if request["method"] != "POST" or request["path"] != INGEST_PATH + secret_key:
        return "not a report"
    try:
        report = json.loads(request["body"])["serverMonitorResponse"]
    except (ValueError, KeyError, TypeError) as err:
        return f"a report OneUptime cannot read ({err!r}): {request['body'][:300]}"
    if agent_version and request["agentVersion"] != agent_version:
        return f"a report from agent version {request['agentVersion']!r}, not {agent_version!r}"
    if report.get("agentVersion") != request["agentVersion"]:
        return f"a report whose agentVersion {report.get('agentVersion')!r} is not its header's"
    metrics = report.get("basicInfrastructureMetrics") or {}
    missing = []
    if not report.get("hostname") or report.get("hostname") == "unknown":
        missing.append(f"hostname ({report.get('hostname')!r})")
    if not (metrics.get("cpuMetrics") or {}).get("cores"):
        missing.append("CPU cores")
    if not (metrics.get("memoryMetrics") or {}).get("total"):
        missing.append("total memory")
    if not metrics.get("diskMetrics"):
        missing.append("disks")
    if missing:
        return "a report without " + ", ".join(missing) + ": " + json.dumps(report)[:2000]
    return None


def why_not_like_this_system(report, process):
    """None when `report` describes `process` and the disk of `/` as they are."""
    listed = report.get("processes") or []
    found = [one for one in listed if one.get("pid") == process["pid"]]
    if not found:
        return f"a report without process {process['pid']}, among {len(listed)}"
    wrong = [name for name, value in process.items() if found[0].get(name) != value]
    if wrong:
        return f"a report with another {', '.join(wrong)}: {found[0]}, not {process}"
    # A minute ago at the most: its start is right, and in milliseconds of UTC.
    age = time.time() - found[0].get("createTimeMs", 0) / 1000
    if not 0 <= age < 600:
        return f"a report in which the process started {age} seconds ago: {found[0]}"

    disks = report["basicInfrastructureMetrics"]["diskMetrics"]
    disk = next((one for one in disks if one.get("diskPath") == "/"), None)
    if disk is None:
        return f"a report without the disk of /: {disks}"
    system = os.statvfs("/")
    size = system.f_blocks * system.f_frsize
    used = system.f_blocks - system.f_bfree
    percent = 100 * used / (used + system.f_bavail)
    if disk["total"] != size or abs(disk["percentUsed"] - percent) > 2:
        return f"a report with another usage of /: {disk}, not {size} bytes, {percent} percent used"

    cpu = report["basicInfrastructureMetrics"]["cpuMetrics"]
    shares = sum(value for name, value in cpu.items() if name.startswith("time"))
    if abs(shares - 100) > 1:
        return f"a report whose shares of the processors' time are {shares} percent: {cpu}"
    return None


def show(report):
    """Prints the report, with a line for each process."""
    processes = report.get("processes") or []
    print(json.dumps({**report, "processes": len(processes)}, indent=2, ensure_ascii=False))
    for process in processes:
        print(json.dumps(process, ensure_ascii=False))


def check_report(requests_file, secret_key, agent_version, after, process):
    reasons = []
    for request in read_requests(requests_file)[after:]:
        reason = why_not_a_full_report(request, secret_key, agent_version)
        if reason is None and process:
            report = json.loads(request["body"])["serverMonitorResponse"]
            reason = why_not_like_this_system(report, process)
        if reason is None:
            report = json.loads(request["body"])["serverMonitorResponse"]
            if process:
                show(report)
            print(
                f"report from {report['hostname']} (agent {request['agentVersion']}): "
                f"{report['basicInfrastructureMetrics']['cpuMetrics']['cores']} cores, "
                f"{report['basicInfrastructureMetrics']['memoryMetrics']['total']} bytes of memory, "
                f"{len(report['basicInfrastructureMetrics']['diskMetrics'])} disks"
            )
            return 0
        if reason != "not a report":
            reasons.append(reason)
    print(reasons[-1] if reasons else "no report yet")
    return 1


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    serve_args = commands.add_parser("serve")
    serve_args.add_argument("--port", type=int, required=True)
    serve_args.add_argument("--requests", required=True)
    serve_args.add_argument("--watch-process", default="")
    check_args = commands.add_parser("check-report")
    check_args.add_argument("--requests", required=True)
    check_args.add_argument("--secret-key", required=True)
    check_args.add_argument("--agent-version", default="")
    check_args.add_argument("--after", type=int, default=0)
    check_args.add_argument("--process", type=json.loads, default=None)
    count_args = commands.add_parser("count")
    count_args.add_argument("--requests", required=True)
    args = parser.parse_args()

    if args.command == "serve":
        serve(args.port, args.requests, args.watch_process)
        return 0
    if args.command == "count":
        print(len(read_requests(args.requests)))
        return 0
    return check_report(
        args.requests, args.secret_key, args.agent_version, args.after, args.process
    )


if __name__ == "__main__":
    sys.exit(main())
