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
# THE NATIVE BACKUP (backup.sh --clickhouse-native-backup, #12902)
#
# ClickHouse's own BACKUP DATABASE, to CLICKHOUSE_BACKUP_DESTINATION, which
# ClickHouse compresses. On Docker Compose, File('clickhouse-{BACKUP}/')
# needs nothing set up: the image lets a backup be written under
# /var/lib/clickhouse/backups, in ClickHouse's own volume - so on its disk,
# which has to have room for it - and declares no disk Disk(...) could name.
# S3('https://...', 'key id', 'secret') keeps it off the server. {BACKUP} is
# the dump's name (2026-12-04T0215Z-v18.3.0), so each backup has a place of
# its own: ClickHouse writes over none, as {DAY} would ask it to a month on.
#
# ClickHouse runs it in the background (ASYNC), and the script follows it in
# system.backups: a backup of much telemetry takes longer than
# clickhouse-client waits for an answer. Beside the dump,
# clickhouse-<the dump's name>/native-backup.txt records what was made,
# without keys: the database, the placeholders' values, and the destination
# of a File or Disk backup. A File backup is deleted with its dump.
#
# The native restore (restore.sh --clickhouse-native-restore) restores it as
# the export is: RESTORE DATABASE ... AS <database>_restore_<time>, from
# which the Distributed tables and views it holds are dropped, and the switch.
#
# HOW IT TALKS TO CLICKHOUSE
#
# With clickhouse-client in the clickhouse container. Its password goes in
# the CLICKHOUSE_PASSWORD environment variable, never on a command line,
# where ps shows it to everyone on the server. A native backup's statement,
# which holds an S3 destination's keys, goes on its standard input, and
# what ClickHouse answers is shown with the keys hidden.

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

# Whether <name> is a ClickHouse internal .inner* backing table with only safe
# characters and no "..".
backup_clickhouse_is_internal_name() {
    [[ "$1" == .inner* ]] && [[ "$1" != *".."* ]] && [[ "$1" =~ ^\.inner[A-Za-z0-9._-]*$ ]]
}

# Whether <name> may be interpolated into DROP TABLE during post-restore
# cleanup: a normal identifier or a ClickHouse internal .inner* backing table.
backup_clickhouse_is_droppable_name() {
    backup_clickhouse_is_name "$1" || backup_clickhouse_is_internal_name "$1"
}

# The tables of CLICKHOUSE_DB that hold rows, a name a line - MergeTree
# tables of every kind - but those a backup leaves out: not the Distributed
# tables over them, the views, or the inner tables of views without TO.
backup_clickhouse_storage_tables() {
    local listing name engine

    if ! backup_clickhouse_is_name "$CLICKHOUSE_DB"; then
        return 1
    fi

    listing="$(backup_clickhouse_client --query="SELECT name, engine FROM system.tables WHERE database = '$CLICKHOUSE_DB' AND NOT is_temporary ORDER BY name FORMAT TSV")" || return 1

    while IFS=$'\t' read -r name engine; do
        if [ -z "$name" ] || backup_clickhouse_is_internal_name "$name"; then
            continue
        fi

        case "$engine" in
            *MergeTree) ;;
            *) continue ;;
        esac

        if backup_clickhouse_is_excluded "$name"; then
            continue
        fi

        if ! backup_clickhouse_is_name "$name"; then
            return 1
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

    if ! mkdir -p -m 700 "$partial" || ! chmod 700 "$partial" 2>/dev/null; then
        echo "ClickHouse backup failed: could not create $partial. Check that you may write to $folder."
        return 1
    fi

    for table in $tables; do
        if ! backup_clickhouse_is_name "$table"; then
            rm -rf -- "$partial"
            echo "ClickHouse backup failed: refusing unsafe table name $table."
            return 1
        fi

        if ! ( umask 077 && backup_clickhouse_client --query="SHOW CREATE TABLE \`$CLICKHOUSE_DB\`.\`$table\` FORMAT TabSeparatedRaw" > "$partial/$table.ddl" ) ||
            ! ( umask 077 && backup_clickhouse_client --query="SELECT * FROM \`$CLICKHOUSE_DB\`.\`$table\` FORMAT Native" > "$partial/$table.native" ); then
            rm -rf -- "$partial"
            echo "ClickHouse backup failed: ClickHouse did not export $table, and the export was deleted. Its error is above."
            return 1
        fi

        chmod 600 "$partial/$table.ddl" "$partial/$table.native" 2>/dev/null || true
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
            ! backup_clickhouse_client --deduplicate_insert=disable --max_partitions_per_insert_block=0 --async_insert=0 \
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

    if ! backup_clickhouse_is_name "$database"; then
        return 1
    fi

    views="$(backup_clickhouse_views_of "$database")" || return 1

    if [ -n "$file" ]; then
        ( umask 077 && backup_clickhouse_client --query="SELECT create_table_query || ';' FROM system.tables WHERE database = '$database' AND engine = 'MaterializedView' ORDER BY name FORMAT TSVRaw" > "$file" ) || return 1
        chmod 600 "$file" 2>/dev/null || true
    fi

    while IFS= read -r view; do
        if [ -z "$view" ]; then
            continue
        fi

        if ! backup_clickhouse_is_name "$view"; then
            return 1
        fi

        backup_clickhouse_client --query="DROP TABLE IF EXISTS \`$database\`.\`$view\` SYNC" < /dev/null || return 1
    done <<< "$views"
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

