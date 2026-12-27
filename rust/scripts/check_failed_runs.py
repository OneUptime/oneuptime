#!/usr/bin/env python3
"""Finds the jobs that go on past something that failed, and tell nobody but the log (#12930).

A scheduled job that goes through many things does not stop at the one that fails. How its run
ended is all that OneUptime Health and the master admins hear of it, so the run is told of each
failure: by `ou_runtime::job_failures::one_failed` where it is logged, or by the run's report
(`ctx.report`). A run that only logs it ends as one that went well, whatever it could not do.

This check reads the production Rust of both editions for the loops of a job: those in a function
that is handed what bounds a run (its deadline, its context, its report, or a question whether its
time is over). It fails on an error that such a loop logs and goes on after, unless what handles
the error

- leaves the function or hands the error on (`return`, `?`, `break Err`);
- tells the run (`one_failed(`, `report.`, `.fail(`);
- or is on the list below, with how else it is told, or why it is no failure of the run.

What waits for its next try because somebody else's system did not answer is no failure of the run:
its record says so, and it is no error to log.

Modes:
  (none)        Runs the check.
  --self-test   Runs the unit tests of this script first.

Needs Python 3.8 or later and no third-party packages.
"""

import argparse
import pathlib
import re
import sys
from typing import Dict, Iterable, List, NamedTuple, Sequence, Tuple

from check_rust_hygiene import (
    is_test_only_path,
    repo_root,
    split_prod_and_test_lines,
    strip_rust_comments_and_literals,
)

# The functions that go on past a failure otherwise, by how it is told or why it is none.
TOLD_OTHERWISE: Dict[str, Dict[str, Tuple[str, ...]]] = {
    "the failures are counted, and the run's report or its error says how many": {
        "ee/Rust/ou-ee/src/cloud_marketplace_usage.rs": ("rotate",),
        "rust/crates/ou-domain-core/src/cloud_cost_groups/job.rs": ("make_all",),
        "rust/crates/ou-domain-core/src/infra_jobs/auto_import.rs": ("sweep_held",),
        "rust/crates/ou-domain-core/src/infra_jobs/connection_reads/mod.rs": (
            "enqueue_due_connection_reads",
        ),
        "rust/crates/ou-monitor/src/incoming_email_sweep.rs": ("execute",),
        "rust/crates/ou-monitor/src/probe_behind.rs": ("write_late_work",),
        "rust/crates/ou-monitor/src/telemetry_monitor/extra_monitors.rs": (
            "evaluate_due_monitors",
        ),
        "rust/crates/ou-telemetry-jobs/src/deleted_projects.rs": ("look_for",),
        "rust/crates/ou-workers/src/executors/ai_agent_status.rs": ("walk_pass",),
        "rust/crates/ou-workers/src/executors/incidents.rs": ("purge_resolved_records",),
        "rust/crates/ou-workers/src/executors/monitor_status_timelines.rs": (
            "keep_current_state_consistent",
        ),
        "rust/crates/ou-workers/src/executors/stored_checks/screenshots.rs": (
            "run_stored_log_screenshots",
        ),
        "rust/crates/ou-workers/src/executors/stored_checks/trimming.rs": (
            "run_aged_stored_checks",
            "run_oversized_stored_checks",
        ),
        "rust/crates/ou-workers/src/executors/telemetry/pinned_sessions.rs": (
            "materialize_pinned_sessions",
            "reconcile_pinned_copies",
        ),
        "rust/crates/ou-workers/src/executors/telemetry/product_analytics_and_rum.rs": (
            "enforce_product_analytics_retention",
            "finish_sessions",
        ),
        "rust/crates/ou-workers/src/kubernetes_compliance.rs": ("refresh_due_clusters",),
    },
    "a parent that failed is counted for the report; where the run stopped is only a hint": {
        "rust/crates/ou-telemetry-jobs/src/container_databases/mod.rs": (
            "discover_container_databases",
        ),
    },
    "the domain says why it has no certificate, and OneUptime Health lists those of the server": {
        "rust/crates/ou-domain-core/src/custom_domain_certificates/domains.rs": (
            "check_order_status",
            "order_for_verified_domains_without_one",
        ),
    },
    "a queued job, which goes on with the rest; the sweep queues what it could not hand over": {
        "rust/crates/ou-domain-core/src/network_import/runner.rs": ("run_held",),
        "rust/crates/ou-domain-platform/src/data_security/integrations.rs": ("notify_owners",),
    },
    "a queued job; the page of the record says that nobody is told of what it finds": {
        "rust/crates/ou-domain-platform/src/data_observability/set_up_on_save.rs": ("execute",),
    },
    "a key kept with a secret this server no longer has works for nobody, and stays as it is": {
        "rust/crates/ou-workers/src/executors/ai_and_platform/presented_keys.rs": (
            "repair_target_lookup_hashes",
        ),
    },
}

