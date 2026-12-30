#!/usr/bin/env bash
#
# Takes a PostgreSQL backup of this OneUptime installation (`npm run backup`).
# Configure DATABASE_BACKUP_* in config.env (leaving DATABASE_BACKUP_PASSWORD
# empty automatically reuses DATABASE_PASSWORD).
#
# npm start schedules it every night (BACKUP_SCHEDULE and BACKUP_AT in
# config.env, Scripts/Install/BackupSchedule.js, #12897), as
# `bash <this folder>/backup.sh --scheduled`. It runs from its own folder
# wherever it is started, and --scheduled writes what it did to backup.log in
# the backup folder, and keeps 2 GB free on that disk besides the dump (a
# tenth of a disk smaller than 20 GB), so a night's backup never fills the
# disk the database lives on.
#
# Each dump is named for when it was made, in UTC, and the OneUptime that
# made it - Backups/db-2026-12-04T0215Z-v18.3.0.backup - and after a good one
# the dumps made more than BACKUP_KEEP_DAYS days before it are deleted (14 by
# default; 0 keeps them all), never the one just made (#12903). A run the
# folder has no room for is refused: the last dump's size and a fifth more
# must be free. It used to name dumps after the day of the month, which kept
# 31 of them by accident, of all ages. Scripts/Install/BackupDumps.sh says
# how dumps are named, aged and kept.
#
# With BACKUP_OFFSITE_DESTINATION set in config.env - s3://bucket/folder,
# sftp://user@host/folder or a mounted folder - each good dump is copied off
# this server too, its copy's size checked, and the copies there older than
# BACKUP_KEEP_DAYS deleted (#12899, Scripts/Install/BackupOffsite.sh). Its
# ClickHouse export goes with it, each file's size checked, and is deleted
# there with it (#13028); a native ClickHouse backup stays where ClickHouse
# wrote it, which the run says. A copy that fails leaves the backup as it
# is, says so, and ends the run with an error.
#
# Pass --verify to check that the dump restores, or set BACKUP_VERIFY=weekly
# in config.env to check one a week (#12907): it is restored into a scratch
# PostgreSQL in Docker, its projects counted, and the scratch PostgreSQL
# removed (Scripts/Install/BackupVerify.sh). A dump that does not restore, or
# a check that cannot run, ends the run with an error; the dump is kept.
#
# Pass --with-clickhouse (or set BACKUP_CLICKHOUSE=true) to also export
# ClickHouse analytics tables alongside the PostgreSQL dump: each table that
# holds rows, once (#12901), which restore.sh --with-clickhouse restores.
# Pass --clickhouse-native-backup (or set CLICKHOUSE_NATIVE_BACKUP=true and
# CLICKHOUSE_BACKUP_DESTINATION="File('clickhouse-{BACKUP}/')", in ClickHouse's
# volume, or "S3('https://...', ...)") to run ClickHouse's native `BACKUP
# DATABASE` SQL directly, without streaming rows through stdout; restore.sh
# --clickhouse-native-restore restores it (#12902). Neither saves Security
# Events' vaults (#12909, Scripts/Install/BackupClickhouse.sh).

set -euo pipefail

# Run from this script's own folder, wherever it was started: cron and
# systemd start in $HOME or / (#12897), and config.env, Scripts/Install and
# ./Backups are this installation's, as under npm run backup.
cd "$(dirname "$0")"

# config.env's settings, each value as written - a value with spaces, quotes or
# a * in it included - read the way npm start reads them: the script runs
# itself again through Scripts/Install/WithConfig.sh. It used to export
# $(grep -v '^#' config.env | xargs), which split values at their spaces.
if [ "${ONEUPTIME_WITH_CONFIG:-}" != "1" ]; then
    ONEUPTIME_WITH_CONFIG=1 exec sh ./Scripts/Install/WithConfig.sh bash "./${0##*/}" "$@"
fi

# What dumps are called, when each was made and by which version, and which
# to keep (#12903).
# shellcheck source=Scripts/Install/BackupDumps.sh
. ./Scripts/Install/BackupDumps.sh

