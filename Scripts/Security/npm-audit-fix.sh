#!/bin/bash

set -o nounset
set -o pipefail

ROOT_DIR="$(pwd)"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
AUDIT_EXCEPTIONS_FILE="${NPM_AUDIT_EXCEPTIONS_FILE:-$ROOT_DIR/Scripts/Security/npm-audit-exceptions.json}"
PRUNE_EXCEPTIONS="${SCRIPT_DIR}/PruneNpmAuditExceptions.js"
EXIT_CODE=0
RESULTS_DIRECTORY="$(mktemp -d)"
trap 'rm -rf "$RESULTS_DIRECTORY"' EXIT

while IFS= read -r -d '' package_json; do
    PROJECT_DIR="$(dirname "$package_json")"
    DISPLAY_DIR="${PROJECT_DIR#./}"

    echo "Running npm audit fix in ${DISPLAY_DIR:-.}"

    if ! cd "$PROJECT_DIR"; then
        echo "Skipping ${DISPLAY_DIR:-.}: cannot change directory" >&2
        EXIT_CODE=1
        continue
    fi

    if [ ! -f "package-lock.json" ] && [ ! -f "npm-shrinkwrap.json" ]; then
        echo "Skipping ${DISPLAY_DIR:-.}: no package-lock.json or npm-shrinkwrap.json"
        cd "$ROOT_DIR"
        continue
    fi

    if ! npm audit fix; then
        echo "npm audit fix failed in ${DISPLAY_DIR:-.}" >&2
        # In this case do not do anyting, just report the error
    fi

    # A fix can take an advisory out of the tree, and the audit gate then
    # fails on the exception that covered it. Drop those exceptions here so
    # the removal is part of the same change and this job's PR stays green.
    audit_result="${RESULTS_DIRECTORY}/audit.json"
    audit_status=0
    npm audit --json > "$audit_result" || audit_status=$?
    if ! node "$PRUNE_EXCEPTIONS" \
        --audit-result "$audit_result" \
        --exceptions "$AUDIT_EXCEPTIONS_FILE" \
        --project "${DISPLAY_DIR:-.}" \
        --npm-status "$audit_status"; then
        echo "::warning::Could not prune audit exceptions for ${DISPLAY_DIR:-.}" >&2
    fi

    cd "$ROOT_DIR"
done < <(
    # The projects npm-audit-check.sh audits, and only those: not installed
    # dependencies, other worktrees (.claude/worktrees/<name>) or build output
    # inside the checkout. find starts at the checkout, as `.`, so -path, which
    # matches the whole path find prints, sees only directories inside it,
    # never the path the checkout itself is at.
    find . \
        -name package.json \
        -not -path '*/node_modules/*' \
        -not -path '*/.git/*' \
        -not -path '*/.claude/*' \
        -not -path '*/.codex/*' \
        -not -path '*/build/*' \
        -not -path '*/dist/*' \
        -not -path '*/coverage/*' \
        -not -path '*/.cache/*' \
        -print0
)

exit $EXIT_CODE
