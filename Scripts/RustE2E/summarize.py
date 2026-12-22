"""Summarizes a Playwright JSON report per spec file and per folder.

Usage: python3 summarize.py <report.json> [<summary.md>]

A spec passes when every test in it passed (a flaky pass counts), fails
when any failed, and is skipped when every test was skipped. A failing
spec is shown with its first failing test's first error line. Each spec
and folder also counts its tests: passed, failed, and skipped or not run.
"""

import json
import re
import sys
from collections import OrderedDict

ANSI = re.compile(r"\x1b\[[0-9;]*m")


def first_line(text):
    for line in ANSI.sub("", text or "").splitlines():
        line = line.strip()
        if line:
            return line[:240]
    return ""


def walk(suite, out):
    for spec in suite.get("specs", []):
        for test in spec.get("tests", []):
            results = test.get("results", [])
            error = ""
            for result in results:
                for err in result.get("errors", []) or []:
                    error = error or first_line(err.get("message", ""))
                if not error and result.get("error"):
                    error = first_line(result["error"].get("message", ""))
            out.append(
                {
                    "file": spec.get("file") or suite.get("file"),
                    "title": spec.get("title"),
                    "project": test.get("projectName"),
                    "status": test.get("status"),
                    "error": error,
                }
            )
    for child in suite.get("suites", []):
        walk(child, out)


def main():
    report = json.load(open(sys.argv[1]))
    tests = []
    for suite in report.get("suites", []):
        walk(suite, tests)
    specs = OrderedDict()
    for test in sorted(tests, key=lambda t: t["file"] or ""):
        specs.setdefault(test["file"], []).append(test)
    rows = []
    for file, file_tests in specs.items():
        statuses = [t["status"] for t in file_tests]
        tally = {
            "passed": sum(1 for s in statuses if s in ("expected", "flaky")),
            "failed": sum(1 for s in statuses if s == "unexpected"),
            "skipped": sum(1 for s in statuses if s == "skipped"),
        }
        if any(s == "unexpected" for s in statuses):
            verdict = "fail"
        elif all(s == "skipped" for s in statuses):
            verdict = "skipped"
        else:
            verdict = "pass"
        failing = next((t for t in file_tests if t["status"] == "unexpected"), None)
        reason = ""
        if failing:
            reason = "%s: %s" % (failing["title"], failing["error"] or "(no message)")
        rows.append((file, verdict, tally, reason))
    keys = ("pass", "fail", "skipped", "passed", "failed", "notrun")
    folders = OrderedDict()
    for file, verdict, tally, _ in rows:
        folder = file.split("/")[0] if "/" in file else "."
        counts = folders.setdefault(folder, dict.fromkeys(keys, 0))
        counts[verdict] += 1
        counts["passed"] += tally["passed"]
        counts["failed"] += tally["failed"]
        counts["notrun"] += tally["skipped"]
    lines = ["# Rust app E2E: %d spec files" % len(rows), ""]
    lines.append(
        "| Folder | Specs passed | Specs failed | Specs skipped "
        "| Tests passed | Tests failed | Tests skipped or not run |"
    )
    lines.append("|---|---|---|---|---|---|---|")
    totals = dict.fromkeys(keys, 0)
    for folder, counts in folders.items():
        lines.append("| %s | %d | %d | %d | %d | %d | %d |" % ((folder,) + tuple(counts[k] for k in keys)))
        for key in keys:
            totals[key] += counts[key]
    lines.append("| **all** | %d | %d | %d | %d | %d | %d |" % tuple(totals[k] for k in keys))
    lines.append("")
    lines.append("| Spec | Result | Tests passed/failed/skipped | First failure |")
    lines.append("|---|---|---|---|")
    for file, verdict, tally, reason in rows:
        lines.append(
            "| %s | %s | %d/%d/%d | %s |"
            % (file, verdict, tally["passed"], tally["failed"], tally["skipped"], reason.replace("|", "\\|"))
        )
    text = "\n".join(lines) + "\n"
    if len(sys.argv) > 2:
        open(sys.argv[2], "w").write(text)
    sys.stdout.write(text)


if __name__ == "__main__":
    main()
