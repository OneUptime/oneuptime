#!/usr/bin/env bash
#
# Copies each backup `npm run backup` makes off this server (#12899), to the
# one place BACKUP_OFFSITE_DESTINATION in config.env names:
#
#   s3://bucket/folder      Amazon S3, signed in with BACKUP_OFFSITE_ACCESS_KEY_ID
#                           and BACKUP_OFFSITE_SECRET_ACCESS_KEY, or, with
#                           neither, as the server's instance role.
#                           BACKUP_OFFSITE_REGION is the bucket's region
#                           (us-east-1 when empty). With BACKUP_OFFSITE_ENDPOINT,
#                           storage that speaks S3 at that address: MinIO,
#                           Cloudflare R2, Backblaze B2, Wasabi.
#   sftp://user@host/folder a server reached over SSH, signed in with the
#                           private key BACKUP_OFFSITE_SSH_KEY names (else the
#                           first of ~/.ssh/id_ed25519, id_ecdsa and id_rsa),
#                           and known by its key in ~/.ssh/known_hosts. The
#                           folder is from /; /~/folder is in the user's home
#                           folder, and host:port is a port other than 22.
#   /mnt/nas/oneuptime      a folder on this server, such as a share mounted
#                           there.
#
# Empty, nothing leaves the server, as before.
#
# WHY
#
# Every backup landed in Backups, in the OneUptime folder, on the disk of the
# database it is a backup of. The guide said that a backup there does not
# survive the loss of that disk, and stopped there: a failed disk, a deleted
# VM or ransomware on the host took the backups with the server, and
# config.env's ENCRYPTION_SECRET, without which a restored database's
# secrets cannot be read, left by whatever route the operator found.
#
# WHAT IT DOES
#
# backup.sh sources this file and, after a good dump, calls
# backup_offsite_copy. rclone copies the dump there, in a container of an
# image pinned here (BACKUP_OFFSITE_IMAGE), so nothing is installed on the
# server; the copy's size is checked against the dump's; and the copies made
# more than BACKUP_KEEP_DAYS days before it are deleted there, by the times
# in their names, as Scripts/Install/BackupDumps.sh reads them - never the
# copy just made, and never a file backup.sh did not name. With
# BACKUP_OFFSITE_INCLUDE_CONFIG=true, config.env goes too, encrypted with
# BACKUP_OFFSITE_PASSPHRASE: openssl, in the postgres image the dump was
# made with, writes it as config-<the dump's time and version>.env.enc, and
# BACKUP_OFFSITE_DECRYPT says how to read it.
#
# The dump's ClickHouse folder goes with it (#13028), when the run made one:
# the export of --with-clickhouse, which restore.sh --with-clickhouse reads,
# or the record of a native backup, native-backup.txt. rclone copies it to a
# folder of the same name there, clickhouse-<the dump's time and version>;
# each of its files is checked against its size here; and it is deleted
# there with its dump, by the time in its name. It used to stay behind: the
# run said the backup was copied, and a restore from the copy found no
# export. A native backup itself is where ClickHouse wrote it, which no copy
# here reaches: File(...) is ClickHouse's own volume, on this server.
# backup.sh says so, and tells OneUptime (--offsite=clickhouse-not-copied).
#
# A copy that fails changes nothing here: the backup stays in its folder,
# backup.sh tells OneUptime that the backup succeeded and its copy failed
# (--offsite=failed), and ends with an error. So does a ClickHouse folder
# that is not there whole: what of it was copied is deleted, so that nothing
# there passes for a whole export, and no older copy there is deleted.
#
# NO KEY IS SHOWN
#
# The keys and the passphrase are in the containers' environment - docker
# run -e NAME, which docker reads from its own - never on a command line,
# where ps shows them, and what rclone and openssl say is printed with them
# taken out. The destination is shown as it was read, never as it was
# written, and one with a password in it is refused.
#
#   bash Scripts/Install/BackupOffsite.sh --test
#
# writes, reads, lists and deletes a test file there, as the Enterprise
# Edition's destination test does (ee/Server/Backup/BackupDestinationTest.ts),
# and npm run doctor runs it: it exits 0 when all four worked, 1 when one did
# not, and 2 when it could not try.
#
# backup.sh sources Scripts/Install/BackupDumps.sh before this file, for the
# names of dumps and their times.

# The rclone that copies: pinned, as every image OneUptime runs is. Pulled
# from IMAGE_REGISTRY when config.env names one, as the compose files' images
# are (#12978), so air-gap.sh save --compose carries it across too.
BACKUP_OFFSITE_IMAGE="rclone/rclone:1.68.2"

# What encrypts config.env: openssl, in the image backup.sh dumps PostgreSQL
# with, which a server that backs up already has.
BACKUP_OFFSITE_OPENSSL_IMAGE="postgres:${POSTGRES_VERSION:-15}"

# How config.env is encrypted: AES-256, with a key made from the passphrase
# by PBKDF2 (SHA-256, 600,000 rounds) and a salt of its own.
BACKUP_OFFSITE_CIPHER=(-aes-256-cbc -md sha256 -pbkdf2 -iter 600000)

