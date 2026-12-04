#!/usr/bin/env bash
#
# Restores a PostgreSQL backup produced by backup.sh (`npm run restore`).
#
#   npm run restore                  the newest backup in Backups
#   npm run restore -- <file>        that backup: a name in Backups, or a path
#
# Configure DATABASE_RESTORE_* in config.env (leaving DATABASE_RESTORE_PASSWORD
# empty automatically reuses DATABASE_PASSWORD). DATABASE_RESTORE_FILENAME
# names the backup to restore when the command line does not; empty, as
# config.example.env ships it, is the newest in the folder (#12903). Before it
# asks, it says when the backup was made, how old it is, its size and the
# OneUptime that made it, and lists the five newest.
#
# IMPORTANT:
#   - PostgreSQL MUST be running (`docker compose up -d postgres`).
#   - Stop the OneUptime app before restoring (`docker compose stop app`) so
#     nothing writes to the database while objects are dropped and recreated,
#     then start OneUptime again with `npm start`.
#   - Make sure the target database (DATABASE_RESTORE_NAME) already exists and
#     that ENCRYPTION_SECRET in config.env matches the installation that created
#     the backup.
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

# What backups are called, and when each was made and by which version (#12903).
# shellcheck source=Scripts/Install/BackupDumps.sh
. ./Scripts/Install/BackupDumps.sh

WITH_CLICKHOUSE="${RESTORE_CLICKHOUSE:-false}"
DUMP_ARGUMENT=""
for arg in "$@"; do
    case "$arg" in
        --with-clickhouse) WITH_CLICKHOUSE="true" ;;
        -*) ;;
        *)
            if [ -n "$DUMP_ARGUMENT" ]; then
                echo "Restore aborted: name one backup to restore, not both $DUMP_ARGUMENT and $arg. Nothing was changed." >&2
                exit 1
            fi
            DUMP_ARGUMENT="$arg"
            ;;
    esac
done

# PostgreSQL's port on this server: DATABASE_RESTORE_PORT, or else the port
# docker-compose.yml publishes it on (DATABASE_PUBLISHED_PORT, 5400 by default).
DATABASE_RESTORE_PORT="${DATABASE_RESTORE_PORT:-${DATABASE_PUBLISHED_PORT:-5400}}"
DATABASE_RESTORE_HOST="${DATABASE_RESTORE_HOST:-host.docker.internal}"
DATABASE_RESTORE_NAME="${DATABASE_RESTORE_NAME:-oneuptimedb}"
DATABASE_RESTORE_USERNAME="${DATABASE_RESTORE_USERNAME:-postgres}"
DATABASE_RESTORE_FILENAME="${DATABASE_RESTORE_FILENAME:-}"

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

# Which backup (#12903): the one named on the command line, else
# DATABASE_RESTORE_FILENAME, else - both empty, as config.example.env ships
# it - the newest in the folder. One named by a path is read where it is.
#
# The default used to be db-31.backup, which is up to two months old after a
# short month, and npm run update keeps it in the config.env of an install
# from before: no choice of anyone's, so it is taken as empty. The command
# line still restores db-31.backup.
SHIPPED_DEFAULT=""
if [ -z "$DUMP_ARGUMENT" ] && [ "$DATABASE_RESTORE_FILENAME" = "db-31.backup" ]; then
    SHIPPED_DEFAULT="$DATABASE_RESTORE_FILENAME"
    DATABASE_RESTORE_FILENAME=""
fi

DUMP_NAME="${DUMP_ARGUMENT:-$DATABASE_RESTORE_FILENAME}"