# Whether <destination> is one BACKUP DATABASE takes: S3, Disk, File or
# AzureBlobStorage and its arguments parsed as a single balanced function call
# with ClickHouse string literals, or Null, with no trailing clauses or
# statement separators.
backup_clickhouse_is_destination() {
    local trimmed="$1" body len i=0 depth=1 in_quote=0 ch next_ch

    # Trim leading/trailing ASCII whitespace (not newlines, which are rejected below).
    while [[ "$trimmed" == [[:blank:]]* ]]; do trimmed="${trimmed#?}"; done
    while [[ "$trimmed" == *[[:blank:]] ]]; do trimmed="${trimmed%?}"; done

    if [ -z "$trimmed" ]; then
        return 1
    fi

    if [ "$trimmed" = "Null" ]; then
        return 0
    fi

    case "$trimmed" in
        S3\(*) body="${trimmed#S3(}" ;;
        Disk\(*) body="${trimmed#Disk(}" ;;
        File\(*) body="${trimmed#File(}" ;;
        AzureBlobStorage\(*) body="${trimmed#AzureBlobStorage(}" ;;
        *) return 1 ;;
    esac

    len=${#body}
    while [ "$i" -lt "$len" ]; do
        ch="${body:i:1}"
        if [ "$in_quote" -eq 1 ]; then
            if [ "$ch" = '\' ]; then
                if [ $((i + 1)) -ge "$len" ]; then
                    return 1
                fi
                i=$((i + 2))
                continue
            fi
            if [ "$ch" = "'" ]; then
                if [ $((i + 1)) -lt "$len" ] && [ "${body:i+1:1}" = "'" ]; then
                    i=$((i + 2))
                    continue
                fi
                in_quote=0
            fi
            i=$((i + 1))
            continue
        fi

        case "$ch" in
            ';' | $'\n' | $'\r' | '`')
                return 1
                ;;
            '-')
                if [ $((i + 1)) -lt "$len" ] && [ "${body:i+1:1}" = '-' ]; then
                    return 1
                fi
                ;;
            '/')
                if [ $((i + 1)) -lt "$len" ] && [ "${body:i+1:1}" = '*' ]; then
                    return 1
                fi
                ;;
            "'")
                in_quote=1
                ;;
            '(')
                depth=$((depth + 1))
                ;;
            ')')
                depth=$((depth - 1))
                if [ "$depth" -eq 0 ]; then
                    [ $((i + 1)) -eq "$len" ]
                    return $?
                fi
                ;;
        esac
        i=$((i + 1))
    done

    return 1
}

# <destination> with its placeholders filled in: {BACKUP} with <backup>, the
# dump's name without db- and .backup; {DAY} with <day>, its day of the
# month; {TIMESTAMP} with <timestamp>.
backup_clickhouse_resolve() {
    local resolved="$1"

    resolved="${resolved//\{BACKUP\}/$2}"
    resolved="${resolved//\{DAY\}/$3}"
    resolved="${resolved//\{TIMESTAMP\}/$4}"
    printf '%s\n' "$resolved"
}

