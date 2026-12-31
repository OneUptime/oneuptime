#!/usr/bin/env python3
"""Holds what OneUptime's Rust server answers to the read permissions of a table's columns (#18110).

Some columns are for fewer people than the table they belong to: a Viewer may read that a command
ran on a Runner, and not what it ran. A record read as the caller keeps to that by itself. A
statement in the code reads as the server, so an answer made of it has to ask for the column's own
permission: the table's says too little.

This check takes the columns that some readers of their table may not read from the schema
(`rust/schema-ir/`), finds the statements of production Rust code that hand one
out, and fails for a place that `READ_AS_THE_SERVER` does not name with why nobody is told more
than they may read.

It leaves out the columns that nobody may read, which are the server's own, the tables of
`READ_TO_DECIDE` and `COLUMNS_LEFT_OUT`. It reads SQL alone: what the record service reads as the
server it does not see.

Modes:
  (none)        Checks the `src` of every crate in `rust/`, and in `ee/Rust/` where it is there.
  --list        Prints every place that hands such a column out, and who may not read it.
  --self-test   Runs unit tests for this script's scanner.

Needs Python 3.8 or later and zero third-party packages.
"""

import argparse
import gzip
import json
import pathlib
import re
import sys
from typing import Dict, FrozenSet, List, NamedTuple, Sequence, Set, Tuple

from check_rust_hygiene import (
    is_test_only_path,
    repo_root,
    split_prod_and_test_lines,
    strip_rust_comments_and_literals,
)

SCHEMA = "rust/schema-ir"

# Tables whose settings the server reads all over to decide something: whether a product is on,
# what a plan holds, whether somebody is blocked.
READ_TO_DECIDE: FrozenSet[str] = frozenset({"Project", "Reseller", "User"})

# Two columns of a table whose others are checked: what a monitor status counts as. Most statements
# decide with it what is down. The others answer it beside a monitor, a device or a site, and
# whoever may read one of those reads both columns through it (`canReadOnRelationQuery`).
COLUMNS_LEFT_OUT: FrozenSet[str] = frozenset(
    {"MonitorStatus.isOfflineState", "MonitorStatus.isOperationalState"}
)

