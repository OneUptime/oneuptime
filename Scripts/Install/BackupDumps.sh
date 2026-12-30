#!/usr/bin/env bash
#
# The dumps `npm run backup` writes and `npm run restore` reads (#12903):
# what they are called, when each was made and by which OneUptime, how many
# days of them to keep, and whether a folder has room for one more.
# backup.sh and restore.sh source this file; it runs nothing of its own.
#
# NAMES
#
#   db-<YYYY-MM-DD>T<HHMM>Z-v<version>.backup, such as
#   db-2026-12-04T0215Z-v18.3.0.backup
#
# when the dump was started, in UTC (the Z), and the version of OneUptime
# that made it, so names sort in the order the dumps were made. backup.sh
# used to name a dump after the day of the month (db-01.backup to
# db-31.backup): 31 files decided retention by accident, db-31.backup was up
# to two months old after a short month, and nothing said which version made
# one. Those names are still read: such a dump was made when its file was
# last written, by a version its name does not say. The database restore.sh
# saves before it replaces it is before-restore-<the same>.backup: no backup
# of the day, so neither restored as the newest nor deleted with them.
#
# A dump is written as <name>.partial and renamed once pg_dump has finished
# and it is not empty, so a run that fails or is stopped half way never
# leaves a file under a dump's name for a restore to pick. backup.sh
# --with-clickhouse writes the dump's ClickHouse export beside it, in
# clickhouse-<the dump's name without db- and .backup>.
#
# A script that does anything else with these dumps - copies them off this
# server, say - sources this file too, rather than reading names its own way.
#
# Bash 3.2 or later (macOS's own), POSIX df, wc, sort and awk, and
# `date -u -r <file>`, which GNU and BSD date both read. Days are counted
# here rather than with GNU date's -d, which macOS's date does not have.

# db-2026-12-04T0215Z-v18.3.0.backup: what it is (db, or before-restore for
# the database restore.sh saves before it replaces it), year, month, day,
# hour, minute and version.
BACKUP_DUMP_DATED_NAME='^(db|before-restore)-([0-9]{4})-([0-9]{2})-([0-9]{2})T([0-9]{2})([0-9]{2})Z-v([0-9A-Za-z][0-9A-Za-z._+-]*)\.backup$'
# db-17.backup, as backup.sh named dumps before.
BACKUP_DUMP_DAY_NAME='^db-(0[1-9]|[12][0-9]|3[01])\.backup$'

