#!/usr/bin/env bash
#
# Restores a PostgreSQL backup produced by backup.sh (`npm run restore`).
#
#   npm run restore                         the newest backup in Backups
#   npm run restore -- <file>               that backup: a name in Backups, or a path
#   npm run restore -- --no-safety-backup   without saving the current database first
#   npm run restore -- --with-clickhouse    and the ClickHouse export beside the backup
#   npm run restore -- --clickhouse-native-restore[=<destination>]
#                                           and the native ClickHouse backup made with it
#   npm run restore -- --rollback <file>    for the release that made it: npm run rollback's step
#
# Configure DATABASE_RESTORE_* in config.env (leaving DATABASE_RESTORE_PASSWORD
# empty automatically reuses DATABASE_PASSWORD). DATABASE_RESTORE_FILENAME
# names the backup to restore when the command line does not; empty, as
# config.example.env ships it, is the newest in the folder (#12903). Before it
# asks, it says when the backup was made, how old it is, its size and the
# OneUptime that made it, and lists the five newest. Set
# DATABASE_RESTORE_ASSUME_YES=1 to skip the question, for unattended restores.
#
# PostgreSQL MUST be running (`docker compose up -d postgres`), and its user
# (DATABASE_RESTORE_USERNAME) must be allowed to create databases, and own
# the database it restores (or be a superuser), to rename it. Check that
# ENCRYPTION_SECRET in config.env is the one of the installation that made the
# backup: without it, the secrets the backup holds cannot be read. The restore
# checks it before it asks, and stops when it does not match
# (Scripts/Install/EncryptionKeyCheck.js, #12874). A backup made while
# ENCRYPTION_SECRET was being rotated needs both of the rotation's keys: the
# new one as ENCRYPTION_SECRET, and the one it replaced as
# ENCRYPTION_SECRET_PREVIOUS (#13025).
#
# HOW IT RESTORES (#12896)
#
# It used to run pg_restore --clean --if-exists straight into the live
# database. --clean drops only what the dump holds, so a table a newer
# release added - nearly every one has a foreign key to Project or User -
# kept the tables it refers to from being dropped, pg_restore carried on past
# the errors, and the database became a mix of two points in time: rolling
# back an upgrade, or restoring onto a newer install, broke it, at times with
# no error at all. Now it restores as the Enterprise Edition's restore does
# (ee/Server/Backup/Postgres/PostgresBackupEngine.ts), and leaves the current
# database as it is until the end:
#
#   1. Checks the backup (pg_restore reads it, and no newer OneUptime than
#      this one made it) and PostgreSQL (its user may create databases, and
#      rename the current one).
#   2. Asks, unless DATABASE_RESTORE_ASSUME_YES=1.
#   3. Stops OneUptime - the app, the ingress, the probes and the runner - so
#      nothing writes to the database while it is replaced. PostgreSQL,
#      Valkey and ClickHouse keep running: the steps below need them.
#   4. Saves the current database to
#      Backups/before-restore-<date>T<time>Z-v<version>.backup, unless
#      --no-safety-backup.
#   5. Restores the backup into a new, empty database beside the current one,
#      <name>_restore_<time>, and stops at the first error.
#   6. With --with-clickhouse, restores ClickHouse the same way (#12901): the
#      tables of the export made with the backup into a new ClickHouse
#      database, <database>_restore_<time>, which then takes the place of
#      OneUptime's, kept as <database>_old_<time> without its materialized
#      views (Scripts/Install/BackupClickhouse.sh says why). It used to
#      replace ClickHouse's tables one by one, through their Distributed
#      tables and views, so aggregates came back counted more than once, and
#      one that failed left ClickHouse partly restored. With
#      --clickhouse-native-restore, or --with-clickhouse when the backup has
#      no export but a native backup, the same from the native backup
#      (#12902): from where backup.sh recorded it, else from
#      CLICKHOUSE_BACKUP_DESTINATION.
#   7. Brings the new database up to the OneUptime installed here: npm run
#      migrate, in the app's image - the migrations the app runs when it
#      starts, so it starts on the restored data with none left to run. It
#      makes ClickHouse's Distributed tables and views again, too.
#   8. Switches: the current database becomes <name>_old_<time>, and the
#      restored one takes its name, in one transaction.
#   9. Clears the permissions OneUptime cached in Valkey from the data before
#      (Scripts/Install/ClearPermissionCaches.sh).
#  10. Starts OneUptime again with npm start, which waits until it is ready.
#
# A step that fails says which it was, and leaves the database as it was:
# until step 8 nothing touched it, and the new database is dropped; if
# OneUptime does not start on the restored data, the switch is undone. Once
# satisfied, drop <name>_old_<time>: the last lines say how. ClickHouse's
# switch, in step 6, is undone the same way.
#
# Restoring into a database OneUptime does not use (DATABASE_RESTORE_NAME is
# not DATABASE_NAME) leaves OneUptime running: steps 3, 7, 9 and 10 are not
# for it, and neither is --with-clickhouse.
#
# --rollback is for going back to the release that made the backup
# (`npm run rollback` runs it, #12887): the backup keeps that release's
# schema, without step 7, and OneUptime stays stopped, without step 10, for
# npm run rollback to check that release out and start it on the backup.

set -euo pipefail

# config.env's settings, each value as written - a value with spaces, quotes or
# a * in it included - read the way npm start reads them: the script runs
# itself again through Scripts/Install/WithConfig.sh. It used to export
# $(grep -v '^#' config.env | xargs), which split values at their spaces.
#
# It runs from its own folder, wherever it was started (#12897), so
# config.env, Scripts/Install and ./Backups are this installation's. A backup
# named by a relative path is made absolute first, from where it was started.
if [ "${ONEUPTIME_WITH_CONFIG:-}" != "1" ]; then
    RESTORE_ARGUMENTS=()
    for arg in "$@"; do
        case "$arg" in
            -* | /*) RESTORE_ARGUMENTS+=("$arg") ;;
            */*) RESTORE_ARGUMENTS+=("$PWD/$arg") ;;
            *) RESTORE_ARGUMENTS+=("$arg") ;;
        esac
    done

    set -- ${RESTORE_ARGUMENTS[@]+"${RESTORE_ARGUMENTS[@]}"}

    cd "$(dirname "$0")"
    ONEUPTIME_WITH_CONFIG=1 exec sh ./Scripts/Install/WithConfig.sh bash "./${0##*/}" "$@"
fi

# What backups are called, and when each was made and by which version (#12903).
# shellcheck source=Scripts/Install/BackupDumps.sh
. ./Scripts/Install/BackupDumps.sh

# What of ClickHouse a backup holds, and how it is restored (#12909).
# shellcheck source=Scripts/Install/BackupClickhouse.sh
. ./Scripts/Install/BackupClickhouse.sh

WITH_CLICKHOUSE="${RESTORE_CLICKHOUSE:-false}"
# What ClickHouse is restored from (#12902): the export beside the dump, or
# the native backup made with it, at the destination given, else where its
# record says, else CLICKHOUSE_BACKUP_DESTINATION.
CLICKHOUSE_RESTORE_MODE="export"
CLICKHOUSE_NATIVE_GIVEN=""
SAFETY_BACKUP="true"
ROLLBACK="false"
DUMP_ARGUMENT=""
for arg in "$@"; do
    case "$arg" in
        --with-clickhouse) WITH_CLICKHOUSE="true" ;;
        --clickhouse-native-restore)
            WITH_CLICKHOUSE="true"
            CLICKHOUSE_RESTORE_MODE="native"
            ;;
        --clickhouse-native-restore=*)
            WITH_CLICKHOUSE="true"
            CLICKHOUSE_RESTORE_MODE="native"
            CLICKHOUSE_NATIVE_GIVEN="${arg#--clickhouse-native-restore=}"
            ;;
        --no-safety-backup) SAFETY_BACKUP="false" ;;
        --rollback) ROLLBACK="true" ;;
        -*)
            echo "Restore aborted: restore.sh does not take $arg. It takes the backup to restore, --no-safety-backup, --with-clickhouse, --clickhouse-native-restore and --rollback. Nothing was changed." >&2
            exit 1
            ;;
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