SOURCES = ("rust/crates/*/src/**/*.rs", "ee/Rust/*/src/**/*.rs")

# What bounds a run, as a function is handed it.
BOUNDS = re.compile(
    r"\b(?:JobDeadline|WorkerJobContext|CronRunReport|SweepClock)\b|\bFn\(\)\s*->\s*bool\b"
)
FUNCTION = re.compile(r"\bfn\s+(\w+)")
LOOP = re.compile(r"\b(?:for\b[^;{]*?\bin\b|while\b|loop\b)")
# Where an error is handled: an arm of a match, an `if let`, or a closure that takes it.
HANDLED = re.compile(
    r"\bErr\((?:[^()]|\([^()]*\))*\)\s*(?:if\b[^{}=]*)?=>"
    r"|\bif\s+let\s+Err\([^()]*\)\s*="
    r"|\b(?:unwrap_or_else|inspect_err|or_else|map_err)\(\s*\|\w+\|"
)
LOGGED = re.compile(r"\b(?:error|warn)!\s*\(")
TOLD = re.compile(
    r"\breturn\b|\?\s*[;,)}]|\bbreak\s+(?:'\w+\s+)?Err\b|\bone_failed\(|\breport\.|\.fail\("
)
OPENING, CLOSING = "([{", ")]}"


class Swallowed(NamedTuple):
    """A failure that a loop of a job logs and goes on after."""

    path: str
    line: int
    function: str


def end_of(code: str, start: int) -> int:
    """Where the bracket at `start` closes."""
    depth = 0
    for at in range(start, len(code)):
        if code[at] in OPENING:
            depth += 1
        elif code[at] in CLOSING:
            depth -= 1
            if depth == 0:
                return at
    return len(code)


def handling_from(code: str, start: int, needs_block: bool) -> str:
    """What is done with the error handled at `start`: a block, or an expression up to its end."""
    depth = 0
    for at in range(start, len(code)):
        char = code[at]
        if char == "{" and depth == 0 and (needs_block or not code[start:at].strip()):
            return code[at : end_of(code, at) + 1]
        if char in OPENING:
            depth += 1
        elif char in CLOSING:
            depth -= 1
        if depth < 0 or (char == "," and depth == 0 and not needs_block):
            return code[start:at]
    return code[start:]


def functions_of(code: str) -> Iterable[Tuple[str, int, int]]:
    """Each function that is handed what bounds a run: its name, and where its body is."""
    for found in FUNCTION.finditer(code):
        opens = code.find("(", found.end())
        if opens < 0:
            continue
        closes = end_of(code, opens)
        body = re.compile(r"[;{]").search(code, closes)
        # The closure a generic function takes stands before its parameters or after them.
        if body and code[body.start()] == "{" and BOUNDS.search(code, found.end(), body.start()):
            yield found[1], body.start(), end_of(code, body.start())


def find_swallowed(source: str) -> List[Tuple[int, str]]:
    """The failures of `source` that a job's loop only logs: each its line and its function."""
    if not LOGGED.search(source) or not BOUNDS.search(source):
        return []
    prod, _ = split_prod_and_test_lines(source)
    numbers = [number for number, _ in prod]
    code = strip_rust_comments_and_literals("\n".join(line for _, line in prod))
    found = {}
    for name, opens, closes in functions_of(code):
        loops = []
        for loop in LOOP.finditer(code, opens, closes):
            block = code.find("{", loop.end())
            if 0 <= block < closes:
                loops.append((block, end_of(code, block)))
        for handled in HANDLED.finditer(code, opens, closes):
            if not any(start < handled.start() < end for start, end in loops):
                continue
            handling = handling_from(code, handled.end(), handled[0].startswith("if"))
            if LOGGED.search(handling) and not TOLD.search(handling):
                found[numbers[code.count("\n", 0, handled.start())]] = name
    return sorted(found.items())


def told_otherwise(path: str, function: str) -> bool:
    """Whether the list says how else the failures of `function` are told."""
    return any(function in places.get(path, ()) for places in TOLD_OTHERWISE.values())