# Where a statement hands out a column that some readers of its table may not read, by why nobody
# is told more than they may read. `Table.*` stands for every such column of the table.
READ_AS_THE_SERVER: Dict[str, Dict[str, Tuple[str, ...]]] = {
    "the answer leaves it out for who may not read it": {
        "rust/crates/ou-domain-core/src/network_inventory/ai_logs_insights.rs": (
            "RunnerJob.payload",
            "RunnerJob.script",
        ),
        "rust/crates/ou-domain-incidents/src/pg/incidents/who_told_ai.rs": (
            "RunnerJob.payload",
            "RunnerJob.script",
        ),
        "rust/crates/ou-domain-incidents/src/setup_health/facts/senders_fleet.rs": (
            "Probe.reportedVersion",
            "ProjectCallSMSConfig.sendingHealth",
            "ProjectSMTPConfig.sendingHealth",
        ),
    },
    "the route lets in only who may read it": {
        "rust/crates/ou-domain-platform/src/dashboards_integrations/workspaces/video_call.rs": (
            "VideoCallConnection.*",
        ),
        "rust/crates/ou-domain-platform/src/data_security/telemetry/occurrences.rs": (
            "DataStoreFinding.sampleRecords",
        ),
    },
    "the route lets in only who may change it, and shows where it goes before it is turned on": {
        "rust/crates/ou-domain-core/src/network_inventory/openstack_notices.rs": (
            "OpenStackProjectNotice.webhookUrl",
        ),
    },
    "it is of the person who asks: what they had run just now, how far their own set-up is": {
        # A subscriber's own, asked for with the link they were sent; else it is only sent to.
        "rust/crates/ou-domain-platform/src/pg_subscribers.rs": (
            "StatusPageSubscriber.subscriberWebhook",
        ),
        "rust/crates/ou-domain-core/src/network_inventory/ai_access.rs": ("RunnerJob.output",),
        "rust/crates/ou-domain-core/src/projects/companion.rs": (
            "TeamMember.invitationAcceptedAt",
        ),
    },
    "it signs in, asks or sends with it, and answers nobody with it": {
        "rust/crates/ou-workers/src/executors/status_page_subscribers/delivery.rs": (
            "StatusPageSubscriber.subscriberWebhook",
        ),
        "ee/Rust/ou-ee/src/pg_scim.rs": ("ProjectSCIM.*", "StatusPageSCIM.*"),
        "rust/crates/ou-ai/src/code_fix/ci_repair.rs": ("CodeRepository.*",),
        "rust/crates/ou-ai/src/code_fix/fix_production/verifier.rs": ("CodeRepository.*",),
        "rust/crates/ou-ai/src/code_fix/fix_production/verifier/after_verdict.rs": (
            "CodeRepository.*",
        ),
        "rust/crates/ou-ai/src/code_fix/lessons/capture.rs": ("CodeRepository.*",),
        "rust/crates/ou-ai/src/code_fix/pull_request_sync.rs": ("CodeRepository.*",),
        "rust/crates/ou-ai/src/code_task/external_watch/register.rs": ("CodeRepository.*",),
        "rust/crates/ou-ai/src/code_task/revert.rs": ("CodeRepository.*",),
        "rust/crates/ou-ai/src/code_task/round_two.rs": ("CodeRepository.*",),
        "rust/crates/ou-ai/src/code_task/writes.rs": ("CodeRepository.*",),
        "rust/crates/ou-ai/src/insight_scan/deploy_regression_responder/respond.rs": (
            "CodeRepository.*",
        ),
        "rust/crates/ou-ai/src/investigation.rs": ("LlmProvider.apiKey",),
        "rust/crates/ou-ai/src/production_review/runner.rs": ("CodeRepository.*",),
        "rust/crates/ou-ai/src/store/pipelines_pg/remediation_and_code_fix.rs": (
            "AIAgent.key",
            "CodeRepository.*",
            "Runner.key",
        ),
        "rust/crates/ou-auth/src/sso_hooks.rs": ("ProjectSSO.*",),
        "rust/crates/ou-domain-core/src/github/code_host_webhooks.rs": ("CodeRepository.*",),
        "rust/crates/ou-domain-core/src/pg_store/github_app.rs": ("CodeRepository.*",),
        "rust/crates/ou-domain-core/src/pg_store/settings.rs": ("CodeRepository.*",),
        "rust/crates/ou-domain-platform/src/data_security/linked_fixes.rs": ("CodeRepository.*",),
        "rust/crates/ou-domain-platform/src/security_case_pull_request_follower.rs": (
            "CodeRepository.*",
        ),
        "rust/crates/ou-domain-platform/src/security_playbook_ai_fix.rs": ("CodeRepository.*",),
        "rust/crates/ou-domain-security/src/playbook/automate.rs": ("Workflow.webhookSecretKey",),
        "rust/crates/ou-ingest/src/pg_key_store.rs": ("IoTDeviceCredential.secretKey",),
        "rust/crates/ou-monitor/src/incoming_jobs.rs": ("Monitor.incomingRequestSecretKey",),
        "rust/crates/ou-monitor/src/monitor_keys.rs": (
            "Monitor.incomingEmailCustomLocalPart",
            "Monitor.incomingEmailSecretKey",
            "Workflow.incomingEmailSecretKey",
        ),
        "rust/crates/ou-monitor/src/probe_store.rs": ("Probe.key",),
        "rust/crates/ou-notifications/src/project_telephony.rs": (
            "ProjectCallSMSConfig.twilioAuthToken",
        ),
        "rust/crates/ou-notifications/src/video_calls/hooks.rs": ("VideoCallConnection.*",),
        "rust/crates/ou-notifications/src/video_calls/token_store.rs": ("VideoCallConnection.*",),
        "rust/crates/ou-runbook/src/pg_store/in_cluster_runners.rs": ("Runner.key",),
        "rust/crates/ou-setup/src/global_runner.rs": ("Runner.key",),
        "rust/crates/ou-setup/src/llm_provider.rs": ("LlmProvider.apiKey",),
    },
    "the Runner, the AI agent or the probe that does the work is handed it": {
        "rust/crates/ou-ai/src/agent_command.rs": ("RunnerJob.output",),
        "rust/crates/ou-ai/src/external_mcp/store.rs": ("RunnerJob.output",),
        "rust/crates/ou-ingest/src/probe_work/mod.rs": ("NetworkDeviceDiscoveryScan.*",),
        "rust/crates/ou-ingest/src/probe_work/network_devices.rs": ("NetworkDevice.*",),
        "rust/crates/ou-ingest/src/probe_work/snmp_trap_users.rs": ("NetworkDevice.*",),
        "rust/crates/ou-monitor/src/network_device_hydration.rs": (
            "NetworkDevice.*",
            "NetworkSnmpCredentialProfile.*",
        ),
        "rust/crates/ou-runbook/src/governance.rs": ("RunnerJob.*",),
        "rust/crates/ou-runbook/src/pg_store/runners_and_jobs.rs": ("Runner.key", "RunnerJob.*"),
    },
    "it decides or reckons by it, or keeps it, and what it tells does not hold it": {
        "rust/crates/ou-model-hooks/src/resource_defaults/subscriber_contacts.rs": (
            "StatusPageSubscriber.subscriberWebhook",
        ),
        "ee/Rust/ou-ee/src/cloud_marketplace_usage.rs": ("TelemetryUsageBilling.totalCostInUSD",),
        "ee/Rust/ou-ee/src/pg_billing/store_core.rs": (
            "BillingInvoice.downloadableLink",
            "BillingPaymentMethod.*",
        ),
        "ee/Rust/ou-ee/src/pg_billing/store_metered/spend_alerts.rs": (
            "TelemetryUsageBilling.totalCostInUSD",
        ),
        "ee/Rust/ou-ee/src/pg_billing/store_metered/telemetry_usage.rs": (
            "TelemetryUsageBilling.totalCostInUSD",
        ),
        "ee/Rust/ou-ee/src/pg_billing/store_metered/unanswered_reports.rs": (
            "TelemetryUsageBilling.totalCostInUSD",
        ),
        "rust/crates/ou-ai/src/auto_remediation/agent_job.rs": ("RunnerJob.payload",),
        "rust/crates/ou-ai/src/code_task/runner.rs": ("CodeRepository.mintedTokenRefusedAt",),
        "rust/crates/ou-ai/src/code_task/runners.rs": ("CodeRepository.mintedTokenRefusedAt",),
        "rust/crates/ou-domain-core/src/cloud_reads/ai_change_attribution.rs": (
            "RunnerJob.payload",
        ),
        "rust/crates/ou-domain-incidents/src/live_ai.rs": ("CodeRepository.*",),
        "rust/crates/ou-domain-incidents/src/pg/oncall/execution_logs.rs": (
            "OnCallDutyPolicyExecutionLogTimeline.overridedByUserId",
        ),
        "rust/crates/ou-domain-platform/src/data_security/telemetry/leak_fix.rs": (
            "DataStoreFinding.sampleRecords",
            "TelemetrySourceMap.contentHash",
        ),
        "rust/crates/ou-domain-platform/src/data_security/telemetry/scrub_proof/planner.rs": (
            "DataStoreFinding.sampleRecords",
        ),
        "rust/crates/ou-domain-platform/src/security_telemetry_scan/probes.rs": (
            "NetworkDeviceDiscoveryScan.snmpConfigs",
            "Probe.*",
        ),
        "rust/crates/ou-ingest/src/dsym.rs": ("TelemetryDsym.symbols",),
        "rust/crates/ou-ingest/src/source_maps.rs": ("TelemetrySourceMap.*",),
        "rust/crates/ou-monitor/src/network_device_walk.rs": ("NetworkDevice.lastWalkLog",),
        "rust/crates/ou-notifications/src/project_telephony.rs": (
            "ProjectCallSMSConfig.sendingHealth",
        ),
        "rust/crates/ou-setup/src/migrations_pre17/postgres_keys_and_links.rs": (
            "NetworkDevice.snmpV3Auth",
        ),
        "rust/crates/ou-setup/src/migrations_pre17/postgres_platform.rs": (
            "TeamMember.invitationAcceptedAt",
        ),
        "rust/crates/ou-telemetry/src/apple_symbolication.rs": ("TelemetryDsym.symbols",),
        "rust/crates/ou-telemetry/src/source_maps.rs": ("TelemetrySourceMap.contentHash",),
        "rust/crates/ou-workers/src/executors/code_fix_queue.rs": (
            "CodeRepository.mintedTokenRefusedAt",
        ),
        "rust/crates/ou-workers/src/executors/monitors/probe_status.rs": ("Probe.reportedVersion",),
        "rust/crates/ou-workers/src/executors/probe_major_release.rs": ("Probe.*",),
    },
    "it is told on purpose, by the record that keeps it for its readers": {
        "rust/crates/ou-domain-incidents/src/policy_runs/run_message/reading.rs": (
            "OnCallDutyPolicyExecutionLogTimeline.overridedByUserId",
        ),
        "rust/crates/ou-telemetry/src/change_detection/own_changes.rs": ("RunnerJob.*",),
    },
    "only roles that make something with a probe, and read none, may not read it": {
        "rust/crates/ou-admin/src/admin_health_routes/fleet_and_versions.rs": ("Probe.*",),
        "rust/crates/ou-admin/src/admin_self_monitoring.rs": ("Probe.*",),
        "rust/crates/ou-admin/src/global_probe_release.rs": ("Probe.*",),
        "rust/crates/ou-ai/src/toolbox/pg_tools.rs": ("Probe.probeVersion",),
        "rust/crates/ou-ai/src/toolbox/pg_viewer_reads.rs": ("Probe.probeVersion",),
        "rust/crates/ou-domain-core/src/pg_store/monitors/helpers.rs": (
            "Probe.reportedVersion",
            "Probe.snmpTrapReceiver",
        ),
        "rust/crates/ou-domain-platform/src/security_protected_addresses/checker.rs": (
            "Probe.egressIpAddress",
            "Probe.interfaceIpAddresses",
        ),
    },
}