# The image pg_restore, pg_dump and psql run from: the PostgreSQL
# docker-compose.base.yml runs (POSTGRES_VERSION in config.env, 15 on an
# install made before it), as pg_restore cannot read a dump a newer major
# version made (#12893), and from IMAGE_REGISTRY when config.env names one,
# as Compose's (#12978).
POSTGRES_IMAGE="${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}postgres:${POSTGRES_VERSION:-15}"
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

# The backups folder, where the current database is saved before the restore,
# and the folder of the backup to restore: the same, unless a path names one
# kept elsewhere.
BACKUPS_FOLDER="$(resolve_restore_directory "${DATABASE_RESTORE_DIRECTORY:-./Backups}")"
RESTORE_FOLDER="$BACKUPS_FOLDER"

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

# ---------------------------------------------------------------------------
# The names the restore works with. Each is written into SQL in double
# quotes, so it may hold letters, digits, _, . and - only - as OneUptime's own
# do - and 63 of them at most, PostgreSQL's limit.
restore_check_name() {
    if ! [[ "$2" =~ ^[A-Za-z0-9_][A-Za-z0-9_.-]*$ ]] || [ "${#2}" -gt 63 ]; then
        echo "Restore aborted: $1 is \"$2\". restore.sh takes a name of letters, digits, _, . and - only, 63 at most. Nothing was changed." >&2
        exit 1
    fi
}

restore_check_name DATABASE_RESTORE_NAME "$DATABASE_RESTORE_NAME"

# A database name with a suffix, cut on the name's side to PostgreSQL's 63
# characters, as the Enterprise restore does: oneuptimedb_restore_20261204021500.
restore_suffixed_name() {
    printf '%s%s\n' "${1:0:$((63 - ${#2}))}" "$2"
}

RESTORE_TIME="$(date -u +%Y%m%d%H%M%S)"
RESTORED_DATABASE="$(restore_suffixed_name "$DATABASE_RESTORE_NAME" "_restore_$RESTORE_TIME")"
SET_ASIDE_DATABASE="$(restore_suffixed_name "$DATABASE_RESTORE_NAME" "_old_$RESTORE_TIME")"

# ClickHouse's, with --with-clickhouse (#12901): the same, beside
# CLICKHOUSE_DATABASE.
CLICKHOUSE_DB="${CLICKHOUSE_DATABASE:-oneuptime}"
CLICKHOUSE_USER_NAME="${CLICKHOUSE_USER:-default}"
CLICKHOUSE_PASS="${CLICKHOUSE_PASSWORD:-}"
CLICKHOUSE_RESTORED="${CLICKHOUSE_DB}_restore_$RESTORE_TIME"
CLICKHOUSE_SET_ASIDE="${CLICKHOUSE_DB}_old_$RESTORE_TIME"

# Whether this is the database OneUptime runs on: then OneUptime is stopped
# while it is replaced, and the restored data brought up to its version.
RESTORE_IS_ONEUPTIME="false"
if [ "$DATABASE_RESTORE_NAME" = "${DATABASE_NAME:-oneuptimedb}" ]; then
    RESTORE_IS_ONEUPTIME="true"
fi

# A rollback puts back the database OneUptime runs on, for the release that
# made the backup.
if [ "$ROLLBACK" = "true" ] && [ "$RESTORE_IS_ONEUPTIME" != "true" ]; then
    echo "Restore aborted: --rollback restores the database OneUptime runs on, ${DATABASE_NAME:-oneuptimedb}, and DATABASE_RESTORE_NAME is $DATABASE_RESTORE_NAME. Nothing was changed." >&2
    exit 1
fi

# Who owns what is restored: the user OneUptime connects as. pg_restore
# writes no owner of the backup's own, so with a restore user of its own (a
# superuser, say) it acts as that user (--role).
RESTORE_OWNER=""
if [ "$RESTORE_IS_ONEUPTIME" = "true" ] && [ -n "${DATABASE_USERNAME:-}" ] && [ "$DATABASE_USERNAME" != "$DATABASE_RESTORE_USERNAME" ]; then
    restore_check_name DATABASE_USERNAME "$DATABASE_USERNAME"
    RESTORE_OWNER="$DATABASE_USERNAME"
fi

INSTALLED_VERSION="$(backup_dumps_installed_version)"
DUMP_VERSION="$(backup_dump_version_of "$DUMP_NAME")"
NEWEST_DUMP="$(backup_dumps_newest "$RESTORE_FOLDER")"

echo "WARNING: this restore replaces the database $DATABASE_RESTORE_NAME with the backup."
echo "  Target database : $DATABASE_RESTORE_NAME on $DATABASE_RESTORE_HOST:$DATABASE_RESTORE_PORT"
echo "  Dump file       : $DUMP_PATH"
echo "  Made            : $(backup_dump_describe "$RESTORE_FOLDER" "$DUMP_NAME")"
echo "  Chosen          : $DUMP_CHOSEN_AS"
if [ -n "$NEWEST_DUMP" ] && [ "$NEWEST_DUMP" != "$DUMP_NAME" ]; then
    echo "  Not the newest  : $NEWEST_DUMP is newer: $(backup_dump_describe "$RESTORE_FOLDER" "$NEWEST_DUMP")"
fi
echo ""
list_backups

# psql on <database> as DATABASE_RESTORE_USERNAME, from POSTGRES_IMAGE
# (the server's own version): runs each statement given in turn, stops at the
# first error, and prints the rows, a line each, their fields joined by |.
#
# host.docker.internal (the DATABASE_RESTORE_HOST config.example.env ships) is
# this server's own loopback address: the container shares the server's
# network, and docker-compose.yml publishes PostgreSQL on 127.0.0.1 only.
#
# The password rides in PGPASSWORD via `-e PGPASSWORD` (never in argv or
# --dbname) so special characters work without URL-encoding and `ps` never
# exposes credentials.
restore_psql() {
    local database="$1"
    local statement
    local commands=()

    shift
    for statement in "$@"; do
        commands+=("--command=$statement")
    done

    PGPASSWORD="$DATABASE_RESTORE_PASSWORD" docker run --net=host --rm \
        -e PGPASSWORD \
        --add-host=host.docker.internal:127.0.0.1 \
        "$POSTGRES_IMAGE" /usr/bin/psql --no-psqlrc --quiet --tuples-only --no-align --set=ON_ERROR_STOP=1 \
        --dbname="postgresql://$DATABASE_RESTORE_USERNAME@$DATABASE_RESTORE_HOST:$DATABASE_RESTORE_PORT/$database" \
        "${commands[@]}"
}

# SQL that ends every connection to the databases named, and waits until
# they are gone, 30 seconds at most.
restore_end_connections_sql() {
    local names="" name

    for name in "$@"; do
        names="$names${names:+, }'$name'"
    done

    printf '%s\n' "DO \$\$ DECLARE deadline timestamptz := clock_timestamp() + interval '30 seconds'; BEGIN LOOP PERFORM pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname IN ($names) AND pid <> pg_backend_pid(); PERFORM pg_stat_clear_snapshot(); EXIT WHEN NOT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname IN ($names) AND pid <> pg_backend_pid()); IF clock_timestamp() > deadline THEN RAISE EXCEPTION 'Connections to $1 did not close within 30 seconds.'; END IF; PERFORM pg_sleep(0.25); END LOOP; END \$\$"
}