# Days from 1970-01-01 to a date: year, month, day.
backup_dump_days_from_civil() {
    local year=$((10#$1)) month=$((10#$2)) day=$((10#$3))

    if [ "$month" -le 2 ]; then
        year=$((year - 1))
    fi

    local era=$(((year >= 0 ? year : year - 399) / 400))
    local year_of_era=$((year - era * 400))
    local day_of_year=$(((153 * ((month + 9) % 12) + 2) / 5 + day - 1))
    local day_of_era=$((year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year))

    printf '%s\n' "$((era * 146097 + day_of_era - 719468))"
}

# The day (backup_dump_days_from_civil) of a time written YYYY-MM-DDTHHMM.
backup_dump_day_of() {
    backup_dump_days_from_civil "${1:0:4}" "${1:5:2}" "${1:8:2}"
}

# Minutes from 1970-01-01 00:00 UTC to a time written YYYY-MM-DDTHHMM.
backup_dump_minutes_of() {
    local day

    day="$(backup_dump_day_of "$1")"
    printf '%s\n' "$((day * 1440 + 10#${1:11:2} * 60 + 10#${1:13:2}))"
}

# Now, written YYYY-MM-DDTHHMM, in UTC.
backup_dump_now() {
    date -u +%Y-%m-%dT%H%M
}

# The name of a dump started at <YYYY-MM-DDTHHMM> (UTC) by OneUptime
# <version>; [kind] is db unless it says before-restore.
backup_dump_name() {
    printf '%s-%sZ-v%s.backup\n' "${3:-db}" "$1" "${2:-unknown}"
}

# Whether <name> is one backup.sh gives a dump, now or before.
backup_dump_is_named_by_backup() {
    { [[ "$1" =~ $BACKUP_DUMP_DATED_NAME ]] && [ "${BASH_REMATCH[1]}" = "db" ]; } || [[ "$1" =~ $BACKUP_DUMP_DAY_NAME ]]
}

# The day of the month the dump <name> was made on, 01 to 31, from its name
# (the {DAY} of CLICKHOUSE_BACKUP_DESTINATION), or nothing.
backup_dump_day_of_month() {
    if [[ "$1" =~ $BACKUP_DUMP_DATED_NAME ]]; then
        printf '%s\n' "${BASH_REMATCH[4]}"
    elif [[ "$1" =~ $BACKUP_DUMP_DAY_NAME ]]; then
        printf '%s\n' "${BASH_REMATCH[1]}"
    fi
}

# The folder backup.sh --with-clickhouse exports ClickHouse into beside the
# dump <name>: db-2026-12-04T0215Z-v18.3.0.backup ->
# clickhouse-2026-12-04T0215Z-v18.3.0, db-17.backup -> clickhouse-17.
backup_dump_clickhouse_folder() {
    local stem="${1#db-}"

    printf 'clickhouse-%s\n' "${stem%.backup}"
}

# When the file <name> in <folder> was made, written YYYY-MM-DDTHHMM in UTC:
# from its name when it is a dated one, else from when it was last written.
backup_dump_made_at() {
    if [[ "$2" =~ $BACKUP_DUMP_DATED_NAME ]]; then
        printf '%s-%s-%sT%s%s\n' "${BASH_REMATCH[2]}" "${BASH_REMATCH[3]}" "${BASH_REMATCH[4]}" "${BASH_REMATCH[5]}" "${BASH_REMATCH[6]}"
    else
        date -u -r "$1/$2" +%Y-%m-%dT%H%M
    fi
}

# The version of OneUptime that made the dump <name>, or nothing when its
# name does not say.
backup_dump_version_of() {
    if [[ "$1" =~ $BACKUP_DUMP_DATED_NAME ]] && [ "${BASH_REMATCH[7]}" != "unknown" ]; then
        printf '%s\n' "${BASH_REMATCH[7]}"
    fi
}

# The release number of a version - 18.3.0 of 18.3.0-rc.1 - or nothing when
# it is not one, as a development build's "unknown" is not. Read as the
# Enterprise restore reads them (compareOneUptimeVersions in
# ee/Server/Backup/RestorePreview.ts).
backup_dump_release_of() {
    local core="${1%%-*}"

    if [[ "$core" =~ ^[0-9]{1,9}(\.[0-9]{1,9})+$ ]]; then
        printf '%s\n' "$core"
    fi
}

# Whether version <a> is newer than version <b>, part by part. Neither is
# newer when one of them is no release number.
backup_dump_version_is_newer() {
    local a b part_a part_b

    a="$(backup_dump_release_of "$1")"
    b="$(backup_dump_release_of "$2")"

    if [ -z "$a" ] || [ -z "$b" ]; then
        return 1
    fi

    while [ -n "$a" ] || [ -n "$b" ]; do
        part_a="${a%%.*}"
        part_b="${b%%.*}"

        if [ "$((10#${part_a:-0}))" -gt "$((10#${part_b:-0}))" ]; then
            return 0
        fi

        if [ "$((10#${part_a:-0}))" -lt "$((10#${part_b:-0}))" ]; then
            return 1
        fi

        if [ "$a" = "${a#*.}" ]; then a=""; else a="${a#*.}"; fi
        if [ "$b" = "${b#*.}" ]; then b=""; else b="${b#*.}"; fi
    done

    return 1
}

# The version of OneUptime installed here: the one the app container's
# Config.Env (APP_VERSION) or OCI version label says via docker inspect (works
# on distroless Rust and stopped containers alike, with no printenv), else the
# one in this folder's package.json; nothing when neither says.
backup_dumps_installed_version() {
    local container_id="" version=""

    container_id="$(docker compose ps --all --quiet app 2>/dev/null | awk 'NR == 1')"
    if [ -n "$container_id" ]; then
        version="$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$container_id" 2>/dev/null | sed -n 's/^APP_VERSION=//p' | awk 'NR == 1')"
        if [ -z "$version" ]; then
            version="$(docker inspect --format '{{index .Config.Labels "org.opencontainers.image.version"}}' "$container_id" 2>/dev/null || true)"
        fi
    fi
    version="$(printf '%s' "$version" | tr -cd '0-9A-Za-z._+-')"

    if [ -z "$version" ] && [ -f ./package.json ]; then
        version="$(sed -n 's/^[[:space:]]*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' ./package.json | awk 'NR == 1')"
        version="$(printf '%s' "$version" | tr -cd '0-9A-Za-z._+-')"
    fi

    printf '%s\n' "${version:0:40}"
}

# What pg_dump leaves out of a backup while OneUptime runs (#17692): the rows
# of its own queue, when each workflow with a schedule runs next, and what the
# server keeps of its work under way, such as who still has to get an email to
# all users. By the time the backup is restored all of it has run, and would
# run again. With OneUptime stopped, as for a move to another server, nothing
# is left out: what waits has not run yet.
# `oneuptime backup` (ou-ops) and the Enterprise Edition's backups leave out
# the same tables.
backup_dump_left_out() {
    local table

    case " $(docker compose ps --services --status running 2>/dev/null | tr '\n' ' ') " in
        *" app "*) ;;
        *) return 0 ;;
    esac

    for table in ou_jobs ou_job_dead_letters ou_job_list_items ou_cron_leases \
        ou_incoming_request_lists ou_incoming_requests \
        ou_kept_values ou_kept_members ou_copied_values ou_waiting_telemetry \
        ou_stored_telemetry ou_workflow_schedules \
        ou_emails_to_all_users_readers; do
        printf -- '--exclude-table-data=public.%s ' "$table"
    done
}

