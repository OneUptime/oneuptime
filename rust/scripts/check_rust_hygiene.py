#!/usr/bin/env python3
"""Guard checks that keep OneUptime's Rust workspaces free of suppressed dead code,
unused Cargo dependencies, unreachable `pub` regressions, and oversized modules (#14410).

Modes:
  --check-dead-code       (default when no mode flag is passed)
                          Fails if any production Rust file under `rust/crates/*/src`,
                          `rust/bins/*/src`, or `ee/Rust/*/src` (when `ee/` is present)
                          suppresses `dead_code` with `#[allow(...dead_code...)]`,
                          `#![allow(...dead_code...)]`, or
                          `#[cfg_attr(..., allow(...dead_code...))]`.
  --check-unused-deps     Fails if any crate in `rust/` or `ee/Rust/` (when present)
                          declares an unused dependency in `[dependencies]`,
                          `[dev-dependencies]`, `[build-dependencies]`, or
                          `[target.'...'.*dependencies]`, declares a test-only crate
                          in `[dependencies]` instead of `[dev-dependencies]`, or
                          leaves an orphaned `[workspace.dependencies]` entry.
  --check-unreachable-pub Runs `cargo clippy --lib --no-deps -p <crate>... -- -D warnings
                          -D unreachable-pub` across every clean library crate in
                          `rust/Cargo.toml` (all workspace library crates outside
                          `UNREACHABLE_PUB_BASELINE`), reusing the job's `RUSTFLAGS`
                          dependency cache.
  --check-file-sizes      Reports hand-written production Rust files exceeding 2,000
                          production lines (excluding `#[cfg(test)]` modules) or
                          production functions exceeding 300 lines (matching
                          `rust/clippy.toml` and `ee/Rust/clippy.toml`).
  --check-without-valkey  Fails if production Rust code takes Valkey itself where it is not
                          named in `VALKEY_ITSELF`: a server without one, as most installs
                          on one machine are, would do nothing there. Fails too for a kind of
                          cache key that `cache_keys.txt` does not name: nobody has said what
                          becomes of it when the cache starts empty.
  --check-text-cuts       Fails if production Rust code cuts a text where a character may not end:
                          at a number of bytes after asking only how long the text is
                          (`name.len() >= 5 && is_psql(&name[..5])`), or at a place found in its
                          copy in lower or upper case, whose letters may take more bytes. With a
                          name in another script the work at hand would end there.
  --check-job-error-causes
                          Fails if production Rust code turns an error into
                          `HandlerError::Failed(err.to_string())` (or formats an error into
                          `HandlerError::Failed(format!(...))`), dropping its `source()` chain
                          instead of calling `HandlerError::caused_by` or
                          `HandlerError::failed_because`.
  --check-nul-sanitization
                          Fails if production Rust code replaces or strips NUL (`\0`) bytes
                          outside `rust/crates/ou-wire/src/stored_json.rs` instead of using
                          `ou_wire::storable_text`, `ou_wire::storable_json`, `ou_wire::strip_nul`,
                          or `ou_db_pg::{StorableText, StorableJson}` (#21751).
  --self-test             Runs unit tests for this script's scanners.

Needs Python 3.8 or later and zero third-party packages.
"""

import argparse
import os
import pathlib
import re
import subprocess
import sys
import tempfile
from typing import Dict, FrozenSet, List, NamedTuple, Optional, Sequence, Set, Tuple

try:
    import tomllib  # type: ignore[import-not-found]
except ModuleNotFoundError:  # Python < 3.11
    tomllib = None  # type: ignore[assignment]

# Library crates excluded from `-D unreachable-pub`. All workspace crates are
# clean as of #14410, so this baseline is empty and every crate is enforced.
UNREACHABLE_PUB_BASELINE: FrozenSet[str] = frozenset()

# Crates whose Rust library identifier differs from `dep_name.replace("-", "_")`.
CRATE_IDENT_ALIASES: Dict[str, Tuple[str, ...]] = {
    "md-5": ("md5",),
    "sha-1": ("sha1",),
    "sha-2": ("sha2",),
}

# Explicit allowlist for dependencies genuinely needed without a direct Rust
# path/use reference (e.g. linker/allocator crates or feature-unification-only
# crates). Keep this list as close to empty as possible.
IMPLICIT_DEPENDENCY_ALLOWLIST: FrozenSet[Tuple[str, str]] = frozenset(
    {
        # Switches a feature on in the version of socket2 that fred uses.
        ("ou-cache", "fred-socket2"),
        # Switches OpenSSL on for the clients of its tests, as the server's have it.
        ("hyper-tls", "native-tls"),
    }
)

# Hand-written static data tables intentionally larger than MAX_PROD_FILE_LINES
# (documented in file headers per #14410).
STATIC_DATA_FILE_ALLOWLIST: FrozenSet[str] = frozenset(
    {
        "rust/crates/ou-domain-platform/src/data_security/exposure/breach_law_table.rs",
    }
)

MAX_PROD_FILE_LINES = 2000
MAX_PROD_FN_LINES = 300

# Where production code takes Valkey itself, and how often, by why a server without one misses
# nothing by it. Everything else takes the server's cache, which is Valkey where there is one and
# the process's own where there is none: `Datastores::app_cache()` and its neighbours, or
# `ExecutorDeps::cache` in a job.
VALKEY_ITSELF: Dict[str, Dict[str, int]] = {
    "shows, checks or measures Valkey, or reads what an older server left there": {
        "ee/Rust/ou-ee/src/instance_health.rs": 1,
        "ee/Rust/ou-ee/src/pg_governance/store_and_export.rs": 1,
        "rust/crates/ou-admin/src/admin_health_routes/fleet_and_versions.rs": 1,
        "rust/crates/ou-admin/src/fleet_processes.rs": 1,
        "rust/crates/ou-admin/src/health_findings/checks.rs": 1,
        "rust/crates/ou-admin/src/health_findings/evaluate.rs": 1,
        "rust/crates/ou-admin/src/instance_capacity_read.rs": 1,
        "rust/crates/ou-admin/src/support_bundle_probes.rs": 1,
        "rust/crates/ou-admin/src/support_bundle_probes/logs_and_queues.rs": 2,
        "rust/crates/ou-app/src/health.rs": 1,
        "rust/crates/ou-app/src/receiving.rs": 1,
        "rust/crates/ou-app/src/workers.rs": 1,
        "rust/crates/ou-domain-core/src/state/mod.rs": 1,
        "rust/crates/ou-domain-incidents/src/state/mod.rs": 3,
        "rust/crates/ou-domain-platform/src/state/mod.rs": 1,
        "rust/crates/ou-workers/src/bullmq_cutover.rs": 2,
        "rust/crates/ou-workers/src/consumers/record_created_follow_up.rs": 2,
        "rust/crates/ou-workers/src/consumers/telemetry.rs": 5,
        "rust/crates/ou-workers/src/executors/finding_alerts.rs": 1,
        "rust/crates/ou-workers/src/executors/health_record.rs": 1,
        "rust/crates/ou-workers/src/executors/instance_capacity/readers.rs": 1,
        "rust/crates/ou-workers/src/self_heartbeat.rs": 1,
    },
    "hands it on to the metric catalog, whose fence is the memo of the process without it": {
        "rust/crates/ou-app/src/database/mod.rs": 1,
        "rust/crates/ou-app/src/features/runbook_and_jobs.rs": 1,
        "rust/crates/ou-app/src/platform.rs": 1,
        "rust/crates/ou-app/src/probes.rs": 1,
        "rust/crates/ou-app/src/workers.rs": 2,
        "rust/crates/ou-domain-core/src/telemetry_ingestion_budget_metrics.rs": 1,
        "rust/crates/ou-domain-platform/src/data_observability/owed_metrics.rs": 1,
        "rust/crates/ou-domain-platform/src/data_observability/store_scanner.rs": 1,
        "rust/crates/ou-domain-platform/src/data_observability/table_usage_jobs.rs": 1,
        "rust/crates/ou-domain-platform/src/slo_metrics.rs": 1,
        "rust/crates/ou-telemetry-jobs/src/measurement_backfill.rs": 1,
        "rust/crates/ou-telemetry-jobs/src/rum/replay_budget_metrics.rs": 1,
        "rust/crates/ou-telemetry-jobs/src/telemetry_usage/usage_metrics.rs": 1,
        "rust/crates/ou-telemetry/src/production.rs": 1,
        "rust/crates/ou-workers/src/executors/telemetry/written_metric.rs": 1,
    },
    "locks through a `Semaphore`, which is the process's own without it": {
        "rust/crates/ou-app/src/database/mod.rs": 1,
        "rust/crates/ou-app/src/platform.rs": 1,
        "rust/crates/ou-domain-core/src/network_inventory/openstack_status_pages.rs": 1,
        "rust/crates/ou-domain-platform/src/cloud_audit_security_events.rs": 1,
        "rust/crates/ou-domain-platform/src/data_security/change_signals/mod.rs": 1,
        "rust/crates/ou-domain-platform/src/security_data_hooks/mod.rs": 1,
        "rust/crates/ou-domain-platform/src/security_log_scan.rs": 1,
        "rust/crates/ou-workers/src/executors/workspace_user_groups.rs": 1,
    },
    "tells the other servers something: without it there is only this one": {
        "rust/crates/ou-app/src/features/mod.rs": 1,
    },
    "spares PostgreSQL and ClickHouse a turn with nothing to do: without it each turn is taken": {
        "rust/crates/ou-app/src/database/mod.rs": 1,
        "rust/crates/ou-domain-platform/src/security_data_arrivals.rs": 1,
    },
    "does the same without it, in the server's own cache or in PostgreSQL": {
        "ee/Rust/ou-ee/src/pg_billing/payg.rs": 1,
        "ee/Rust/ou-ee/src/pg_billing/store_metered/spend_alerts.rs": 1,
        "rust/crates/ou-admin/src/admin_log_level.rs": 2,
        "rust/crates/ou-ai/src/notifications.rs": 1,
        "rust/crates/ou-analytics-api/src/session_replay/chunks_flow_status.rs": 1,
        "rust/crates/ou-app/src/data_migration_domain/pre17_access_billing/notifications_and_certs.rs": 1,
        "rust/crates/ou-app/src/data_migration_domain/pre17_analytics_platform.rs": 1,
        "rust/crates/ou-app/src/data_migration_domain/repairs.rs": 1,
        "rust/crates/ou-app/src/database/mod.rs": 1,
        "rust/crates/ou-app/src/datastores.rs": 1,
        "rust/crates/ou-app/src/features/ai_and_analytics.rs": 1,
        "rust/crates/ou-app/src/ingest.rs": 4,
        "rust/crates/ou-app/src/probes.rs": 1,
        "rust/crates/ou-app/src/realtime.rs": 1,
        "rust/crates/ou-app/src/workers.rs": 4,
        "rust/crates/ou-app/src/workflow.rs": 1,
        "rust/crates/ou-cache/src/lib.rs": 1,
        "rust/crates/ou-cache/src/sent_lines.rs": 1,
        "rust/crates/ou-delivery-ledger/src/timing.rs": 1,
        "rust/crates/ou-domain-core/src/cloud_reads/oneuptime_aws_sessions.rs": 1,
        "rust/crates/ou-domain-core/src/hooks/delete_guards.rs": 1,
        "rust/crates/ou-domain-incidents/src/hooks/mod.rs": 1,
        "rust/crates/ou-domain-incidents/src/live_ai.rs": 1,
        "rust/crates/ou-domain-incidents/src/live_notifications/without_rule.rs": 1,
        "rust/crates/ou-domain-incidents/src/policy_runs/jobs.rs": 1,
        "rust/crates/ou-mcp/src/event_broadcaster/webhook_store.rs": 3,
        "rust/crates/ou-model-hooks/src/probe_pending_work.rs": 2,
        "rust/crates/ou-monitor/src/heartbeat_state.rs": 1,
        "rust/crates/ou-notifications/src/push_receipts.rs": 2,
        "rust/crates/ou-runbook/src/server_api/mod.rs": 1,
        "rust/crates/ou-security/src/rate_limit.rs": 2,
        "rust/crates/ou-telemetry/src/billing_admission.rs": 1,
        "rust/crates/ou-workers/src/executors/instance_capacity/mod.rs": 2,
        "rust/crates/ou-workers/src/executors/telemetry/product_analytics_and_rum.rs": 1,
    },
}
# The ways to it: the field of the datastores, the cache that says whether it is Valkey, and the
# field of a job's parts.
VALKEY_ITSELF_RE = re.compile(
    r"\bdatastores\s*\.\s*cache\b|\bas_valkey\(\)|\bdeps\s*\.\s*valkey\b"
)
SEMAPHORE_RE = re.compile(r"\bSemaphore::from_backend\(")

