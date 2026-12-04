#!/usr/bin/env bash
#
# Restores a PostgreSQL backup produced by backup.sh (`npm run restore`).
# Configure DATABASE_RESTORE_* in config.env (leaving DATABASE_RESTORE_PASSWORD
# empty automatically reuses DATABASE_PASSWORD, and set DATABASE_RESTORE_FILENAME
# to the dump file to restore, such as db-31.backup).
#
# IMPORTANT:
#   - PostgreSQL MUST be running (`docker compose up -d postgres`).
#   - Stop the OneUptime app before restoring (`docker compose stop app`) so
#     nothing writes to the database while objects are dropped and recreated,
#     then start OneUptime again with `npm start`.
#   - Make sure the target database (DATABASE_RESTORE_NAME) already exists and
#     that ENCRYPTION_SECRET in config.env matches the installation that created
#     the backup. The restore checks it before anything is dropped, and stops
#     when it does not match (Scripts/Install/EncryptionKeyCheck.js).
#
# DESTRUCTIVE: pg_restore below runs with --clean --if-exists, so it DROPs every
# object contained in the dump from DATABASE_RESTORE_NAME before recreating it.
# Point this at the wrong database — or at one that is already populated — and
# that data is gone, with no undo and no prompt from pg_restore itself.
#
# Set DATABASE_RESTORE_ASSUME_YES=1 to skip the prompt for unattended restores.
# Pass --with-clickhouse (or set RESTORE_CLICKHOUSE=true) to also restore a
# ClickHouse backup directory produced by `backup.sh --with-clickhouse`.

set -euo pipefail

# config.env's settings, each value as written - a value with spaces, quotes or
# a * in it included - read the way npm start reads them: the script runs
# itself again through Scripts/Install/WithConfig.sh. It used to export
# $(grep -v '^#' config.env | xargs), which split values at their spaces.
if [ "${ONEUPTIME_WITH_CONFIG:-}" != "1" ]; then
    ONEUPTIME_WITH_CONFIG=1 exec sh ./Scripts/Install/WithConfig.sh bash "$0" "$@"
fi

WITH_CLICKHOUSE="${RESTORE_CLICKHOUSE:-false}"
for arg in "$@"; do
    case "$arg" in
        --with-clickhouse) WITH_CLICKHOUSE="true" ;;
    esac
done

# PostgreSQL's port on this server: DATABASE_RESTORE_PORT, or else the port
# docker-compose.yml publishes it on (DATABASE_PUBLISHED_PORT, 5400 by default).
DATABASE_RESTORE_PORT="${DATABASE_RESTORE_PORT:-${DATABASE_PUBLISHED_PORT:-5400}}"
DATABASE_RESTORE_HOST="${DATABASE_RESTORE_HOST:-host.docker.internal}"
DATABASE_RESTORE_NAME="${DATABASE_RESTORE_NAME:-oneuptimedb}"
DATABASE_RESTORE_USERNAME="${DATABASE_RESTORE_USERNAME:-postgres}"
DATABASE_RESTORE_FILENAME="${DATABASE_RESTORE_FILENAME:-db-31.backup}"

# Resolve DATABASE_RESTORE_PASSWORD: empty or an unexpanded literal
# "${DATABASE_PASSWORD}" / "$DATABASE_PASSWORD" falls back to DATABASE_PASSWORD.
if [ -z "${DATABASE_RESTORE_PASSWORD:-}" ] || [ "${DATABASE_RESTORE_PASSWORD}" = '${DATABASE_PASSWORD}' ] || [ "${DATABASE_RESTORE_PASSWORD}" = '$DATABASE_PASSWORD' ]; then
    DATABASE_RESTORE_PASSWORD="${DATABASE_PASSWORD:-}"
fi