# The size of a file, in bytes.
backup_dump_size() {
    wc -c < "$1" | tr -d '[:space:]'
}

# The dumps in <folder>, newest first, a name a line: every db-*.backup in it
# that is not empty, by when it was made.
backup_dumps_newest_first() {
    local path name

    if [ ! -d "$1" ]; then
        return 0
    fi

    for path in "$1"/db-*.backup; do
        name="${path##*/}"

        if [ ! -f "$path" ] || [ ! -s "$path" ]; then
            continue
        fi

        case "$name" in
            *[[:space:]]*) continue ;;
        esac

        printf '%s %s\n' "$(backup_dump_minutes_of "$(backup_dump_made_at "$1" "$name")")" "$name"
    done | sort -k1,1nr -k2,2r | awk '{ print $2 }'
}

# The newest dump in <folder>, or nothing.
backup_dumps_newest() {
    backup_dumps_newest_first "$1" | awk 'NR == 1'
}

# A size in bytes, for people: 52.4 MB.
backup_dump_human_size() {
    awk -v bytes="$1" 'BEGIN {
        split("bytes KB MB GB TB", unit, " ")
        i = 1
        while (bytes >= 1024 && i < 5) { bytes = bytes / 1024; i++ }
        if (i == 1) { printf "%d %s\n", bytes, unit[i] } else { printf "%.1f %s\n", bytes, unit[i] }
    }'
}