# What becomes of each kind of key when the server's cache starts empty.
CACHE_KEYS_LIST = "rust/scripts/cache_keys.txt"
# The heading there of the kinds that also name every key which begins like them.
COPIED_KEYS_HEADING = "`copied_keys_start`"
# A constant that names a kind of key, by how such constants are called.
CACHE_KEY_CONST_RE = re.compile(
    r"\bconst\s+([A-Z0-9_]*(?:NAMESPACE|KEY_PREFIX|KEYS_START|CACHE_KEY|CACHE_PREFIX)[A-Z0-9_]*)"
    r"\s*:\s*&(?:'static\s+)?str\s*=\s*\"([A-Za-z0-9_.:-]+)\"\s*;"
)

SKIP_FILE_NAMES: FrozenSet[str] = frozenset(
    {"tests.rs", "test_server.rs", "test_support.rs", "test_pki.rs"}
)
SKIP_DIR_NAMES: FrozenSet[str] = frozenset({"tests", "benches", "examples"})

DEAD_CODE_ALLOW_RE = re.compile(
    r"#!?\[\s*(?:cfg_attr\s*\([^]]*,\s*)?allow\s*\([^)]*\bdead_code\b",
    re.DOTALL,
)
CFG_TEST_RE = re.compile(
    r"^\s*#\[\s*cfg\s*\(\s*(?:all\s*\([^)]*\btest\b[^)]*\)|test)\s*\)\s*\]\s*$"
)
MOD_DECL_RE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*")
# A module with a `#[path = "..."]`, as `strip_rust_comments_and_literals` leaves it.
MOD_WITH_PATH_RE = re.compile(
    r'#\[path\s*=\s*""\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s'
)
FN_DECL_RE = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:default\s+)?(?:const\s+)?(?:async\s+)?"
    r"(?:unsafe\s+)?(?:extern\s+\"[^\"]*\"\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\b"
)

# A cut of a text (or of bytes, or of a list) from its first bracket on: `[a..b]`, `.split_at(n)`.
CUT_RE = re.compile(
    r"\[\s*([^\[\]]*?)\s*\.\.=?\s*([^\[\]]*?)\s*\]|\.\s*split_at\(\s*((?:[^();{}]|\([^()]*\))+?)\s*\)"
)
NAME_BEFORE_RE = re.compile(r"(?<![\w.])((?:[a-z_]\w*\.)*[a-z_]\w*)\s*$")
# A place that no character of the text itself gave: a number, a constant, another text's length.
NUMBER_OF_BYTES_RE = re.compile(
    r'[0-9][0-9_]*|(?:\w+::)*[A-Z][A-Z0-9_]*(?:\.len\(\))?|(?:[a-z_][\w.]*|"[^"]*")\.len\(\)'
)
# Names that say that a text is ASCII.
ASCII_NAME_RE = re.compile(r"digits|hex")
LENGTH_IS_ASKED_RE = re.compile(r"\s*\.\s*len\(\)\s*(?:[<>]=?|[=!]=)")
TEXT_TYPE_RE = re.compile(
    r"&?\s*(?:'\w+\s+)?(?:mut\s+)?(?:str|String|Cow<.*\bstr>|(?:Box|Arc)<str>)", re.DOTALL
)
GIVES_A_TEXT_RE = re.compile(
    r"format!\(.*|.*\.\s*(?:trim|trim_start|trim_end|trim_matches|trim_start_matches|"
    r"trim_end_matches|strip_prefix|strip_suffix|as_str|to_string|to_lowercase|to_uppercase|"
    r"to_ascii_lowercase|to_ascii_uppercase|into_owned)\([^()]*\)\s*\??",
    re.DOTALL,
)
COPY_IN_ANOTHER_CASE_RE = re.compile(
    r"\blet\s+(?:mut\s+)?(\w+)(?:\s*:\s*\w+)?\s*=\s*&?([\w.]+?)\s*\.\s*to_(?:lower|upper)case\(\)\s*;"
)

# Ways a job handler drops a structured error's cause chain by turning it into `HandlerError::Failed`.
HANDLER_FAILED_TO_STRING_RE = re.compile(
    r"\bHandlerError\s*::\s*Failed\s*\(\s*"
    r"(?:(?:[a-z_][a-zA-Z0-9_]*(?:\s*\.\s*[a-z_][a-zA-Z0-9_]*)*)\s*\.\s*to_string\s*\(\s*\)"
    r"|describe\s*\()"
)
HANDLER_MAP_ERR_FORMAT_RE = re.compile(
    r"\.\s*map_err\s*\(\s*\|\s*([a-z_][a-zA-Z0-9_]*)\s*(?::\s*([^|]+))?\|\s*"
    r"(?:\{[^}]*?)?\bHandlerError\s*::\s*Failed\s*\(\s*format!\s*\(",
    re.DOTALL,
)
HANDLER_TYPED_CLOSURE_FORMAT_RE = re.compile(
    r"\|\s*([a-z_][a-zA-Z0-9_]*)\s*:\s*([^|]+)\|\s*"
    r"(?:\{[^}]*?)?\bHandlerError\s*::\s*Failed\s*\(\s*format!\s*\(",
    re.DOTALL,
)
HANDLER_ERR_ARM_FORMAT_RE = re.compile(
    r"\bErr\s*\(\s*([a-z_][a-zA-Z0-9_]*)\s*\)\s*(?:if\s+[^=]+)?=>\s*"
    r"(?:\{[^}]*?)?(?:return\s+Err\s*\(\s*)?(?:Err\s*\(\s*)?\bHandlerError\s*::\s*Failed\s*\(\s*format!\s*\(",
    re.DOTALL,
)
HANDLER_DISPLAY_FN_RE = re.compile(
    r"\bfn\s+[a-z_][a-zA-Z0-9_]*\s*\([^)]*\bimpl\s+(?:[A-Za-z0-9_]+::)*Display\b[^)]*\)\s*"
    r"->\s*(?:[A-Za-z0-9_]+::)*HandlerError\s*\{[^}]*\bHandlerError\s*::\s*Failed\s*\(",
    re.DOTALL,
)
HANDLER_TYPED_FN_FORMAT_RE = re.compile(
    r"\bfn\s+[a-z_][a-zA-Z0-9_]*\s*\([^)]*([a-z_][a-zA-Z0-9_]*)\s*:\s*([^,)]+)\)\s*"
    r"->\s*(?:[A-Za-z0-9_]+::)*HandlerError\s*\{[^}]*\bHandlerError\s*::\s*Failed\s*\(\s*format!\s*\(",
    re.DOTALL,
)
NON_ERROR_HANDLER_TYPES: FrozenSet[str] = frozenset({"String", "&str", "&String"})

# Only `ou-wire/src/stored_json.rs` may replace or strip NUL (`\0`) characters for storage (#21751).
NUL_SANITIZATION_OWNER = "rust/crates/ou-wire/src/stored_json.rs"
NUL_CHAR_PAT = r"(?:'\\0'|'\\u\{0+\}'|'\\x00'|\"\\0\"|\"\\u\{0+\}\"|\"\\x00\")"
AD_HOC_NUL_REPLACE_RE = re.compile(
    r"\.\s*replace\s*\(\s*" + NUL_CHAR_PAT + r"\s*,|"
    r"\.\s*retain\s*\(\s*\|\s*[^|\n]{1,40}\|\s*[^)\n]{0,80}!=\s*" + NUL_CHAR_PAT + r"\s*\)|"
    r"\.\s*chars\s*\(\s*\)\s*\.\s*filter\s*\(\s*\|\s*[^|\n]{1,40}\|\s*\*?[a-zA-Z_][a-zA-Z0-9_]*\s*!=\s*"
    + NUL_CHAR_PAT
    + r"\s*\)"
)


def repo_root() -> pathlib.Path:
    """Repository root: two levels above `rust/scripts/check_rust_hygiene.py`."""
    return pathlib.Path(__file__).resolve().parents[2]


def is_test_only_path(path: pathlib.Path) -> bool:
    name = path.name
    if name in SKIP_FILE_NAMES or name.endswith("_tests.rs") or name.endswith("_testing.rs"):
        return True
    return any(part in SKIP_DIR_NAMES for part in path.parts)


DOCUMENTED_LARGE_FILE_HEADER_LINES = 30
DOCUMENTED_LARGE_FILE_HEADER_RE = re.compile(
    r"^\s*//!?\s*(?:#\s*)?(?:Why this file exceeds\b|File length note\b[^\n]*\bexceeds\b)",
    re.IGNORECASE | re.MULTILINE,
)

CRATE_REF_RE = re.compile(
    r"(?<![A-Za-z0-9_])([A-Za-z_][A-Za-z0-9_]*)\s*::"
    r"|\b(?:use|extern\s+crate)\s+(?:::)?\s*([A-Za-z_][A-Za-z0-9_]*)\b"
    r"|#!?\[\s*([A-Za-z_][A-Za-z0-9_]*)\b"
)


def _is_ident_char(ch: str) -> bool:
    return ch.isalnum() or ch == "_"