# <destination> as it may be shown: whole when it holds no key, as a File or
# Disk one; else its engine alone, as S3(...).
backup_clickhouse_shown() {
    case "$1" in
        File\(* | Disk\(* | Null) printf '%s\n' "$1" ;;
        *) printf '%s(...)\n' "${1%%(*}" ;;
    esac
}

# The arguments of <destination> that may be secret, a line each: those of
# an S3 or AzureBlobStorage one after the first, and the first when it holds
# a "=" or URL basic-auth credentials, handling ClickHouse \' and '' escapes.
backup_clickhouse_secrets_of() {
    local body len i=0 count=0 start raw unescaped ch next_ch authority userinfo pass

    case "$1" in
        S3\(* | AzureBlobStorage\(*) ;;
        *) return 0 ;;
    esac

    body="${1#*(}"
    len=${#body}
    while [ "$i" -lt "$len" ]; do
        if [ "${body:i:1}" != "'" ]; then
            i=$((i + 1))
            continue
        fi
        i=$((i + 1))
        start=$i
        unescaped=""
        while [ "$i" -lt "$len" ]; do
            ch="${body:i:1}"
            if [ "$ch" = '\' ] && [ $((i + 1)) -lt "$len" ]; then
                next_ch="${body:i+1:1}"
                unescaped="${unescaped}${next_ch}"
                i=$((i + 2))
                continue
            fi
            if [ "$ch" = "'" ]; then
                if [ $((i + 1)) -lt "$len" ] && [ "${body:i+1:1}" = "'" ]; then
                    unescaped="${unescaped}'"
                    i=$((i + 2))
                    continue
                fi
                raw="${body:start:i-start}"
                count=$((count + 1))
                if [ "$count" -eq 1 ]; then
                    if [ -n "$raw" ] && { [[ "$raw" == *=* ]] || [[ "$unescaped" == *=* ]]; }; then
                        printf '%s\n' "$raw"
                        if [ "$unescaped" != "$raw" ] && [ -n "$unescaped" ]; then
                            printf '%s\n' "$unescaped"
                        fi
                    fi
                    if [[ "$unescaped" == *"://"*"@"* ]]; then
                        authority="${unescaped#*://}"
                        authority="${authority%%/*}"
                        if [[ "$authority" == *"@"* ]]; then
                            userinfo="${authority%@*}"
                            if [[ "$userinfo" == *":"* ]]; then
                                pass="${userinfo#*:}"
                                if [ -n "$pass" ]; then
                                    printf '%s\n' "$pass"
                                fi
                            fi
                        fi
                    fi
                else
                    if [ -n "$raw" ]; then
                        printf '%s\n' "$raw"
                    fi
                    if [ -n "$unescaped" ] && [ "$unescaped" != "$raw" ]; then
                        printf '%s\n' "$unescaped"
                    fi
                fi
                i=$((i + 1))
                break
            fi
            unescaped="${unescaped}${ch}"
            i=$((i + 1))
        done
    done
}

# Its standard input, with the secrets of <destination> hidden, and without
# the line where clickhouse-client repeats the statement that failed.
backup_clickhouse_masked() {
    local secrets line secret

    secrets="$(backup_clickhouse_secrets_of "$1")"

    while IFS= read -r line || [ -n "$line" ]; do
        case "$line" in
            "(query: "*) continue ;;
        esac

        if [ -n "$secrets" ]; then
            while IFS= read -r secret; do
                if [ -n "$secret" ]; then
                    line="${line//"$secret"/[HIDDEN]}"
                fi
            done <<< "$secrets"
        fi

        printf '%s\n' "$line"
    done
}

# Runs <statement>, which may hold the keys of <destination>, from
# clickhouse-client's standard input, never its command line. Prints what
# ClickHouse answered, with them hidden, and returns its exit status.
backup_clickhouse_statement() {
    local output status=0

    output="$(printf '%s\n' "$1" | backup_clickhouse_client 2>&1)" || status=$?
    printf '%s\n' "$output" | backup_clickhouse_masked "$2"

    return "$status"
}

# The id of the backup or restore ClickHouse answered <answer> for, when it
# runs it in the background (ASYNC): "<id>	CREATING_BACKUP".
backup_clickhouse_async_id() {
    local line pattern='^([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})[[:space:]]'

    while IFS= read -r line; do
        if [[ "$line" =~ $pattern ]]; then
            printf '%s\n' "${BASH_REMATCH[1]}"
            return 0
        fi
    done <<< "$1"

    return 1
}

# Waits for the backup or restore <id> ClickHouse runs in the background.
# Returns 0 once it is made; else prints why not, with the secrets of
# <destination> hidden, and returns 1.
backup_clickhouse_wait() {
    local id="$1" destination="$2" answer status error

    while :; do
        if ! answer="$(backup_clickhouse_client --query="SELECT status, error FROM system.backups WHERE id = '$id' FORMAT TSVRaw" 2>&1 < /dev/null)"; then
            printf '%s\n' "$answer" | backup_clickhouse_masked "$destination"
            echo "ClickHouse stopped answering while it ran. See how it went with: docker compose exec clickhouse clickhouse-client --query \"SELECT status, error FROM system.backups WHERE id = '$id'\""
            return 1
        fi

        status="${answer%%$'\t'*}"

        case "$status" in
            BACKUP_CREATED | RESTORED)
                return 0
                ;;
            CREATING_BACKUP | RESTORING)
                sleep 2
                ;;
            "")
                echo "ClickHouse no longer knows of it: was it restarted while it ran?"
                return 1
                ;;
            *)
                # Its message, without the stack trace that follows it.
                error="${answer#*$'\t'}"
                error="${error%%, Stack trace*}"
                printf '%s (%s)\n' "${error:-ClickHouse gave no reason.}" "$status" | backup_clickhouse_masked "$destination"
                return 1
                ;;
        esac
    done
}