# A table a statement names, and what it calls it.
NAMED_TABLE_RE = re.compile(
    r"\b(?:FROM|JOIN|USING|INTO|UPDATE)\s+(?:LATERAL\s+)?(?:ONLY\s+)?\"(\w+)\""
    r"(?:\s+(?:AS\s+)?([a-z_]\w*))?",
    re.IGNORECASE,
)
SQL_WORDS: FrozenSet[str] = frozenset(
    "and as cross for from full group having inner join left limit not offset on or order "
    "returning right select set tablesample then union using values when where".split()
)
QUALIFIED_COLUMN_RE = re.compile(r"\b([a-z_]\w*)\.\"(\w+)\"", re.IGNORECASE)
BARE_COLUMN_RE = re.compile(r"(?<![\w.\"])\"(\w+)\"")
# What ends one part of a statement and starts the next.
SQL_PART_RE = re.compile(
    r"'(?:[^']|'')*'|\b(?:SELECT|FROM|WHERE|JOIN|ON|GROUP|ORDER|HAVING|LIMIT|RETURNING|SET|VALUES"
    r"|INSERT|UPDATE|DELETE|USING|UNION|INTO)\b|[()]",
    re.IGNORECASE,
)
# A list of columns kept in a constant, for the statements of its file.
COLUMN_LIST_RE = re.compile(
    r"[\s,\\]*(?:\w+\.)?\"\w+\"(?:::\w+)?(?:[\s,\\]+(?:\w+\.)?\"\w+\"(?:::\w+)?)*[\s,\\]*"
)


