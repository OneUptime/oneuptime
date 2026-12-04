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
# OneUptime keeps a model's rows in a <Table>Local table, reads and writes
# them through a <Table> Distributed table over it, and adds what an
# aggregate counts to <Aggregate>Local with an <Aggregate>_mv materialized
# view, each time rows reach the table the view reads. Only the tables that
# hold rows are saved, each once (#12901). The export used to save every name
# SHOW TABLES listed, and the restore inserted each file back: rows went in
# through the Distributed tables and the views as well, and aggregates came
# back counted more than once. The Distributed tables and the views are
# OneUptime's to make again, as it makes them on a new install: npm run
# migrate does, and the app as it starts.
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
# THE EXPORT (backup.sh --with-clickhouse)
#
# Each table's CREATE statement (<table>.ddl) and rows (<table>.native, in
# ClickHouse's Native format), in clickhouse-<the dump's name>/ beside the
# dump, deleted with it. It is written as clickhouse-<the dump's name>.partial
# and renamed once whole, so a run that fails leaves nothing a restore would
# take for an export. The rows are written as they are, uncompressed: a run
# the folder has no room for is refused, rather than fill the disk the
# databases live on.
#
# HOW IT IS RESTORED (restore.sh --with-clickhouse)
#
# Beside ClickHouse's database, and then in its place, as PostgreSQL's is
# (#12896), so a restore that fails leaves ClickHouse as it was:
#
#   1. The tables are restored into a new database, <database>_restore_<time>:
#      each made from its CREATE statement, under a UUID of its own - the
#      place of its replica in Keeper, which the statement's {uuid} names -
#      and given its rows. The database OneUptime uses is not touched.
#   2. The switch: the database is set aside as <database>_old_<time>, and the
#      restored one takes its name. Its materialized views are dropped first,
#      as the Enterprise restore drops them: left in the database set aside,
#      after ClickHouse's next restart they would write into the restored
#      tables of the same names, and count every row twice.
#   3. npm run migrate makes OneUptime's Distributed tables, views and
#      Security Events' vaults in it.
#
# A restore that fails after the switch switches back: the database from
# before takes its name again, and its views are made again.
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

# Whether <name> may be written into ClickHouse's SQL as a database or table
# name: letters, digits and _, as OneUptime's own are.
backup_clickhouse_is_name() {
    [[ "$1" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]
}

# The tables of CLICKHOUSE_DB that hold rows, a name a line - MergeTree
# tables of every kind - but those a backup leaves out: not the Distributed
# tables over them, the views, or the inner tables of views without TO.
backup_clickhouse_storage_tables() {
    local listing name engine

    listing="$(backup_clickhouse_client --query="SELECT name, engine FROM system.tables WHERE database = '$CLICKHOUSE_DB' AND NOT is_temporary ORDER BY name FORMAT TSV")" || return 1

    while IFS=$'\t' read -r name engine; do
        case "$name" in
            "" | .*) continue ;;
        esac

        case "$engine" in
            *MergeTree) ;;
            *) continue ;;
        esac

        if backup_clickhouse_is_excluded "$name"; then
            continue
        fi

        printf '%s\n' "$name"
    done <<< "$listing"
}

# The sum of <column> of system.parts - bytes_on_disk, or
# data_uncompressed_bytes - over the active parts of CLICKHOUSE_DB's
# <tables>, or nothing when ClickHouse does not say.
backup_clickhouse_bytes_of() {
    local column="$1" list="" table

    shift
    for table in "$@"; do
        list="$list${list:+, }'$table'"
    done

    if [ -z "$list" ]; then
        printf '0\n'
        return 0
    fi

    backup_clickhouse_client --query="SELECT sum($column) FROM system.parts WHERE active AND database = '$CLICKHOUSE_DB' AND table IN ($list)" 2>/dev/null | tr -cd '0-9' || true
}