# How a dump is copied off this server, when BACKUP_OFFSITE_DESTINATION says
# where (#12899).
# shellcheck source=Scripts/Install/BackupOffsite.sh
. ./Scripts/Install/BackupOffsite.sh

# What of ClickHouse is backed up, and how (#12909).
# shellcheck source=Scripts/Install/BackupClickhouse.sh
. ./Scripts/Install/BackupClickhouse.sh
# Whether a dump restores, when --verify or BACKUP_VERIFY asks (#12907).
# shellcheck source=Scripts/Install/BackupVerify.sh
. ./Scripts/Install/BackupVerify.sh

WITH_CLICKHOUSE="${BACKUP_CLICKHOUSE:-false}"
USE_CLICKHOUSE_NATIVE_BACKUP="${CLICKHOUSE_NATIVE_BACKUP:-false}"
CH_BACKUP_DEST="${CLICKHOUSE_BACKUP_DESTINATION:-}"
# The nightly run npm start schedules (#12897), rather than one run by hand.
SCHEDULED="false"
# Check that this run's dump restores (#12907).
VERIFY="false"
for arg in "$@"; do
    case "$arg" in
        --scheduled) SCHEDULED="true" ;;
        --verify) VERIFY="true" ;;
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

# The image pg_dump and psql run from: the PostgreSQL docker-compose.base.yml
# runs (POSTGRES_VERSION in config.env, 15 on an install made before it), as
# pg_dump stops on a server of a newer major version than its own (#12893),
# and from IMAGE_REGISTRY when config.env names one, as Compose's (#12978).
POSTGRES_IMAGE="${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}postgres:${POSTGRES_VERSION:-15}"

# How many days of dumps to keep: 14 when empty, 0 keeps them all.
BACKUP_KEEP_DAYS="${BACKUP_KEEP_DAYS:-14}"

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

# A scheduled run has nobody watching it (#12897): what it says goes to
# backup.log in the backup folder, which starts again as backup.log.1 past a
# megabyte. The run writes to a pipe, and each line is added to the log as it
# comes, so a disk too full for the log - which the run says it found - never
# stops the run before it has told OneUptime.
if [ "$SCHEDULED" = "true" ] && [ "${ONEUPTIME_BACKUP_LOGGED:-}" != "1" ]; then
    BACKUP_LOG="$BACKUP_FOLDER/backup.log"
    mkdir -p -m 700 "$BACKUP_FOLDER" 2>/dev/null || true
    chmod 700 "$BACKUP_FOLDER" 2>/dev/null || true

    if [ -f "$BACKUP_LOG" ] && [ "$(backup_dump_size "$BACKUP_LOG")" -gt 1048576 ]; then
        mv -f "$BACKUP_LOG" "$BACKUP_LOG.1" 2>/dev/null || true
    fi

    if [ -f "$BACKUP_LOG" ]; then
        chmod 600 "$BACKUP_LOG" 2>/dev/null || true
    elif [ ! -e "$BACKUP_LOG" ]; then
        ( umask 077 && : >>"$BACKUP_LOG" ) 2>/dev/null || true
        if [ -f "$BACKUP_LOG" ]; then
            chmod 600 "$BACKUP_LOG" 2>/dev/null || true
        fi
    fi

    set +e
    {
        echo ""
        echo "$(date -u +%Y-%m-%dT%H:%M:%SZ) The backup npm start scheduled (BACKUP_SCHEDULE in config.env):"
        ONEUPTIME_BACKUP_LOGGED=1 bash "./${0##*/}" "$@" 2>&1
    } | while IFS= read -r line || [ -n "$line" ]; do
        printf '%s\n' "$line" >>"$BACKUP_LOG" 2>/dev/null
    done
    exit "${PIPESTATUS[0]}"
fi

# The dump's name, worked out once: a backup that runs past midnight is
# written, measured and reported under one name. When it starts, in UTC, and
# the version of OneUptime that makes it: the one the app runs, else the one
# in package.json.
BACKUP_FILE_NAME="$(backup_dump_name "$(backup_dump_now)" "$(backup_dumps_installed_version)")"

# Written under this name, and given its own once it is a dump: a run that
# fails or is stopped half way leaves no file a restore would take for a dump.
BACKUP_PARTIAL_NAME="$BACKUP_FILE_NAME.partial"