class Schema(NamedTuple):
    """The tables, and who may read a table and not a column of it, by `Table.column`."""

    tables: Set[str]
    narrow: Dict[str, List[str]]


def read_schema(path: pathlib.Path) -> Schema:
    if path.is_dir():
        pg_dir = path / "postgres"
        models = [
            json.loads(model_file.read_text(encoding="utf-8"))
            for model_file in sorted(pg_dir.glob("*.json"))
        ]
    else:
        with gzip.open(path, "rt", encoding="utf-8") as file:
            models = json.load(file)["postgresModels"]
    narrow: Dict[str, List[str]] = {}
    for model in models:
        table = model["tableName"]
        if table in READ_TO_DECIDE:
            continue
        readers = set((model.get("tableAccessControl") or {}).get("read") or [])
        for column in model["columns"] + model["relations"]:
            name = column.get("name") or column.get("propertyName")
            read_by = set((column.get("accessControl") or {}).get("read") or [])
            column_of_table = "{}.{}".format(table, name)
            if read_by and readers - read_by and column_of_table not in COLUMNS_LEFT_OUT:
                narrow[column_of_table] = sorted(readers - read_by)
    return Schema({model["tableName"] for model in models}, narrow)


def answered_parts(sql: str) -> List[Tuple[int, int]]:
    """The parts of a statement whose columns come out of it: a select list, and what a write
    returns."""
    parts: List[Tuple[int, int]] = []
    inside = [False]
    since = 0
    for match in SQL_PART_RE.finditer(sql):
        word = match.group(0).upper()
        if word.startswith("'"):
            continue
        if inside[-1]:
            parts.append((since, match.start()))
        since = match.end()
        if word == "(":
            inside.append(inside[-1])
        elif word == ")":
            if len(inside) > 1:
                inside.pop()
        else:
            inside[-1] = word in ("SELECT", "RETURNING")
    if inside[-1]:
        parts.append((since, len(sql)))
    return parts