# An age in minutes, for people: 3 hours old.
backup_dump_human_age() {
    local minutes="$1" count unit

    if [ "$minutes" -lt 0 ]; then
        printf 'dated later than now: check this server'"'"'s clock\n'
        return 0
    fi

    if [ "$minutes" -lt 1 ]; then
        printf 'less than a minute old\n'
        return 0
    fi

    if [ "$minutes" -lt 60 ]; then
        count="$minutes"
        unit="minute"
    elif [ "$minutes" -lt $((48 * 60)) ]; then
        count=$((minutes / 60))
        unit="hour"
    else
        count=$((minutes / 1440))
        unit="day"
    fi

    if [ "$count" -eq 1 ]; then
        printf '1 %s old\n' "$unit"
    else
        printf '%s %ss old\n' "$count" "$unit"
    fi
}

# What a person needs to know of the dump <name> in <folder>, in one line:
# when it was made, how old it is, its size and the version that made it.
backup_dump_describe() {
    local made_at version age made_by

    made_at="$(backup_dump_made_at "$1" "$2")"
    version="$(backup_dump_version_of "$2")"
    age=$(($(backup_dump_minutes_of "$(backup_dump_now)") - $(backup_dump_minutes_of "$made_at")))
    made_by="its name does not say which OneUptime made it"

    if [ -n "$version" ]; then
        made_by="made by OneUptime $version"
    fi

    printf '%s %s:%s UTC, %s, %s, %s\n' \
        "${made_at:0:10}" "${made_at:11:2}" "${made_at:13:2}" \
        "$(backup_dump_human_age "$age")" \
        "$(backup_dump_human_size "$(backup_dump_size "$1/$2")")" \
        "$made_by"
}

# Bytes free on the file system that holds <folder>, or nothing when df
# cannot say.
backup_dumps_free_bytes() {
    df -Pk -- "$1" 2>/dev/null | awk 'NR == 2 && $4 ~ /^[0-9]+$/ { printf "%.0f\n", $4 * 1024 }'
}

# The size of the file system that holds <folder>, in bytes, or nothing when
# df cannot say.
backup_dumps_disk_bytes() {
    df -Pk -- "$1" 2>/dev/null | awk 'NR == 2 && $2 ~ /^[0-9]+$/ { printf "%.0f\n", $2 * 1024 }'
}

# What a scheduled backup leaves free on the disk of <folder> besides its
# dump (#12897): 2 GB, or a tenth of a disk smaller than 20 GB. Nothing when
# df cannot say.
BACKUP_DUMPS_RESERVE_BYTES=2147483648
backup_dumps_reserve_bytes() {
    local disk

    disk="$(backup_dumps_disk_bytes "$1")"

    if [ -z "$disk" ]; then
        return 0
    fi

    if [ $((disk / 10)) -lt "$BACKUP_DUMPS_RESERVE_BYTES" ]; then
        printf '%s\n' "$((disk / 10))"
    else
        printf '%s\n' "$BACKUP_DUMPS_RESERVE_BYTES"
    fi
}