# Exports CLICKHOUSE_DB's tables that hold rows into <folder>/<export>
# (backup_dump_clickhouse_folder of the dump), leaving [reserve] bytes free
# on its disk besides - a scheduled run's (backup_dumps_reserve_bytes). Says
# how it went, and returns 1 when it made no export.
backup_clickhouse_export() {
    local folder="$1" export_name="$2" reserve="${3:-0}"
    local partial="$1/$2.partial" final="$1/$2"
    local tables table bytes free needed besides="" count=0

    echo "Starting ClickHouse backup for database $CLICKHOUSE_DB into $final...."

    if ! tables="$(backup_clickhouse_storage_tables)"; then
        echo "ClickHouse backup failed: could not list tables in database $CLICKHOUSE_DB. Check that ClickHouse is running (docker compose ps clickhouse), and CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in config.env."
        return 1
    fi

    if [ -z "$tables" ]; then
        echo "ClickHouse backup failed: database $CLICKHOUSE_DB has no table that holds rows. Check CLICKHOUSE_DATABASE in config.env."
        return 1
    fi

    # Room for the rows as they are - uncompressed - and a fifth more.
    # shellcheck disable=SC2086
    bytes="$(backup_clickhouse_bytes_of data_uncompressed_bytes $tables)"
    free="$(backup_dumps_free_bytes "$folder")"

    if [ -n "$bytes" ] && [ -n "$free" ]; then
        needed=$((bytes + bytes / 5))

        if [ "$free" -lt $((needed + reserve)) ]; then
            if [ "$reserve" -gt 0 ]; then
                besides=", and a scheduled backup leaves $(backup_dump_human_size "$reserve") free on the disk besides"
            fi

            echo "ClickHouse backup refused: $folder has $(backup_dump_human_size "$free") free, and ClickHouse's tables come to $(backup_dump_human_size "$bytes") uncompressed, which the export writes as they are, so it needs about $(backup_dump_human_size "$needed")$besides. Free some space there, or back ClickHouse up with its native backup (--clickhouse-native-backup), which ClickHouse compresses."
            return 1
        fi
    fi

    rm -rf -- "$partial"

    if ! mkdir -p "$partial"; then
        echo "ClickHouse backup failed: could not create $partial. Check that you may write to $folder."
        return 1
    fi

    for table in $tables; do
        if ! backup_clickhouse_client --query="SHOW CREATE TABLE \`$CLICKHOUSE_DB\`.\`$table\` FORMAT TabSeparatedRaw" > "$partial/$table.ddl" ||
            ! backup_clickhouse_client --query="SELECT * FROM \`$CLICKHOUSE_DB\`.\`$table\` FORMAT Native" > "$partial/$table.native"; then
            rm -rf -- "$partial"
            echo "ClickHouse backup failed: ClickHouse did not export $table, and the export was deleted. Its error is above."
            return 1
        fi

        count=$((count + 1))
    done

    # A run of the same minute before this one wrote the same export.
    rm -rf -- "$final"

    if ! mv -f -- "$partial" "$final"; then
        rm -rf -- "$partial"
        echo "ClickHouse backup failed: the export was written, but $partial could not be renamed to $final. Check that you may write to $folder."
        return 1
    fi

    echo "ClickHouse backup completed successfully: $final ($count tables, each once; OneUptime makes its Distributed tables and views itself, and Security Events' vaults are never saved)."
}