mkdir -p -m 700 "$BACKUP_FOLDER"
chmod 700 "$BACKUP_FOLDER" 2>/dev/null || true

# One backup at a time (#12897): the nightly one and one run by hand in the
# same minute would write the same dump. Where the server has flock
# (util-linux, on every Linux), a run holds this script while it runs.
if command -v flock >/dev/null 2>&1; then
    exec 9<"$0"

    if ! flock -n 9; then
        echo "Backup not started: another backup of this OneUptime is running. Run it again once that one has finished."
        exit 1
    fi
fi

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
# restore.sh restores into a new, empty database instead, where there is
# nothing to drop, and switches OneUptime to it (#12896).
# Ownership and ACLs are still dumped (no --no-owner / --no-acl); restore.sh
# leaves them out, so what it restores belongs to the user OneUptime connects as.
#
# POSTGRES_IMAGE is the image of docker-compose.base.yml's PostgreSQL server
# so pg_dump never fails on a major-version mismatch, and comes from
# IMAGE_REGISTRY when config.env names one, as Compose's does. The password rides in
# PGPASSWORD via `-e PGPASSWORD` (never in argv or --dbname) so special
# characters work without URL-encoding and `ps` never exposes credentials.
#
# First, room for it (#12903): the last dump's size and a fifth more must be
# free in the folder. A dump that fills the disk the database lives on stops
# the database too, so a run without that room is refused, and reported as
# failed for lack of disk space. A scheduled run (#12897) also leaves 2 GB
# free on that disk (a tenth of a disk smaller than 20 GB), and before its
# first dump goes by the size of the database itself.
BACKUP_STATUS=0
BACKUP_REFUSED=""
# Whether this run made a dump: the one a copy off this server copies (#12899).
BACKUP_DUMPED="false"
BACKUP_RESERVE=0
BACKUP_ESTIMATE=""
if [ "$SCHEDULED" = "true" ]; then
    # What psql answers to <statement>, on one line, or nothing.
    backup_database_says() {
        PGPASSWORD="$DATABASE_BACKUP_PASSWORD" docker run --net=host --rm \
            -e PGPASSWORD \
            "$POSTGRES_IMAGE" /usr/bin/psql --dbname="postgresql://$DATABASE_BACKUP_USERNAME@$DATABASE_BACKUP_HOST:$DATABASE_BACKUP_PORT/$DATABASE_BACKUP_NAME" \
            --no-align --tuples-only --command="$1" 2>/dev/null
    }

    # A night the server was off is backed up when it boots (systemd's
    # Persistent=true), maybe before OneUptime is up: PostgreSQL gets ten
    # minutes to answer before the run goes on.
    BACKUP_WAITED=0
    until backup_database_says "SELECT 1" >/dev/null; do
        if [ "$BACKUP_WAITED" -ge 600 ]; then
            echo "PostgreSQL has not answered for ten minutes. Backing up anyway, to say what fails."
            break
        fi

        sleep 15
        BACKUP_WAITED=$((BACKUP_WAITED + 15))
    done

    BACKUP_RESERVE="$(backup_dumps_reserve_bytes "$BACKUP_FOLDER")"
    BACKUP_RESERVE="${BACKUP_RESERVE:-0}"

    if [ -z "$(backup_dumps_newest "$BACKUP_FOLDER")" ]; then
        BACKUP_ESTIMATE="$(backup_database_says "SELECT pg_database_size(current_database())" | tr -cd '0-9' || true)"
    fi
fi
if ! BACKUP_ROOM="$(backup_dumps_have_room "$BACKUP_FOLDER" "$BACKUP_RESERVE" "$BACKUP_ESTIMATE")"; then
    BACKUP_STATUS=1
    BACKUP_REFUSED="$BACKUP_ROOM"
fi