def columns_handed_out(sql: str, schema: Schema) -> List[Tuple[int, str]]:
    """Where in a statement it hands out a column that some readers of its table may not read."""
    called: Dict[str, Set[str]] = {}
    for table, alias in NAMED_TABLE_RE.findall(sql):
        if table not in schema.tables:
            continue
        called.setdefault(table, set()).add(table)
        if alias and alias.lower() not in SQL_WORDS:
            called.setdefault(alias, set()).add(table)
    parts = answered_parts(sql)
    named = {table for tables in called.values() for table in tables}
    candidates = [
        (match.start(), called.get(match.group(1), set()), match.group(2))
        for match in QUALIFIED_COLUMN_RE.finditer(sql)
    ] + [
        (match.start(), named, match.group(1))
        for match in BARE_COLUMN_RE.finditer(sql)
        if match.group(1) not in schema.tables
    ]
    return sorted(
        (at, "{}.{}".format(table, column))
        for at, tables, column in candidates
        if any(start <= at < end for start, end in parts)
        for table in tables
        if "{}.{}".format(table, column) in schema.narrow
    )


def find_narrow_columns(source: str, schema: Schema) -> List[Tuple[int, str]]:
    """The lines of production code whose SQL hands out such a column, with the column."""
    strings: List[str] = []
    code = strip_rust_comments_and_literals(source, strings)
    tests = {line for line, _ in split_prod_and_test_lines(source)[1]}
    found: Set[Tuple[int, str]] = set()
    named: Set[str] = set()
    lists: List[Tuple[int, str]] = []
    for match, literal in zip(re.finditer('""', code), strings):
        line = code.count("\n", 0, match.start()) + 1
        if line in tests:
            continue
        # A quote written `\"` is one character longer than in SQL, never a line.
        sql = literal.replace('\\"', '"')
        tables = {table for table, _ in NAMED_TABLE_RE.findall(sql)}
        if tables:
            named |= tables
            for at, column in columns_handed_out(sql, schema):
                found.add((line + sql.count("\n", 0, at), column))
        elif COLUMN_LIST_RE.fullmatch(sql):
            lists.append((line, sql))
    for line, sql in lists:
        for match in BARE_COLUMN_RE.finditer(re.sub(r"\b\w+\.(?=\")", " ", sql)):
            for table in named:
                column = "{}.{}".format(table, match.group(1))
                if column in schema.narrow:
                    found.add((line + sql.count("\n", 0, match.start()), column))
    return sorted(found)


def is_named(column: str, names: Set[str]) -> bool:
    return column in names or column.split(".")[0] + ".*" in names


def places(root: pathlib.Path, schema: Schema) -> Dict[str, List[Tuple[int, str]]]:
    columns: Dict[str, List[str]] = {}
    for column in schema.narrow:
        table, name = column.split(".")
        columns.setdefault(table, []).append('"{}"'.format(name))
    by_file: Dict[str, List[Tuple[int, str]]] = {}
    for base in (root / "rust" / "crates", root / "rust" / "bins", root / "ee" / "Rust"):
        for src_dir in sorted(base.glob("*/src")):
            for rs_file in sorted(src_dir.rglob("*.rs")):
                if is_test_only_path(rs_file):
                    continue
                source = rs_file.read_text(encoding="utf-8", errors="replace")
                # Most files name none of these columns beside its table: they need no closer look.
                text = source.replace('\\"', '"')
                named = {table for table, _ in NAMED_TABLE_RE.findall(text)}
                if not any(name in text for table in named for name in columns.get(table, ())):
                    continue
                found = find_narrow_columns(source, schema)
                if found:
                    by_file[rs_file.relative_to(root).as_posix()] = found
    return by_file