# What to change when ClickHouse refused a native backup for <its error>.
backup_clickhouse_native_hint() {
    case "$1" in
        *BACKUP_ALREADY_EXISTS*)
            echo "ClickHouse writes over no backup: put {BACKUP}, the dump's name, in CLICKHOUSE_BACKUP_DESTINATION, which gives each backup a place of its own, such as File('clickhouse-{BACKUP}/'). {DAY} comes round again a month later."
            ;;
        *allowed_disk*)
            echo "Docker Compose's ClickHouse declares no disk for Disk(...) to name: set CLICKHOUSE_BACKUP_DESTINATION to File('clickhouse-{BACKUP}/'), which it writes in its own volume, or to S3(...)."
            ;;
    esac
}

# The folder of the File('<path>') backup <destination> in the clickhouse
# container, or nothing, and 1, when it is no File backup of a path under
# its backups folder: a relative one, without "..".
backup_clickhouse_file_folder() {
    local path pattern="^File\('([A-Za-z0-9_][A-Za-z0-9._/-]*)'\)$"

    [[ "$1" =~ $pattern ]] || return 1
    path="${BASH_REMATCH[1]%/}"

    case "/$path/" in
        */../* | */./* | *//*) return 1 ;;
    esac

    printf '/var/lib/clickhouse/backups/%s\n' "$path"
}

# Whether ClickHouse's disk has room for a File backup of CLICKHOUSE_DB,
# which copies its tables onto it, compressed as they are: their size on
# disk, and a fifth more. Says why not, and returns 1, when it has not.
backup_clickhouse_file_room() {
    local bytes free needed

    bytes="$(backup_clickhouse_client --query="SELECT sum(bytes_on_disk) FROM system.parts WHERE active AND database = '$CLICKHOUSE_DB'" 2>/dev/null | tr -cd '0-9' || true)"
    free="$(backup_clickhouse_client --query="SELECT free_space FROM system.disks WHERE name = 'default'" 2>/dev/null | tr -cd '0-9' || true)"

    # When ClickHouse does not say, the backup says whether it fits.
    if [ -z "$bytes" ] || [ -z "$free" ]; then
        return 0
    fi

    needed=$((bytes + bytes / 5))

    if [ "$free" -lt "$needed" ]; then
        echo "ClickHouse native backup refused: ClickHouse's disk has $(backup_dump_human_size "$free") free, and its database $CLICKHOUSE_DB takes $(backup_dump_human_size "$bytes"), which a File(...) backup copies onto the same disk, so it needs about $(backup_dump_human_size "$needed"). Free some space there, or back ClickHouse up to S3(...)." >&2
        return 1
    fi
}

# The value of <key> in the record <file> of a native backup, or 1.
backup_clickhouse_record_value() {
    local line

    if [ ! -f "$1" ]; then
        return 1
    fi

    while IFS= read -r line || [ -n "$line" ]; do
        case "$line" in
            "$2="*)
                printf '%s\n' "${line#"$2="}"
                return 0
                ;;
        esac
    done < "$1"

    return 1
}

# Backs CLICKHOUSE_DB up with BACKUP DATABASE to <destination> - its
# placeholders filled in for the dump <backup> of the day <day> - and
# records what it made in <folder>/native-backup.txt, the dump's ClickHouse
# folder. Says how it went, and returns 1 when it made no backup.
backup_clickhouse_native_backup() {
    local folder="$1" backup="$2" template="$3" day="$4"
    local timestamp destination engine answer id status=0

    timestamp="$(date -u +%Y%m%dT%H%M%SZ)"
    destination="$(backup_clickhouse_resolve "$template" "$backup" "$day" "$timestamp")"
    engine="${destination%%(*}"

    echo "Starting native ClickHouse backup for database $CLICKHOUSE_DB to $(backup_clickhouse_shown "$destination")...."

    if [ "$engine" = "File" ] && ! backup_clickhouse_file_room; then
        return 1
    fi

    # Without Security Events' vaults (#12909).
    answer="$(backup_clickhouse_statement "BACKUP DATABASE \`$CLICKHOUSE_DB\` $(backup_clickhouse_except_clause) TO $destination ASYNC" "$destination")" || status=$?

    if [ "$status" -ne 0 ] || ! id="$(backup_clickhouse_async_id "$answer")"; then
        if [ -n "$answer" ]; then
            printf '%s\n' "$answer" >&2
        fi
        backup_clickhouse_native_hint "$answer" >&2

        if [ "$status" -ne 0 ]; then
            echo "ClickHouse native backup failed with exit code $status: ClickHouse did not start it, and says why above." >&2
        else
            echo "ClickHouse native backup failed: ClickHouse did not answer with the id of a backup it started." >&2
        fi
        return 1
    fi

    if ! answer="$(backup_clickhouse_wait "$id" "$destination")"; then
        printf '%s\n' "$answer" >&2
        backup_clickhouse_native_hint "$answer" >&2
        echo "ClickHouse native backup failed: ClickHouse did not make it, and says why above." >&2
        return 1
    fi

    # What the restore needs to find it again, without keys.
    if ! mkdir -p -m 700 "$folder" || ! chmod 700 "$folder" 2>/dev/null || ! ( umask 077 && {
        echo "# The native ClickHouse backup made with this dump (#12902), without its keys."
        echo "# npm run restore -- --clickhouse-native-restore restores it: from the"
        echo "# destination below, else from CLICKHOUSE_BACKUP_DESTINATION with its"
        echo "# placeholders filled in with these values."
        echo "database=$CLICKHOUSE_DB"
        echo "engine=$engine"
        echo "backup=$backup"
        echo "day=$day"
        echo "timestamp=$timestamp"
        case "$engine" in
            File | Disk) echo "destination=$destination" ;;
        esac
    } > "$folder/native-backup.txt" ); then
        echo "The native backup was made, but $folder/native-backup.txt, which says where, could not be written: restore it with npm run restore -- --clickhouse-native-restore=\"<CLICKHOUSE_BACKUP_DESTINATION, as it was made>\"." >&2
    else
        chmod 600 "$folder/native-backup.txt" 2>/dev/null || true
    fi

    echo "ClickHouse native backup completed successfully ($engine)."
}

# The destination to restore the native backup made with the dump <dump>
# from: <given>, else the one its record <record> names, else <template>
# (CLICKHOUSE_BACKUP_DESTINATION) - each with its placeholders filled in
# from the record, or else from the dump's name. Prints why there is none,
# and returns 1.
backup_clickhouse_restore_destination() {
    local given="$1" template="$2" record="$3" dump="$4"
    local chosen backup day timestamp="" recorded

    backup="${dump#db-}"
    backup="${backup%.backup}"
    day="$(backup_dump_day_of_month "$dump")"

    if [ -f "$record" ]; then
        if [ -z "$given" ] && recorded="$(backup_clickhouse_record_value "$record" destination)"; then
            printf '%s\n' "$recorded"
            return 0
        fi

        backup="$(backup_clickhouse_record_value "$record" backup || printf '%s' "$backup")"
        day="$(backup_clickhouse_record_value "$record" day || printf '%s' "$day")"
        timestamp="$(backup_clickhouse_record_value "$record" timestamp || true)"
    fi

    chosen="${given:-$template}"

    if [ -z "$chosen" ]; then
        echo "Nothing says where the native ClickHouse backup of $dump is: set CLICKHOUSE_BACKUP_DESTINATION in config.env as it was when the backup was made, or name it: npm run restore -- $dump --clickhouse-native-restore=\"File('clickhouse-...')\"."
        return 1
    fi

    if [[ "$chosen" == *"{TIMESTAMP}"* ]] && [ -z "$timestamp" ]; then
        echo "The destination holds {TIMESTAMP}, the time the native ClickHouse backup was made, which nothing beside $dump records. Name the backup with that time in: npm run restore -- $dump --clickhouse-native-restore=\"<destination>\"."
        return 1
    fi

    backup_clickhouse_resolve "$chosen" "$backup" "$day" "$timestamp"
}

# Drops from <database> what a restore keeps no copy of: its materialized
# views first, as they write into its tables, then its Distributed tables,
# every other table that holds no rows of its own, and Security Events'
# vaults.
backup_clickhouse_keep_storage_only() {
    local database="$1" listing name engine

    if ! backup_clickhouse_is_name "$database"; then
        return 1
    fi

    backup_clickhouse_drop_views "$database" || return 1
    listing="$(backup_clickhouse_client --query="SELECT name, engine FROM system.tables WHERE database = '$database' AND NOT is_temporary ORDER BY name FORMAT TSV")" || return 1

    while IFS=$'\t' read -r name engine; do
        if [ -z "$name" ]; then
            continue
        fi

        case "$engine" in
            *MergeTree)
                if [[ "$name" != .* ]] && ! backup_clickhouse_is_excluded "$name"; then
                    continue
                fi
                ;;
        esac

        if ! backup_clickhouse_is_droppable_name "$name"; then
            return 1
        fi

        backup_clickhouse_client --query="DROP TABLE IF EXISTS \`$database\`.\`$name\` SYNC" < /dev/null || return 1
    done <<< "$listing"
}

# Restores the native backup of the database <source> at <destination> into
# the new database <database>, but for what a restore keeps no copy of
# (backup_clickhouse_keep_storage_only). Says how it went, and returns 1 at
# the first step ClickHouse refused, with <database> as far as it got.
backup_clickhouse_native_restore() {
    local destination="$1" source="$2" database="$3" answer id status=0

    answer="$(backup_clickhouse_statement "RESTORE DATABASE \`$source\` AS \`$database\` $(backup_clickhouse_except_clause) FROM $destination ASYNC" "$destination")" || status=$?

    if [ "$status" -ne 0 ] || ! id="$(backup_clickhouse_async_id "$answer")"; then
        if [ -n "$answer" ]; then
            printf '%s\n' "$answer"
        fi
        if [ "$status" -eq 0 ]; then
            echo "ClickHouse did not answer with the id of a restore it started."
        fi
        return 1
    fi

    backup_clickhouse_wait "$id" "$destination" || return 1
    backup_clickhouse_keep_storage_only "$database" || return 1

    echo "Restored $(backup_clickhouse_shown "$destination") into $database: each table that holds rows, once."
}

# Deletes the File backup made with the dump whose ClickHouse folder is
# <folder>, as its record names it, from the clickhouse container. Backups
# elsewhere - S3, a disk - are left to where they are kept.
backup_clickhouse_forget() {
    local destination path

    destination="$(backup_clickhouse_record_value "$1/native-backup.txt" destination)" || return 0
    path="$(backup_clickhouse_file_folder "$destination")" || return 0

    if docker compose exec -T clickhouse rm -rf -- "$path" < /dev/null; then
        echo "Deleted its native ClickHouse backup, $destination."
    else
        echo "Could not delete its native ClickHouse backup, $destination: delete it with docker compose exec clickhouse rm -rf $path"
    fi
}