# Resolve DATABASE_RESTORE_DIRECTORY the same way backup.sh resolves its folder.
resolve_restore_directory() {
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

RESTORE_FOLDER="$(resolve_restore_directory "${DATABASE_RESTORE_DIRECTORY:-./Backups}")"
DUMP_PATH="$RESTORE_FOLDER/$DATABASE_RESTORE_FILENAME"

echo "WARNING: this restore is DESTRUCTIVE."
echo "  Target database : $DATABASE_RESTORE_NAME on $DATABASE_RESTORE_HOST:$DATABASE_RESTORE_PORT"
echo "  Dump file       : $DUMP_PATH"
echo ""
echo "pg_restore runs with --clean --if-exists: every object in that dump is DROPPED"
echo "from the target database and recreated. Anything currently in that database"
echo "that the dump also defines will be destroyed. There is no undo."
echo ""

if [ "${DATABASE_RESTORE_ASSUME_YES:-}" = "1" ]; then
    echo "DATABASE_RESTORE_ASSUME_YES=1 is set, skipping confirmation."
else
    response=""
    read -r -p "Do you want to restore into $DATABASE_RESTORE_NAME? [y/N] " response || true
    if [[ "$response" =~ ^([yY][eE][sS]|[yY])+$ ]]
    then
        echo "OK!"
    else
        echo "Restore aborted. Nothing was changed."
        exit 1
    fi
fi

if [ ! -s "$DUMP_PATH" ]; then
    echo "Restore failed: backup file not found or empty: $DUMP_PATH" >&2
    exit 1
fi

# Whether ENCRYPTION_SECRET in config.env is the key this backup was
# encrypted with (#12874), asked before anything is dropped. pg_restore,
# with no database to connect to, writes the data of the backup's key check
# (and, for a backup made before it, of a few small tables with credentials)
# to its standard output; Scripts/Install/EncryptionKeyCheck.js decrypts it
# with ENCRYPTION_SECRET and answers 0 (it is the key), 3 (it is not) or
# anything else (it cannot tell). A restore with the wrong key reads every
# credential as empty, fails every password sign-in, and OneUptime then
# will not start, so 3 stops here. ALLOW_ENCRYPTION_SECRET_MISMATCH=true
# restores anyway.
KEY_CHECK_STATUS=0
if command -v node >/dev/null 2>&1; then
    # node's answer is the pipeline's, whatever pg_restore's was.
    (
        set +o pipefail
        docker run --rm \
            --volume="$RESTORE_FOLDER:/var/lib/postgresql/data" \
            postgres:15 /usr/bin/pg_restore --data-only \
            --table=InstanceEncryptionKeyCheck \
            --table=GlobalConfig \
            --table=ProjectSMTPConfig \
            --table=ProjectCallSMSConfig \
            --table=Probe \
            --table=TelemetryIngestionKey \
            --table=ProjectOIDC \
            --table=GlobalOIDC \
            --table=WorkflowVariable \
            --table=MonitorSecret \
            "/var/lib/postgresql/data/$DATABASE_RESTORE_FILENAME" 2>/dev/null \
            | node ./Scripts/Install/EncryptionKeyCheck.js
    ) || KEY_CHECK_STATUS=$?
else
    echo "Node.js is not installed on this server, so this backup's ENCRYPTION_SECRET was not checked."
    KEY_CHECK_STATUS=2
fi

if [ "$KEY_CHECK_STATUS" -eq 3 ]; then
    if [ "${ALLOW_ENCRYPTION_SECRET_MISMATCH:-}" = "true" ]; then
        echo "ENCRYPTION_SECRET in config.env is not the key this backup was encrypted with, and ALLOW_ENCRYPTION_SECRET_MISMATCH is true: restoring anyway. Its stored credentials will read as empty, password sign-ins will fail, and API, probe and ingestion keys will not match until ENCRYPTION_SECRET is the backup's."
    else
        echo "Restore stopped, and nothing was changed: ENCRYPTION_SECRET in config.env is not the key this backup was encrypted with. Restored, its stored credentials would read as empty, password sign-ins would fail, and API, probe and ingestion keys would not match." >&2
        echo "Set ENCRYPTION_SECRET in config.env to the value it had on the installation that made this backup (your config.env backup, or your secret store), then run npm run restore again. To restore anyway, set ALLOW_ENCRYPTION_SECRET_MISMATCH=true in config.env." >&2
        exit 3
    fi
elif [ "$KEY_CHECK_STATUS" -ne 0 ]; then
    echo "Could not tell whether ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: make sure it is, before you run npm start."
fi

echo "Starting restore...."

# No `git pull` here, for the reasons in backup.sh: restoring does not update
# OneUptime, and a recovery should neither move the checkout to a newer
# release nor depend on reaching GitHub.

# DATABASE_RESTORE_FILENAME must name a custom-format (-Fc) dump produced by
# backup.sh — i.e. db-(date of the month).backup.
#
# --clean --if-exists drops each object before recreating it. --create is
# intentionally NOT passed: this connects straight to DATABASE_RESTORE_NAME,
# which must already exist.
#
# host.docker.internal (the DATABASE_RESTORE_HOST config.example.env ships) is
# this server's own loopback address: the container shares the server's
# network, and docker-compose.yml publishes PostgreSQL on 127.0.0.1 only.
#
# The postgres:15 image matches docker-compose.base.yml's PostgreSQL 15 server.
# The password rides in PGPASSWORD via `-e PGPASSWORD` (never in argv or
# --dbname) so special characters work without URL-encoding and `ps` never
# exposes credentials.
RESTORE_STATUS=0
PGPASSWORD="$DATABASE_RESTORE_PASSWORD" docker run --net=host --rm \
    -e PGPASSWORD \
    --add-host=host.docker.internal:127.0.0.1 \
    --volume="$RESTORE_FOLDER:/var/lib/postgresql/data" \
    postgres:15 /usr/bin/pg_restore --clean --if-exists --dbname="postgresql://$DATABASE_RESTORE_USERNAME@$DATABASE_RESTORE_HOST:$DATABASE_RESTORE_PORT/$DATABASE_RESTORE_NAME" "/var/lib/postgresql/data/$DATABASE_RESTORE_FILENAME" || RESTORE_STATUS=$?

if [ "$RESTORE_STATUS" -ne 0 ]; then
    echo "Restore failed: pg_restore exited with $RESTORE_STATUS. Check DATABASE_RESTORE_* in config.env and that PostgreSQL is running." >&2
    exit "$RESTORE_STATUS"
fi

# Optional ClickHouse analytics restore (--with-clickhouse or RESTORE_CLICKHOUSE=true).
if [ "$WITH_CLICKHOUSE" = "true" ]; then
    CH_DAY="${DATABASE_RESTORE_FILENAME#db-}"
    CH_DAY="${CH_DAY%.backup}"
    CLICKHOUSE_DIR="${CLICKHOUSE_RESTORE_DIRECTORY:-$RESTORE_FOLDER/clickhouse-$CH_DAY}"
    CLICKHOUSE_DB="${CLICKHOUSE_DATABASE:-oneuptime}"
    CLICKHOUSE_USER_NAME="${CLICKHOUSE_USER:-default}"
    CLICKHOUSE_PASS="${CLICKHOUSE_PASSWORD:-}"

    if [ ! -d "$CLICKHOUSE_DIR" ]; then
        echo "ClickHouse restore failed: directory not found: $CLICKHOUSE_DIR" >&2
        exit 1
    fi

    echo "Starting ClickHouse restore for database $CLICKHOUSE_DB from $CLICKHOUSE_DIR...."
    for schema_file in "$CLICKHOUSE_DIR"/*.ddl; do
        [ -e "$schema_file" ] || continue
        table="$(basename "$schema_file" .ddl)"
        native_file="$CLICKHOUSE_DIR/${table}.native"

        docker compose exec -T clickhouse \
            clickhouse-client --host=127.0.0.1 --user="$CLICKHOUSE_USER_NAME" --password="$CLICKHOUSE_PASS" \
            --database="$CLICKHOUSE_DB" --query="DROP TABLE IF EXISTS \`$table\`"
        docker compose exec -T clickhouse \
            clickhouse-client --host=127.0.0.1 --user="$CLICKHOUSE_USER_NAME" --password="$CLICKHOUSE_PASS" \
            --database="$CLICKHOUSE_DB" < "$schema_file"
        if [ -s "$native_file" ]; then
            docker compose exec -T clickhouse \
                clickhouse-client --host=127.0.0.1 --user="$CLICKHOUSE_USER_NAME" --password="$CLICKHOUSE_PASS" \
                --database="$CLICKHOUSE_DB" --query="INSERT INTO \`$table\` FORMAT Native" < "$native_file"
        fi
    done
    echo "ClickHouse restore completed successfully."
fi

echo "Restore Completed"
if [ "$KEY_CHECK_STATUS" -eq 0 ]; then
    echo "ENCRYPTION_SECRET in config.env is this backup's key. Run npm start."
else
    echo "Reminder: verify ENCRYPTION_SECRET in config.env matches the installation that created this backup, then run npm start."
fi