# And how to read it again, with OpenSSL 1.1.1 or later, which asks for the passphrase.
BACKUP_OFFSITE_DECRYPT="openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000"

# config-2026-12-04T0215Z-v18.3.0.env.enc: config.env as it was when the dump
# of the same time and version was made (db-2026-12-04T0215Z-v18.3.0.backup),
# encrypted. Year, month, day, hour, minute and version.
BACKUP_OFFSITE_CONFIG_NAME='^config-([0-9]{4})-([0-9]{2})-([0-9]{2})T([0-9]{2})([0-9]{2})Z-v([0-9A-Za-z][0-9A-Za-z._+-]*)\.env\.enc$'

# clickhouse-2026-12-04T0215Z-v18.3.0: the ClickHouse folder of the dump of
# the same time and version (#13028), as backup_dump_clickhouse_folder names
# it. Year, month, day, hour, minute and version.
BACKUP_OFFSITE_CLICKHOUSE_NAME='^clickhouse-([0-9]{4})-([0-9]{2})-([0-9]{2})T([0-9]{2})([0-9]{2})Z-v([0-9A-Za-z][0-9A-Za-z._+-]*)$'

# <text> without its slashes at the end.
backup_offsite_without_end_slashes() {
    local text="$1"

    while [ "${text%/}" != "$text" ]; do
        text="${text%/}"
    done

    printf '%s\n' "$text"
}

# <text>, with every key and the passphrase in it taken out.
backup_offsite_hidden() {
    local text="$1" secret

    for secret in "${BACKUP_OFFSITE_ACCESS_KEY_ID:-}" "${BACKUP_OFFSITE_SECRET_ACCESS_KEY:-}" "${BACKUP_OFFSITE_PASSPHRASE:-}"; do
        if [ -n "$secret" ]; then
            text="${text//"$secret"/[hidden]}"
        fi
    done

    printf '%s\n' "$text"
}

