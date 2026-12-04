#!/usr/bin/env bash
#
# Takes a daily PostgreSQL backup of this OneUptime installation (`npm run backup`).
# Keeps up to 31 rotating daily files named db-(day of the month).backup.
# Configure DATABASE_BACKUP_* in config.env (leaving DATABASE_BACKUP_PASSWORD
# empty automatically reuses DATABASE_PASSWORD).
#
# Pass --with-clickhouse (or set BACKUP_CLICKHOUSE=true) to also export
# ClickHouse analytics tables alongside the PostgreSQL dump.
# Pass --clickhouse-native-backup (or set CLICKHOUSE_NATIVE_BACKUP=true and
# CLICKHOUSE_BACKUP_DESTINATION="S3('https://...', ...)" / "Disk('backups', ...)")
# to run ClickHouse's native `BACKUP DATABASE` SQL directly to object storage or
# a configured backup disk without streaming rows through stdout.

set -euo pipefail

# config.env's settings, each value as written - a value with spaces, quotes or
# a * in it included - read the way npm start reads them: the script runs
# itself again through Scripts/Install/WithConfig.sh. It used to export
# $(grep -v '^#' config.env | xargs), which split values at their spaces.
if [ "${ONEUPTIME_WITH_CONFIG:-}" != "1" ]; then
    ONEUPTIME_WITH_CONFIG=1 exec sh ./Scripts/Install/WithConfig.sh bash "$0" "$@"
fi

WITH_CLICKHOUSE="${BACKUP_CLICKHOUSE:-false}"
USE_CLICKHOUSE_NATIVE_BACKUP="${CLICKHOUSE_NATIVE_BACKUP:-false}"
CH_BACKUP_DEST="${CLICKHOUSE_BACKUP_DESTINATION:-}"
for arg in "$@"; do
    case "$arg" in
        --with-clickhouse) WITH_CLICKHOUSE="true" ;;
        --clickhouse-native-backup)
            WITH_CLICKHOUSE="true"
            USE_CLICKHOUSE_NATIVE_BACKUP="true"
            ;;
        --clickhouse-native-backup=*)
            WITH_CLICKHOUSE="true"
            USE_CLICKHOUSE_NATIVE_BACKUP="true"
            CH_BACKUP_DEST="${arg#--clickhouse-native-backup=}"
            ;;
    esac
done

if [ "$USE_CLICKHOUSE_NATIVE_BACKUP" = "true" ]; then
    WITH_CLICKHOUSE="true"
elif [ "$WITH_CLICKHOUSE" = "true" ] && [ -n "$CH_BACKUP_DEST" ]; then
    USE_CLICKHOUSE_NATIVE_BACKUP="true"
fi

# PostgreSQL's port on this server: DATABASE_BACKUP_PORT, or else the port
# docker-compose.yml publishes it on (DATABASE_PUBLISHED_PORT, 5400 by default).
DATABASE_BACKUP_PORT="${DATABASE_BACKUP_PORT:-${DATABASE_PUBLISHED_PORT:-5400}}"
DATABASE_BACKUP_HOST="${DATABASE_BACKUP_HOST:-localhost}"
DATABASE_BACKUP_NAME="${DATABASE_BACKUP_NAME:-oneuptimedb}"
DATABASE_BACKUP_USERNAME="${DATABASE_BACKUP_USERNAME:-postgres}"

# Resolve DATABASE_BACKUP_PASSWORD: empty or an unexpanded literal
# "${DATABASE_PASSWORD}" / "$DATABASE_PASSWORD" (from older config.env files,
# since WithConfig.sh reads values literally without shell expansion) falls
# back to DATABASE_PASSWORD.
if [ -z "${DATABASE_BACKUP_PASSWORD:-}" ] || [ "${DATABASE_BACKUP_PASSWORD}" = '${DATABASE_PASSWORD}' ] || [ "${DATABASE_BACKUP_PASSWORD}" = '$DATABASE_PASSWORD' ]; then
    DATABASE_BACKUP_PASSWORD="${DATABASE_PASSWORD:-}"
fi