# Whether <folder> holds an export: a table's CREATE statement at least.
backup_clickhouse_export_holds_tables() {
    local file

    for file in "$1"/*.ddl; do
        if [ -f "$file" ]; then
            return 0
        fi
    done

    return 1
}

# Restores the export in <folder> into the new database <database>: each
# table that holds rows, made from its CREATE statement under a UUID of its
# own and given its rows. An export made before #12901 holds the
# Distributed tables and views too, and one made before #12909 Security
# Events' vaults: it leaves them out. Returns 1 at the first step ClickHouse
# refused, with <database> as far as it got.
backup_clickhouse_restore_export() {
    local folder="$1" database="$2" ddl table uuid count=0

    backup_clickhouse_client --query="CREATE DATABASE \`$database\`" || return 1

    for ddl in "$folder"/*.ddl; do
        if [ ! -f "$ddl" ]; then
            continue
        fi

        table="$(basename "$ddl" .ddl)"

        if backup_clickhouse_is_excluded "$table"; then
            echo "Left out $table: Security Events' vaults are never restored. OneUptime makes it again, empty."
            continue
        fi

        # A table that holds rows: no view, and no Distributed table.
        case "$(sed -n '1p' "$ddl")" in
            "CREATE TABLE "*) ;;
            *) continue ;;
        esac

        if ! grep -Eq 'ENGINE = [A-Za-z]*MergeTree' "$ddl"; then
            continue
        fi

        if ! backup_clickhouse_is_name "$table"; then
            echo "Left out $table: restore.sh restores tables named with letters, digits and _ only."
            continue
        fi

        uuid="$(backup_clickhouse_client --query="SELECT generateUUIDv4()")" || return 1

        if ! [[ "$uuid" =~ ^[0-9a-f-]{36}$ ]]; then
            echo "ClickHouse gave no UUID for $table."
            return 1
        fi

        if ! sed "1s/^CREATE TABLE [^[:space:](]*/CREATE TABLE \`$database\`.\`$table\` UUID '$uuid'/" "$ddl" | backup_clickhouse_client; then
            echo "ClickHouse did not create $table."
            return 1
        fi

        # Each block as it was exported, deduplicated against nothing, and
        # into as many partitions as it holds; at once, not through the queue
        # ClickHouse gathers small inserts in, which takes three times as long.
        if [ -s "$folder/$table.native" ] &&
            ! backup_clickhouse_client --insert_deduplicate=0 --max_partitions_per_insert_block=0 --async_insert=0 \
                --query="INSERT INTO \`$database\`.\`$table\` FORMAT Native" < "$folder/$table.native"; then
            echo "ClickHouse did not take the rows of $table."
            return 1
        fi

        count=$((count + 1))
    done

    if [ "$count" -eq 0 ]; then
        echo "$folder holds no table to restore."
        return 1
    fi

    echo "Restored $count tables into $database."
}

# The materialized views of <database>, a name a line.
backup_clickhouse_views_of() {
    backup_clickhouse_client --query="SELECT name FROM system.tables WHERE database = '$1' AND engine = 'MaterializedView' ORDER BY name FORMAT TSV"
}

# Drops the materialized views of <database>, once [file] holds the
# statements that make them again, when it is given.
backup_clickhouse_drop_views() {
    local database="$1" file="${2:-}" views view

    views="$(backup_clickhouse_views_of "$database")" || return 1

    if [ -n "$file" ]; then
        backup_clickhouse_client --query="SELECT create_table_query || ';' FROM system.tables WHERE database = '$database' AND engine = 'MaterializedView' ORDER BY name FORMAT TSVRaw" > "$file" || return 1
    fi

    for view in $views; do
        backup_clickhouse_client --query="DROP TABLE IF EXISTS \`$database\`.\`$view\` SYNC" || return 1
    done
}

# Makes again the views whose statements <file> holds, but those there.
backup_clickhouse_make_views() {
    if [ ! -s "$1" ]; then
        return 0
    fi

    sed 's/^CREATE MATERIALIZED VIEW /CREATE MATERIALIZED VIEW IF NOT EXISTS /' "$1" | backup_clickhouse_client --multiquery
}

# How many of the databases <names> ClickHouse has, or nothing when it does
# not answer.
backup_clickhouse_databases_there() {
    local list="" name

    for name in "$@"; do
        list="$list${list:+, }'$name'"
    done

    backup_clickhouse_client --query="SELECT count() FROM system.databases WHERE name IN ($list)" 2>/dev/null | tr -cd '0-9' || true
}

# Puts the database <incoming> in the place of <live>, and sets <live> aside
# as <aside>, once its materialized views are dropped and <views file> holds
# what makes them again. Returns 1 with <live> as it was when ClickHouse
# refuses a step, and 2 when it could not put <live> back either.
backup_clickhouse_switch() {
    local live="$1" incoming="$2" aside="$3" views="$4" had_live

    had_live="$(backup_clickhouse_databases_there "$live")"

    if [ -z "$had_live" ]; then
        return 1
    fi

    : > "$views" || return 1

    if [ "$had_live" != "0" ]; then
        if ! backup_clickhouse_drop_views "$live" "$views"; then
            backup_clickhouse_make_views "$views" || return 2
            return 1
        fi

        if ! backup_clickhouse_client --query="RENAME DATABASE \`$live\` TO \`$aside\`"; then
            backup_clickhouse_make_views "$views" || return 2
            return 1
        fi
    fi

    if ! backup_clickhouse_client --query="RENAME DATABASE \`$incoming\` TO \`$live\`"; then
        if [ "$had_live" != "0" ]; then
            backup_clickhouse_client --query="RENAME DATABASE \`$aside\` TO \`$live\`" || return 2
            backup_clickhouse_make_views "$views" || return 2
        fi

        return 1
    fi
}

# Undoes backup_clickhouse_switch: the database restored as <live> goes
# aside as <restored>, without the views made in it since - they would
# count every row twice too - and <aside>, when there is one, takes the
# name <live> again, with the views <views file> holds. Returns 1 when
# ClickHouse refuses a step.
backup_clickhouse_switch_back() {
    local live="$1" restored="$2" aside="$3" views="$4" had_aside

    backup_clickhouse_drop_views "$live" || return 1
    backup_clickhouse_client --query="RENAME DATABASE \`$live\` TO \`$restored\`" || return 1

    had_aside="$(backup_clickhouse_databases_there "$aside")"

    if [ "$had_aside" = "1" ]; then
        backup_clickhouse_client --query="RENAME DATABASE \`$aside\` TO \`$live\`" || return 1
        backup_clickhouse_make_views "$views" || return 1
    elif [ "$had_aside" != "0" ]; then
        return 1
    fi
}

# Drops the database <name>, and what is in it.
backup_clickhouse_drop_database() {
    backup_clickhouse_client --query="DROP DATABASE IF EXISTS \`$1\` SYNC"
}