# Whether <folder> has room for one more dump: the newest one's size and a
# fifth more, and [reserve] bytes still free after it (a scheduled run's,
# backup_dumps_reserve_bytes, #12897). With no dump yet, [estimate] bytes
# stand for one: the size of the database, which a scheduled run reads, and
# which its compressed dump never comes near. When it has no room, it says
# why and returns 1. With nothing to go by - no dump, no estimate and no
# reserve - or a df that cannot say, it returns 0.
backup_dumps_have_room() {
    local reserve="${2:-0}" estimate="${3:-}"
    local newest size free needed

    newest="$(backup_dumps_newest "$1")"
    free="$(backup_dumps_free_bytes "$1")"

    if [ -z "$free" ]; then
        return 0
    fi

    if [ -n "$newest" ]; then
        size="$(backup_dump_size "$1/$newest")"
        needed=$((size + size / 5))
    else
        size="${estimate:-0}"
        needed="$size"
    fi

    if [ "$free" -ge $((needed + reserve)) ]; then
        return 0
    fi

    if [ -n "$newest" ] && [ "$reserve" -eq 0 ]; then
        echo "$1 has $(backup_dump_human_size "$free") free, and the last dump, $newest, is $(backup_dump_human_size "$size"), so the next one needs about $(backup_dump_human_size "$needed"): its size and a fifth more, so that it does not fill the disk."
    elif [ -n "$newest" ]; then
        echo "$1 has $(backup_dump_human_size "$free") free, and the last dump, $newest, is $(backup_dump_human_size "$size"), so the next one needs about $(backup_dump_human_size "$needed"): its size and a fifth more, and a scheduled backup leaves $(backup_dump_human_size "$reserve") free on the disk besides, so that it never fills the disk the database lives on."
    elif [ "$size" -gt 0 ]; then
        echo "$1 has $(backup_dump_human_size "$free") free, and the database is $(backup_dump_human_size "$size"), which its first dump could need, and a scheduled backup leaves $(backup_dump_human_size "$reserve") free on the disk besides, so that it never fills the disk the database lives on. Once npm run backup has made a dump here, scheduled backups go by its size instead."
    else
        echo "$1 has $(backup_dump_human_size "$free") free, and a scheduled backup leaves $(backup_dump_human_size "$reserve") free on the disk besides its dump, so that it never fills the disk the database lives on."
    fi

    return 1
}

# Deletes from <folder> the dumps made more than <days> days before the dump
# <kept> - by the days they were made on, in UTC - with the ClickHouse export
# folder of each (clickhouse-<the same name>) and the native ClickHouse
# backup it records in ClickHouse's volume, and what a run stopped that
# long ago left (<name>.partial, clickhouse-<the same name>.partial). Never
# <kept>, and never a file backup.sh did not name. Says what it deleted.
backup_dumps_prune() {
    local folder="$1" days="$2" kept="$3"
    local cutoff path name dump made_at export_folder

    cutoff=$(($(backup_dump_day_of "$(backup_dump_made_at "$folder" "$kept")") - days))

    for path in "$folder"/db-*.backup "$folder"/db-*.backup.partial; do
        name="${path##*/}"
        dump="${name%.partial}"

        if [ ! -f "$path" ] || [ "$name" = "$kept" ] || ! backup_dump_is_named_by_backup "$dump"; then
            continue
        fi

        # A dump, by when it was made; a run's leftover, by when it was last written.
        if [ "$name" = "$dump" ]; then
            made_at="$(backup_dump_made_at "$folder" "$name")"
        else
            made_at="$(date -u -r "$path" +%Y-%m-%dT%H%M)"
        fi

        if [ "$(backup_dump_day_of "$made_at")" -gt "$cutoff" ]; then
            continue
        fi

        if ! rm -f -- "$path"; then
            echo "Could not delete $name, from more than BACKUP_KEEP_DAYS ($days) days before this backup."
            continue
        fi

        echo "Deleted $name: from more than BACKUP_KEEP_DAYS ($days) days before this backup."

        export_folder="$folder/$(backup_dump_clickhouse_folder "$dump")"

        # Its native ClickHouse backup, when one was made in ClickHouse's own
        # volume (#12902): backup.sh sources Scripts/Install/BackupClickhouse.sh.
        if [ "$name" = "$dump" ] && declare -F backup_clickhouse_forget > /dev/null; then
            backup_clickhouse_forget "$export_folder"
        fi

        if [ "$name" = "$dump" ] && [ -d "$export_folder" ]; then
            if rm -rf -- "$export_folder"; then
                echo "Deleted ${export_folder##*/}, its ClickHouse export."
            else
                echo "Could not delete ${export_folder##*/}, its ClickHouse export."
            fi
        fi

        # What an export that was stopped half way left (#12901).
        if [ "$name" = "$dump" ] && [ -d "$export_folder.partial" ]; then
            rm -rf -- "$export_folder.partial" || true
        fi
    done
}