# Resolve DATABASE_BACKUP_DIRECTORY:
#   - Relative paths (./Backups, Backups) resolve against $(pwd).
#   - Absolute paths (/mnt/backups) are used as written.
#   - Legacy stock "/Backups" (when /Backups does not exist at /) keeps
#     resolving to "$(pwd)/Backups" for backwards compatibility.
resolve_backup_directory() {
    local dir="${1:-./Backups}"

    if [ "$dir" = "/Backups" ] && [ ! -d "/Backups" ]; then
        printf '%s' "$(pwd)/Backups"
        return 0
    fi

    case "$dir" in
        /*) printf '%s' "$dir" ;;
        ./*) printf '%s' "$(pwd)/${dir#./}" ;;
        *) printf '%s' "$(pwd)/$dir" ;;
    esac
}

BACKUP_FOLDER="$(resolve_backup_directory "${DATABASE_BACKUP_DIRECTORY:-./Backups}")"

# The dump's name, worked out once: a backup that runs past midnight is
# written, measured and reported under one name.
BACKUP_FILE_NAME="db-$(date +%d).backup"

mkdir -p "$BACKUP_FOLDER"

echo "Starting backup...."

# No `git pull` here: taking a backup does not update OneUptime. This used to
# pull on every run, which moved the whole checkout (docker-compose.yml,
# config.example.env, both scripts) to the branch's latest commit without
# `npm run update`, and the next backup ran whatever backup.sh it had pulled.
# It never changed the run that pulled, either: git replaces a file rather
# than editing it, so the shell finishes the copy it already opened. To
# update, back up first, then `git pull` and `npm run update`.

# One custom-format (-Fc) dump — the single artifact this script produces, and the
# one restore.sh feeds to pg_restore.
#
# --format=custom is compressed on the way out (typically 8-16x smaller than
# plain/tar dumps) and is the only format pg_restore can restore selectively
# from (--table / --schema / --jobs).
#
# --clean/--create are deliberately absent: pg_dump ignores both for archive formats.
# They are restore-time options, so restore.sh passes --clean --if-exists instead.
# Ownership and ACLs are still dumped (no --no-owner / --no-acl).
#
# The postgres:15 image matches docker-compose.base.yml's PostgreSQL 15 server
# so pg_dump never fails on a major-version mismatch. The password rides in
# PGPASSWORD via `-e PGPASSWORD` (never in argv or --dbname) so special
# characters work without URL-encoding and `ps` never exposes credentials.
BACKUP_STATUS=0
PGPASSWORD="$DATABASE_BACKUP_PASSWORD" docker run --net=host --rm \
    -e PGPASSWORD \
    --volume="$BACKUP_FOLDER:/var/lib/postgresql/data" \
    postgres:15 /usr/bin/pg_dump --format=custom --dbname="postgresql://$DATABASE_BACKUP_USERNAME@$DATABASE_BACKUP_HOST:$DATABASE_BACKUP_PORT/$DATABASE_BACKUP_NAME" --file="/var/lib/postgresql/data/$BACKUP_FILE_NAME" || BACKUP_STATUS=$?

# A backup is a dump pg_dump finished and that is not empty. This used to
# say "Backup completed successfully!" and exit 0 whatever pg_dump did, so a
# cron job that backed up nothing every night looked like it worked.
if [ "$BACKUP_STATUS" -eq 0 ] && [ -s "$BACKUP_FOLDER/$BACKUP_FILE_NAME" ]; then
    BACKUP_EXIT=0
    echo "Backup completed successfully: $BACKUP_FOLDER/$BACKUP_FILE_NAME"
    echo "Reminder: back up config.env (especially ENCRYPTION_SECRET) separately. Without ENCRYPTION_SECRET, encrypted secrets in PostgreSQL cannot be decrypted after a restore."
else
    BACKUP_EXIT=1
    echo "Backup failed: pg_dump exited with $BACKUP_STATUS. Check the DATABASE_BACKUP_* settings in config.env, that OneUptime's PostgreSQL is running, and that your user can run docker."
fi

# Optional ClickHouse analytics backup (--with-clickhouse, BACKUP_CLICKHOUSE=true,
# or --clickhouse-native-backup / CLICKHOUSE_NATIVE_BACKUP=true).
#
# CLICKHOUSE_OUTCOME is what the server is told of it (#12910): ok, failed,
# or skipped when it was not asked for or PostgreSQL failed first. It used to
# change the exit status alone, so Server Setup said "Backed up with npm run
# backup." while every ClickHouse backup failed.
CLICKHOUSE_OUTCOME="skipped"
if [ "$BACKUP_EXIT" -eq 0 ] && [ "$WITH_CLICKHOUSE" = "true" ]; then
    CLICKHOUSE_OUTCOME="failed"
    CLICKHOUSE_DAY="${BACKUP_FILE_NAME#db-}"
    CLICKHOUSE_DAY="${CLICKHOUSE_DAY%.backup}"
    CLICKHOUSE_DB="${CLICKHOUSE_DATABASE:-oneuptime}"
    CLICKHOUSE_USER_NAME="${CLICKHOUSE_USER:-default}"
    CLICKHOUSE_PASS="${CLICKHOUSE_PASSWORD:-}"

    if [ "$USE_CLICKHOUSE_NATIVE_BACKUP" = "true" ]; then
        if [ -z "$CH_BACKUP_DEST" ]; then
            echo "ClickHouse native backup failed: CLICKHOUSE_BACKUP_DESTINATION is not set. Set it in config.env (for example S3('https://bucket.s3.amazonaws.com/oneuptime/ch-{DAY}', 'ACCESS_KEY', 'SECRET_KEY') or Disk('backups', 'clickhouse-{DAY}')) or pass --clickhouse-native-backup=<destination>." >&2
            BACKUP_EXIT=1
        elif ! [[ "$CLICKHOUSE_DB" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then
            echo "ClickHouse native backup failed: invalid CLICKHOUSE_DATABASE identifier." >&2
            BACKUP_EXIT=1
        elif [[ "$CH_BACKUP_DEST" == *";"* ]] || [[ "$CH_BACKUP_DEST" == *$'\n'* ]] || ! [[ "$CH_BACKUP_DEST" =~ ^(S3|Disk|File|AzureBlobStorage)\(.*\)$|^Null$ ]]; then
            echo "ClickHouse native backup failed: CLICKHOUSE_BACKUP_DESTINATION must be a valid ClickHouse backup destination such as S3(...), Disk(...), File(...), AzureBlobStorage(...), or Null (with no semicolons)." >&2
            BACKUP_EXIT=1
        else
            CLICKHOUSE_TIMESTAMP="$(date -u +%Y%m%dT%H%M%SZ)"
            RESOLVED_CH_DEST="${CH_BACKUP_DEST//\{DAY\}/$CLICKHOUSE_DAY}"
            RESOLVED_CH_DEST="${RESOLVED_CH_DEST//\{TIMESTAMP\}/$CLICKHOUSE_TIMESTAMP}"
            CH_DEST_ENGINE="${RESOLVED_CH_DEST%%(*}"

            echo "Starting native ClickHouse backup for database $CLICKHOUSE_DB to ${CH_DEST_ENGINE}(...)...."
            CH_STATUS=0
            docker compose exec -T -e CLICKHOUSE_PASSWORD="$CLICKHOUSE_PASS" clickhouse \
                clickhouse-client --host=127.0.0.1 --user="$CLICKHOUSE_USER_NAME" --password="$CLICKHOUSE_PASS" \
                --query="BACKUP DATABASE \`$CLICKHOUSE_DB\` TO $RESOLVED_CH_DEST" || CH_STATUS=$?

            if [ "$CH_STATUS" -eq 0 ]; then
                CLICKHOUSE_OUTCOME="ok"
                echo "ClickHouse native backup completed successfully (${CH_DEST_ENGINE})."
            else
                echo "ClickHouse native backup failed with exit code $CH_STATUS." >&2
                BACKUP_EXIT=1
            fi
        fi
    else
        CLICKHOUSE_DIR="$BACKUP_FOLDER/clickhouse-$CLICKHOUSE_DAY"

        echo "Starting ClickHouse backup for database $CLICKHOUSE_DB into $CLICKHOUSE_DIR...."
        mkdir -p "$CLICKHOUSE_DIR"

        CH_STATUS=0
        CH_TABLES=""
        CH_TABLES="$(docker compose exec -T -e CLICKHOUSE_PASSWORD="$CLICKHOUSE_PASS" clickhouse \
            clickhouse-client --host=127.0.0.1 --user="$CLICKHOUSE_USER_NAME" --password="$CLICKHOUSE_PASS" \
            --database="$CLICKHOUSE_DB" --query="SHOW TABLES" 2>/dev/null)" || CH_STATUS=$?

        if [ "$CH_STATUS" -ne 0 ]; then
            echo "ClickHouse backup failed: could not list tables in database $CLICKHOUSE_DB."
            BACKUP_EXIT=1
        else
            for table in $CH_TABLES; do
                docker compose exec -T clickhouse \
                    clickhouse-client --host=127.0.0.1 --user="$CLICKHOUSE_USER_NAME" --password="$CLICKHOUSE_PASS" \
                    --database="$CLICKHOUSE_DB" --query="SHOW CREATE TABLE \`$table\` FORMAT TabSeparatedRaw" \
                    > "$CLICKHOUSE_DIR/${table}.ddl" || { CH_STATUS=$?; break; }
                docker compose exec -T clickhouse \
                    clickhouse-client --host=127.0.0.1 --user="$CLICKHOUSE_USER_NAME" --password="$CLICKHOUSE_PASS" \
                    --database="$CLICKHOUSE_DB" --query="SELECT * FROM \`$table\` FORMAT Native" \
                    > "$CLICKHOUSE_DIR/${table}.native" || { CH_STATUS=$?; break; }
            done

            if [ "$CH_STATUS" -eq 0 ]; then
                CLICKHOUSE_OUTCOME="ok"
                echo "ClickHouse backup completed successfully: $CLICKHOUSE_DIR"
            else
                echo "ClickHouse backup failed with exit code $CH_STATUS."
                BACKUP_EXIT=1
            fi
        fi
    fi
fi

# Tell OneUptime how it went, so the Admin Dashboard's Server Setup reads the
# server's backups rather than asking (Scripts/Install/BackupScriptRun.js).
# It never changes the backup or this script's exit status.
if command -v node >/dev/null 2>&1; then
    node ./Scripts/Install/BackupScriptRun.js "$BACKUP_STATUS" "$BACKUP_FOLDER/$BACKUP_FILE_NAME" --clickhouse="$CLICKHOUSE_OUTCOME" || true
else
    echo "OneUptime was not told about this backup: Node.js is not installed on this server."
fi

exit "$BACKUP_EXIT"
