#!/usr/bin/env bash
#
# Whether a dump `npm run backup` made restores (#12907): `npm run backup --
# --verify` checks the run's dump, and BACKUP_VERIFY=weekly in config.env
# checks one a week. backup.sh sources this file; it runs nothing of its own.
#
# A backup used to count when pg_dump exited 0 and its file was not empty.
# Nothing ever restored one, so a dump that does not restore - cut short,
# damaged after its table of contents - was found in the incident. The check
# restores it as restore.sh would, but into a scratch PostgreSQL of its own,
# so nothing OneUptime uses is touched:
#
#   1. it starts a PostgreSQL container of the version backup.sh dumps with
#      (POSTGRES_VERSION, 15 on an install made before it: pg_restore reads
#      no dump of a newer major version than its own), with no network and
#      its data in a volume of its own;
#   2. it checks that the disk that volume is on has room for the restored
#      database - the live database's size and a fifth more - with 2 GB to
#      spare (a tenth of a disk smaller than 20 GB): that disk may be the
#      live database's too, and the check never fills it;
#   3. it restores the dump into a new database there, with pg_restore
#      --exit-on-error and the options restore.sh uses, and times it;
#   4. it counts the restored projects ("Project");
#   5. it removes the container and its volume, whatever happened - when
#      the run is stopped half way too, and a container a run that was
#      killed left is removed by the next check.
#
# BACKUP_VERIFY_OUTCOME says how it went: ok (it restored), failed (it did
# not: pg_restore stopped, or the copy has no projects table), or unchecked
# (the check could not run: Docker did not start the scratch PostgreSQL, or
# its disk has no room). BACKUP_VERIFY_SECONDS is how long the restore took.
# backup.sh tells OneUptime, and ends with an error unless it is ok.
#
# BACKUP_VERIFY=weekly checks a run's dump when no check passed in the six
# and a half days before it, so the daily backup checks one a week. When the
# last check passed is kept in .restore-checked in the backup folder.
#
# It reads backup.sh's DATABASE_BACKUP_* settings for the live database's
# size. Bash 3.2 or later, POSIX awk and date, and Docker.

# The PostgreSQL backup.sh dumps with (#12893), pulled from IMAGE_REGISTRY
# when config.env names one, as the compose files' images are (#12978).
BACKUP_VERIFY_IMAGE="postgres:${POSTGRES_VERSION:-15}"
# A check is due once none passed in this long: six and a half days.
BACKUP_VERIFY_DUE_SECONDS=561600
# Where the time of the last check that passed is kept, in the backup folder.
BACKUP_VERIFY_MARK=".restore-checked"
# How long the scratch PostgreSQL has to start.
BACKUP_VERIFY_READY_SECONDS="${BACKUP_VERIFY_READY_SECONDS:-120}"
# The database the dump is restored into, in the scratch PostgreSQL.
BACKUP_VERIFY_DATABASE="restore_check"