def run_check(root: pathlib.Path) -> int:
    """Runs the check on `root`, and prints what it found."""
    swallowed: List[Swallowed] = []
    met = set()
    for pattern in SOURCES:
        for path in sorted(root.glob(pattern)):
            if is_test_only_path(path):
                continue
            name = path.relative_to(root).as_posix()
            for line, function in find_swallowed(path.read_text(encoding="utf-8")):
                if told_otherwise(name, function):
                    met.add((name, function))
                else:
                    swallowed.append(Swallowed(name, line, function))
    if swallowed:
        print("Jobs that go on past a failure and tell only the log:\n")
        for one in swallowed:
            print(f"  {one.path}:{one.line}: {one.function}")
        print(
            "\nTell the run where the error is logged: `one_failed(\"schedules\", &error)` of "
            "ou_runtime::job_failures. The run goes on, and ends as failed. How else a failure is "
            "told, or why it is none of the run's, goes in `TOLD_OTHERWISE` of "
            "rust/scripts/check_failed_runs.py."
        )
        return 1
    for places in TOLD_OTHERWISE.values():
        for path, functions in places.items():
            for function in functions:
                if (path, function) not in met:
                    print(f"note: {path}: {function} needs no place in TOLD_OTHERWISE any more.")
    print("OK: every job that goes on past a failure tells its run.")
    return 0


def run_self_test() -> int:
    """Runs the unit tests of this script."""
    job = "async fn sweep(pool: &PgPool, deadline: &JobDeadline) -> Result<u64, String> {\n%s\n}\n"
    loop = "    for id in ids {\n        match one(id).await {\n            Ok(()) => done += 1,\n%s\n        }\n    }\n    Ok(done)"
    arm = "            Err(error) => {\n                tracing::error!(%%id, \"not done: {error}\");%s\n            }"
    cases: List[Tuple[str, str, List[Tuple[int, str]]]] = [
        ("logged alone", job % (loop % (arm % "")), [(5, "sweep")]),
        ("told", job % (loop % (arm % "\n                one_failed(\"rows\", &error);")), []),
        ("reported", job % (loop % (arm % "\n                ctx.report.failed(error);")), []),
        ("handed on", job % (loop % (arm % "\n                return Err(error);")), []),
        ("counted alone", job % (loop % (arm % "\n                failed += 1;")), [(5, "sweep")]),
        (
            "an arm without a block",
            job % (loop % "            Err(error) => tracing::warn!(%id, \"not done: {error}\"),"),
            [(5, "sweep")],
        ),
        (
            "an if let",
            job % "    loop {\n        if let Err(error) = one({ 1 }).await {\n            tracing::error!(\"{error}\");\n        }\n    }",
            [(3, "sweep")],
        ),
        (
            "a closure",
            job % "    while more() {\n        one().unwrap_or_else(|error| {\n            tracing::error!(\"{error}\");\n            0\n        });\n    }",
            [(3, "sweep")],
        ),
        ("outside a loop", job % "    if let Err(error) = one().await {\n        tracing::error!(\"{error}\");\n    }", []),
        (
            "in a function that is no job's",
            "fn save(pool: &PgPool) {\n    for id in ids {\n        if let Err(error) = one(id) {\n            tracing::error!(\"{error}\");\n        }\n    }\n}\n",
            [],
        ),
        (
            "bounded by a question",
            "fn sweep<F>(is_over: F)\nwhere\n    F: Fn() -> bool,\n{\n    for id in ids {\n        if let Err(error) = one(id) {\n            tracing::error!(\"{error}\");\n        }\n    }\n}\n",
            [(6, "sweep")],
        ),
        ("in a comment or a text", job % "    // for id in ids { if let Err(e) = x { error!(\"\") } }\n    let _ = \"for x in y { if let Err(e) = z { error!() } }\";", []),
        ("in a test", "#[cfg(test)]\nmod tests {\n" + job % (loop % (arm % "")) + "}\n", []),
    ]
    wrong = [
        (name, found)
        for name, source, expected in cases
        if (found := find_swallowed(source)) != expected
    ]
    for name, found in wrong:
        print(f"self-test failed: {name}: found {found}")
    if not wrong:
        print(f"OK: {len(cases)} self-tests passed.")
    return 1 if wrong else 0


def main(argv: Sequence[str]) -> int:
    """Runs what `argv` asks for."""
    parser = argparse.ArgumentParser(description="Finds jobs that swallow a failure.")
    parser.add_argument("--self-test", action="store_true", help="run this script's tests first")
    arguments = parser.parse_args(argv)
    if arguments.self_test:
        failed = run_self_test()
        if failed:
            return failed
    return run_check(repo_root())


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