# Drops the database <name>, ending what is connected to it first.
restore_drop_database() {
    restore_psql "$RESTORE_MAINTENANCE_DATABASE" "$(restore_end_connections_sql "$1")" "DROP DATABASE IF EXISTS \"$1\"" > /dev/null
}

# Puts the database <incoming> in <live>'s place, and sets <live> aside as
# <aside>: both renames in one transaction, once every connection to either
# has ended, while <live> takes no new ones. Fails with <live> as it was.
restore_switch() {
    local live="$1" incoming="$2" aside="$3" renamed

    if restore_psql "$RESTORE_MAINTENANCE_DATABASE" \
        "ALTER DATABASE \"$live\" WITH ALLOW_CONNECTIONS false" \
        "$(restore_end_connections_sql "$live" "$incoming")" \
        "ALTER DATABASE \"$live\" RENAME TO \"$aside\"; ALTER DATABASE \"$incoming\" RENAME TO \"$live\"" \
        "ALTER DATABASE \"$aside\" WITH ALLOW_CONNECTIONS true" > /dev/null; then
        return 0
    fi

    # Whatever its name now, the database that was live takes connections again.
    restore_psql "$RESTORE_MAINTENANCE_DATABASE" "ALTER DATABASE \"$live\" WITH ALLOW_CONNECTIONS true" > /dev/null 2>&1 || true
    restore_psql "$RESTORE_MAINTENANCE_DATABASE" "ALTER DATABASE \"$aside\" WITH ALLOW_CONNECTIONS true" > /dev/null 2>&1 || true

    # Only the last statement failed when <incoming> has gone: the renames went through.
    renamed="$(restore_psql "$RESTORE_MAINTENANCE_DATABASE" "SELECT NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = '$incoming')::text" 2> /dev/null || true)"
    [ "$renamed" = "true" ]
}

# The services Docker Compose runs that use the database - the app, the
# ingress, the probes and the runner - as running now: every one but the
# datastores, which the restore needs, and ClamAV, which uses none of them.
restore_running_services() {
    local service

    for service in $(docker compose ps --services --status running 2> /dev/null || true); do
        case "$service" in
            postgres | valkey | clickhouse | clamav) ;;
            *) printf '%s ' "$service" ;;
        esac
    done
}

# ---------------------------------------------------------------------------
# The steps, and what undoes them.
RESTORE_STEP=""
RESTORE_STOPPED_SERVICES=""
RESTORE_CREATED_DATABASE=""
RESTORE_MAINTENANCE_DATABASE=""
# How far ClickHouse's restore got: "", restoring (into CLICKHOUSE_RESTORED)
# or switched (CLICKHOUSE_RESTORED is CLICKHOUSE_DB). The statements that
# make the views of the database set aside again are kept in
# RESTORE_CLICKHOUSE_VIEWS until then.
RESTORE_CLICKHOUSE_STATE=""
RESTORE_CLICKHOUSE_VIEWS=""
CLICKHOUSE_LIVE_EXISTS="0"
# The native backup restored, and the database it holds (#12902).
CLICKHOUSE_NATIVE_DESTINATION=""
CLICKHOUSE_NATIVE_SOURCE=""

restore_step() {
    RESTORE_STEP="$1"
    echo ""
    echo "==> $1"
}

# Starts again what the restore stopped.
restore_start_stopped() {
    if [ -n "$RESTORE_STOPPED_SERVICES" ]; then
        # shellcheck disable=SC2086
        if ! docker compose start $RESTORE_STOPPED_SERVICES; then
            echo "Could not start $RESTORE_STOPPED_SERVICES again: run npm start." >&2
        fi
    fi
}

# A statement run in ClickHouse by hand, as the lines that say so write it.
restore_clickhouse_command() {
    printf "docker compose exec clickhouse clickhouse-client --query '%s'\n" "$1"
}

