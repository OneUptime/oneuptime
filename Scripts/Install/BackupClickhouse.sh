#!/usr/bin/env bash
#
# ClickHouse's part of `npm run backup` and `npm run restore`: the telemetry
# OneUptime keeps in ClickHouse, saved with a dump and restored with it.
# backup.sh and restore.sh source this file, after Scripts/Install/BackupDumps.sh;
# it runs nothing of its own. They set CLICKHOUSE_DB, CLICKHOUSE_USER_NAME and
# CLICKHOUSE_PASS - CLICKHOUSE_DATABASE, CLICKHOUSE_USER and CLICKHOUSE_PASSWORD
# of config.env - before they call it.
#
# WHAT IS SAVED
#
# Security Events' address vault and user vault are never saved (#12909).
# They keep the mappings that tell who an address or a user was for 30 days
# only, and obey erasure requests (#10506): a backup must neither keep them
# longer nor bring back what was erased. BACKUP_CLICKHOUSE_EXCLUDED_TABLES is
# CLICKHOUSE_TABLES_EXCLUDED_FROM_BACKUP of
# packages/Common/Types/AnalyticsDatabase/AnalyticsTableName.ts, which the
# Enterprise Edition's backup leaves out too, and
# Tests/Ops/BackupRestoreScripts.test.js fails when the two differ. They come
# back empty: OneUptime makes them again, as it makes every table it is
# missing.
#
# HOW IT TALKS TO CLICKHOUSE
#
# With clickhouse-client in the clickhouse container. Its password goes in
# the CLICKHOUSE_PASSWORD environment variable, never on a command line,
# where ps shows it to everyone on the server.

# Security Events' vaults: their local tables, and the Distributed tables over them.
BACKUP_CLICKHOUSE_EXCLUDED_TABLES=(
    SecurityAddressVaultV1Local
    SecurityAddressVaultV1
    SecurityUserVaultV1Local
    SecurityUserVaultV1
)

# clickhouse-client [options], in the clickhouse container, as CLICKHOUSE_USER_NAME.
backup_clickhouse_client() {
    CLICKHOUSE_PASSWORD="$CLICKHOUSE_PASS" docker compose exec -T -e CLICKHOUSE_PASSWORD clickhouse \
        clickhouse-client --host=127.0.0.1 --user="$CLICKHOUSE_USER_NAME" "$@"
}

# Whether <table> is one a backup leaves out.
backup_clickhouse_is_excluded() {
    local excluded

    for excluded in "${BACKUP_CLICKHOUSE_EXCLUDED_TABLES[@]}"; do
        if [ "$1" = "$excluded" ]; then
            return 0
        fi
    done

    return 1
}

# The clause that leaves them out of a BACKUP DATABASE or RESTORE DATABASE
# statement, where ClickHouse takes it: after the database's name.
backup_clickhouse_except_clause() {
    local excluded list=""

    for excluded in "${BACKUP_CLICKHOUSE_EXCLUDED_TABLES[@]}"; do
        list="$list${list:+, }\`$excluded\`"
    done

    printf 'EXCEPT TABLES %s\n' "$list"
}