# Reads BACKUP_OFFSITE_DESTINATION, and the settings that go with it, into:
#
#   BACKUP_OFFSITE_SHOWN        where it is, for people, with no key in it;
#   BACKUP_OFFSITE_TARGET       the folder there, as rclone names it;
#   BACKUP_OFFSITE_ENVIRONMENT  rclone's settings, NAME=value, keys and all;
#   BACKUP_OFFSITE_OPTIONS      docker run's options for what it mounts.
#
# [backup folder] is the folder the dumps are in, which a folder destination
# must not be. When the setting is not a place npm run backup can copy to,
# it says why - never with the setting's value - and returns 1.
backup_offsite_read_destination() {
    local destination="${BACKUP_OFFSITE_DESTINATION:-}" backup_folder="${1:-}"
    local rest bucket prefix authority path user host port endpoint home key candidate known_hosts address

    BACKUP_OFFSITE_SHOWN=""
    BACKUP_OFFSITE_TARGET=""
    BACKUP_OFFSITE_ENVIRONMENT=()
    BACKUP_OFFSITE_OPTIONS=()

    case "$destination" in
        s3://*)
            rest="${destination#s3://}"
            bucket="${rest%%/*}"
            prefix=""

            if [ "$bucket" != "$rest" ]; then
                prefix="$(backup_offsite_without_end_slashes "${rest#*/}")"
            fi

            if ! [[ "$bucket" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] || [[ "$prefix" == *[[:cntrl:]]* ]]; then
                echo "BACKUP_OFFSITE_DESTINATION is not s3://<bucket>/<folder>, such as s3://my-bucket/oneuptime. Its keys go in BACKUP_OFFSITE_ACCESS_KEY_ID and BACKUP_OFFSITE_SECRET_ACCESS_KEY, never in it."
                return 1
            fi

            if { [ -n "${BACKUP_OFFSITE_ACCESS_KEY_ID:-}" ] && [ -z "${BACKUP_OFFSITE_SECRET_ACCESS_KEY:-}" ]; } ||
                { [ -z "${BACKUP_OFFSITE_ACCESS_KEY_ID:-}" ] && [ -n "${BACKUP_OFFSITE_SECRET_ACCESS_KEY:-}" ]; }; then
                echo "BACKUP_OFFSITE_ACCESS_KEY_ID and BACKUP_OFFSITE_SECRET_ACCESS_KEY go together: set both, or neither to sign in as the server's instance role."
                return 1
            fi

            BACKUP_OFFSITE_ENVIRONMENT=(
                "RCLONE_CONFIG_OFFSITE_TYPE=s3"
                # A key that may only write to its bucket can copy there.
                "RCLONE_CONFIG_OFFSITE_NO_CHECK_BUCKET=true"
            )

            endpoint="${BACKUP_OFFSITE_ENDPOINT:-}"

            if [ -n "$endpoint" ]; then
                if ! [[ "$endpoint" =~ ^https?://[^[:space:]]+$ ]]; then
                    echo "BACKUP_OFFSITE_ENDPOINT is not the address of storage that speaks S3, such as https://<account id>.r2.cloudflarestorage.com."
                    return 1
                fi

                BACKUP_OFFSITE_ENVIRONMENT+=(
                    "RCLONE_CONFIG_OFFSITE_PROVIDER=Other"
                    "RCLONE_CONFIG_OFFSITE_ENDPOINT=$endpoint"
                )
            else
                BACKUP_OFFSITE_ENVIRONMENT+=("RCLONE_CONFIG_OFFSITE_PROVIDER=AWS")
            fi

            if [ -n "${BACKUP_OFFSITE_REGION:-}" ]; then
                BACKUP_OFFSITE_ENVIRONMENT+=("RCLONE_CONFIG_OFFSITE_REGION=$BACKUP_OFFSITE_REGION")
            fi

            if [ -n "${BACKUP_OFFSITE_ACCESS_KEY_ID:-}" ]; then
                BACKUP_OFFSITE_ENVIRONMENT+=(
                    "RCLONE_CONFIG_OFFSITE_ACCESS_KEY_ID=$BACKUP_OFFSITE_ACCESS_KEY_ID"
                    "RCLONE_CONFIG_OFFSITE_SECRET_ACCESS_KEY=$BACKUP_OFFSITE_SECRET_ACCESS_KEY"
                )
            else
                # The server's instance role, which the container reaches on the host's network.
                BACKUP_OFFSITE_ENVIRONMENT+=("RCLONE_CONFIG_OFFSITE_ENV_AUTH=true")
            fi

            BACKUP_OFFSITE_SHOWN="s3://$bucket${prefix:+/$prefix}"
            BACKUP_OFFSITE_TARGET="offsite:$bucket${prefix:+/$prefix}"
            ;;
        sftp://*)
            rest="${destination#sftp://}"
            authority="${rest%%/*}"
            path=""

            if [ "$authority" != "$rest" ]; then
                path="$(backup_offsite_without_end_slashes "${rest#*/}")"
            fi

            user="${authority%@*}"
            address="${authority##*@}"

            if [[ "$authority" == *@* ]] && [[ "$user" == *:* ]]; then
                echo "BACKUP_OFFSITE_DESTINATION has a password in it, so it was not read: npm run backup signs in over SSH with a key, BACKUP_OFFSITE_SSH_KEY. Take the password out of config.env."
                return 1
            fi

            host="$address"
            port="22"

            if [[ "$address" == *:* ]]; then
                host="${address%:*}"
                port="${address##*:}"
            fi

            if [[ "$authority" != *@* ]] || ! [[ "$user" =~ ^[A-Za-z0-9._][A-Za-z0-9._-]*$ ]] ||
                ! [[ "$host" =~ ^[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?$ ]] || ! [[ "$port" =~ ^[0-9]{1,5}$ ]] ||
                [[ "$path" == *[[:cntrl:]]* ]]; then
                echo "BACKUP_OFFSITE_DESTINATION is not sftp://<user>@<host>/<folder>, such as sftp://backup@nas.example.com/oneuptime."
                return 1
            fi

            home=~
            key="${BACKUP_OFFSITE_SSH_KEY:-}"

            case "$key" in
                "~/"*) key="$home/${key#\~/}" ;;
                "") ;;
                /*) ;;
                *) key="$(pwd)/$key" ;;
            esac

            if [ -z "$key" ]; then
                for candidate in id_ed25519 id_ecdsa id_rsa; do
                    if [ -f "$home/.ssh/$candidate" ]; then
                        key="$home/.ssh/$candidate"
                        break
                    fi
                done
            fi

            if [ -z "$key" ]; then
                echo "There is no SSH key to sign in to $host with: set BACKUP_OFFSITE_SSH_KEY in config.env to the file of a private key that server takes (in its ~/.ssh/authorized_keys), or make one with ssh-keygen -t ed25519."
                return 1
            fi

            if [ ! -f "$key" ] || [ ! -r "$key" ]; then
                echo "BACKUP_OFFSITE_SSH_KEY is $key, which is not a file this user can read."
                return 1
            fi

            known_hosts="$home/.ssh/known_hosts"

            if [ ! -f "$known_hosts" ] || [ ! -r "$known_hosts" ]; then
                echo "$known_hosts is not there to say which server $host is. Connect to it once with ssh -p $port $user@$host, which writes its key there, and run the backup again."
                return 1
            fi

            BACKUP_OFFSITE_ENVIRONMENT=(
                "RCLONE_CONFIG_OFFSITE_TYPE=sftp"
                "RCLONE_CONFIG_OFFSITE_HOST=$host"
                "RCLONE_CONFIG_OFFSITE_USER=$user"
                "RCLONE_CONFIG_OFFSITE_PORT=$port"
                "RCLONE_CONFIG_OFFSITE_KEY_FILE=/run/offsite/key"
                # Only the server whose key known_hosts holds: never one that answers in its place.
                "RCLONE_CONFIG_OFFSITE_KNOWN_HOSTS_FILE=/run/offsite/known_hosts"
                # Files alone, as an account that may only use SFTP allows: no commands run there.
                "RCLONE_CONFIG_OFFSITE_SHELL_TYPE=none"
                "RCLONE_CONFIG_OFFSITE_DISABLE_HASHCHECK=true"
            )
            BACKUP_OFFSITE_OPTIONS=(
                "--volume=$key:/run/offsite/key:ro"
                "--volume=$known_hosts:/run/offsite/known_hosts:ro"
            )

            address="$user@$host"

            if [ "$port" != "22" ]; then
                address="$address:$port"
            fi

            case "$path" in
                "" | "~")
                    BACKUP_OFFSITE_SHOWN="sftp://$address/~"
                    BACKUP_OFFSITE_TARGET="offsite:"
                    ;;
                "~/"*)
                    BACKUP_OFFSITE_SHOWN="sftp://$address/$path"
                    BACKUP_OFFSITE_TARGET="offsite:${path#\~/}"
                    ;;
                *)
                    BACKUP_OFFSITE_SHOWN="sftp://$address/$path"
                    BACKUP_OFFSITE_TARGET="offsite:/$path"
                    ;;
            esac
            ;;
        /*)
            path="$(backup_offsite_without_end_slashes "$destination")"
            path="${path:-/}"

            if [ ! -d "$path" ]; then
                echo "BACKUP_OFFSITE_DESTINATION is $path, which is not a folder on this server: mount the share there, or make the folder, and run the backup again."
                return 1
            fi

            if [ -n "$backup_folder" ] && [ -d "$backup_folder" ] &&
                [ "$(cd "$path" && pwd -P)" = "$(cd "$backup_folder" && pwd -P)" ]; then
                echo "BACKUP_OFFSITE_DESTINATION is the folder the backups are made in: name a folder on another disk, or on another server."
                return 1
            fi

            # Its copies belong to the user that backs up, as the dumps here do.
            BACKUP_OFFSITE_OPTIONS=(
                "--volume=$path:/offsite"
                "--user=$(id -u):$(id -g)"
            )
            BACKUP_OFFSITE_SHOWN="$path"
            BACKUP_OFFSITE_TARGET="/offsite"
            ;;
        *)
            echo "BACKUP_OFFSITE_DESTINATION is not a place npm run backup can copy to: it takes s3://<bucket>/<folder>, sftp://<user>@<host>/<folder>, or the absolute path of a folder, such as /mnt/nas/oneuptime."
            return 1
            ;;
    esac

    return 0
}

# Runs rclone in its container:
#
#   backup_offsite_rclone [docker run options] -- <rclone's arguments>
#
# Its settings, keys and all, are in the container's environment, passed by
# name (docker run -e NAME), so no command line holds them. What rclone
# writes goes to standard output, and what it says, with every key taken
# out, to standard error.
backup_offsite_rclone() {
    local options=() said status=0

    while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do
        options+=("$1")
        shift
    done

    if [ "$#" -gt 0 ]; then
        shift
    fi

    {
        said="$(backup_offsite_docker ${options[@]+"${options[@]}"} -- "$@" 2>&1 1>&3 3>&-)" || status=$?
    } 3>&1

    if [ -n "$said" ]; then
        backup_offsite_hidden "$said" >&2
    fi

    return "$status"
}

# backup_offsite_rclone's docker run, in a shell of its own, so the settings
# it puts in the environment end with it.
backup_offsite_docker() {
    local options=()

    while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do
        options+=("$1")
        shift
    done

    if [ "$#" -gt 0 ]; then
        shift
    fi

    (
        names=()

        for assignment in ${BACKUP_OFFSITE_ENVIRONMENT[@]+"${BACKUP_OFFSITE_ENVIRONMENT[@]}"}; do
            export "${assignment?}"
            names+=(-e "${assignment%%=*}")
        done

        # The host's network, where an instance role answers (#12899).
        exec docker run --rm --net=host \
            ${names[@]+"${names[@]}"} \
            ${BACKUP_OFFSITE_OPTIONS[@]+"${BACKUP_OFFSITE_OPTIONS[@]}"} \
            ${options[@]+"${options[@]}"} \
            "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}$BACKUP_OFFSITE_IMAGE" --config=/dev/null "$@"
    )
}

# Where the file <name> is there, as rclone names it.
backup_offsite_path_of() {
    case "$BACKUP_OFFSITE_TARGET" in
        *:) printf '%s%s\n' "$BACKUP_OFFSITE_TARGET" "$1" ;;
        *) printf '%s/%s\n' "$BACKUP_OFFSITE_TARGET" "$1" ;;
    esac
}

# Where the file <name> is there, for people.
backup_offsite_shown_of() {
    printf '%s/%s\n' "${BACKUP_OFFSITE_SHOWN%/}" "$1"
}

# The name config.env's copy has beside the dump <name>:
# db-2026-12-04T0215Z-v18.3.0.backup -> config-2026-12-04T0215Z-v18.3.0.env.enc.
backup_offsite_config_name() {
    local stem="${1#db-}"

    printf 'config-%s.env.enc\n' "${stem%.backup}"
}

# When the copy <name> was made, written YYYY-MM-DDTHHMM in UTC, from its
# name: a dump's or a config.env's, as backup.sh names them; nothing for any
# other file.
backup_offsite_made_at() {
    if [[ "$1" =~ $BACKUP_DUMP_DATED_NAME ]] && [ "${BASH_REMATCH[1]}" = "db" ]; then
        printf '%s-%s-%sT%s%s\n' "${BASH_REMATCH[2]}" "${BASH_REMATCH[3]}" "${BASH_REMATCH[4]}" "${BASH_REMATCH[5]}" "${BASH_REMATCH[6]}"
    elif [[ "$1" =~ $BACKUP_OFFSITE_CONFIG_NAME ]]; then
        printf '%s-%s-%sT%s%s\n' "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}" "${BASH_REMATCH[3]}" "${BASH_REMATCH[4]}" "${BASH_REMATCH[5]}"
    fi
}

# The size of the file <name> in <listing> - rclone lsf's lines of
# <name>;<size> - or nothing when it is not in it.
backup_offsite_size_in() {
    local line

    while IFS= read -r line; do
        if [ "${line%;*}" = "$2" ]; then
            printf '%s\n' "${line##*;}"
            return 0
        fi
    done <<EOF
$1
EOF
}

# Whether BACKUP_OFFSITE_INCLUDE_CONFIG asks for config.env to be copied too.
backup_offsite_includes_config() {
    case "${BACKUP_OFFSITE_INCLUDE_CONFIG:-}" in
        true | TRUE | True) return 0 ;;
    esac

    return 1
}

# config.env, encrypted with BACKUP_OFFSITE_PASSPHRASE, on standard output.
# The passphrase is in openssl's environment (-pass env:), never on its
# command line.
backup_offsite_encrypted_config() {
    local said status=0

    {
        said="$(BACKUP_OFFSITE_PASSPHRASE="$BACKUP_OFFSITE_PASSPHRASE" docker run --rm -i \
            -e BACKUP_OFFSITE_PASSPHRASE \
            "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}$BACKUP_OFFSITE_OPENSSL_IMAGE" openssl enc "${BACKUP_OFFSITE_CIPHER[@]}" -salt \
            -pass env:BACKUP_OFFSITE_PASSPHRASE <./config.env 2>&1 1>&3 3>&-)" || status=$?
    } 3>&1

    if [ -n "$said" ]; then
        backup_offsite_hidden "$said" >&2
    fi

    return "$status"
}

# Copies config.env, encrypted with BACKUP_OFFSITE_PASSPHRASE, beside the
# copy of the dump <name> there. Says what it did; returns 1 when it did not.
backup_offsite_copy_config() {
    local name

    name="$(backup_offsite_config_name "$1")"

    if [ -z "${BACKUP_OFFSITE_PASSPHRASE:-}" ]; then
        echo "config.env was not copied off this server: BACKUP_OFFSITE_INCLUDE_CONFIG is true, and BACKUP_OFFSITE_PASSPHRASE, the passphrase it is encrypted with, is empty. Set it in config.env, and keep it somewhere other than this server."
        return 1
    fi

    if [ ! -f ./config.env ]; then
        echo "config.env was not copied off this server: there is no config.env in $(pwd)."
        return 1
    fi

    if ! backup_offsite_encrypted_config | backup_offsite_rclone -i -- rcat "$(backup_offsite_path_of "$name")"; then
        echo "config.env was not copied off this server: it could not be encrypted, or written to $BACKUP_OFFSITE_SHOWN (what was said is above)."
        return 1
    fi

    echo "Copied config.env off this server, encrypted with BACKUP_OFFSITE_PASSPHRASE: $(backup_offsite_shown_of "$name"). To read it: $BACKUP_OFFSITE_DECRYPT -in $name -out config.env"
}

# Deletes there the copies made more than <days> days before the dump
# <kept>, as backup_dumps_prune deletes dumps here - dumps and config.env
# copies alike, by the times in their names - of the files in <listing>
# (rclone lsf's lines of <name>;<size>). Never <kept> or its config.env, and
# never a file backup.sh did not name. Says what it deleted.
backup_offsite_prune() {
    local listing="$1" kept="$2" days="$3"
    local cutoff line name made_at

    cutoff=$(($(backup_dump_day_of "$(backup_offsite_made_at "$kept")") - days))

    while IFS= read -r line; do
        name="${line%;*}"
        made_at="$(backup_offsite_made_at "$name")"

        if [ -z "$name" ] || [ "$name" = "$kept" ] || [ -z "$made_at" ] ||
            [ "$(backup_dump_day_of "$made_at")" -gt "$cutoff" ]; then
            continue
        fi

        if backup_offsite_rclone -- deletefile "$(backup_offsite_path_of "$name")" </dev/null; then
            echo "Deleted $(backup_offsite_shown_of "$name"): from more than BACKUP_KEEP_DAYS ($days) days before this backup."
        else
            echo "Could not delete $(backup_offsite_shown_of "$name"), from more than BACKUP_KEEP_DAYS ($days) days before this backup."
        fi
    done <<EOF
$listing
EOF
}

# When the ClickHouse folder <name> there was made, written YYYY-MM-DDTHHMM
# in UTC, from its name (#13028); nothing for any other folder.
backup_offsite_folder_made_at() {
    if [[ "$1" =~ $BACKUP_OFFSITE_CLICKHOUSE_NAME ]]; then
        printf '%s-%s-%sT%s%s\n' "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}" "${BASH_REMATCH[3]}" "${BASH_REMATCH[4]}" "${BASH_REMATCH[5]}"
    fi
}

# Every file in the folder <path> here, a line each as rclone lsf -R
# --files-only --format=ps lists those there: <its path in the folder>;<size>.
backup_offsite_files_here() {
    local folder="$1" path

    find "$folder" -type f | LC_ALL=C sort | while IFS= read -r path; do
        printf '%s;%s\n' "${path#"$folder"/}" "$(backup_dump_size "$path")"
    done
}

# Deletes the ClickHouse folder <name> there, and what is in it, when
# anything is: what a copy that failed left of it (#13028). Says what it did.
backup_offsite_forget_clickhouse() {
    local name="$1" folder="$2" there

    if ! there="$(backup_offsite_rclone -- lsf -R --files-only "$(backup_offsite_path_of "$name")" </dev/null 2>/dev/null)" || [ -z "$there" ]; then
        return 0
    fi

    if backup_offsite_rclone -- purge "$(backup_offsite_path_of "$name")" </dev/null; then
        echo "Deleted what was copied of it there, so that it does not pass for a whole one. It is still in $folder."
    else
        echo "What was copied of it is not whole: delete $(backup_offsite_shown_of "$name") there (what rclone said is above). It is still in $folder."
    fi
}

# Copies the dump's ClickHouse folder <name> in <folder> - its export, or the
# record of its native backup - to a folder of the same name there
# (#13028), and checks that each of its files is there at its size here.
# Says what it did; returns 1 when it is not there whole, after deleting
# what of it was copied.
backup_offsite_copy_clickhouse() {
    local folder="$1" name="$2"
    local here there file path size copied count=0 total=0 failure=""

    if ! [[ "$name" =~ $BACKUP_OFFSITE_CLICKHOUSE_NAME ]] || [ ! -d "$folder/$name" ]; then
        echo "ClickHouse's part of the backup was not copied off this server: $folder/$name is not a ClickHouse folder backup.sh made."
        return 1
    fi

    here="$(backup_offsite_files_here "$folder/$name")"

    if [ -z "$here" ]; then
        echo "ClickHouse's part of the backup was not copied off this server: $folder/$name holds no file."
        return 1
    fi

    echo "Copying $name, ClickHouse's part of the backup, off this server, to $BACKUP_OFFSITE_SHOWN...."

    if ! backup_offsite_rclone "--volume=$folder:/backups:ro" -- copy "/backups/$name" "$(backup_offsite_path_of "$name")" </dev/null; then
        failure="rclone could not write it to $BACKUP_OFFSITE_SHOWN (what it said is above)"
    elif ! there="$(backup_offsite_rclone -- lsf -R --files-only --format=ps --separator=";" "$(backup_offsite_path_of "$name")" </dev/null)"; then
        failure="rclone could not list $(backup_offsite_shown_of "$name") to check the copy (what it said is above)"
    else
        while IFS= read -r file; do
            path="${file%;*}"
            size="${file##*;}"
            copied="$(backup_offsite_size_in "$there" "$path")"

            if [ -z "$copied" ]; then
                failure="rclone wrote it, but $(backup_offsite_shown_of "$name/$path") is not there"
                break
            fi

            if [ "$copied" != "$size" ]; then
                failure="$(backup_offsite_shown_of "$name/$path") is $copied bytes, and the file here $size"
                break
            fi

            count=$((count + 1))
            total=$((total + size))
        done <<EOF
$here
EOF
    fi

    if [ -n "$failure" ]; then
        echo "Copying ClickHouse's part of the backup off this server failed: $failure."
        backup_offsite_forget_clickhouse "$name" "$folder/$name"
        return 1
    fi

    echo "Copied off this server: $(backup_offsite_shown_of "$name"), $count files, $(backup_dump_human_size "$total"), each its size here."
}

# Deletes there the ClickHouse folders (#13028) made more than <days> days
# before the dump <kept>, by the times in their names, as
# backup_offsite_prune deletes the dumps they go with: never <kept>'s, and
# never a folder backup.sh did not name. Says what it deleted.
backup_offsite_prune_clickhouse() {
    local kept="$1" days="$2"
    local folders kept_folder cutoff line name made_at

    if ! folders="$(backup_offsite_rclone -- lsf --dirs-only "$BACKUP_OFFSITE_TARGET" </dev/null)"; then
        echo "Could not list the folders at $BACKUP_OFFSITE_SHOWN, so no ClickHouse part of a backup from more than BACKUP_KEEP_DAYS ($days) days before this one was deleted there (what rclone said is above)."
        return 0
    fi

    kept_folder="$(backup_dump_clickhouse_folder "$kept")"
    cutoff=$(($(backup_dump_day_of "$(backup_offsite_made_at "$kept")") - days))

    while IFS= read -r line; do
        name="${line%/}"
        made_at="$(backup_offsite_folder_made_at "$name")"

        if [ -z "$name" ] || [ "$name" = "$kept_folder" ] || [ -z "$made_at" ] ||
            [ "$(backup_dump_day_of "$made_at")" -gt "$cutoff" ]; then
            continue
        fi

        if backup_offsite_rclone -- purge "$(backup_offsite_path_of "$name")" </dev/null; then
            echo "Deleted $(backup_offsite_shown_of "$name"), a backup's ClickHouse part: from more than BACKUP_KEEP_DAYS ($days) days before this backup."
        else
            echo "Could not delete $(backup_offsite_shown_of "$name"), a backup's ClickHouse part from more than BACKUP_KEEP_DAYS ($days) days before this backup."
        fi
    done <<EOF
$folders
EOF
}

# Whether the native ClickHouse backup made to <destination> stays where
# ClickHouse wrote it, which no copy here reaches (#13028): File(...), in
# ClickHouse's own volume on this server, or Disk(...), a disk ClickHouse
# declares. Says so when it does.
backup_offsite_native_stays() {
    case "$1" in
        File\(*)
            echo "ClickHouse's native backup was not copied off this server: ClickHouse wrote it to $1, in its own volume, on this server, and npm run backup copies only what is in the backup folder. To have it off the server too, set CLICKHOUSE_BACKUP_DESTINATION to S3(...), or back ClickHouse up with --with-clickhouse, whose export is copied with each backup."
            ;;
        Disk\(*)
            echo "ClickHouse's native backup was not copied off this server: ClickHouse wrote it to $1, a disk of its own, and npm run backup copies only what is in the backup folder. To have it off the server too, set CLICKHOUSE_BACKUP_DESTINATION to S3(...), or back ClickHouse up with --with-clickhouse, whose export is copied with each backup."
            ;;
        *) return 1 ;;
    esac
}

# Copies the dump <name> in <folder> off this server, to
# BACKUP_OFFSITE_DESTINATION; checks that the copy there is the dump's size;
# copies its ClickHouse folder <clickhouse> in <folder> too, when one is
# given (#13028), and config.env, encrypted, when
# BACKUP_OFFSITE_INCLUDE_CONFIG is true; then deletes the copies there made
# more than <days> days before the dump (none for 0), and the ClickHouse
# folders with them, unless its ClickHouse folder's copy failed. Says what
# it did, and returns 0 when the dump - and its ClickHouse folder and
# config.env, when they were asked for - is there, 1 when not.
backup_offsite_copy() {
    local folder="$1" name="$2" days="${3:-0}" clickhouse="${4:-}"
    local size listing copied status=0 is_clickhouse_copied="true"

    if ! backup_offsite_read_destination "$folder"; then
        echo "The backup was not copied off this server. It is still in $folder."
        return 1
    fi

    echo "Copying $name off this server, to $BACKUP_OFFSITE_SHOWN...."

    if ! backup_offsite_rclone "--volume=$folder:/backups:ro" -- copyto "/backups/$name" "$(backup_offsite_path_of "$name")" </dev/null; then
        echo "Copying the backup off this server failed: rclone could not write it to $BACKUP_OFFSITE_SHOWN (what it said is above). The backup is still in $folder."
        return 1
    fi

    size="$(backup_dump_size "$folder/$name")"

    if ! listing="$(backup_offsite_rclone -- lsf --files-only --format=ps --separator=";" "$BACKUP_OFFSITE_TARGET" </dev/null)"; then
        echo "Copying the backup off this server failed: rclone could not list $BACKUP_OFFSITE_SHOWN to check the copy (what it said is above). The backup is still in $folder."
        return 1
    fi

    copied="$(backup_offsite_size_in "$listing" "$name")"

    if [ -z "$copied" ]; then
        echo "Copying the backup off this server failed: rclone wrote it, but $(backup_offsite_shown_of "$name") is not there. The backup is still in $folder."
        return 1
    fi

    if [ "$copied" != "$size" ]; then
        echo "Copying the backup off this server failed: $(backup_offsite_shown_of "$name") is $copied bytes, and the backup $size. The backup is still in $folder."
        return 1
    fi

    echo "Copied off this server: $(backup_offsite_shown_of "$name"), $(backup_dump_human_size "$size"), the backup's size."

    if [ -n "$clickhouse" ] && ! backup_offsite_copy_clickhouse "$folder" "$clickhouse"; then
        status=1
        is_clickhouse_copied="false"
    fi

    if backup_offsite_includes_config && ! backup_offsite_copy_config "$name"; then
        status=1
    fi

    # Older copies, by the rule the dumps here go by, once this one is there,
    # and their ClickHouse folders with them. None while this one's
    # ClickHouse folder is not there whole: the older ones are then the
    # last whole backups there, as they are when the dump's copy fails.
    if [ "$is_clickhouse_copied" = "true" ] && [[ "$days" =~ ^[0-9]{1,5}$ ]] && [ "$((10#$days))" -gt 0 ]; then
        backup_offsite_prune "$listing" "$name" "$((10#$days))"
        backup_offsite_prune_clickhouse "$name" "$((10#$days))"
    fi

    return "$status"
}

# Writes, reads, lists and deletes a test file at BACKUP_OFFSITE_DESTINATION,
# the four things a copy does there (npm run doctor, #12899). Says what it
# did: 0 when all four worked, 1 when one did not, 2 when it could not try.
backup_offsite_test() {
    local probe body read_back listing status=0

    if [ -z "${BACKUP_OFFSITE_DESTINATION:-}" ]; then
        echo "BACKUP_OFFSITE_DESTINATION is empty in config.env: backups stay on this server only."
        return 0
    fi

    if ! command -v docker >/dev/null 2>&1; then
        echo "Docker is not installed here, so copying backups off this server could not be tried."
        return 2
    fi

    if ! backup_offsite_read_destination; then
        return 1
    fi

    probe="oneuptime-offsite-test-$(date -u +%Y%m%dT%H%M%SZ)-$$.txt"
    body="OneUptime wrote this file to check that npm run backup can copy backups here. It is deleted right away; if it is still here, delete it."

    if ! printf '%s\n' "$body" | backup_offsite_rclone -i -- rcat "$(backup_offsite_path_of "$probe")"; then
        echo "npm run backup could not write a test file to $BACKUP_OFFSITE_SHOWN (what rclone said is above)."
        return 1
    fi

    if ! read_back="$(backup_offsite_rclone -- cat "$(backup_offsite_path_of "$probe")" </dev/null)"; then
        echo "npm run backup wrote a test file to $BACKUP_OFFSITE_SHOWN, but could not read it back (what rclone said is above)."
        status=1
    elif [ "$read_back" != "$body" ]; then
        echo "The test file read back from $BACKUP_OFFSITE_SHOWN is not the one written."
        status=1
    elif ! listing="$(backup_offsite_rclone -- lsf --files-only --format=ps --separator=";" "$BACKUP_OFFSITE_TARGET" </dev/null)"; then
        echo "npm run backup could not list $BACKUP_OFFSITE_SHOWN, as it does to check each copy and delete old ones (what rclone said is above)."
        status=1
    elif [ -z "$(backup_offsite_size_in "$listing" "$probe")" ]; then
        echo "The test file was written, but a listing of $BACKUP_OFFSITE_SHOWN does not show it."
        status=1
    fi

    if ! backup_offsite_rclone -- deletefile "$(backup_offsite_path_of "$probe")" </dev/null; then
        echo "npm run backup could not delete its test file at $BACKUP_OFFSITE_SHOWN, as it does to delete copies older than BACKUP_KEEP_DAYS (what rclone said is above). Delete $probe there."
        status=1
    fi

    if [ "$status" -ne 0 ]; then
        return 1
    fi

    if backup_offsite_includes_config && [ -z "${BACKUP_OFFSITE_PASSPHRASE:-}" ]; then
        echo "npm run backup can copy backups to $BACKUP_OFFSITE_SHOWN, but not config.env: BACKUP_OFFSITE_INCLUDE_CONFIG is true, and BACKUP_OFFSITE_PASSPHRASE, the passphrase it is encrypted with, is empty."
        return 1
    fi

    echo "npm run backup wrote, read, listed and deleted a test file at $BACKUP_OFFSITE_SHOWN."
    return 0
}

# Run as a script, from any folder: --test, with config.env's settings, read
# as npm start reads them.
if [ "${BASH_SOURCE[0]}" = "$0" ]; then
    set -euo pipefail
    cd "$(dirname "$0")/../.."

    if [ "${ONEUPTIME_WITH_CONFIG:-}" != "1" ]; then
        ONEUPTIME_WITH_CONFIG=1 exec sh ./Scripts/Install/WithConfig.sh bash ./Scripts/Install/BackupOffsite.sh "$@"
    fi

    # shellcheck source=Scripts/Install/BackupDumps.sh
    . ./Scripts/Install/BackupDumps.sh

    case "${1:-}" in
        --test)
            BACKUP_OFFSITE_STATUS=0
            backup_offsite_test || BACKUP_OFFSITE_STATUS=$?
            exit "$BACKUP_OFFSITE_STATUS"
            ;;
        *)
            echo "Usage: bash Scripts/Install/BackupOffsite.sh --test"
            exit 2
            ;;
    esac
fi