if [ -z "$BACKUP_REFUSED" ]; then
    # What waits in the queue while OneUptime runs is not restored with a backup (#17692).
    BACKUP_LEFT_OUT="$(backup_dump_left_out)"

    # shellcheck disable=SC2086
    PGPASSWORD="$DATABASE_BACKUP_PASSWORD" docker run --net=host --rm \
        -e PGPASSWORD \
        --volume="$BACKUP_FOLDER:/var/lib/postgresql/data" \
        "$POSTGRES_IMAGE" /usr/bin/pg_dump --format=custom $BACKUP_LEFT_OUT --dbname="postgresql://$DATABASE_BACKUP_USERNAME@$DATABASE_BACKUP_HOST:$DATABASE_BACKUP_PORT/$DATABASE_BACKUP_NAME" --file="/var/lib/postgresql/data/$BACKUP_PARTIAL_NAME" || BACKUP_STATUS=$?
fi

# After a good dump, the ones made more than BACKUP_KEEP_DAYS days before it
# are deleted, by the days they were made on, with their ClickHouse exports
# (#12903). Never the dump just made, and never after a run that failed, so
# backups that keep failing never delete the last good one.
backup_keep_days() {
    if ! [[ "$BACKUP_KEEP_DAYS" =~ ^[0-9]{1,5}$ ]]; then
        echo "No backup was deleted: BACKUP_KEEP_DAYS is \"$BACKUP_KEEP_DAYS\" in config.env, not a number of days (BACKUP_KEEP_DAYS=14 keeps two weeks)."
    elif [ "$((10#$BACKUP_KEEP_DAYS))" -gt 0 ]; then
        backup_dumps_prune "$BACKUP_FOLDER" "$((10#$BACKUP_KEEP_DAYS))" "$BACKUP_FILE_NAME"
    fi
}

# A backup is a dump pg_dump finished and that is not empty. This used to
# say "Backup completed successfully!" and exit 0 whatever pg_dump did, so a
# cron job that backed up nothing every night looked like it worked.
if [ -n "$BACKUP_REFUSED" ]; then
    BACKUP_EXIT=1
    echo "Backup refused: $BACKUP_REFUSED Free some space there, or keep fewer days of backups (BACKUP_KEEP_DAYS in config.env), and run it again."
elif [ "$BACKUP_STATUS" -ne 0 ] || [ ! -s "$BACKUP_FOLDER/$BACKUP_PARTIAL_NAME" ]; then
    BACKUP_EXIT=1
    rm -f "$BACKUP_FOLDER/$BACKUP_PARTIAL_NAME" 2>/dev/null || true
    echo "Backup failed: pg_dump exited with $BACKUP_STATUS. Check the DATABASE_BACKUP_* settings in config.env, that OneUptime's PostgreSQL is running, and that your user can run docker."
elif ! mv -f "$BACKUP_FOLDER/$BACKUP_PARTIAL_NAME" "$BACKUP_FOLDER/$BACKUP_FILE_NAME"; then
    BACKUP_EXIT=1
    echo "Backup failed: pg_dump finished, but $BACKUP_PARTIAL_NAME could not be renamed to $BACKUP_FILE_NAME. Check that you may write to $BACKUP_FOLDER."