# Whether a check is due in <folder> at <now> (seconds since 1970, UTC):
# none passed there in the last six and a half days.
backup_verify_is_due() {
    local last=""

    if [ -f "$1/$BACKUP_VERIFY_MARK" ]; then
        last="$(tr -cd '0-9' < "$1/$BACKUP_VERIFY_MARK" || true)"
    fi

    if [ -z "$last" ]; then
        return 0
    fi

    [ $(($2 - 10#$last)) -ge "$BACKUP_VERIFY_DUE_SECONDS" ]
}

# Keeps <now> as the time the last check in <folder> passed.
backup_verify_mark_passed() {
    printf '%s\n' "$2" > "$1/$BACKUP_VERIFY_MARK" 2>/dev/null || true
}

# The live database's size in bytes, or nothing when PostgreSQL does not say.
backup_verify_database_size() {
    PGPASSWORD="$DATABASE_BACKUP_PASSWORD" docker run --net=host --rm \
        -e PGPASSWORD \
        "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}$BACKUP_VERIFY_IMAGE" /usr/bin/psql --dbname="postgresql://$DATABASE_BACKUP_USERNAME@$DATABASE_BACKUP_HOST:$DATABASE_BACKUP_PORT/$DATABASE_BACKUP_NAME" \
        --no-psqlrc --no-align --tuples-only --command="SELECT pg_database_size(current_database())" 2>/dev/null |
        tr -cd '0-9' || true
}

# "45 s", "12 min": how long a restore took.
backup_verify_human_seconds() {
    if [ "$1" -lt 60 ]; then
        printf '%s s\n' "$1"
    else
        printf '%s min\n' "$((($1 + 59) / 60))"
    fi
}

# Removes the scratch PostgreSQL <name> and its volume.
backup_verify_remove() {
    if ! docker rm --force --volumes "$1" > /dev/null 2>&1; then
        echo "The scratch PostgreSQL $1 could not be removed. Remove it with: docker rm --force --volumes $1"
    fi
}

# Removes the scratch PostgreSQL of the check going on, when the run is stopped (Ctrl-C, a shutdown).
backup_verify_stopped() {
    if [ -n "${BACKUP_VERIFY_CONTAINER:-}" ]; then
        backup_verify_remove "$BACKUP_VERIFY_CONTAINER"
        BACKUP_VERIFY_CONTAINER=""
    fi
}

# Removes the scratch PostgreSQL <name>, and stops watching for the run being stopped.
backup_verify_done() {
    trap - EXIT INT TERM
    BACKUP_VERIFY_CONTAINER=""
    backup_verify_remove "$1"
}

# Checks that <folder>/<dump> restores; <database size> is the live
# database's in bytes, or empty. Sets BACKUP_VERIFY_OUTCOME and
# BACKUP_VERIFY_SECONDS, and says what it found.
backup_verify_dump() {
    local folder="$1" dump="$2" database_size="${3:-}"
    local name leftover waited=0 disk free total reserve dump_size size needed started status=0 projects plural="s"

    BACKUP_VERIFY_OUTCOME="unchecked"
    BACKUP_VERIFY_SECONDS=""
    name="oneuptime-restore-check-$(date -u +%Y%m%d%H%M%S)-$$"

    # What a run that was killed half way left, for this backup folder.
    for leftover in $(docker ps --all --quiet --filter="label=oneuptime.restore-check=$folder" 2>/dev/null || true); do
        backup_verify_remove "$leftover"
    done

    echo "Checking that $dump restores, into a scratch PostgreSQL in Docker ($name) that is removed afterwards...."

    BACKUP_VERIFY_CONTAINER="$name"
    trap 'backup_verify_stopped' EXIT
    trap 'backup_verify_stopped; exit 130' INT TERM

    if ! docker run --detach --rm --network=none --name="$name" \
        --label="oneuptime.restore-check=$folder" \
        -e POSTGRES_HOST_AUTH_METHOD=trust \
        --volume="$folder:/backups:ro" \
        "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}$BACKUP_VERIFY_IMAGE" > /dev/null; then
        echo "Restore check not run: Docker did not start a scratch PostgreSQL (${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}$BACKUP_VERIFY_IMAGE). The backup is kept; what Docker said is above."
        backup_verify_done "$name"
        return 0
    fi

    # Ready once it listens on TCP: the image's first start listens on its socket alone.
    until docker exec "$name" pg_isready -q -h 127.0.0.1 -U postgres > /dev/null 2>&1; do
        if [ "$waited" -ge "$BACKUP_VERIFY_READY_SECONDS" ]; then
            echo "Restore check not run: the scratch PostgreSQL did not start within $BACKUP_VERIFY_READY_SECONDS seconds. The backup is kept."
            backup_verify_done "$name"
            return 0
        fi

        sleep 1
        waited=$((waited + 1))
    done

    # The disk its volume is on: room for the restored database, and some to spare.
    disk="$(docker exec "$name" df -Pk -- /var/lib/postgresql/data 2>/dev/null || true)"
    free="$(printf '%s\n' "$disk" | awk 'NR == 2 && $4 ~ /^[0-9]+$/ { printf "%.0f\n", $4 * 1024 }')"
    total="$(printf '%s\n' "$disk" | awk 'NR == 2 && $2 ~ /^[0-9]+$/ { printf "%.0f\n", $2 * 1024 }')"

    if [ -z "$free" ] || [ -z "$total" ]; then
        echo "Restore check not run: the free disk space of the scratch PostgreSQL could not be read. The backup is kept."
        backup_verify_done "$name"
        return 0
    fi

    # The live database's size; without it, ten times the dump's (a dump is compressed).
    size="$database_size"
    if [ -z "$size" ]; then
        dump_size="$(backup_dump_size "$folder/$dump" 2>/dev/null || true)"
        size=$((${dump_size:-0} * 10))
    fi
    needed=$((size + size / 5))
    reserve=2147483648
    if [ $((total / 10)) -lt "$reserve" ]; then
        reserve=$((total / 10))
    fi

    if [ "$free" -lt $((needed + reserve)) ]; then
        echo "Restore check not run: the disk Docker keeps the scratch PostgreSQL on has $(backup_dump_human_size "$free") free, and restoring this backup needs about $(backup_dump_human_size "$needed") (the database's size and a fifth more) with $(backup_dump_human_size "$reserve") to spare, so that it never fills a disk the live database may be on. Free some space there, and run npm run backup -- --verify. The backup is kept."
        backup_verify_done "$name"
        return 0
    fi

    if ! docker exec "$name" createdb --host=127.0.0.1 --username=postgres "$BACKUP_VERIFY_DATABASE" > /dev/null; then
        echo "Restore check not run: the scratch PostgreSQL did not create a database to restore into. The backup is kept."
        backup_verify_done "$name"
        return 0
    fi

    # As restore.sh restores a dump: no owner, privileges or comments of the backup's own, stopping at the first error.
    started="$(date -u +%s)"
    docker exec "$name" pg_restore --no-owner --no-acl --no-comments --no-publications --no-subscriptions --no-security-labels --exit-on-error \
        --host=127.0.0.1 --username=postgres --dbname="$BACKUP_VERIFY_DATABASE" "/backups/$dump" || status=$?
    BACKUP_VERIFY_SECONDS=$(($(date -u +%s) - started))

    if [ "$status" -ne 0 ]; then
        BACKUP_VERIFY_OUTCOME="failed"
        echo "Restore check failed: pg_restore stopped with $status restoring $dump, so this backup does not restore (its error is above). The dump is kept; make another backup, and check it with npm run backup -- --verify."
        backup_verify_done "$name"
        return 0
    fi

    projects="$(docker exec "$name" psql --no-psqlrc --quiet --tuples-only --no-align \
        --host=127.0.0.1 --username=postgres --dbname="$BACKUP_VERIFY_DATABASE" \
        --command='SELECT count(*) FROM "Project"' || true)"
    projects="$(printf '%s' "$projects" | tr -d '[:space:]')"

    if ! [[ "$projects" =~ ^[0-9]+$ ]]; then
        BACKUP_VERIFY_OUTCOME="failed"
        echo "Restore check failed: $dump restored, but it holds no projects table to read (what psql said is above), so it is no backup of OneUptime's database."
        backup_verify_done "$name"
        return 0
    fi

    if [ "$projects" = "1" ]; then
        plural=""
    fi

    BACKUP_VERIFY_OUTCOME="ok"
    echo "Restore check passed: $dump restored in $(backup_verify_human_seconds "$BACKUP_VERIFY_SECONDS"), with $projects project$plural. The scratch PostgreSQL is removed."
    backup_verify_done "$name"
}