# What to do by hand when ClickHouse refused to switch back: nothing is
# dropped but the restored copy, which the export holds.
restore_clickhouse_stuck() {
    echo "ClickHouse did not switch back: its error is above. See which databases it has with $(restore_clickhouse_command "SHOW DATABASES")" >&2
    echo "While $CLICKHOUSE_SET_ASIDE is there, it is ClickHouse's database from before the restore. To put it back, with OneUptime stopped, run $(restore_clickhouse_command "RENAME DATABASE \`$CLICKHOUSE_DB\` TO \`$CLICKHOUSE_RESTORED\`"), then $(restore_clickhouse_command "RENAME DATABASE \`$CLICKHOUSE_SET_ASIDE\` TO \`$CLICKHOUSE_DB\`"), then $(restore_clickhouse_command "DROP DATABASE \`$CLICKHOUSE_RESTORED\` SYNC"), and npm start: OneUptime makes its views again. Without $CLICKHOUSE_SET_ASIDE, $CLICKHOUSE_DB is the one from before: npm start makes its views again." >&2
}

# Puts ClickHouse back as it was before the restore, as far as the restore
# got (#12901): drops the database it restored beside CLICKHOUSE_DB, once
# switched back when that had taken its place. Says how it went, and what to
# do by hand when ClickHouse refused.
restore_clickhouse_undo() {
    case "$RESTORE_CLICKHOUSE_STATE" in
        restoring)
            if backup_clickhouse_drop_database "$CLICKHOUSE_RESTORED" > /dev/null; then
                echo "The new ClickHouse database $CLICKHOUSE_RESTORED was dropped. ClickHouse's $CLICKHOUSE_DB was not changed." >&2
            else
                echo "ClickHouse's $CLICKHOUSE_DB was not changed, but the new ClickHouse database $CLICKHOUSE_RESTORED could not be dropped. Drop it yourself: $(restore_clickhouse_command "DROP DATABASE \`$CLICKHOUSE_RESTORED\` SYNC")" >&2
            fi
            ;;
        switched)
            if ! backup_clickhouse_switch_back "$CLICKHOUSE_DB" "$CLICKHOUSE_RESTORED" "$CLICKHOUSE_SET_ASIDE" "$RESTORE_CLICKHOUSE_VIEWS" > /dev/null; then
                restore_clickhouse_stuck
            elif backup_clickhouse_drop_database "$CLICKHOUSE_RESTORED" > /dev/null; then
                rm -f "$RESTORE_CLICKHOUSE_VIEWS"
                echo "ClickHouse's $CLICKHOUSE_DB is back as it was, with its views, and the restored one was dropped." >&2
            else
                rm -f "$RESTORE_CLICKHOUSE_VIEWS"
                echo "ClickHouse's $CLICKHOUSE_DB is back as it was, with its views. The restored one, $CLICKHOUSE_RESTORED, could not be dropped. Drop it yourself: $(restore_clickhouse_command "DROP DATABASE \`$CLICKHOUSE_RESTORED\` SYNC")" >&2
            fi
            ;;
        stuck)
            restore_clickhouse_stuck
            ;;
        *)
            if [ "$WITH_CLICKHOUSE" = "true" ]; then
                echo "ClickHouse's $CLICKHOUSE_DB was not changed." >&2
            fi
            ;;
    esac

    RESTORE_CLICKHOUSE_STATE=""
}

# Says which step failed and why, drops the new database, starts again what
# was stopped, and ends the restore with an error: <status>, or 1. Every
# step it is called for comes before the switch, so the database was not
# touched; ClickHouse is put back as it was (restore_clickhouse_undo).
restore_fail() {
    trap - INT TERM
    echo "" >&2
    echo "Restore failed at: $RESTORE_STEP." >&2
    echo "$1" >&2

    restore_clickhouse_undo

    if [ -n "$RESTORE_CREATED_DATABASE" ]; then
        if restore_drop_database "$RESTORE_CREATED_DATABASE"; then
            echo "The new database $RESTORE_CREATED_DATABASE was dropped." >&2
        else
            echo "Could not drop the new database $RESTORE_CREATED_DATABASE. Drop it yourself: DROP DATABASE \"$RESTORE_CREATED_DATABASE\";" >&2
        fi
    fi

    # A copy of the current database that was stopped half way is no backup.
    if [ -n "${SAFETY_NAME:-}" ]; then
        rm -f "$BACKUPS_FOLDER/$SAFETY_NAME.partial" 2> /dev/null || true
    fi

    restore_start_stopped
    echo "$DATABASE_RESTORE_NAME was not changed." >&2
    exit "${2:-1}"
}

# ---------------------------------------------------------------------------
restore_step "Checking the backup"

# No `git pull` here, for the reasons in backup.sh: restoring does not update
# OneUptime, and a recovery should neither move the checkout to a newer
# release nor depend on reaching GitHub.

if ! docker run --rm \
    --volume="$RESTORE_FOLDER:/var/lib/postgresql/data" \
    "$POSTGRES_IMAGE" /usr/bin/pg_restore --list "/var/lib/postgresql/data/$DUMP_NAME" > /dev/null; then
    restore_fail "pg_restore cannot read $DUMP_PATH: it is no dump backup.sh made (pg_dump --format=custom), or it is damaged."
fi

# As the Enterprise restore does: a newer OneUptime's data is no use to this
# one, which cannot run on it, and an older one's is brought up to it.
if [ -n "$DUMP_VERSION" ] && [ -n "$INSTALLED_VERSION" ] && backup_dump_version_is_newer "$DUMP_VERSION" "$INSTALLED_VERSION"; then
    restore_fail "OneUptime $DUMP_VERSION made this backup, which is newer than this installation ($INSTALLED_VERSION). Update OneUptime first (set APP_TAG in config.env and run npm run update), then restore."
fi

echo "pg_restore reads it."
if [ "$ROLLBACK" = "true" ] && [ -n "$DUMP_VERSION" ]; then
    echo "OneUptime $DUMP_VERSION made it, and goes back on it as it is."
elif [ "$ROLLBACK" = "true" ]; then
    echo "The release that made it goes back on it as it is."
elif [ -n "$DUMP_VERSION" ] && [ -n "$INSTALLED_VERSION" ] && backup_dump_version_is_newer "$INSTALLED_VERSION" "$DUMP_VERSION" && [ "$RESTORE_IS_ONEUPTIME" = "true" ]; then
    echo "OneUptime $DUMP_VERSION made it. The restore brings its data up to $INSTALLED_VERSION."
fi

# Whether ENCRYPTION_SECRET in config.env is the key this backup was
# encrypted with (#12874), asked before the restore asks, so before anything
# is stopped or dropped. pg_restore, with no database to connect to, writes
# the data of the backup's key check, of the list a rotation of
# ENCRYPTION_SECRET keeps (#12875), and, for a backup made before the check,
# of a few small tables with credentials, to its standard output;
# Scripts/Install/EncryptionKeyCheck.js decrypts it with ENCRYPTION_SECRET,
# and with ENCRYPTION_SECRET_PREVIOUS while a rotation is under way, as
# OneUptime reads it. It answers 0 (they are the keys), 3 (they are not), 4
# (a backup made during a rotation, and config.env holds only one of its two
# keys, #13025) or anything else (it cannot tell). A restore with the wrong
# key reads every credential as empty, fails every password sign-in, and
# OneUptime then will not start on it, so 3 and 4 stop here, with exit
# code 3. ALLOW_ENCRYPTION_SECRET_MISMATCH=true restores anyway. Going back
# (--rollback), the release that made the backup reads it, which may be one
# from before ENCRYPTION_SECRET_PREVIOUS: the check is told so.
KEY_CHECK_STATUS=0
KEY_CHECK_ROLLBACK=""
if [ "$ROLLBACK" = "true" ]; then
    KEY_CHECK_ROLLBACK="--rollback"
fi
if command -v node >/dev/null 2>&1; then
    # node's answer is the pipeline's, whatever pg_restore's was.
    (
        set +o pipefail
        docker run --rm \
            --volume="$RESTORE_FOLDER:/var/lib/postgresql/data" \
            "$POSTGRES_IMAGE" /usr/bin/pg_restore --data-only --file=- \
            --table=InstanceEncryptionKeyCheck \
            --table=EncryptionSecretPendingRehash \
            --table=GlobalConfig \
            --table=ProjectSMTPConfig \
            --table=ProjectCallSMSConfig \
            --table=Probe \
            --table=TelemetryIngestionKey \
            --table=ProjectOIDC \
            --table=GlobalOIDC \
            --table=WorkflowVariable \
            --table=MonitorSecret \
            "/var/lib/postgresql/data/$DUMP_NAME" 2>/dev/null \
            | node ./Scripts/Install/EncryptionKeyCheck.js ${KEY_CHECK_ROLLBACK:+"$KEY_CHECK_ROLLBACK"}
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
elif [ "$KEY_CHECK_STATUS" -eq 4 ]; then
    if [ "${ALLOW_ENCRYPTION_SECRET_MISMATCH:-}" = "true" ]; then
        echo "This backup was made during a rotation of ENCRYPTION_SECRET, config.env does not hold both of its keys, and ALLOW_ENCRYPTION_SECRET_MISMATCH is true: restoring anyway. What the missing key encrypted will read as empty, and the passwords and API keys it hashed will not match, until config.env holds both."
    else
        echo "Restore stopped, and nothing was changed: this backup was made during a rotation of ENCRYPTION_SECRET, and config.env does not hold both of its keys. Restored, what the missing key encrypted would read as empty, and the passwords and API keys it hashed would not match." >&2
        echo "Set ENCRYPTION_SECRET in config.env to the key that rotation went to, and ENCRYPTION_SECRET_PREVIOUS to the key it replaced, as the installation that made this backup had them (your config.env backup, or your secret store), then run npm run restore again. To restore anyway, set ALLOW_ENCRYPTION_SECRET_MISMATCH=true in config.env." >&2
        exit 3
    fi
elif [ "$KEY_CHECK_STATUS" -ne 0 ]; then
    echo "Could not tell whether ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: make sure it is, or the restored credentials cannot be read."
fi

restore_step "Checking PostgreSQL"

# The database the restore works from: postgres, else template1, as the
# Enterprise restore does - never the one it replaces, which it renames.
RESTORE_CONNECT_ERROR=""
for candidate in postgres template1; do
    if [ "$candidate" = "$DATABASE_RESTORE_NAME" ]; then
        continue
    fi
    if RESTORE_CONNECT_ERROR="$(restore_psql "$candidate" "SELECT 1" 2>&1 > /dev/null)"; then
        RESTORE_MAINTENANCE_DATABASE="$candidate"
        break
    fi
done

if [ -z "$RESTORE_MAINTENANCE_DATABASE" ]; then
    restore_fail "Could not connect to PostgreSQL at $DATABASE_RESTORE_HOST:$DATABASE_RESTORE_PORT as $DATABASE_RESTORE_USERNAME: ${RESTORE_CONNECT_ERROR:-no answer}. Check DATABASE_RESTORE_* in config.env, and that PostgreSQL is running (docker compose up -d postgres)."
fi

# Whether the user may create databases | the current database's encoding,
# empty when there is no such database | how many of the names the restore
# takes are taken | whether the user may rename the current database (it is
# its owner, or a superuser; true when there is none) | who owns it.
RESTORE_FACTS="$(restore_psql "$RESTORE_MAINTENANCE_DATABASE" "SELECT (SELECT (rolsuper OR rolcreatedb)::text FROM pg_roles WHERE rolname = current_user) || '|' || COALESCE((SELECT pg_encoding_to_char(encoding) FROM pg_database WHERE datname = '$DATABASE_RESTORE_NAME'), '') || '|' || (SELECT count(*) FROM pg_database WHERE datname IN ('$RESTORED_DATABASE', '$SET_ASIDE_DATABASE'))::text || '|' || COALESCE((SELECT pg_has_role(current_user, datdba, 'USAGE')::text || '|' || pg_get_userbyid(datdba) FROM pg_database WHERE datname = '$DATABASE_RESTORE_NAME'), 'true|')")" ||
    restore_fail "Could not read the databases PostgreSQL holds at $DATABASE_RESTORE_HOST:$DATABASE_RESTORE_PORT."

IFS='|' read -r RESTORE_CAN_CREATE RESTORE_LIVE_ENCODING RESTORE_TAKEN RESTORE_MAY_RENAME RESTORE_LIVE_OWNER <<< "$RESTORE_FACTS"

if [ "$RESTORE_CAN_CREATE" != "true" ]; then
    restore_fail "The database user $DATABASE_RESTORE_USERNAME may not create databases, which a restore needs: it restores into a new database beside the current one. Run ALTER USER $DATABASE_RESTORE_USERNAME CREATEDB; and try again."
fi

# Found now, not once the backup is restored: the switch renames the current
# database, which only its owner, or a superuser, may do.
if [ "$RESTORE_MAY_RENAME" != "true" ]; then
    restore_fail "The database user $DATABASE_RESTORE_USERNAME may not rename $DATABASE_RESTORE_NAME, which a restore needs: it puts the restored database in its place. $DATABASE_RESTORE_NAME belongs to ${RESTORE_LIVE_OWNER:-another user}: set DATABASE_RESTORE_USERNAME and DATABASE_RESTORE_PASSWORD in config.env to that user, or to a superuser, and try again."
fi

if [ "$RESTORE_TAKEN" != "0" ]; then
    restore_fail "A database named $RESTORED_DATABASE or $SET_ASIDE_DATABASE is there already. Run the restore again."
fi

# The new database takes the current one's encoding; UTF8 when there is none.
RESTORE_LIVE_EXISTS="false"
RESTORE_ENCODING="UTF8"
if [ -n "$RESTORE_LIVE_ENCODING" ]; then
    RESTORE_LIVE_EXISTS="true"

    if [[ "$RESTORE_LIVE_ENCODING" =~ ^[A-Za-z0-9_]+$ ]]; then
        RESTORE_ENCODING="$RESTORE_LIVE_ENCODING"
    fi
else
    # Nothing to save, and nothing to set aside.
    SAFETY_BACKUP="false"
fi

echo "PostgreSQL at $DATABASE_RESTORE_HOST:$DATABASE_RESTORE_PORT answers, and $DATABASE_RESTORE_USERNAME may create databases."

# ---------------------------------------------------------------------------
# ClickHouse's backup, and ClickHouse, before it asks (#12901).
if [ "$WITH_CLICKHOUSE" = "true" ]; then
    restore_step "Checking ClickHouse"

    # ClickHouse holds the telemetry of the OneUptime that runs here, which
    # a restore into another database leaves running.
    if [ "$RESTORE_IS_ONEUPTIME" != "true" ]; then
        restore_fail "--with-clickhouse restores ClickHouse with the database OneUptime runs on, ${DATABASE_NAME:-oneuptimedb}, and DATABASE_RESTORE_NAME is $DATABASE_RESTORE_NAME. Restore it without --with-clickhouse."
    fi

    if ! backup_clickhouse_is_name "$CLICKHOUSE_DB"; then
        restore_fail "CLICKHOUSE_DATABASE is \"$CLICKHOUSE_DB\" in config.env, and restore.sh takes a name of letters, digits and _ only."
    fi

    CLICKHOUSE_EXPORT_DIR="${CLICKHOUSE_RESTORE_DIRECTORY:-$RESTORE_FOLDER/$(backup_dump_clickhouse_folder "$DUMP_NAME")}"
    CLICKHOUSE_NATIVE_RECORD="$CLICKHOUSE_EXPORT_DIR/native-backup.txt"

    # A backup made with --clickhouse-native-backup has no export: its record says where it went.
    if [ "$CLICKHOUSE_RESTORE_MODE" = "export" ] && ! backup_clickhouse_export_holds_tables "$CLICKHOUSE_EXPORT_DIR" && [ -f "$CLICKHOUSE_NATIVE_RECORD" ]; then
        CLICKHOUSE_RESTORE_MODE="native"
        echo "The backup has no ClickHouse export, but a native ClickHouse backup was made with it: that is the one restored."
    fi

    if [ "$CLICKHOUSE_RESTORE_MODE" = "native" ]; then
        if ! CLICKHOUSE_NATIVE_DESTINATION="$(backup_clickhouse_restore_destination "$CLICKHOUSE_NATIVE_GIVEN" "${CLICKHOUSE_BACKUP_DESTINATION:-}" "$CLICKHOUSE_NATIVE_RECORD" "$DUMP_NAME")"; then
            restore_fail "$CLICKHOUSE_NATIVE_DESTINATION"
        fi

        if [ "$CLICKHOUSE_NATIVE_DESTINATION" = "Null" ] || ! backup_clickhouse_is_destination "$CLICKHOUSE_NATIVE_DESTINATION"; then
            restore_fail "$(backup_clickhouse_shown "$CLICKHOUSE_NATIVE_DESTINATION") is no ClickHouse backup to restore from: a native backup is at S3(...), Disk(...), File(...) or AzureBlobStorage(...), with no semicolons."
        fi

        # The database it holds: the one it was made of.
        CLICKHOUSE_NATIVE_SOURCE="$(backup_clickhouse_record_value "$CLICKHOUSE_NATIVE_RECORD" database || printf '%s' "$CLICKHOUSE_DB")"

        if ! backup_clickhouse_is_name "$CLICKHOUSE_NATIVE_SOURCE"; then
            restore_fail "$CLICKHOUSE_NATIVE_RECORD names the database \"$CLICKHOUSE_NATIVE_SOURCE\", and restore.sh takes a name of letters, digits and _ only."
        fi
    elif ! backup_clickhouse_export_holds_tables "$CLICKHOUSE_EXPORT_DIR"; then
        restore_fail "There is no ClickHouse export beside the backup: $CLICKHOUSE_EXPORT_DIR holds none. npm run backup -- --with-clickhouse writes it with the dump. To restore the backup without ClickHouse, run the restore without --with-clickhouse."
    fi

    # Whether there is a database to set aside, and whether the names the restore takes are free.
    CLICKHOUSE_LIVE_EXISTS="$(backup_clickhouse_databases_there "$CLICKHOUSE_DB")"
    CLICKHOUSE_TAKEN="$(backup_clickhouse_databases_there "$CLICKHOUSE_RESTORED" "$CLICKHOUSE_SET_ASIDE")"

    if [ -z "$CLICKHOUSE_LIVE_EXISTS" ] || [ -z "$CLICKHOUSE_TAKEN" ]; then
        restore_fail "ClickHouse does not answer. Check that it is running (docker compose up -d clickhouse), and CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in config.env."
    fi

    if [ "$CLICKHOUSE_TAKEN" != "0" ]; then
        restore_fail "A ClickHouse database named $CLICKHOUSE_RESTORED or $CLICKHOUSE_SET_ASIDE is there already. Run the restore again."
    fi

    if [ "$CLICKHOUSE_RESTORE_MODE" = "native" ]; then
        # A File backup is in ClickHouse's volume, a folder with .backup in it or one archive file
        # (File('clickhouse.zip')): it is there, or the restore stops before it starts.
        if CLICKHOUSE_NATIVE_FOLDER="$(backup_clickhouse_file_folder "$CLICKHOUSE_NATIVE_DESTINATION")" &&
            ! docker compose exec -T clickhouse test -f "$CLICKHOUSE_NATIVE_FOLDER/.backup" -o -f "$CLICKHOUSE_NATIVE_FOLDER" < /dev/null; then
            restore_fail "There is no native ClickHouse backup at $CLICKHOUSE_NATIVE_DESTINATION: ClickHouse's $CLICKHOUSE_NATIVE_FOLDER holds none. See what is there with docker compose exec clickhouse ls /var/lib/clickhouse/backups"
        fi

        echo "ClickHouse answers, and restores from $(backup_clickhouse_shown "$CLICKHOUSE_NATIVE_DESTINATION")."
    else
        echo "ClickHouse answers, and $CLICKHOUSE_EXPORT_DIR holds its export."
    fi
fi

SAFETY_NAME="$(backup_dump_name "$(backup_dump_now)" "$INSTALLED_VERSION" before-restore)"

# ---------------------------------------------------------------------------
echo ""
echo "How it restores:"
if [ "$RESTORE_IS_ONEUPTIME" = "true" ]; then
    echo "  - OneUptime stops: its app, ingress, probes and runner. PostgreSQL, Valkey and ClickHouse keep running."
fi
if [ "$SAFETY_BACKUP" = "true" ]; then
    echo "  - The current database is saved to $BACKUPS_FOLDER/$SAFETY_NAME."
fi
echo "  - The backup is restored into a new database, $RESTORED_DATABASE."
if [ "$WITH_CLICKHOUSE" = "true" ]; then
    if [ "$CLICKHOUSE_RESTORE_MODE" = "native" ]; then
        echo "  - ClickHouse's tables are restored from its native backup, $(backup_clickhouse_shown "$CLICKHOUSE_NATIVE_DESTINATION"), into a new ClickHouse database, $CLICKHOUSE_RESTORED, each table that holds rows once."
    else
        echo "  - ClickHouse's tables are restored from the export beside the backup into a new ClickHouse database, $CLICKHOUSE_RESTORED, each table that holds rows once."
    fi
    if [ "$CLICKHOUSE_LIVE_EXISTS" = "1" ]; then
        echo "  - That takes the place of ClickHouse's $CLICKHOUSE_DB, which is kept as $CLICKHOUSE_SET_ASIDE, without its materialized views."
    else
        echo "  - That is named $CLICKHOUSE_DB: ClickHouse has no such database now."
    fi
fi
if [ "$ROLLBACK" = "true" ]; then
    echo "  - It keeps the schema of the release that made it: nothing brings it up to OneUptime ${INSTALLED_VERSION:-as installed here}."
    if [ "$WITH_CLICKHOUSE" = "true" ]; then
        echo "  - ClickHouse's Distributed tables and views are made again by that release, when it starts."
    fi
elif [ "$RESTORE_IS_ONEUPTIME" = "true" ] && [ "$WITH_CLICKHOUSE" = "true" ]; then
    echo "  - It is brought up to OneUptime ${INSTALLED_VERSION:-as installed here}, with oneuptime migrate, which makes ClickHouse's Distributed tables and views again."
elif [ "$RESTORE_IS_ONEUPTIME" = "true" ]; then
    echo "  - It is brought up to OneUptime ${INSTALLED_VERSION:-as installed here}, with oneuptime migrate."
fi
if [ "$RESTORE_LIVE_EXISTS" = "true" ]; then
    echo "  - Only then does it take the place of $DATABASE_RESTORE_NAME, which is kept as $SET_ASIDE_DATABASE."
else
    echo "  - Only then is it named $DATABASE_RESTORE_NAME: there is no such database now."
fi
if [ "$ROLLBACK" = "true" ]; then
    echo "  - OneUptime stays stopped, for the release that made the backup to start on it."
elif [ "$RESTORE_IS_ONEUPTIME" = "true" ]; then
    echo "  - OneUptime starts again."
fi
if [ "$WITH_CLICKHOUSE" = "true" ]; then
    echo "If a step fails, $DATABASE_RESTORE_NAME and ClickHouse's $CLICKHOUSE_DB stay as they are."
else
    echo "If a step fails, $DATABASE_RESTORE_NAME stays as it is."
fi
if [ "$KEY_CHECK_STATUS" -ne 0 ]; then
    echo "Check that ENCRYPTION_SECRET in config.env is the one of the installation that made the backup."
fi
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
trap 'restore_fail "It was stopped before it finished." 130' INT TERM

# ---------------------------------------------------------------------------
if [ "$RESTORE_IS_ONEUPTIME" = "true" ]; then
    restore_step "Stopping OneUptime"

    RESTORE_STOPPED_SERVICES="$(restore_running_services)"
    RESTORE_STOPPED_SERVICES="${RESTORE_STOPPED_SERVICES% }"

    if [ -n "$RESTORE_STOPPED_SERVICES" ]; then
        # shellcheck disable=SC2086
        docker compose stop $RESTORE_STOPPED_SERVICES ||
            restore_fail "docker compose stop did not stop $RESTORE_STOPPED_SERVICES."
        echo "Stopped $RESTORE_STOPPED_SERVICES."
    else
        echo "OneUptime is not running: nothing to stop."
    fi
fi

# ---------------------------------------------------------------------------
if [ "$SAFETY_BACKUP" = "true" ]; then
    restore_step "Saving the current database to $SAFETY_NAME"

    mkdir -p -m 700 "$BACKUPS_FOLDER"
    chmod 700 "$BACKUPS_FOLDER" 2>/dev/null || true

    if ! RESTORE_ROOM="$(backup_dumps_have_room "$BACKUPS_FOLDER")"; then
        restore_fail "$RESTORE_ROOM Free some space there, or run npm run restore -- --no-safety-backup to restore without saving it: the current database is kept beside the restored one either way."
    fi

    # backup.sh's dump, written as backup.sh writes it.
    SAFETY_STATUS=0
    PGPASSWORD="$DATABASE_RESTORE_PASSWORD" docker run --net=host --rm \
        -e PGPASSWORD \
        --add-host=host.docker.internal:127.0.0.1 \
        --volume="$BACKUPS_FOLDER:/var/lib/postgresql/data" \
        "$POSTGRES_IMAGE" /usr/bin/pg_dump --format=custom --dbname="postgresql://$DATABASE_RESTORE_USERNAME@$DATABASE_RESTORE_HOST:$DATABASE_RESTORE_PORT/$DATABASE_RESTORE_NAME" --file="/var/lib/postgresql/data/$SAFETY_NAME.partial" || SAFETY_STATUS=$?

    if [ "$SAFETY_STATUS" -ne 0 ] || [ ! -s "$BACKUPS_FOLDER/$SAFETY_NAME.partial" ] || ! mv -f "$BACKUPS_FOLDER/$SAFETY_NAME.partial" "$BACKUPS_FOLDER/$SAFETY_NAME"; then
        restore_fail "pg_dump did not save the current database (it exited with $SAFETY_STATUS)."
    fi

    chmod 600 "$BACKUPS_FOLDER/$SAFETY_NAME" 2>/dev/null || true
    echo "Saved: $BACKUPS_FOLDER/$SAFETY_NAME"
fi

# ---------------------------------------------------------------------------
restore_step "Restoring the backup into a new database, $RESTORED_DATABASE"

restore_psql "$RESTORE_MAINTENANCE_DATABASE" "CREATE DATABASE \"$RESTORED_DATABASE\"${RESTORE_OWNER:+ OWNER \"$RESTORE_OWNER\"} TEMPLATE template0 ENCODING '$RESTORE_ENCODING'" > /dev/null ||
    restore_fail "PostgreSQL did not create the database $RESTORED_DATABASE."
RESTORE_CREATED_DATABASE="$RESTORED_DATABASE"

# DUMP_NAME names a custom-format (-Fc) dump, as backup.sh writes them. It is
# restored as the Enterprise restore restores one: into a new, empty
# database, where no table of a newer release is in the way; with no owner,
# privileges or comments of the backup's own, so what is restored belongs to
# the user OneUptime connects as; and stopping at the first error, so
# nothing is left half restored. POSTGRES_IMAGE is the image of
# docker-compose.base.yml's PostgreSQL server.
RESTORE_STATUS=0
PGPASSWORD="$DATABASE_RESTORE_PASSWORD" docker run --net=host --rm \
    -e PGPASSWORD \
    --add-host=host.docker.internal:127.0.0.1 \
    --volume="$RESTORE_FOLDER:/var/lib/postgresql/data" \
    "$POSTGRES_IMAGE" /usr/bin/pg_restore --no-owner --no-acl --no-comments --no-publications --no-subscriptions --no-security-labels --exit-on-error ${RESTORE_OWNER:+"--role=$RESTORE_OWNER"} --dbname="postgresql://$DATABASE_RESTORE_USERNAME@$DATABASE_RESTORE_HOST:$DATABASE_RESTORE_PORT/$RESTORED_DATABASE" "/var/lib/postgresql/data/$DUMP_NAME" || RESTORE_STATUS=$?

if [ "$RESTORE_STATUS" -ne 0 ]; then
    restore_fail "pg_restore exited with $RESTORE_STATUS: its error is above." "$RESTORE_STATUS"
fi

echo "Restored into $RESTORED_DATABASE."

# ---------------------------------------------------------------------------
# ClickHouse, with --with-clickhouse or RESTORE_CLICKHOUSE=true (#12901):
# the export backup.sh --with-clickhouse made beside the dump, restored into
# a new ClickHouse database, which then takes the place of OneUptime's -
# before the migrations, which make its Distributed tables and views, and
# bring its tables up to this version too. It used to replace ClickHouse's
# tables one by one, so one that failed left ClickHouse partly restored.
if [ "$WITH_CLICKHOUSE" = "true" ]; then
    restore_step "Restoring ClickHouse into a new database, $CLICKHOUSE_RESTORED"

    RESTORE_CLICKHOUSE_STATE="restoring"
    if [ "$CLICKHOUSE_RESTORE_MODE" = "native" ]; then
        backup_clickhouse_native_restore "$CLICKHOUSE_NATIVE_DESTINATION" "$CLICKHOUSE_NATIVE_SOURCE" "$CLICKHOUSE_RESTORED" ||
            restore_fail "ClickHouse did not restore its native backup $(backup_clickhouse_shown "$CLICKHOUSE_NATIVE_DESTINATION"): its error is above."
    else
        backup_clickhouse_restore_export "$CLICKHOUSE_EXPORT_DIR" "$CLICKHOUSE_RESTORED" ||
            restore_fail "ClickHouse did not restore the export in $CLICKHOUSE_EXPORT_DIR: its error is above."
    fi

    restore_step "Switching ClickHouse's $CLICKHOUSE_DB to the restored database"

    RESTORE_CLICKHOUSE_VIEWS="$(mktemp "${TMPDIR:-/tmp}/oneuptime-clickhouse-views.XXXXXX")" ||
        restore_fail "Could not make a file to keep the statements of ClickHouse's views in."

    # The switch itself is not stopped half way.
    trap '' INT TERM
    CLICKHOUSE_SWITCH_STATUS=0
    backup_clickhouse_switch "$CLICKHOUSE_DB" "$CLICKHOUSE_RESTORED" "$CLICKHOUSE_SET_ASIDE" "$RESTORE_CLICKHOUSE_VIEWS" || CLICKHOUSE_SWITCH_STATUS=$?

    if [ "$CLICKHOUSE_SWITCH_STATUS" -eq 2 ]; then
        RESTORE_CLICKHOUSE_STATE="stuck"
        restore_fail "ClickHouse did not rename the databases, and did not put its $CLICKHOUSE_DB back as it was."
    elif [ "$CLICKHOUSE_SWITCH_STATUS" -ne 0 ]; then
        restore_fail "ClickHouse did not rename the databases: its error is above."
    fi

    RESTORE_CLICKHOUSE_STATE="switched"
    trap 'restore_fail "It was stopped before it finished." 130' INT TERM

    if [ "$CLICKHOUSE_LIVE_EXISTS" = "1" ]; then
        echo "ClickHouse's $CLICKHOUSE_DB is the restored database. The one before is kept as $CLICKHOUSE_SET_ASIDE, without its materialized views."
    else
        echo "ClickHouse's $CLICKHOUSE_DB is the restored database."
    fi
fi

# ---------------------------------------------------------------------------
if [ "$RESTORE_IS_ONEUPTIME" = "true" ] && [ "$ROLLBACK" != "true" ]; then
    restore_step "Bringing $RESTORED_DATABASE up to OneUptime ${INSTALLED_VERSION:-as installed here}"

    # The migrations the app runs when it starts - the Helm chart's migrate
    # job runs the same - once, in the app's image, on the restored database,
    # while the current one is still in its place: one that fails leaves it
    # there. A restore onto a newer release, or before APP_TAG is set back,
    # brings the data up to the release that runs on it. Nothing runs beside
    # it, so it needs no Valkey to share its locks through: a new server has
    # none, though a config.env from before 18.8 names one.
    docker compose run --rm -T -e DATABASE_NAME="$RESTORED_DATABASE" -e VALKEY_HOST= -e REDIS_HOST= app migrate ||
        restore_fail "oneuptime migrate did not bring the restored database up to this OneUptime: its output above says why."
fi

# ---------------------------------------------------------------------------
# The switch itself is not stopped half way.
trap '' INT TERM

if [ "$RESTORE_LIVE_EXISTS" = "true" ]; then
    restore_step "Switching $DATABASE_RESTORE_NAME to the restored database"

    restore_switch "$DATABASE_RESTORE_NAME" "$RESTORED_DATABASE" "$SET_ASIDE_DATABASE" ||
        restore_fail "PostgreSQL did not rename the databases: its error is above."
    echo "$DATABASE_RESTORE_NAME is the restored database. The one before is kept as $SET_ASIDE_DATABASE."
else
    restore_step "Naming the restored database $DATABASE_RESTORE_NAME"

    restore_psql "$RESTORE_MAINTENANCE_DATABASE" "ALTER DATABASE \"$RESTORED_DATABASE\" RENAME TO \"$DATABASE_RESTORE_NAME\"" > /dev/null ||
        restore_fail "PostgreSQL did not rename $RESTORED_DATABASE to $DATABASE_RESTORE_NAME."
fi
RESTORE_CREATED_DATABASE=""
trap - INT TERM

# ---------------------------------------------------------------------------
# Deletes the permissions OneUptime cached in Valkey from the data before,
# as the Enterprise restore does (ee/Server/Backup/BackupCaches.ts), in the
# Valkey container. Valkey that does not answer leaves them to expire.
restore_clear_valkey() {
    docker compose exec -T -e RESTORE_VALKEY_DB="${VALKEY_DB:-${REDIS_DB:-0}}" valkey sh -s < ./Scripts/Install/ClearPermissionCaches.sh
}

restore_clear_caches() {
    local cleared
    # As docker-compose.base.yml reads them: the REDIS_* names still work.
    local host="${VALKEY_HOST:-${REDIS_HOST:-}}"

    case "$host" in
        "")
            # OneUptime has no Valkey then, but one may still run from before an update.
            if cleared="$(restore_clear_valkey 2> /dev/null)"; then
                echo "Cleared ${cleared:-0} cached permission sets."
            else
                echo "OneUptime runs without Valkey here, so the permissions it cached ended when it stopped."
            fi
            return 0
            ;;
        valkey | redis) ;;
        *)
            echo "Valkey is at $host, not in this Docker Compose, so the cached permissions were not cleared. They expire on their own within a day. To clear them sooner, delete from Valkey each key that starts with project-permissions-, and each user-<user id> key."
            return 0
            ;;
    esac

    if cleared="$(restore_clear_valkey)"; then
        echo "Cleared ${cleared:-0} cached permission sets."
    else
        echo "Valkey did not answer, so the cached permissions were not cleared. They expire on their own within a day. To clear them sooner, delete from Valkey each key that starts with project-permissions-, and each user-<user id> key."
    fi
}

if [ "$RESTORE_IS_ONEUPTIME" = "true" ]; then
    restore_step "Clearing the permissions OneUptime cached from the data before"
    restore_clear_caches
fi

# ---------------------------------------------------------------------------
if [ -n "$RESTORE_STOPPED_SERVICES" ] && [ "$ROLLBACK" != "true" ]; then
    restore_step "Starting OneUptime"

    # npm start waits until OneUptime is ready (/status/ready behind the
    # ingress); without Node.js, Docker Compose waits for the health checks.
    RESTORE_START_STATUS=0
    if command -v npm > /dev/null 2>&1; then
        npm start || RESTORE_START_STATUS=$?
    else
        docker compose up --remove-orphans -d --wait || RESTORE_START_STATUS=$?
    fi

    if [ "$RESTORE_START_STATUS" -ne 0 ]; then
        echo "" >&2
        echo "Restore failed at: $RESTORE_STEP." >&2
        echo "OneUptime did not start on the restored data (exit status $RESTORE_START_STATUS): the output above says why." >&2

        if [ "$RESTORE_LIVE_EXISTS" != "true" ]; then
            echo "$DATABASE_RESTORE_NAME is the restored database: there was none before it. Run npm run doctor to see why OneUptime does not start." >&2
            exit 1
        fi

        # The database from before goes back in its place, and the restored
        # one aside, under the name it was restored as.
        trap '' INT TERM
        RESTORE_RUNNING="$(restore_running_services)"
        if [ -n "$RESTORE_RUNNING" ]; then
            # shellcheck disable=SC2086
            docker compose stop $RESTORE_RUNNING || true
        fi

        if restore_switch "$DATABASE_RESTORE_NAME" "$SET_ASIDE_DATABASE" "$RESTORED_DATABASE"; then
            # ClickHouse's from before goes back with it (#12901).
            if [ "$RESTORE_CLICKHOUSE_STATE" = "switched" ]; then
                if backup_clickhouse_switch_back "$CLICKHOUSE_DB" "$CLICKHOUSE_RESTORED" "$CLICKHOUSE_SET_ASIDE" "$RESTORE_CLICKHOUSE_VIEWS" > /dev/null; then
                    rm -f "$RESTORE_CLICKHOUSE_VIEWS"
                    echo "ClickHouse's $CLICKHOUSE_DB from before the restore is back too, with its views. The restored one is kept as $CLICKHOUSE_RESTORED." >&2
                else
                    restore_clickhouse_stuck
                fi
            fi
            restore_clear_caches
            restore_start_stopped
            echo "The database from before the restore is back as $DATABASE_RESTORE_NAME, and OneUptime was started on it. The restored one is kept as $RESTORED_DATABASE. Run npm run doctor to see why OneUptime did not start on it." >&2
        else
            echo "The database from before the restore could not be put back: it is kept as $SET_ASIDE_DATABASE, and $DATABASE_RESTORE_NAME is the restored one. Run npm run doctor." >&2
        fi
        exit 1
    fi
fi

# ---------------------------------------------------------------------------
echo ""
echo "Restore Completed: $DATABASE_RESTORE_NAME holds the backup $DUMP_NAME."
if [ "$ROLLBACK" = "true" ]; then
    # That release's files and images, as npm run rollback checks them out;
    # npm start alone would start this release, which brings the data up to it.
    ROLLBACK_RELEASE="${DUMP_VERSION:-<its version>}"
    ROLLBACK_TAG="$ROLLBACK_RELEASE"
    case "${APP_TAG:-}" in
        enterprise-*) ROLLBACK_TAG="enterprise-$ROLLBACK_RELEASE" ;;
    esac
    echo "OneUptime is stopped. npm run rollback starts ${DUMP_VERSION:-the release that made the backup} on it next. To start it yourself, check out the tag $ROLLBACK_RELEASE, set APP_TAG in config.env to $ROLLBACK_TAG, and run npm start. npm start alone would start ${INSTALLED_VERSION:-the release installed here} on it, and bring the data up to it."
elif [ "$RESTORE_IS_ONEUPTIME" = "true" ] && [ -z "$RESTORE_STOPPED_SERVICES" ]; then
    echo "OneUptime was not running: start it with npm start."
fi
if [ "$RESTORE_LIVE_EXISTS" = "true" ]; then
    echo "The database from before the restore is kept as $SET_ASIDE_DATABASE. Once you are satisfied with the restored data, drop it:"
    case "$DATABASE_RESTORE_HOST" in
        # This Docker Compose's PostgreSQL.
        host.docker.internal | localhost | 127.0.0.1)
            echo "  docker compose exec postgres psql -U $DATABASE_RESTORE_USERNAME -d postgres -c 'DROP DATABASE \"$SET_ASIDE_DATABASE\"'"
            ;;
        *)
            echo "  DROP DATABASE \"$SET_ASIDE_DATABASE\";"
            ;;
    esac
fi
if [ "$SAFETY_BACKUP" = "true" ]; then
    echo "It is also saved in $BACKUPS_FOLDER/$SAFETY_NAME: npm run restore -- $SAFETY_NAME restores it."
fi
if [ "$RESTORE_CLICKHOUSE_STATE" = "switched" ]; then
    rm -f "$RESTORE_CLICKHOUSE_VIEWS"

    if [ "$CLICKHOUSE_RESTORE_MODE" = "native" ]; then
        CLICKHOUSE_RESTORED_FROM="the native backup $(backup_clickhouse_shown "$CLICKHOUSE_NATIVE_DESTINATION")"
    else
        CLICKHOUSE_RESTORED_FROM="the export $(basename "$CLICKHOUSE_EXPORT_DIR")"
    fi

    if [ "$CLICKHOUSE_LIVE_EXISTS" = "1" ]; then
        echo "ClickHouse's $CLICKHOUSE_DB holds $CLICKHOUSE_RESTORED_FROM. Its database from before the restore is kept as $CLICKHOUSE_SET_ASIDE, without its materialized views. Once you are satisfied with the restored data, drop it:"
        echo "  $(restore_clickhouse_command "DROP DATABASE \`$CLICKHOUSE_SET_ASIDE\` SYNC")"
    else
        echo "ClickHouse's $CLICKHOUSE_DB holds $CLICKHOUSE_RESTORED_FROM."
    fi
fi
if [ "$KEY_CHECK_STATUS" -eq 0 ] && [ -n "${ENCRYPTION_SECRET_PREVIOUS:-}" ] && [ "$ENCRYPTION_SECRET_PREVIOUS" != "${ENCRYPTION_SECRET:-secret}" ]; then
    # OneUptime reads with ENCRYPTION_SECRET_PREVIOUS too, as the check did:
    # the installed release, or going back, the release that made the backup.
    if [ "$ROLLBACK" = "true" ]; then
        echo "The keys in config.env read this backup, as its key check said before the restore."
    else
        echo "ENCRYPTION_SECRET and ENCRYPTION_SECRET_PREVIOUS in config.env read this backup. Run npm run rotate-encryption-secret -- --apply to encrypt again with ENCRYPTION_SECRET what it holds under ENCRYPTION_SECRET_PREVIOUS, and keep ENCRYPTION_SECRET_PREVIOUS until it lists nothing left to hash again."
    fi
elif [ "$KEY_CHECK_STATUS" -eq 0 ]; then
    echo "ENCRYPTION_SECRET in config.env is this backup's key."
else
    echo "Reminder: verify ENCRYPTION_SECRET in config.env matches the installation that created this backup."
fi