else
    chmod 600 "$BACKUP_FOLDER/$BACKUP_FILE_NAME" 2>/dev/null || true
    BACKUP_EXIT=0
    BACKUP_DUMPED="true"
    echo "Backup completed successfully: $BACKUP_FOLDER/$BACKUP_FILE_NAME"
    # Unless config.env is about to be copied off this server with it (#12899).
    if [ -z "${BACKUP_OFFSITE_DESTINATION:-}" ] || ! backup_offsite_includes_config; then
        echo "Reminder: back up config.env (especially ENCRYPTION_SECRET) separately. Without ENCRYPTION_SECRET, encrypted secrets in PostgreSQL cannot be decrypted after a restore."
    fi
    backup_keep_days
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
    # {DAY}: the day of the month the dump was made on, 01 to 31.
    CLICKHOUSE_DAY="$(backup_dump_day_of_month "$BACKUP_FILE_NAME")"
    CLICKHOUSE_DB="${CLICKHOUSE_DATABASE:-oneuptime}"
    CLICKHOUSE_USER_NAME="${CLICKHOUSE_USER:-default}"
    CLICKHOUSE_PASS="${CLICKHOUSE_PASSWORD:-}"

    if [ "$USE_CLICKHOUSE_NATIVE_BACKUP" = "true" ]; then
        if [ -z "$CH_BACKUP_DEST" ]; then
            echo "ClickHouse native backup failed: CLICKHOUSE_BACKUP_DESTINATION is not set. Set it in config.env (for example File('clickhouse-{BACKUP}/'), in ClickHouse's volume, or S3('https://bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')) or pass --clickhouse-native-backup=<destination>." >&2
            BACKUP_EXIT=1
        elif ! backup_clickhouse_is_name "$CLICKHOUSE_DB"; then
            echo "ClickHouse native backup failed: invalid CLICKHOUSE_DATABASE identifier." >&2
            BACKUP_EXIT=1
        elif ! backup_clickhouse_is_destination "$CH_BACKUP_DEST"; then
            echo "ClickHouse native backup failed: CLICKHOUSE_BACKUP_DESTINATION must be a valid ClickHouse backup destination such as S3(...), Disk(...), File(...), AzureBlobStorage(...), or Null (with no semicolons)." >&2
            BACKUP_EXIT=1
        else
            # Followed until ClickHouse made it, and recorded beside the dump
            # with the values of its placeholders (#12902).
            CLICKHOUSE_BACKUP_NAME="$(backup_dump_clickhouse_folder "$BACKUP_FILE_NAME")"
            if backup_clickhouse_native_backup "$BACKUP_FOLDER/$CLICKHOUSE_BACKUP_NAME" "${CLICKHOUSE_BACKUP_NAME#clickhouse-}" "$CH_BACKUP_DEST" "$CLICKHOUSE_DAY"; then
                CLICKHOUSE_OUTCOME="ok"
            else
                BACKUP_EXIT=1
            fi
        fi
    elif ! backup_clickhouse_is_name "$CLICKHOUSE_DB"; then
        echo "ClickHouse backup failed: CLICKHOUSE_DATABASE is \"$CLICKHOUSE_DB\" in config.env, and backup.sh takes a name of letters, digits and _ only."
        BACKUP_EXIT=1
    else
        # Each table that holds rows, once (#12901), beside the dump, under
        # its name, and deleted with it.
        if backup_clickhouse_export "$BACKUP_FOLDER" "$(backup_dump_clickhouse_folder "$BACKUP_FILE_NAME")" "$BACKUP_RESERVE"; then
            CLICKHOUSE_OUTCOME="ok"
        else
            BACKUP_EXIT=1
        fi
    fi
fi

# A copy off this server (#12899), when BACKUP_OFFSITE_DESTINATION says
# where: of a good dump, whatever its ClickHouse part did, with the dump's
# ClickHouse folder when that part made one (#13028) - the export, or the
# record of a native backup. OFFSITE_OUTCOME is what OneUptime is told of
# it: ok, failed, skipped when there was nowhere to copy to, or no dump to
# copy, or clickhouse-not-copied when ClickHouse wrote its native backup
# where no copy here reaches, such as File(...) in its own volume. A copy
# that fails - the dump's, its ClickHouse folder's or config.env's - ends the
# run with an error, and is told apart from the backup, which still
# succeeded.
OFFSITE_OUTCOME="skipped"
if [ "$BACKUP_DUMPED" = "true" ] && [ -n "${BACKUP_OFFSITE_DESTINATION:-}" ]; then
    OFFSITE_CLICKHOUSE=""
    OFFSITE_NATIVE_DESTINATION=""

    if [ "$CLICKHOUSE_OUTCOME" = "ok" ] && [ -d "$BACKUP_FOLDER/$(backup_dump_clickhouse_folder "$BACKUP_FILE_NAME")" ]; then
        OFFSITE_CLICKHOUSE="$(backup_dump_clickhouse_folder "$BACKUP_FILE_NAME")"
    fi

    # Where the native backup went, as its record says it, else as the setting does.
    if [ "$CLICKHOUSE_OUTCOME" = "ok" ] && [ "$USE_CLICKHOUSE_NATIVE_BACKUP" = "true" ]; then
        OFFSITE_NATIVE_DESTINATION="$(backup_clickhouse_record_value "$BACKUP_FOLDER/$(backup_dump_clickhouse_folder "$BACKUP_FILE_NAME")/native-backup.txt" destination || printf '%s\n' "$CH_BACKUP_DEST")"
    fi

    if backup_offsite_copy "$BACKUP_FOLDER" "$BACKUP_FILE_NAME" "$BACKUP_KEEP_DAYS" "$OFFSITE_CLICKHOUSE"; then
        OFFSITE_OUTCOME="ok"

        if [ -n "$OFFSITE_NATIVE_DESTINATION" ] && backup_offsite_native_stays "$OFFSITE_NATIVE_DESTINATION"; then
            OFFSITE_OUTCOME="clickhouse-not-copied"
        fi
    else
        OFFSITE_OUTCOME="failed"
        BACKUP_EXIT=1
    fi