def strip_rust_comments_and_literals(source: str, strings: Optional[List[str]] = None) -> str:
    """Replaces Rust line/block comments, normal/raw/byte/C string literals, and
    char/byte literals with neutral placeholders while preserving exact line breaks
    and lifetimes (e.g. `'a`, `'static`). Appends to `strings` what each string literal
    holds: one entry for each `""` of the result.
    """
    out: List[str] = []
    i = 0
    n = len(source)

    while i < n:
        ch = source[i]

        # Line comment: `// ...` up to (but not including) `\n`.
        if ch == "/" and i + 1 < n and source[i + 1] == "/":
            i += 2
            while i < n and source[i] != "\n":
                i += 1
            continue

        # Nested block comment: `/* ... /* ... */ ... */`.
        if ch == "/" and i + 1 < n and source[i + 1] == "*":
            depth = 1
            i += 2
            out.append(" ")
            while i < n and depth > 0:
                if source[i] == "/" and i + 1 < n and source[i + 1] == "*":
                    depth += 1
                    i += 2
                elif source[i] == "*" and i + 1 < n and source[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    if source[i] == "\n":
                        out.append("\n")
                    i += 1
            continue

        # Raw string literal: `r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`.
        raw_prefix_len = 0
        if ch == "r" and (i == 0 or not _is_ident_char(source[i - 1])):
            raw_prefix_len = 1
        elif (
            ch in ("b", "c")
            and i + 1 < n
            and source[i + 1] == "r"
            and (i == 0 or not _is_ident_char(source[i - 1]))
        ):
            raw_prefix_len = 2

        if raw_prefix_len:
            j = i + raw_prefix_len
            hashes = 0
            while j < n and source[j] == "#":
                hashes += 1
                j += 1
            if j < n and source[j] == '"':
                i = j + 1
                end_delim = '"' + ("#" * hashes)
                out.append('""')
                while i < n:
                    if source.startswith(end_delim, i):
                        break
                    if source[i] == "\n":
                        out.append("\n")
                    i += 1
                if strings is not None:
                    strings.append(source[j + 1 : i])
                i += len(end_delim)
                continue

        # Byte/C string literal (`b"..."`, `c"..."`) or normal string (`"..."`).
        str_start = -1
        if ch == '"':
            str_start = i + 1
        elif (
            ch in ("b", "c")
            and i + 1 < n
            and source[i + 1] == '"'
            and (i == 0 or not _is_ident_char(source[i - 1]))
        ):
            str_start = i + 2

        if str_start != -1:
            i = str_start
            out.append('""')
            while i < n:
                cur = source[i]
                if cur == "\\" and i + 1 < n:
                    if source[i + 1] == "\n":
                        out.append("\n")
                    i += 2
                elif cur == '"':
                    break
                else:
                    if cur == "\n":
                        out.append("\n")
                    i += 1
            if strings is not None:
                strings.append(source[str_start:i])
            i += 1
            continue

        # Byte character literal: `b'...'`, `b'\''`, `b'\x7b'`.
        if (
            ch == "b"
            and i + 1 < n
            and source[i + 1] == "'"
            and (i == 0 or not _is_ident_char(source[i - 1]))
        ):
            j = i + 2
            if j < n and source[j] == "\\":
                j += 2
                while j < n and source[j] != "'" and source[j] != "\n" and j - i < 16:
                    j += 1
            elif j < n and source[j] not in ("'", "\n"):
                j += 1
            if j < n and source[j] == "'":
                out.append("''")
                i = j + 1
                continue

        # Character literal: `'x'`, `'{'`, `'\''`, `'\u{7b}'` (never lifetimes `'a`).
        if ch == "'":
            if i + 2 < n and source[i + 1] == "\\":
                j = i + 3
                while j < n and source[j] != "'" and source[j] != "\n" and j - i < 16:
                    j += 1
                if j < n and source[j] == "'":
                    out.append("''")
                    i = j + 1
                    continue
            elif i + 2 < n and source[i + 1] not in ("\n", "'", "\\") and source[i + 2] == "'":
                out.append("''")
                i += 3
                continue

        out.append(ch)
        i += 1

    return "".join(out)


def strip_line_comment_and_strings(line: str) -> str:
    """Strips comments, strings, and char literals from a single line of Rust code."""
    return strip_rust_comments_and_literals(line)


def has_documented_file_size_exception(source: str) -> bool:
    """Returns True if the top 30 lines document why a static data-table file exceeds
    `MAX_PROD_FILE_LINES` (e.g. `//! # Why this file exceeds 2,000 lines` or
    `//! File length note (#14410): this file exceeds 2,000 lines ...`).
    """
    header = "\n".join(source.splitlines()[:DOCUMENTED_LARGE_FILE_HEADER_LINES])
    return bool(DOCUMENTED_LARGE_FILE_HEADER_RE.search(header))


def split_prod_and_test_lines(source: str) -> Tuple[List[Tuple[int, str]], List[Tuple[int, str]]]:
    """Splits a Rust source file into `[(lineno, code_without_comments_or_strings)]`
    for production code vs inline `#[cfg(test)] mod ... { ... }` blocks.
    """
    prod: List[Tuple[int, str]] = []
    test: List[Tuple[int, str]] = []

    pending_cfg_test = False
    in_cfg_test_mod = False
    cfg_test_brace_depth = 0
    waiting_cfg_test_open_brace = False

    sanitized_lines = strip_rust_comments_and_literals(source).splitlines()
    for lineno, code in enumerate(sanitized_lines, 1):
        stripped = code.strip()

        if in_cfg_test_mod:
            test.append((lineno, code))
            opens = code.count("{")
            closes = code.count("}")
            if waiting_cfg_test_open_brace:
                if opens > 0:
                    waiting_cfg_test_open_brace = False
                    cfg_test_brace_depth += opens - closes
                    if cfg_test_brace_depth <= 0:
                        in_cfg_test_mod = False
                        cfg_test_brace_depth = 0
                elif ";" in code:
                    in_cfg_test_mod = False
                    waiting_cfg_test_open_brace = False
            else:
                cfg_test_brace_depth += opens - closes
                if cfg_test_brace_depth <= 0:
                    in_cfg_test_mod = False
                    cfg_test_brace_depth = 0
            continue

        if CFG_TEST_RE.match(stripped):
            pending_cfg_test = True
            test.append((lineno, code))
            continue

        if pending_cfg_test:
            if MOD_DECL_RE.match(stripped):
                pending_cfg_test = False
                test.append((lineno, code))
                if ";" in code and "{" not in code:
                    continue
                in_cfg_test_mod = True
                opens = code.count("{")
                closes = code.count("}")
                if opens > 0:
                    waiting_cfg_test_open_brace = False
                    cfg_test_brace_depth = opens - closes
                    if cfg_test_brace_depth <= 0:
                        in_cfg_test_mod = False
                        cfg_test_brace_depth = 0
                else:
                    waiting_cfg_test_open_brace = True
                    cfg_test_brace_depth = 0
                continue
            if stripped == "" or stripped.startswith("#["):
                test.append((lineno, code))
                prod.append((lineno, code))
                continue
            pending_cfg_test = False

        prod.append((lineno, code))

    return prod, test


def scan_source_for_dead_code_allows(source: str) -> List[Tuple[int, str]]:
    """Returns `(line_number, snippet)` for every `allow(...dead_code...)` outside
    `#[cfg(test)] mod ... { ... }` blocks and comments.
    """
    lines = source.splitlines()
    prod_lines, _ = split_prod_and_test_lines(source)
    findings: List[Tuple[int, str]] = []

    attr_buf = ""
    attr_start_line = 0
    attr_bracket_depth = 0

    for lineno, code in prod_lines:
        raw_line = lines[lineno - 1]
        if attr_bracket_depth > 0:
            attr_buf += "\n" + code
            attr_bracket_depth += code.count("[") - code.count("]")
            if attr_bracket_depth <= 0:
                if DEAD_CODE_ALLOW_RE.search(attr_buf):
                    findings.append((attr_start_line, lines[attr_start_line - 1].strip()))
                attr_buf = ""
                attr_bracket_depth = 0
            continue

        if "#[" in code or "#![" in code:
            start_idx = code.find("#[")
            inner_idx = code.find("#![")
            if inner_idx != -1 and (start_idx == -1 or inner_idx < start_idx):
                start_idx = inner_idx
            fragment = code[start_idx:]
            depth = fragment.count("[") - fragment.count("]")
            if depth <= 0:
                if DEAD_CODE_ALLOW_RE.search(fragment):
                    findings.append((lineno, raw_line.strip()))
            else:
                attr_buf = fragment
                attr_start_line = lineno
                attr_bracket_depth = depth

    return findings


def check_dead_code(root: pathlib.Path) -> int:
    """Checks production Rust source files for `allow(...dead_code...)` suppressions."""
    scan_roots = [
        root / "rust" / "crates",
        root / "rust" / "bins",
    ]
    ee_root = root / "ee" / "Rust"
    if ee_root.is_dir():
        scan_roots.append(ee_root)

    checked_files = 0
    violations: List[Tuple[str, int, str]] = []
    for base in scan_roots:
        if not base.is_dir():
            continue
        for src_dir in sorted(base.glob("*/src")):
            if not src_dir.is_dir():
                continue
            for rs_file in sorted(src_dir.rglob("*.rs")):
                if is_test_only_path(rs_file):
                    continue
                checked_files += 1
                text = rs_file.read_text(encoding="utf-8", errors="replace")
                if "dead_code" not in text:
                    continue
                for lineno, snippet in scan_source_for_dead_code_allows(text):
                    rel = rs_file.relative_to(root).as_posix()
                    violations.append((rel, lineno, snippet))

    if violations:
        print(
            "FAIL: found {} production `allow(dead_code)` suppression(s):".format(
                len(violations)
            ),
            file=sys.stderr,
        )
        for rel, lineno, snippet in violations:
            print("  {}:{}: {}".format(rel, lineno, snippet), file=sys.stderr)
        print(
            "Delete unused code, gate test-only helpers behind `#[cfg(test)]`, "
            "or prefix intentionally retained guard/serde fields with `_`.",
            file=sys.stderr,
        )
        return 1

    print(
        "ok  0 production allow(dead_code) suppressions across {} source files.".format(
            checked_files
        )
    )
    return 0


def parse_toml_fallback(text: str) -> Dict[str, object]:
    """Minimal fallback parser for Cargo.toml sections on Python 3.8-3.10 without `tomllib`."""
    data: Dict[str, object] = {}
    current_path: Tuple[str, ...] = ()
    in_array_key: Optional[str] = None
    array_buf: List[str] = []

    def ensure_table(path: Tuple[str, ...]) -> Dict[str, object]:
        node = data
        for part in path:
            nxt = node.get(part)
            if not isinstance(nxt, dict):
                nxt = {}
                node[part] = nxt
            node = nxt
        return node

    for raw in text.splitlines():
        line = re.sub(r"#.*$", "", raw).strip()
        if not line:
            continue
        if in_array_key is not None:
            array_buf.append(line)
            if "]" in line:
                joined = " ".join(array_buf)
                ensure_table(current_path)[in_array_key] = re.findall(r'"([^"]+)"', joined)
                in_array_key = None
                array_buf = []
            continue
        if line.startswith("[["):
            current_path = ("__array_table__",)
            continue
        if line.startswith("[") and line.endswith("]"):
            header = line[1:-1].strip()
            parts: List[str] = []
            buf = ""
            quote = ""
            for ch in header:
                if quote:
                    if ch == quote:
                        quote = ""
                    else:
                        buf += ch
                elif ch in ("'", '"'):
                    quote = ch
                elif ch == ".":
                    parts.append(buf.strip())
                    buf = ""
                else:
                    buf += ch
            if buf.strip():
                parts.append(buf.strip())
            current_path = tuple(parts)
            ensure_table(current_path)
            continue
        if "=" not in line or current_path == ("__array_table__",):
            continue
        key, val = [s.strip() for s in line.split("=", 1)]
        if key.endswith(".workspace"):
            dep_key = key[: -len(".workspace")].strip()
            ensure_table(current_path)[dep_key] = {"workspace": val == "true"}
            continue
        if val.startswith("["):
            if "]" in val:
                ensure_table(current_path)[key] = re.findall(r'"([^"]+)"', val)
            else:
                in_array_key = key
                array_buf = [val]
        elif val.startswith("{"):
            spec: Dict[str, object] = {}
            if re.search(r"\bworkspace\s*=\s*true\b", val):
                spec["workspace"] = True
            if re.search(r"\boptional\s*=\s*true\b", val):
                spec["optional"] = True
            pkg_m = re.search(r'\bpackage\s*=\s*"([^"]+)"', val)
            if pkg_m:
                spec["package"] = pkg_m.group(1)
            ensure_table(current_path)[key] = spec
        elif val.startswith('"') and val.endswith('"'):
            ensure_table(current_path)[key] = val[1:-1]
        else:
            ensure_table(current_path)[key] = val

    return data


def load_toml(path: pathlib.Path) -> Dict[str, object]:
    text = path.read_text(encoding="utf-8")
    if tomllib is not None:
        return tomllib.loads(text)
    return parse_toml_fallback(text)


def crate_idents_for_dependency(dep_key: str, spec: object) -> Tuple[str, ...]:
    """Returns the Rust crate identifier(s) a Cargo dependency key resolves to."""
    if isinstance(spec, dict) and isinstance(spec.get("package"), str):
        # Renamed dependency (`foo = { package = "bar", ... }`): Rust code imports `foo`.
        return (dep_key.replace("-", "_"),)
    if dep_key in CRATE_IDENT_ALIASES:
        return CRATE_IDENT_ALIASES[dep_key]
    return (dep_key.replace("-", "_"),)


def extract_referenced_crate_idents(code: str) -> Set[str]:
    """Extracts every Rust crate identifier referenced via `ident::`, `use ident`,
    `extern crate ident`, or `#[ident...]` in a single pass.
    """
    idents: Set[str] = set()
    for m in CRATE_REF_RE.finditer(code):
        ident = m.group(1) or m.group(2) or m.group(3)
        if ident:
            idents.add(ident)
    return idents


def dependency_referenced_in_code(dep_key: str, spec: object, code: str) -> bool:
    """Checks whether `dep_key` is referenced as a Rust crate path, `use`, `extern crate`,
    or proc-macro attribute (ignoring comments, string contents, and plain local variable names).
    """
    refs = extract_referenced_crate_idents(code)
    return any(ident in refs for ident in crate_idents_for_dependency(dep_key, spec))


def collect_crate_dependencies(
    cargo: Dict[str, object],
) -> Tuple[
    Dict[str, Tuple[str, object]],
    Dict[str, Tuple[str, object]],
    Dict[str, Tuple[str, object]],
    Set[str],
]:
    """Returns `(deps, dev_deps, build_deps, workspace_dep_keys_used)` from a parsed crate Cargo.toml."""
    deps: Dict[str, Tuple[str, object]] = {}
    dev_deps: Dict[str, Tuple[str, object]] = {}
    build_deps: Dict[str, Tuple[str, object]] = {}
    ws_used: Set[str] = set()

    def record(table: object, section: str, dest: Dict[str, Tuple[str, object]]) -> None:
        if not isinstance(table, dict):
            return
        for dep_key, spec in table.items():
            dest.setdefault(dep_key, (section, spec))
            if isinstance(spec, dict) and spec.get("workspace") is True:
                ws_used.add(dep_key)

    record(cargo.get("dependencies"), "dependencies", deps)
    record(cargo.get("dev-dependencies"), "dev-dependencies", dev_deps)
    record(cargo.get("build-dependencies"), "build-dependencies", build_deps)

    targets = cargo.get("target")
    if isinstance(targets, dict):
        for tgt_name, tgt_val in targets.items():
            if not isinstance(tgt_val, dict):
                continue
            record(tgt_val.get("dependencies"), "target.{}.dependencies".format(tgt_name), deps)
            record(
                tgt_val.get("dev-dependencies"),
                "target.{}.dev-dependencies".format(tgt_name),
                dev_deps,
            )
            record(
                tgt_val.get("build-dependencies"),
                "target.{}.build-dependencies".format(tgt_name),
                build_deps,
            )

    return deps, dev_deps, build_deps, ws_used


def modules_with_a_path(rs_file: pathlib.Path, source: str) -> List[Tuple[int, pathlib.Path]]:
    """The files that `#[path = "..."]` names as modules of `source`, each with the line of its `mod`."""
    if "#[path" not in source:
        return []
    strings: List[str] = []
    code = strip_rust_comments_and_literals(source, strings)
    modules: List[Tuple[int, pathlib.Path]] = []
    for m in MOD_WITH_PATH_RE.finditer(code):
        path = strings[code.count('""', 0, m.start())]
        modules.append((code.count("\n", 0, m.end()) + 1, (rs_file.parent / path).resolve()))
    return modules


def read_crate_code(crate_dir: pathlib.Path) -> Tuple[str, str]:
    """Returns `(production code, test code)` of a crate without comments and string contents:
    of its own files, and of the files of other crates that a `#[path = "..."]` makes its modules.
    """
    crate_dir = crate_dir.resolve()
    prod_chunks: List[str] = []
    test_chunks: List[str] = []
    from_elsewhere: Set[Tuple[pathlib.Path, bool]] = set()

    def add(rs_file: pathlib.Path, is_test: bool) -> None:
        raw = rs_file.read_text(encoding="utf-8", errors="replace")
        test_linenos: Set[int] = set()
        if is_test:
            test_chunks.append(strip_rust_comments_and_literals(raw))
        else:
            prod_lines, test_lines = split_prod_and_test_lines(raw)
            prod_chunks.append("\n".join(code for _, code in prod_lines))
            test_chunks.append("\n".join(code for _, code in test_lines))
            test_linenos = {lineno for lineno, _ in test_lines}
        for lineno, path in modules_with_a_path(rs_file, raw):
            module = (path, is_test or lineno in test_linenos)
            if crate_dir in path.parents or module in from_elsewhere or not path.is_file():
                continue
            from_elsewhere.add(module)
            add(*module)

    for rs_file in sorted((crate_dir / "src").rglob("*.rs")):
        add(rs_file, is_test_only_path(rs_file))
    for sub in ("tests", "benches", "examples"):
        for rs_file in sorted((crate_dir / sub).rglob("*.rs")):
            add(rs_file, True)
    return "\n".join(prod_chunks), "\n".join(test_chunks)


def check_unused_deps_in_workspace(ws_dir: pathlib.Path, root: pathlib.Path) -> Tuple[int, List[str]]:
    """Audits one Cargo workspace (`rust/` or `ee/Rust/`) for unused/test-only/orphaned deps."""
    ws_cargo = load_toml(ws_dir / "Cargo.toml")
    workspace = ws_cargo.get("workspace")
    if not isinstance(workspace, dict):
        raise RuntimeError("Missing [workspace] in {}".format(ws_dir / "Cargo.toml"))
    members = workspace.get("members")
    if not isinstance(members, list):
        raise RuntimeError("Missing workspace.members in {}".format(ws_dir / "Cargo.toml"))

    ws_deps_table = workspace.get("dependencies")
    ws_declared_deps: Set[str] = (
        set(ws_deps_table.keys()) if isinstance(ws_deps_table, dict) else set()
    )
    ws_used_deps: Set[str] = set()

    violations: List[str] = []
    checked_crates = 0

    for rel_member in members:
        crate_dir = ws_dir / str(rel_member)
        cargo_path = crate_dir / "Cargo.toml"
        cargo = load_toml(cargo_path)
        pkg_table = cargo.get("package")
        if not isinstance(pkg_table, dict) or not isinstance(pkg_table.get("name"), str):
            raise RuntimeError("Missing [package].name in {}".format(cargo_path))
        pkg_name = str(pkg_table["name"])
        checked_crates += 1

        deps, dev_deps, build_deps, member_ws_used = collect_crate_dependencies(cargo)
        ws_used_deps.update(member_ws_used)

        build_chunks: List[str] = []

        build_rs = crate_dir / "build.rs"
        if build_rs.is_file():
            build_chunks.append(
                strip_rust_comments_and_literals(
                    build_rs.read_text(encoding="utf-8", errors="replace")
                )
            )

        prod_code, test_code = read_crate_code(crate_dir)
        prod_refs = extract_referenced_crate_idents(prod_code)
        test_refs = extract_referenced_crate_idents(test_code)
        all_refs = prod_refs | test_refs
        build_refs = extract_referenced_crate_idents("\n".join(build_chunks))
        rel_manifest = cargo_path.relative_to(root).as_posix()

        for dep_key, (section, spec) in sorted(deps.items()):
            if dep_key == pkg_name or (pkg_name, dep_key) in IMPLICIT_DEPENDENCY_ALLOWLIST:
                continue
            idents = crate_idents_for_dependency(dep_key, spec)
            if not any(ident in all_refs for ident in idents):
                violations.append(
                    "{}: [{}] `{}` is unused".format(rel_manifest, section, dep_key)
                )
            elif not any(ident in prod_refs for ident in idents):
                violations.append(
                    "{}: [{}] `{}` is only used in tests — move it to [dev-dependencies]".format(
                        rel_manifest, section, dep_key
                    )
                )

        for dep_key, (section, spec) in sorted(dev_deps.items()):
            if dep_key == pkg_name or (pkg_name, dep_key) in IMPLICIT_DEPENDENCY_ALLOWLIST:
                continue
            idents = crate_idents_for_dependency(dep_key, spec)
            if not any(ident in all_refs for ident in idents):
                violations.append(
                    "{}: [{}] `{}` is unused".format(rel_manifest, section, dep_key)
                )

        for dep_key, (section, spec) in sorted(build_deps.items()):
            if (pkg_name, dep_key) in IMPLICIT_DEPENDENCY_ALLOWLIST:
                continue
            idents = crate_idents_for_dependency(dep_key, spec)
            if not any(ident in build_refs for ident in idents):
                violations.append(
                    "{}: [{}] `{}` is unused in build.rs".format(rel_manifest, section, dep_key)
                )

    rel_ws = (ws_dir / "Cargo.toml").relative_to(root).as_posix()
    for orphan in sorted(ws_declared_deps - ws_used_deps):
        violations.append(
            "{}: [workspace.dependencies] `{}` is not used by any workspace member".format(
                rel_ws, orphan
            )
        )

    return checked_crates, violations


def check_unused_deps(root: pathlib.Path) -> int:
    """Checks `rust/` and `ee/Rust/` (when present) for unused, test-only, or orphaned Cargo deps."""
    workspaces = [root / "rust"]
    ee_ws = root / "ee" / "Rust"
    if (ee_ws / "Cargo.toml").is_file():
        workspaces.append(ee_ws)

    total_crates = 0
    all_violations: List[str] = []
    for ws in workspaces:
        count, violations = check_unused_deps_in_workspace(ws, root)
        total_crates += count
        all_violations.extend(violations)

    if all_violations:
        print(
            "FAIL: found {} unused or misplaced Cargo dependency issue(s):".format(
                len(all_violations)
            ),
            file=sys.stderr,
        )
        for item in all_violations:
            print("  " + item, file=sys.stderr)
        return 1

    print(
        "ok  0 unused or test-only Cargo dependencies across {} crates ({} workspace(s)).".format(
            total_crates, len(workspaces)
        )
    )
    return 0


def parse_workspace_library_crates(rust_dir: pathlib.Path) -> List[str]:
    """Reads `rust/Cargo.toml` workspace members and returns package names that have a library target."""
    ws_cargo = load_toml(rust_dir / "Cargo.toml")
    workspace = ws_cargo.get("workspace")
    if not isinstance(workspace, dict) or not isinstance(workspace.get("members"), list):
        raise RuntimeError("Could not parse `workspace.members` from rust/Cargo.toml")

    lib_crates: List[str] = []
    for rel_member in workspace["members"]:
        crate_dir = rust_dir / str(rel_member)
        cargo_toml = crate_dir / "Cargo.toml"
        if not cargo_toml.is_file():
            raise RuntimeError("Workspace member missing Cargo.toml: {}".format(rel_member))
        cargo_text = cargo_toml.read_text(encoding="utf-8")
        has_lib = (crate_dir / "src" / "lib.rs").is_file() or bool(
            re.search(r"^\s*\[lib\]\s*$", cargo_text, re.MULTILINE)
        )
        if not has_lib:
            continue
        cargo = load_toml(cargo_toml)
        pkg_table = cargo.get("package")
        if not isinstance(pkg_table, dict) or not isinstance(pkg_table.get("name"), str):
            raise RuntimeError("Could not parse `[package].name` from {}".format(cargo_toml))
        lib_crates.append(str(pkg_table["name"]))

    return sorted(lib_crates)


def check_unreachable_pub(root: pathlib.Path) -> int:
    """Runs `cargo clippy --lib --no-deps -- -D warnings -D unreachable-pub` on every clean library crate."""
    rust_dir = root / "rust"
    lib_crates = parse_workspace_library_crates(rust_dir)
    lib_crate_set = set(lib_crates)

    stale_baseline = sorted(UNREACHABLE_PUB_BASELINE - lib_crate_set)
    if stale_baseline:
        print(
            "FAIL: UNREACHABLE_PUB_BASELINE names crate(s) not in rust/Cargo.toml: {}".format(
                ", ".join(stale_baseline)
            ),
            file=sys.stderr,
        )
        return 1

    clean_crates = [c for c in lib_crates if c not in UNREACHABLE_PUB_BASELINE]
    cmd = ["cargo", "clippy", "--lib", "--no-deps"]
    for crate in clean_crates:
        cmd.extend(["-p", crate])
    cmd.extend(["--", "-D", "warnings", "-D", "unreachable-pub"])

    print(
        "Checking -D unreachable-pub across {} clean workspace library crates "
        "({} baseline crate(s) excluded)...".format(
            len(clean_crates), len(UNREACHABLE_PUB_BASELINE)
        ),
        flush=True,
    )
    env = os.environ.copy()
    env.setdefault("RUSTFLAGS", "-D warnings")
    done = subprocess.run(cmd, cwd=str(rust_dir), env=env)
    if done.returncode != 0:
        print(
            "FAIL: unreachable `pub` item(s) detected in clean crate(s). "
            "Tighten visibility to `pub(crate)`/`pub(super)` or re-export the item.",
            file=sys.stderr,
        )
        return done.returncode

    print(
        "ok  0 unreachable_pub violations across {} clean workspace library crates.".format(
            len(clean_crates)
        )
    )
    return 0


def find_valkey_itself(source: str) -> List[int]:
    """The lines on which production code takes Valkey itself, but for a `Semaphore`, which locks
    in the process where there is none."""
    prod_lines, _ = split_prod_and_test_lines(source)
    code = "\n".join(line for _, line in prod_lines)
    kept: List[str] = []
    start = 0
    for lock in SEMAPHORE_RE.finditer(code):
        if lock.start() < start:
            continue
        end = lock.end()
        depth = 1
        while depth > 0 and end < len(code):
            depth += {"(": 1, ")": -1}.get(code[end], 0)
            end += 1
        kept.append(code[start : lock.start()])
        kept.append("\n" * code.count("\n", lock.start(), end))
        start = end
    kept.append(code[start:])
    code = "".join(kept)
    return [
        prod_lines[code.count("\n", 0, m.start())][0] for m in VALKEY_ITSELF_RE.finditer(code)
    ]


def read_cache_keys(text: str) -> Dict[str, str]:
    """The kinds of cache keys that the list names, each with the heading it is under."""
    named: Dict[str, str] = {}
    heading = ""
    for line in text.splitlines():
        if line.startswith("== "):
            heading = line[3:]
        elif line and not line.startswith("#"):
            if line in named:
                raise ValueError("{} is listed twice".format(line))
            named[line] = heading
    return named


def find_unnamed_cache_keys(source: str, named: Dict[str, str]) -> List[Tuple[int, str, str]]:
    """The constants of production code that name a kind of cache key which `named` does not have:
    the line, the constant and how its keys start."""
    unnamed: List[Tuple[int, str, str]] = []
    copied = tuple(start for start, heading in named.items() if COPIED_KEYS_HEADING in heading)
    for found in CACHE_KEY_CONST_RE.finditer(source):
        start = found.group(2).rstrip(":-")
        if start not in named and not start.startswith(copied):
            unnamed.append((source.count("\n", 0, found.start()) + 1, found.group(1), start))
    if not unnamed:
        return unnamed
    prod_lines = {number for number, _ in split_prod_and_test_lines(source)[0]}
    return [one for one in unnamed if one[0] in prod_lines]


def check_cache_keys(root: pathlib.Path) -> int:
    """Checks that `cache_keys.txt` says of every kind of cache key what becomes of it when the
    cache starts empty."""
    named = read_cache_keys((root / CACHE_KEYS_LIST).read_text(encoding="utf-8"))
    violations: List[str] = []
    for base in (root / "rust" / "crates", root / "rust" / "bins", root / "ee" / "Rust"):
        for src_dir in sorted(base.glob("*/src")):
            for rs_file in sorted(src_dir.rglob("*.rs")):
                if is_test_only_path(rs_file):
                    continue
                text = rs_file.read_text(encoding="utf-8", errors="replace")
                for line, name, start in find_unnamed_cache_keys(text, named):
                    rel = rs_file.relative_to(root).as_posix()
                    violations.append("{}:{}: {} = {}".format(rel, line, name, start))

    if violations:
        print(
            "FAIL: nobody has said what becomes of these cache keys when Valkey restarts, or a "
            "server without one is killed:",
            file=sys.stderr,
        )
        for violation in violations:
            print("  " + violation, file=sys.stderr)
        print(
            "Add how the keys start to `{}`, under the heading that says why they may be lost. "
            "When they may not, add the constant to `KEPT_IN_POSTGRES` or `copied_keys_start` in "
            "rust/crates/ou-app/src/kept_keys.rs too. A constant that names something else goes "
            "under the last heading.".format(CACHE_KEYS_LIST),
            file=sys.stderr,
        )
        return 1

    print("ok  {} kinds of cache keys, each named with what becomes of it.".format(len(named)))
    return 0


def check_without_valkey(root: pathlib.Path) -> int:
    """Checks that production code takes Valkey itself only where `VALKEY_ITSELF` says so."""
    allowed: Dict[str, int] = {}
    for files in VALKEY_ITSELF.values():
        for rel, count in files.items():
            allowed[rel] = allowed.get(rel, 0) + count

    places = 0
    violations: List[Tuple[str, List[int]]] = []
    for base in (root / "rust" / "crates", root / "rust" / "bins", root / "ee" / "Rust"):
        for src_dir in sorted(base.glob("*/src")):
            for rs_file in sorted(src_dir.rglob("*.rs")):
                if is_test_only_path(rs_file):
                    continue
                text = rs_file.read_text(encoding="utf-8", errors="replace")
                if not VALKEY_ITSELF_RE.search(text):
                    continue
                found = find_valkey_itself(text)
                places += len(found)
                rel = rs_file.relative_to(root).as_posix()
                if len(found) > allowed.get(rel, 0):
                    violations.append((rel, found))

    if violations:
        print(
            "FAIL: production code takes Valkey itself, and a server without one goes without:",
            file=sys.stderr,
        )
        for rel, found in violations:
            lines = ", ".join(str(line) for line in found)
            print(
                "  {}: {} place(s) (lines {}), {} allowed".format(
                    rel, len(found), lines, allowed.get(rel, 0)
                ),
                file=sys.stderr,
            )
        print(
            "Take the server's cache instead: `Datastores::app_cache()` or a neighbour of it, "
            "`ExecutorDeps::cache` in a job. It is Valkey where there is one and the process's own "
            "where there is none. A place that does need Valkey itself is named in `VALKEY_ITSELF` "
            "of this script, with why a server without one misses nothing.",
            file=sys.stderr,
        )
        return 1

    print("ok  {} places take Valkey itself, each named with why.".format(places))
    return 0


class TextCut(NamedTuple):
    """One cut: of what, where, and what the function says before it."""

    name: str
    places: Tuple[str, ...]
    is_to_its_end: bool
    before: str


def _name_before(code: str, at: int) -> str:
    """The name (`text`, `self.text`) that ends at `at`, or ""."""
    name = NAME_BEFORE_RE.search(code, max(0, at - 160), at)
    return name.group(1) if name else ""


def _names_asked_for_their_length(code: str) -> Set[str]:
    return {_name_before(code, asked.start()) for asked in LENGTH_IS_ASKED_RE.finditer(code)}


def _is_known_as_text(name: str, before: str, depth: int = 0) -> bool:
    """Whether what a function says of `name` last makes it a text: its type, or how it is made."""
    word = r"(?<![\w.])" + re.escape(name) + r"\b"
    said: List[Tuple[int, bool]] = [(-1, False)]
    for typed in re.finditer(word + r"\s*:\s*(?!:)([^=;{)|,]+)", before):
        said.append((typed.start(), bool(TEXT_TYPE_RE.fullmatch(typed.group(1).strip()))))
    for made in re.finditer(
        r"\blet\s+(?:mut\s+)?(?:Some\(\s*)?" + word + r"\s*\)?\s*=\s*([^;{]*?)\s*(?:else\s*\{|[;{])",
        before,
    ):
        part = re.fullmatch(r"&\s*(\w+)\s*\[[^\[\]]*\.\.[^\[\]]*\]", made.group(1))
        if part and depth < 3:
            is_text = _is_known_as_text(part.group(1), before[: made.start()], depth + 1)
        else:
            is_text = bool(GIVES_A_TEXT_RE.fullmatch(made.group(1)))
        said.append((made.start(), is_text))
    return max(said)[1]


def _is_cut_by_number(cut: TextCut) -> bool:
    """Whether a text is cut at a number of bytes, and was asked for nothing but its length."""
    if not any(place != "0" and NUMBER_OF_BYTES_RE.fullmatch(place) for place in cut.places):
        return False
    if cut.name not in _names_asked_for_their_length(cut.before) or ASCII_NAME_RE.search(cut.name):
        return False
    text = r"(?<![\w.])" + re.escape(cut.name) + r"\s*\.\s*"
    looked = r"\bis_ascii|\bis_char_boundary\(|" + text + r"(?:as_bytes|bytes|chars|get|to_ascii_\w+)\("
    if cut.is_to_its_end:
        looked += "|" + text + r"(?:starts_with|strip_prefix)\("
    return not re.search(looked, cut.before) and _is_known_as_text(cut.name, cut.before)


def _is_cut_by_copy(cut: TextCut) -> bool:
    """Whether a text is cut at a place that was found in its copy in lower or upper case, where a
    letter may take more bytes, or fewer, than in the text."""
    for copy in COPY_IN_ANOTHER_CASE_RE.finditer(cut.before):
        if copy.group(2) != cut.name:
            continue
        in_copy = r"\b" + copy.group(1) + r"\s*(?:\[[^\[\]]*\])?\s*\.\s*(?:r?find|r?match_indices|len)\("
        after = cut.before[copy.end() :]
        for place in cut.places:
            if re.search(in_copy, place):
                return True
            for word in re.findall(r"\b[a-z_]\w*\b", place):
                made = re.findall(
                    r"\b(?:let|for)\b[^=;{]*\b" + word + r"\b[^=;{]*(?:=|\bin\b)([^;{]*)", after
                )
                if made and re.search(in_copy, made[-1]):
                    return True
    return False


def find_text_cuts(source: str) -> List[Tuple[int, str]]:
    """Where production code cuts a text at a number of bytes after asking only how long the text
    is, or at a place that was found in its copy in another case. Texts are told from bytes and
    lists by what the function says of them: one that is a field goes unseen."""
    asked = _names_asked_for_their_length(source)
    asked.update(copy.group(2) for copy in COPY_IN_ANOTHER_CASE_RE.finditer(source))
    if not any(_name_before(source, cut.start()) in asked for cut in CUT_RE.finditer(source)):
        return []

    lines, _ = split_prod_and_test_lines(source)
    code = "\n".join(line for _, line in lines)
    depths = [len(line) - len(line.lstrip()) for _, line in lines]
    heads = [index for index, (_, line) in enumerate(lines) if FN_DECL_RE.match(line)]
    found: List[Tuple[int, str]] = []
    for cut in CUT_RE.finditer(code):
        name = _name_before(code, cut.start())
        if name not in asked:
            continue
        own_length = re.compile(re.escape(name) + r"\s*\.\s*len\(\)(?:\s*-.*)?", re.DOTALL)
        start, end, at = (place or "" for place in cut.groups())
        index = code.count("\n", 0, cut.start())
        head = max((i for i in heads if i <= index and depths[i] <= depths[index]), default=index)
        line_start = code.rfind("\n", 0, cut.start()) + 1
        before = "\n".join(line for _, line in lines[head:index])
        text_cut = TextCut(
            name=name,
            places=tuple(p for p in (start, end, at) if p and not own_length.fullmatch(p)),
            is_to_its_end=not at and (not end or bool(own_length.fullmatch(end))),
            before=before + "\n" + code[line_start : cut.start()],
        )
        if _is_cut_by_number(text_cut) or _is_cut_by_copy(text_cut):
            found.append((lines[index][0], re.sub(r"\s+", "", name + cut.group(0))))
    return found


def check_text_cuts(root: pathlib.Path) -> int:
    """Checks that production code cuts a text only where one of its characters ends."""
    checked_files = 0
    violations: List[str] = []
    for base in (root / "rust" / "crates", root / "rust" / "bins", root / "ee" / "Rust"):
        for src_dir in sorted(base.glob("*/src")):
            for rs_file in sorted(src_dir.rglob("*.rs")):
                if is_test_only_path(rs_file):
                    continue
                checked_files += 1
                rel = rs_file.relative_to(root).as_posix()
                text = rs_file.read_text(encoding="utf-8", errors="replace")
                for line, cut in find_text_cuts(text):
                    violations.append("{}:{}: {}".format(rel, line, cut))

    if violations:
        print(
            "FAIL: a text is cut where a character may not end, and the work at hand ends there "
            "for a name in another script:",
            file=sys.stderr,
        )
        for violation in violations:
            print("  " + violation, file=sys.stderr)
        print(
            "`text.get(..n)`, `text.split_at_checked(n)` and `text.strip_prefix(..)` cut a text "
            "only between two characters, and `text.floor_char_boundary(n)` is the last place "
            "before `n` to do so. A place that is searched whatever the case is searched in "
            "`text.to_ascii_lowercase()`: every place in it is the same one in the text.",
            file=sys.stderr,
        )
        return 1

    print("ok  no text is cut at a mere number of bytes across {} source files.".format(checked_files))
    return 0


def find_dropped_job_error_causes(source: str) -> List[Tuple[int, str]]:
    """Where production code turns an error into `HandlerError::Failed(...)` as text alone,
    dropping its `source()` cause chain instead of calling `HandlerError::caused_by` or
    `HandlerError::failed_because`."""
    if "HandlerError" not in source:
        return []
    prod_lines, _ = split_prod_and_test_lines(source)
    code = "\n".join(line for _, line in prod_lines)
    raw_lines = source.splitlines()
    seen: Set[int] = set()
    found: List[Tuple[int, str]] = []

    def record(pos: int) -> None:
        idx = code.count("\n", 0, pos)
        lineno = prod_lines[idx][0]
        if lineno not in seen:
            seen.add(lineno)
            found.append((lineno, raw_lines[lineno - 1].strip()))

    for m in HANDLER_FAILED_TO_STRING_RE.finditer(code):
        record(m.start())

    for rx, has_type in (
        (HANDLER_MAP_ERR_FORMAT_RE, True),
        (HANDLER_TYPED_CLOSURE_FORMAT_RE, True),
        (HANDLER_ERR_ARM_FORMAT_RE, False),
        (HANDLER_TYPED_FN_FORMAT_RE, True),
    ):
        for m in rx.finditer(code):
            var = m.group(1)
            ty = re.sub(r"\s+", "", m.group(2) or "") if has_type else ""
            if ty in NON_ERROR_HANDLER_TYPES or ty.startswith("&'"):
                continue
            h_idx = code.count("\n", 0, m.end())
            h_line = prod_lines[h_idx][0]
            snippet = "\n".join(raw_lines[h_line - 1 : min(len(raw_lines), h_line + 8)])
            if re.search(
                r"\{" + re.escape(var) + r"(?:[:}]|\.)|[,(]\s*&?" + re.escape(var) + r"\b",
                snippet,
            ):
                record(m.end() - 1)

    for m in HANDLER_DISPLAY_FN_RE.finditer(code):
        record(m.start())

    found.sort()
    return found


def check_job_error_causes(root: pathlib.Path) -> int:
    """Checks that production job handlers preserve error cause chains via
    `HandlerError::caused_by` / `HandlerError::failed_because`."""
    checked_files = 0
    violations: List[Tuple[str, int, str]] = []
    for base in (root / "rust" / "crates", root / "rust" / "bins", root / "ee" / "Rust"):
        if not base.is_dir():
            continue
        for src_dir in sorted(base.glob("*/src")):
            for rs_file in sorted(src_dir.rglob("*.rs")):
                if is_test_only_path(rs_file):
                    continue
                checked_files += 1
                text = rs_file.read_text(encoding="utf-8", errors="replace")
                for lineno, snippet in find_dropped_job_error_causes(text):
                    rel = rs_file.relative_to(root).as_posix()
                    violations.append((rel, lineno, snippet))

    if violations:
        print(
            "FAIL: found {} place(s) that turn an error into `HandlerError::Failed(...)` "
            "as words alone, losing its `Caused by:` chain:".format(len(violations)),
            file=sys.stderr,
        )
        for rel, lineno, snippet in violations:
            print("  {}:{}: {}".format(rel, lineno, snippet), file=sys.stderr)
        print(
            "Use `HandlerError::caused_by(&err)` (or `HandlerError::failed_because(format!(...), &err)` "
            "when adding context, or `support::failed`) so Background Queues keeps every cause.",
            file=sys.stderr,
        )
        return 1

    print(
        "ok  0 job handlers drop error causes into `HandlerError::Failed` across {} source files.".format(
            checked_files
        )
    )
    return 0


def find_ad_hoc_nul_sanitization(source: str) -> List[Tuple[int, str]]:
    """Returns `(line_number, snippet)` for production code that replaces or strips `\\0`
    ad hoc instead of using `ou_wire::storable_text`, `storable_json`, `strip_nul`,
    or `ou_db_pg::{StorableText, StorableJson}` (#21751).
    """
    if "\\0" not in source and "\\u{0" not in source and "\\x00" not in source:
        return []
    prod_lines, _ = split_prod_and_test_lines(source)
    prod_line_numbers = {lineno for lineno, _ in prod_lines}
    raw_lines = source.splitlines()
    # Keep only production lines (blanking out test lines and line comments) so line numbers match.
    masked_lines: List[str] = []
    for idx, line in enumerate(raw_lines, start=1):
        if idx not in prod_line_numbers:
            masked_lines.append("")
            continue
        # Remove `//` comments outside string/char literals while preserving literal `\0`.
        in_str = False
        in_char = False
        escaped = False
        cut = len(line)
        i = 0
        while i < len(line):
            ch = line[i]
            if escaped:
                escaped = False
                i += 1
                continue
            if (in_str or in_char) and ch == "\\":
                escaped = True
                i += 1
                continue
            if not in_char and ch == '"':
                in_str = not in_str
            elif not in_str and ch == "'":
                # Skip lifetime ticks like `'a` that do not close a char literal.
                if in_char:
                    in_char = False
                elif i + 2 < len(line) and (
                    line[i + 2] == "'"
                    or (line[i + 1] == "\\" and "'" in line[i + 2 : i + 10])
                ):
                    in_char = True
            elif not in_str and not in_char and ch == "/" and i + 1 < len(line) and line[i + 1] == "/":
                cut = i
                break
            i += 1
        masked_lines.append(line[:cut])

    joined = "\n".join(masked_lines)
    findings: List[Tuple[int, str]] = []
    for match in AD_HOC_NUL_REPLACE_RE.finditer(joined):
        lineno = joined.count("\n", 0, match.start()) + 1
        snippet = raw_lines[lineno - 1].strip()
        findings.append((lineno, snippet))
    return findings


def check_nul_sanitization(root: pathlib.Path) -> int:
    """Fails if production Rust code replaces or strips `\\0` outside `ou-wire` (#21751)."""
    scan_roots = [
        root / "rust" / "crates",
        root / "rust" / "bins",
    ]
    ee_root = root / "ee" / "Rust"
    if ee_root.is_dir():
        scan_roots.append(ee_root)

    checked_files = 0
    violations: List[Tuple[str, int, str]] = []

    for base in scan_roots:
        if not base.is_dir():
            continue
        for src_dir in sorted(base.glob("*/src")):
            if not src_dir.is_dir():
                continue
            for rs_file in sorted(src_dir.rglob("*.rs")):
                if is_test_only_path(rs_file):
                    continue
                rel = rs_file.relative_to(root).as_posix()
                checked_files += 1
                if rel == NUL_SANITIZATION_OWNER:
                    continue
                text = rs_file.read_text(encoding="utf-8")
                for lineno, snippet in find_ad_hoc_nul_sanitization(text):
                    violations.append((rel, lineno, snippet))

    if violations:
        print(
            "FAIL: {} ad-hoc NUL (`\\0`) sanitization site(s) outside `{}`:".format(
                len(violations), NUL_SANITIZATION_OWNER
            ),
            file=sys.stderr,
        )
        for rel, lineno, snippet in violations:
            print("  {}:{}: {}".format(rel, lineno, snippet), file=sys.stderr)
        print(
            "Use `ou_wire::{storable_text, storable_json, strip_nul, strip_nul_json}` "
            "or `ou_db_pg::{StorableText, StorableJson}` instead (#21751).",
            file=sys.stderr,
        )
        return 1

    print(
        "ok  0 ad-hoc NUL (`\\0`) sanitization sites outside `{}` across {} source files.".format(
            NUL_SANITIZATION_OWNER, checked_files
        )
    )
    return 0


def scan_source_file_sizes(
    source: str,
    max_file_lines: int = MAX_PROD_FILE_LINES,
    max_fn_lines: int = MAX_PROD_FN_LINES,
) -> Tuple[int, List[Tuple[int, str, int]]]:
    """Returns `(prod_line_count, [(start_line, fn_name, fn_line_count), ...])` for
    production functions exceeding `max_fn_lines`.
    """
    prod_lines, _ = split_prod_and_test_lines(source)
    prod_count = len(prod_lines)

    long_fns: List[Tuple[int, str, int]] = []
    # Stack of active functions: (name, start_line, brace_depth_at_entry, waiting_open_brace)
    active_fns: List[Tuple[str, int, int, bool]] = []
    brace_depth = 0
    pending_cfg_test_fn = False

    for lineno, code in prod_lines:
        stripped = code.strip()
        if CFG_TEST_RE.match(stripped):
            pending_cfg_test_fn = True
            continue

        fn_match = FN_DECL_RE.match(code)
        if fn_match:
            fn_name = fn_match.group(1)
            if pending_cfg_test_fn:
                pending_cfg_test_fn = False
            else:
                # Ignore trait method signatures without bodies (`fn foo();`).
                opens = code.count("{")
                closes = code.count("}")
                if ";" in code and opens == 0:
                    pass
                else:
                    entry_depth = brace_depth
                    brace_depth += opens - closes
                    if opens > 0:
                        if brace_depth <= entry_depth:
                            fn_len = 1
                            if fn_len > max_fn_lines:
                                long_fns.append((lineno, fn_name, fn_len))
                        else:
                            active_fns.append((fn_name, lineno, entry_depth, False))
                    else:
                        active_fns.append((fn_name, lineno, entry_depth, True))
                    continue
        elif stripped != "" and not stripped.startswith("#["):
            pending_cfg_test_fn = False

        opens = code.count("{")
        closes = code.count("}")
        brace_depth += opens - closes

        next_active: List[Tuple[str, int, int, bool]] = []
        for fn_name, start_line, entry_depth, waiting in active_fns:
            if waiting:
                if opens > 0:
                    if brace_depth <= entry_depth:
                        fn_len = lineno - start_line + 1
                        if fn_len > max_fn_lines:
                            long_fns.append((start_line, fn_name, fn_len))
                    else:
                        next_active.append((fn_name, start_line, entry_depth, False))
                elif ";" in code:
                    # Multi-line trait signature ending in `;`, no body.
                    pass
                else:
                    next_active.append((fn_name, start_line, entry_depth, True))
            else:
                if brace_depth <= entry_depth:
                    fn_len = lineno - start_line + 1
                    if fn_len > max_fn_lines:
                        long_fns.append((start_line, fn_name, fn_len))
                else:
                    next_active.append((fn_name, start_line, entry_depth, False))
        active_fns = next_active

    return prod_count, long_fns


def check_file_sizes(root: pathlib.Path) -> int:
    """Checks hand-written production Rust files against the #14410 2,000-line file
    and 300-line function ceilings.
    """
    scan_roots = [
        root / "rust" / "crates",
        root / "rust" / "bins",
    ]
    ee_root = root / "ee" / "Rust"
    if ee_root.is_dir():
        scan_roots.append(ee_root)

    checked_files = 0
    oversized_files: List[Tuple[str, int]] = []
    oversized_fns: List[Tuple[str, int, str, int]] = []

    for base in scan_roots:
        if not base.is_dir():
            continue
        for src_dir in sorted(base.glob("*/src")):
            if not src_dir.is_dir():
                continue
            for rs_file in sorted(src_dir.rglob("*.rs")):
                if is_test_only_path(rs_file):
                    continue
                rel = rs_file.relative_to(root).as_posix()
                text = rs_file.read_text(encoding="utf-8", errors="replace")
                header = "\n".join(text.splitlines()[:10])
                if "@generated" in header or "DO NOT EDIT" in header:
                    continue
                checked_files += 1
                prod_lines, long_fns = scan_source_file_sizes(text)
                exempt_file_size = (
                    rel in STATIC_DATA_FILE_ALLOWLIST
                    or has_documented_file_size_exception(text)
                )
                if prod_lines > MAX_PROD_FILE_LINES and not exempt_file_size:
                    oversized_files.append((rel, prod_lines))
                for start_line, fn_name, fn_len in long_fns:
                    oversized_fns.append((rel, start_line, fn_name, fn_len))

    if oversized_files or oversized_fns:
        if oversized_files:
            print(
                "FAIL: {} production file(s) exceed {} lines:".format(
                    len(oversized_files), MAX_PROD_FILE_LINES
                ),
                file=sys.stderr,
            )
            for rel, count in sorted(oversized_files, key=lambda x: -x[1]):
                print("  {}: {} prod lines".format(rel, count), file=sys.stderr)
        if oversized_fns:
            print(
                "FAIL: {} production function(s) exceed {} lines:".format(
                    len(oversized_fns), MAX_PROD_FN_LINES
                ),
                file=sys.stderr,
            )
            for rel, line, fn_name, count in sorted(oversized_fns, key=lambda x: -x[3]):
                print("  {}:{}: fn {} ({} lines)".format(rel, line, fn_name, count), file=sys.stderr)
        return 1

    print(
        "ok  0 files > {} prod lines and 0 functions > {} lines across {} source files.".format(
            MAX_PROD_FILE_LINES, MAX_PROD_FN_LINES, checked_files
        )
    )
    return 0


def run_self_test() -> int:
    """Runs unit tests for this script's scanners."""
    total_tests = 0

    dead_code_cases: Sequence[Tuple[str, str, List[int]]] = [
        (
            "single-line allow",
            "#[allow(dead_code)]\nfn unused() {}\n",
            [1],
        ),
        (
            "inner crate allow",
            "#![allow(unused_variables, dead_code)]\n",
            [1],
        ),
        (
            "cfg_attr allow",
            "#[cfg_attr(not(test), allow(dead_code))]\nfn helper() {}\n",
            [1],
        ),
        (
            "multiline allow",
            "#[allow(\n    clippy::all,\n    dead_code,\n)]\nfn helper() {}\n",
            [1],
        ),
        (
            "commented allow ignored",
            "// #[allow(dead_code)]\n/// #[allow(dead_code)]\nfn real() {}\n",
            [],
        ),
        (
            "string literal ignored",
            'const EXAMPLE: &str = "#[allow(dead_code)]";\n',
            [],
        ),
        (
            "cfg(test) mod block ignored, code after still scanned",
            (
                "fn ok() {}\n"
                "#[cfg(test)]\n"
                "mod tests {\n"
                "    #[allow(dead_code)]\n"
                "    fn fixture() { let _ = { 1 }; }\n"
                "}\n"
                "#[allow(dead_code)]\n"
                "fn leaked_after_tests() {}\n"
            ),
            [7],
        ),
        (
            "external cfg(test) mod declaration does not swallow rest of file",
            (
                "#[cfg(test)]\n"
                "mod tests;\n"
                "#[allow(dead_code)]\n"
                "fn still_production() {}\n"
            ),
            [3],
        ),
        (
            "cfg(test) free function with allow(dead_code) is caught",
            (
                "#[cfg(test)]\n"
                "#[allow(dead_code)]\n"
                "fn unused_test_helper() {}\n"
            ),
            [2],
        ),
    ]
    for name, src, expected_lines in dead_code_cases:
        total_tests += 1
        actual_lines = [line for line, _ in scan_source_for_dead_code_allows(src)]
        if actual_lines != expected_lines:
            print(
                "FAIL dead_code self-test {!r}: expected lines {}, got {}".format(
                    name, expected_lines, actual_lines
                ),
                file=sys.stderr,
            )
            return 1

    dep_cases: Sequence[Tuple[str, str, object, str, bool]] = [
        ("hyphenated crate via use", "serde-json", {}, "use serde_json::Value;", True),
        ("md-5 alias resolves to md5", "md-5", {}, "use md5::Digest;", True),
        (
            "renamed package uses TOML key",
            "my-http",
            {"package": "http"},
            "use my_http::StatusCode;",
            True,
        ),
        (
            "local variable name does not count as crate use",
            "bytes",
            {},
            "fn work(bytes: &[u8]) { let _ = bytes.len(); }",
            False,
        ),
        (
            "comment mentioning crate does not count",
            "hmac",
            {},
            strip_line_comment_and_strings("// uses hmac::Hmac in another crate"),
            False,
        ),
        (
            "proc-macro attribute counts as crate use",
            "async-trait",
            {},
            "#[async_trait]\nimpl Foo for Bar {}",
            True,
        ),
        (
            "qualified path counts as crate use",
            "ou-crypto",
            {},
            "let h = ou_crypto::hmac_sha256_hex(k, d);",
            True,
        ),
    ]
    for name, dep_key, spec, code, expected in dep_cases:
        total_tests += 1
        actual = dependency_referenced_in_code(dep_key, spec, code)
        if actual != expected:
            print(
                "FAIL unused_deps self-test {!r}: expected {}, got {}".format(
                    name, expected, actual
                ),
                file=sys.stderr,
            )
            return 1

    # A module can come from another crate's folder: what it uses, this crate uses.
    total_tests += 1
    crate_files = {
        "Cargo.toml": '[workspace]\nmembers = ["shop"]\n',
        "shop/Cargo.toml": (
            '[package]\nname = "shop"\n[dependencies]\nin-a-test-module = "1"\n'
            '[dev-dependencies]\nin-a-module = "1"\nin-its-module = "1"\n'
            'in-a-comment = "1"\nnowhere = "1"\n'
        ),
        "shop/src/lib.rs": (
            '#[cfg(test)]\n#[path = "../../kit/tests/clock.rs"]\nmod clock;\n'
        ),
        "shop/tests/orders.rs": (
            '#[path = "../../kit/tests/logged/mod.rs"]\nmod logged;\n'
            '// #[path = "../../kit/tests/old.rs"]\n// mod old;\n'
        ),
        "kit/tests/clock.rs": "use in_a_test_module::Clock;\n",
        "kit/tests/logged/mod.rs": (
            '#[path = "../lines.rs"]\npub mod lines;\nuse in_a_module::Layer;\n'
        ),
        "kit/tests/lines.rs": (
            '#[path = "logged/mod.rs"]\nmod logged;\nuse in_its_module::Line;\n'
        ),
        "kit/tests/old.rs": "use in_a_comment::Nothing;\n",
    }
    with tempfile.TemporaryDirectory() as folder:
        for name, text in crate_files.items():
            path = pathlib.Path(folder, name)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        _, found = check_unused_deps_in_workspace(pathlib.Path(folder), pathlib.Path(folder))
    expected_findings = [
        "shop/Cargo.toml: [dependencies] `in-a-test-module` is only used in tests"
        " — move it to [dev-dependencies]",
        "shop/Cargo.toml: [dev-dependencies] `in-a-comment` is unused",
        "shop/Cargo.toml: [dev-dependencies] `nowhere` is unused",
    ]
    if found != expected_findings:
        print("FAIL module_with_a_path self-test: {}".format(found), file=sys.stderr)
        return 1

    # Verify fallback TOML parser handles workspace & target dependency sections.
    total_tests += 1
    sample_toml = (
        '[package]\nname = "demo"\n\n'
        "[dependencies]\n"
        "bytes.workspace = true\n"
        'my-http = { package = "http", optional = true }\n'
        "[target.'cfg(unix)'.dependencies]\n"
        "libc.workspace = true\n"
    )
    parsed = parse_toml_fallback(sample_toml)
    deps, _, _, ws_used = collect_crate_dependencies(parsed)
    if set(deps.keys()) != {"bytes", "my-http", "libc"} or ws_used != {"bytes", "libc"}:
        print(
            "FAIL fallback TOML self-test: deps={}, ws_used={}".format(
                sorted(deps.keys()), sorted(ws_used)
            ),
            file=sys.stderr,
        )
        return 1

    # Verify file-size and function-length scanner excludes #[cfg(test)] mod blocks.
    total_tests += 1
    body_ok = "\n".join("    let x = {};".format(i) for i in range(4))
    body_long = "\n".join("    let x = {};".format(i) for i in range(10))
    size_src = (
        "fn short_prod() {\n"
        + body_ok
        + '\n    let _ = "}"; // ignored brace\n}\n'
        + "pub async fn long_prod(\n    arg: u32,\n) {\n"
        + body_long
        + "\n}\n"
        + "#[cfg(test)]\nmod tests {\n    fn huge_test() {\n"
        + body_long
        + "\n"
        + body_long
        + "\n    }\n}\n"
    )
    prod_count, long_fns = scan_source_file_sizes(size_src, max_file_lines=100, max_fn_lines=8)
    if prod_count != 21 or len(long_fns) != 1 or long_fns[0] != (8, "long_prod", 14):
        print(
            "FAIL file_sizes self-test: prod_count={}, long_fns={}".format(
                prod_count, long_fns
            ),
            file=sys.stderr,
        )
        return 1

    # Verify char/byte literals (`'{'`, `'}'`, `b'{'`, `b'}'`, `'\''`, `'"'`),
    # raw/multiline strings, and nested block comments never corrupt brace depth
    # while lifetimes (`'a`) remain intact.
    total_tests += 1
    tricky_braces_src = (
        "fn uses_char_braces<'a>(s: &'a str, b: u8) -> bool {\n"
        "    if s.starts_with('{') || b == b'{' || s.ends_with('}') || b == b'}' {\n"
        "        let _quote = '\\'';\n"
        "        let _dquote = '\"';\n"
        "        let _raw = r#\"{\n            {{{\n        \"#;\n"
        "        /* nested /* {{{ */ comment with { */\n"
        "        return true;\n"
        "    }\n"
        "    false\n"
        "}\n"
        "fn following_short_fn() {\n"
        "    let _ = 1;\n"
        "    let _ = 2;\n"
        "    let _ = 3;\n"
        "    let _ = 4;\n"
        "}\n"
    )
    tricky_prod, tricky_long = scan_source_file_sizes(
        tricky_braces_src, max_file_lines=100, max_fn_lines=12
    )
    if tricky_prod != 18 or tricky_long:
        print(
            "FAIL tricky_braces self-test: prod={}, long_fns={}".format(
                tricky_prod, tricky_long
            ),
            file=sys.stderr,
        )
        return 1

    # Verify documented static data-table headers in the top 30 lines are recognized.
    header_cases: Sequence[Tuple[str, str, bool]] = [
        (
            "markdown heading why this file exceeds",
            "//! Module doc\n//!\n//! # Why this file exceeds 2,000 lines (`#14410`)\n",
            True,
        ),
        (
            "plain why this file exceeds",
            "// Why this file exceeds 2,000 lines: static catalog table\n",
            True,
        ),
        (
            "file length note exceeds",
            "//! File length note (#14410): this file exceeds 2,000 lines because it is static.\n",
            True,
        ),
        (
            "string literal inside code is not a header comment",
            'const NOTE: &str = "Why this file exceeds 2,000 lines";\n',
            False,
        ),
        (
            "comment past line 30 is ignored",
            ("\n" * 35) + "//! # Why this file exceeds 2,000 lines\n",
            False,
        ),
    ]
    for name, src, expected in header_cases:
        total_tests += 1
        actual = has_documented_file_size_exception(src)
        if actual != expected:
            print(
                "FAIL documented_header self-test {!r}: expected {}, got {}".format(
                    name, expected, actual
                ),
                file=sys.stderr,
            )
            return 1

    valkey_cases: Sequence[Tuple[str, str, List[int]]] = [
        ("the field of the datastores", "let a = 1;\nlet cache = datastores.cache.clone();\n", [2]),
        (
            "the field, on lines of its own",
            "let cache = context\n    .datastores\n    .cache\n    .clone();\n",
            [2],
        ),
        ("a cache that is asked for Valkey", "if let Some(v) = cache.as_valkey() {}\n", [1]),
        ("the field of a job's parts", "read(deps.valkey.as_deref()).await;\n", [1]),
        (
            "the server's cache",
            "let a = datastores.cache_backend();\nlet b = deps.cache.get(key).await;\n",
            [],
        ),
        (
            "a lock, and what comes after it",
            "let locks = Semaphore::from_backend(\n    datastores.cache.as_deref(),\n);\n"
            "let cache = datastores.cache.clone();\n",
            [4],
        ),
        (
            "a comment and a test",
            "// not `datastores.cache`\n#[cfg(test)]\nmod tests {\n    fn a() { cache.as_valkey(); }\n}\n",
            [],
        ),
    ]
    for name, src, expected_places in valkey_cases:
        total_tests += 1
        found = find_valkey_itself(src)
        if found != expected_places:
            print(
                "FAIL without_valkey self-test {!r}: expected {}, got {}".format(
                    name, expected_places, found
                ),
                file=sys.stderr,
            )
            return 1

    named = read_cache_keys(
        "# A comment.\n\n== May be lost: a lock\nlock-of-a\n\n== Copied: `copied_keys_start`\ncount\n"
    )
    key_cases: Sequence[Tuple[str, str, List[Tuple[int, str, str]]]] = [
        ("one that is named", 'pub const A_NAMESPACE: &str = "lock-of-a";\n', []),
        ("one that begins like a copied one", 'const B_KEY_PREFIX: &str = "count-of-b:";\n', []),
        (
            "one that begins like another",
            'const LOCK_NAMESPACE: &str = "lock-of-a-b";\n',
            [(1, "LOCK_NAMESPACE", "lock-of-a-b")],
        ),
        (
            "one on a line of its own",
            "// Where it is kept.\npub(crate) const REMINDED_CACHE_KEY_PREFIX: &'static str =\n"
            '    "reminded-";\n',
            [(2, "REMINDED_CACHE_KEY_PREFIX", "reminded")],
        ),
        ("a constant of something else", 'const TITLE: &str = "a-title";\n', []),
        (
            "one of a test",
            '#[cfg(test)]\nmod tests {\n    const C_NAMESPACE: &str = "c";\n}\n',
            [],
        ),
    ]
    for name, src, expected_keys in key_cases:
        total_tests += 1
        found_keys = find_unnamed_cache_keys(src, named)
        if found_keys != expected_keys:
            print(
                "FAIL cache_keys self-test {!r}: expected {}, got {}".format(
                    name, expected_keys, found_keys
                ),
                file=sys.stderr,
            )
            return 1

    text_cut_cases: Sequence[Tuple[str, str, List[Tuple[int, str]]]] = [
        (
            "a length, then a number",
            "fn a(value: &str) -> bool {\n    let text = value.trim();\n"
            '    text.len() > PREFIX.len() && text[..PREFIX.len()] == *"data-store:"\n}\n',
            [(3, "text[..PREFIX.len()]")],
        ),
        (
            "a length that is too short",
            "fn a(value: &str) -> Option<&str> {\n    if value.len() < 36 {\n        return None;\n"
            "    }\n    let (id, _) = value.split_at(36);\n    Some(id)\n}\n",
            [(5, "value.split_at(36)")],
        ),
        (
            "a part of a text",
            'fn a(text: &str) {\n    let rest = &text[text.find("=")..];\n    if rest.len() == 64 {\n'
            "        b(&rest[..32], &rest[32..]);\n    }\n}\n",
            [(4, "rest[..32]"), (4, "rest[32..]")],
        ),
        (
            "what it starts with says nothing of a later place",
            'fn a(host: &str) {\n    if host.len() == 4 && host.starts_with("fe") {\n'
            "        b(&host[2..3]);\n    }\n}\n",
            [(3, "host[2..3]")],
        ),
        (
            "a place of a copy in lower case",
            "fn a(message: &str) -> Option<&str> {\n    let lower = message.to_lowercase();\n"
            '    let at = lower.find("version ")?;\n    Some(&message[at + 8..])\n}\n',
            [(4, "message[at+8..]")],
        ),
        (
            "a copy in lower case of ASCII alone",
            "fn a(message: &str) -> Option<&str> {\n    let lower = message.to_ascii_lowercase();\n"
            '    let at = lower.find("version ")?;\n    Some(&message[at + 8..])\n}\n',
            [],
        ),
        (
            "a place where a character is known to end",
            'fn a(text: &str) {\n    if text.len() > 5 && text.starts_with("psql:") {\n'
            "        b(&text[5..]);\n    }\n    if text.len() > 5 && text.is_char_boundary(5) {\n"
            "        b(&text[..5]);\n    }\n}\n",
            [],
        ),
        (
            "what is in quotes",
            "fn a(text: &str) {\n    if text.len() >= 2 && text.starts_with('\"') && text.ends_with('\"') {\n"
            "        b(&text[1..text.len() - 1]);\n    }\n}\n",
            [],
        ),
        (
            "bytes, a list, and a text that was looked at",
            "fn a(bytes: &[u8], names: &[String], id: &str) {\n    if bytes.len() > 3 && names.len() > 3 {\n"
            "        b(&bytes[..3], &names[..3]);\n    }\n"
            "    if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {\n"
            "        b(&id[..8]);\n    }\n}\n",
            [],
        ),
        (
            "another function's text, and a test's",
            "fn a(name: &str) -> bool {\n    name.len() > 5\n}\nfn b(name: &str) {\n    c(&name[..5]);\n}\n"
            "#[cfg(test)]\nmod tests {\n    fn d(name: &str) {\n        if name.len() > 5 {\n"
            "            c(&name[..5]);\n        }\n    }\n}\n",
            [],
        ),
    ]
    for name, src, expected_cuts in text_cut_cases:
        total_tests += 1
        found_cuts = find_text_cuts(src)
        if found_cuts != expected_cuts:
            print(
                "FAIL text_cuts self-test {!r}: expected {}, got {}".format(
                    name, expected_cuts, found_cuts
                ),
                file=sys.stderr,
            )
            return 1

    job_cause_cases: Sequence[Tuple[str, str, List[int]]] = [
        (
            "err.to_string() in HandlerError::Failed",
            "fn run() -> Result<(), HandlerError> {\n"
            "    work().map_err(|err| HandlerError::Failed(err.to_string()))\n"
            "}\n",
            [2],
        ),
        (
            "describe(err) in HandlerError::Failed",
            "fn run() -> Result<(), HandlerError> {\n"
            "    work().map_err(|error| HandlerError::Failed(describe(error)))\n"
            "}\n",
            [2],
        ),
        (
            "format! wrapping error in map_err",
            "fn run() -> Result<(), HandlerError> {\n"
            "    work().map_err(|err| {\n"
            '        HandlerError::Failed(format!("failed: {err}"))\n'
            "    })\n"
            "}\n",
            [3],
        ),
        (
            "format! wrapping error in Err arm",
            "fn run() -> Result<(), HandlerError> {\n"
            "    match work() {\n"
            "        Ok(()) => Ok(()),\n"
            '        Err(err) => Err(HandlerError::Failed(format!("boom: {err}"))),\n'
            "    }\n"
            "}\n",
            [4],
        ),
        (
            "typed closure wrapping sqlx::Error in format!",
            "fn run() {\n"
            '    let f = |error: sqlx::Error| HandlerError::Failed(format!("db: {error}"));\n'
            "}\n",
            [2],
        ),
        (
            "Display helper returning HandlerError::Failed",
            "fn job_err(err: impl fmt::Display) -> HandlerError {\n"
            "    HandlerError::Failed(err.to_string())\n"
            "}\n",
            [1, 2],
        ),
        (
            "caused_by and failed_because are clean",
            "fn run() -> Result<(), HandlerError> {\n"
            "    work().map_err(|err| HandlerError::caused_by(&err))?;\n"
            '    work().map_err(|err| HandlerError::failed_because(format!("ctx: {err}"), &err))\n'
            "}\n",
            [],
        ),
        (
            "string constant and typed String closure are allowed",
            "const MSG: &str = \"missing\";\n"
            "fn run() -> Result<(), HandlerError> {\n"
            "    let refused = |why: String| HandlerError::Failed(format!(\"bad: {why}\"));\n"
            "    if false { return Err(HandlerError::Failed(MSG.to_string())); }\n"
            '    Err(HandlerError::Failed("plain message".to_string()))\n'
            "}\n",
            [],
        ),
        (
            "tests module ignored",
            "#[cfg(test)]\nmod tests {\n"
            "    fn t() { let _ = work().map_err(|e| HandlerError::Failed(e.to_string())); }\n"
            "}\n",
            [],
        ),
    ]
    for name, src, expected_lines in job_cause_cases:
        total_tests += 1
        actual_lines = [line for line, _ in find_dropped_job_error_causes(src)]
        if actual_lines != expected_lines:
            print(
                "FAIL job_error_causes self-test {!r}: expected lines {}, got {}".format(
                    name, expected_lines, actual_lines
                ),
                file=sys.stderr,
            )
            return 1

    nul_cases: Sequence[Tuple[str, str, List[int]]] = [
        (
            "replace nul with replacement char",
            'fn f(s: &str) -> String {\n    s.replace(\'\\0\', "\\u{FFFD}")\n}\n',
            [2],
        ),
        (
            "replace unicode nul escape",
            'fn f(s: &str) -> String {\n    s.replace(\'\\u{0}\', "")\n}\n',
            [2],
        ),
        (
            "retain non-nul",
            "fn f(s: &mut String) {\n    s.retain(|c| c != '\\0');\n}\n",
            [2],
        ),
        (
            "chars filter non-nul",
            "fn f(s: &str) -> String {\n    s.chars().filter(|c| *c != '\\0').collect()\n}\n",
            [2],
        ),
        (
            "ou_wire helper and split on nul are allowed",
            "fn f(s: &str) -> String {\n    let _ = ou_wire::storable_text(s);\n"
            "    s.split('\\0').collect::<Vec<_>>().join(\" \")\n}\n",
            [],
        ),
        (
            "comment and cfg(test) ignored",
            "// s.replace('\\0', \"\")\n#[cfg(test)]\nmod tests {\n"
            "    fn t(s: &str) { let _ = s.replace('\\0', \"\"); }\n}\n",
            [],
        ),
    ]
    for name, src, expected_lines in nul_cases:
        total_tests += 1
        actual_lines = [line for line, _ in find_ad_hoc_nul_sanitization(src)]
        if actual_lines != expected_lines:
            print(
                "FAIL nul_sanitization self-test {!r}: expected lines {}, got {}".format(
                    name, expected_lines, actual_lines
                ),
                file=sys.stderr,
            )
            return 1

    print("ok  {} self-tests passed.".format(total_tests))
    return 0


def main(argv: Sequence[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check-dead-code",
        action="store_true",
        help="Fail on production `allow(dead_code)` suppressions.",
    )
    parser.add_argument(
        "--check-unused-deps",
        action="store_true",
        help="Fail on unused, test-only, or orphaned Cargo dependencies.",
    )
    parser.add_argument(
        "--check-unreachable-pub",
        action="store_true",
        help="Run `cargo clippy --lib --no-deps -- -D unreachable-pub` on clean library crates.",
    )
    parser.add_argument(
        "--check-file-sizes",
        action="store_true",
        help="Check hand-written production files <= 2,000 lines and functions <= 300 lines.",
    )
    parser.add_argument(
        "--check-without-valkey",
        action="store_true",
        help="Fail on production code that takes Valkey itself without being named for it, and on "
        "cache keys of which nobody said what becomes of them when the cache starts empty.",
    )
    parser.add_argument(
        "--check-text-cuts",
        action="store_true",
        help="Fail on production code that cuts a text where a character may not end.",
    )
    parser.add_argument(
        "--check-job-error-causes",
        action="store_true",
        help="Fail on production code that turns an error into `HandlerError::Failed(...)` "
        "without preserving its cause chain.",
    )
    parser.add_argument(
        "--check-nul-sanitization",
        action="store_true",
        help="Fail on ad-hoc NUL (`\\0`) sanitization outside `ou-wire/src/stored_json.rs`.",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run built-in unit tests for all scanners.",
    )
    args = parser.parse_args(argv)

    run_dead_code = args.check_dead_code or (
        not args.check_unused_deps
        and not args.check_unreachable_pub
        and not args.check_file_sizes
        and not args.check_without_valkey
        and not args.check_text_cuts
        and not args.check_job_error_causes
        and not args.check_nul_sanitization
        and not args.self_test
    )

    root = repo_root()
    if args.self_test:
        rc = run_self_test()
        if rc != 0:
            return rc
    if run_dead_code:
        rc = check_dead_code(root)
        if rc != 0:
            return rc
    if args.check_unused_deps:
        rc = check_unused_deps(root)
        if rc != 0:
            return rc
    if args.check_unreachable_pub:
        rc = check_unreachable_pub(root)
        if rc != 0:
            return rc
    if args.check_file_sizes:
        rc = check_file_sizes(root)
        if rc != 0:
            return rc
    if args.check_without_valkey:
        rc = check_without_valkey(root) or check_cache_keys(root)
        if rc != 0:
            return rc
    if args.check_text_cuts:
        rc = check_text_cuts(root)
        if rc != 0:
            return rc
    if args.check_job_error_causes:
        rc = check_job_error_causes(root)
        if rc != 0:
            return rc
    if args.check_nul_sanitization:
        rc = check_nul_sanitization(root)
        if rc != 0:
            return rc
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