def check(root: pathlib.Path, show_all: bool) -> int:
    schema = read_schema(root / SCHEMA)
    allowed: Dict[str, Set[str]] = {}
    for files in READ_AS_THE_SERVER.values():
        for rel, columns in files.items():
            allowed.setdefault(rel, set()).update(columns)

    by_file = places(root, schema)
    violations: List[str] = []
    count = 0
    for rel, found in by_file.items():
        for line, column in found:
            count += 1
            text = "  {}:{}: {}, not for {}".format(
                rel, line, column, ", ".join(schema.narrow[column])
            )
            if show_all:
                print(text)
            if not is_named(column, allowed.get(rel, set())):
                violations.append(text)

    if violations:
        print(
            "FAIL: a statement reads, as the server, a column that some readers of its table may "
            "not read:",
            file=sys.stderr,
        )
        print("\n".join(violations), file=sys.stderr)
        print(
            "An answer made of it leaves the column out for them: ask `ou_db_pg::may_read_columns` "
            "for the column, or read the record as the caller. Then name the file in "
            "`READ_AS_THE_SERVER` of rust/scripts/check_narrow_columns.py, with why nobody is told "
            "more than they may read.",
            file=sys.stderr,
        )
        return 1
    print(
        "ok  {} places in {} files read a column that some readers of its table may not read, "
        "each named with why.".format(count, len(by_file))
    )
    return 0


def run_self_test() -> int:
    schema = Schema(
        {"RunnerJob", "Runner", "Alert"},
        {"RunnerJob.script": ["Viewer"], "RunnerJob.output": ["Viewer"], "Runner.key": ["Viewer"]},
    )
    cases: Sequence[Tuple[str, str, List[Tuple[int, str]]]] = [
        (
            "a select list",
            'let a = 1;\nsqlx::query(\n    r#"SELECT "_id",\n        "script" '
            'FROM "RunnerJob""#,\n);\n',
            [(4, "RunnerJob.script")],
        ),
        (
            "a table by another name, beside one that has no such column",
            'let sql = r#"SELECT a."script", j."script" FROM "Alert" a '
            'JOIN "RunnerJob" j ON true"#;\n',
            [(1, "RunnerJob.script")],
        ),
        (
            "what is only asked for",
            'let sql = r#"SELECT "_id" FROM "RunnerJob" WHERE "script" <> \'\' '
            'ORDER BY "output""#;\n',
            [],
        ),
        (
            "what a write returns, and not what it sets",
            'let sql = r#"UPDATE "RunnerJob" SET "output" = $1 RETURNING "script""#;\n',
            [(1, "RunnerJob.script")],
        ),
        (
            "a part of a value, and a query in a query",
            'let sql = r#"SELECT jsonb_build_object(\'script\', j."script"), '
            '(SELECT r."key" FROM "Runner" r WHERE r."_id" = j."runnerId") FROM "RunnerJob" j"#;\n',
            [(1, "Runner.key"), (1, "RunnerJob.script")],
        ),
        (
            "a string with escaped quotes",
            'let sql = "SELECT \\"output\\" \\\n    FROM \\"RunnerJob\\"";\n',
            [(1, "RunnerJob.output")],
        ),
        (
            "a list of columns in a constant",
            'const COLUMNS: &str = r#""_id",\n    "script""#;\n'
            'let sql = format!(r#"SELECT {COLUMNS} FROM "RunnerJob""#);\n',
            [(2, "RunnerJob.script")],
        ),
        (
            "a list of columns of a table that has no such column",
            'const COLUMNS: &str = r#""_id", "script""#;\nlet sql = r#"SELECT 1 FROM "Alert""#;\n',
            [],
        ),
        (
            "a comment and a test",
            '// r#"SELECT "script" FROM "RunnerJob""#\n#[cfg(test)]\nmod tests {\n'
            '    const SQL: &str = r#"SELECT "script" FROM "RunnerJob""#;\n}\n',
            [],
        ),
    ]
    for name, source, expected in cases:
        found = find_narrow_columns(source, schema)
        if found != expected:
            print(
                "FAIL self-test {!r}: expected {}, got {}".format(name, expected, found),
                file=sys.stderr,
            )
            return 1
    if not is_named("Runner.key", {"Runner.*"}) or is_named("RunnerJob.output", {"Runner.*"}):
        print("FAIL self-test: which columns a name stands for", file=sys.stderr)
        return 1
    print("ok  {} self-tests passed.".format(len(cases) + 1))
    return 0


def main(argv: Sequence[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--list", action="store_true", help="Print every place, named or not.")
    parser.add_argument("--self-test", action="store_true", help="Run the scanner's unit tests.")
    args = parser.parse_args(argv)
    if args.self_test:
        rc = run_self_test()
        if rc != 0:
            return rc
    return check(repo_root(), args.list)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