fi

# Whether the dump restores (#12907): --verify checks this run's, and
# BACKUP_VERIFY=weekly in config.env one when no check passed in the last
# week. VERIFY_OUTCOME is what OneUptime is told: ok, failed when the dump
# does not restore, unchecked when the check could not run, or nothing when
# none ran. Anything but ok ends the run with an error; the dump is kept
# either way, and was copied off the server first.
VERIFY_OUTCOME=""
VERIFY_SECONDS=""
VERIFY_WEEKLY="false"
case "$(printf '%s' "${BACKUP_VERIFY:-}" | tr '[:upper:]' '[:lower:]' | tr -d '[:space:]')" in
    weekly) VERIFY_WEEKLY="true" ;;
    "" | off) ;;
    *) echo "No weekly restore check: BACKUP_VERIFY is \"${BACKUP_VERIFY:-}\" in config.env, which is neither weekly nor empty." ;;
esac
VERIFY_NOW="$(date -u +%s)"
if [ "$BACKUP_DUMPED" = "true" ] && { [ "$VERIFY" = "true" ] || { [ "$VERIFY_WEEKLY" = "true" ] && backup_verify_is_due "$BACKUP_FOLDER" "$VERIFY_NOW"; }; }; then
    backup_verify_dump "$BACKUP_FOLDER" "$BACKUP_FILE_NAME" "$(backup_verify_database_size)"
    VERIFY_OUTCOME="$BACKUP_VERIFY_OUTCOME"
    VERIFY_SECONDS="$BACKUP_VERIFY_SECONDS"

    if [ "$VERIFY_OUTCOME" = "ok" ]; then
        backup_verify_mark_passed "$BACKUP_FOLDER" "$VERIFY_NOW"
    else
        BACKUP_EXIT=1
    fi
fi

# Tell OneUptime how it went, so the Admin Dashboard's Server Setup reads the
# server's backups rather than asking (Scripts/Install/BackupScriptRun.js),
# why a run was refused (#12897), how its copy off the server went (#12899),
# and how its restore check went (#12907). It never changes the backup or
# this script's exit status, and Node.js is needed for it alone.
BACKUP_REPORT_OPTIONS=(--clickhouse="$CLICKHOUSE_OUTCOME" --offsite="$OFFSITE_OUTCOME")
if [ -n "$BACKUP_REFUSED" ]; then
    BACKUP_REPORT_OPTIONS+=(--refused=no-room)
fi
if [ -n "$VERIFY_OUTCOME" ]; then
    BACKUP_REPORT_OPTIONS+=(--verified="$VERIFY_OUTCOME")
fi
if [ -n "$VERIFY_SECONDS" ]; then
    BACKUP_REPORT_OPTIONS+=(--verify-seconds="$VERIFY_SECONDS")
fi
if [ "$VERIFY_WEEKLY" = "true" ]; then
    BACKUP_REPORT_OPTIONS+=(--verify-weekly=true)
fi
if command -v node >/dev/null 2>&1; then
    node ./Scripts/Install/BackupScriptRun.js "$BACKUP_STATUS" "$BACKUP_FOLDER/$BACKUP_FILE_NAME" "${BACKUP_REPORT_OPTIONS[@]}" || true
else
    echo "OneUptime was not told about this backup: Node.js is not installed on this server."
fi

exit "$BACKUP_EXIT"