case "$DUMP_NAME" in
    */*)
        RESTORE_FOLDER="$(resolve_restore_directory "$(dirname "$DUMP_NAME")")"
        DUMP_NAME="$(basename "$DUMP_NAME")"
        ;;
esac

if [ -n "$DUMP_ARGUMENT" ]; then
    DUMP_CHOSEN_AS="named on the command line"
elif [ -n "$DUMP_NAME" ]; then
    DUMP_CHOSEN_AS="DATABASE_RESTORE_FILENAME in config.env"
else
    DUMP_NAME="$(backup_dumps_newest "$RESTORE_FOLDER")"
    DUMP_CHOSEN_AS="the newest backup in the folder, as DATABASE_RESTORE_FILENAME is empty"

    if [ -n "$SHIPPED_DEFAULT" ]; then
        DUMP_CHOSEN_AS="the newest backup in the folder: DATABASE_RESTORE_FILENAME=$SHIPPED_DEFAULT is the default older releases shipped, not a choice (npm run restore -- $SHIPPED_DEFAULT restores that one)"
    fi

    if [ -z "$DUMP_NAME" ]; then
        echo "Restore failed: there is no backup in $RESTORE_FOLDER. npm run backup writes them there; to restore one kept somewhere else, run npm run restore -- <its path>." >&2
        exit 1
    fi
fi

DUMP_PATH="$RESTORE_FOLDER/$DUMP_NAME"

# The five newest backups in the folder, a line each, and how to pick another.
list_backups() {
    local name newest

    newest="$(backup_dumps_newest_first "$RESTORE_FOLDER" | awk 'NR <= 5')"

    if [ -z "$newest" ]; then
        return 0
    fi

    echo "The newest backups in $RESTORE_FOLDER:"
    while IFS= read -r name; do
        echo "  $name: $(backup_dump_describe "$RESTORE_FOLDER" "$name")"
    done <<< "$newest"
    echo "To restore another one, run npm run restore -- <its file name>."
}

if [ ! -s "$DUMP_PATH" ]; then
    echo "Restore failed: backup file not found or empty: $DUMP_PATH" >&2
    list_backups
    exit 1
fi

NEWEST_DUMP="$(backup_dumps_newest "$RESTORE_FOLDER")"

echo "WARNING: this restore is DESTRUCTIVE."
echo "  Target database : $DATABASE_RESTORE_NAME on $DATABASE_RESTORE_HOST:$DATABASE_RESTORE_PORT"
echo "  Dump file       : $DUMP_PATH"
echo "  Made            : $(backup_dump_describe "$RESTORE_FOLDER" "$DUMP_NAME")"
echo "  Chosen          : $DUMP_CHOSEN_AS"
if [ -n "$NEWEST_DUMP" ] && [ "$NEWEST_DUMP" != "$DUMP_NAME" ]; then
    echo "  Not the newest  : $NEWEST_DUMP is newer: $(backup_dump_describe "$RESTORE_FOLDER" "$NEWEST_DUMP")"
fi
echo ""
list_backups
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

echo "Starting restore...."

# No `git pull` here, for the reasons in backup.sh: restoring does not update
# OneUptime, and a recovery should neither move the checkout to a newer
# release nor depend on reaching GitHub.

# DUMP_NAME must name a custom-format (-Fc) dump produced by backup.sh.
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
    postgres:15 /usr/bin/pg_restore --clean --if-exists --dbname="postgresql://$DATABASE_RESTORE_USERNAME@$DATABASE_RESTORE_HOST:$DATABASE_RESTORE_PORT/$DATABASE_RESTORE_NAME" "/var/lib/postgresql/data/$DUMP_NAME" || RESTORE_STATUS=$?

if [ "$RESTORE_STATUS" -ne 0 ]; then
    echo "Restore failed: pg_restore exited with $RESTORE_STATUS. Check DATABASE_RESTORE_* in config.env and that PostgreSQL is running." >&2
    exit "$RESTORE_STATUS"
fi

# Optional ClickHouse analytics restore (--with-clickhouse or
# RESTORE_CLICKHOUSE=true), from the export backup.sh --with-clickhouse made
# beside the dump.
if [ "$WITH_CLICKHOUSE" = "true" ]; then
    CLICKHOUSE_DIR="${CLICKHOUSE_RESTORE_DIRECTORY:-$RESTORE_FOLDER/$(backup_dump_clickhouse_folder "$DUMP_NAME")}"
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
echo "Reminder: verify ENCRYPTION_SECRET in config.env matches the installation that created this backup, then run npm start."
