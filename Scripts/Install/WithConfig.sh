#!/bin/sh
#
# Runs a command with config.env's settings in its environment:
#
#   sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
#
# `npm start`, `npm run update`, `npm run logs` and the other scripts that
# wrap Docker Compose run through it, and so do backup.sh and restore.sh. It
# needs nothing but a POSIX shell, so the guide's Docker CLI commands use it
# too, on a server without Node.js.
#
# WHY
#
# The scripts used to run `export $(grep -v '^#' config.env | xargs)` first.
# That splits every value at its spaces and lets the shell expand what is
# left: config.example.env's own GLOBAL_PROBE_1_DESCRIPTION="Global probe to
# monitor oneuptime resources" reached the probe as "Global", a value such as
# "EU probe (Frankfurt)" stopped `npm start` with "bad variable name", and a
# value with a * in it became the names of the files in the folder.
#
# HOW A LINE IS READ - as ReplacePlaceholderSecrets.js's readSettings reads
# it, so every step of `npm start` sees the same values:
#
#   - a blank line, or one that starts with # or //, is skipped;
#   - NAME=VALUE sets NAME (an "export " before NAME is allowed too);
#   - the spaces around NAME and VALUE are dropped, then one pair of matching
#     quotes around VALUE, and the spaces just inside them;
#   - nothing else in VALUE changes: its spaces, quotes, #, $, * and \ stay as
#     written, and nothing is expanded;
#   - a line whose NAME is not a name a shell can export is skipped, with a
#     warning, rather than stopping the command;
#   - when a NAME is set twice, the last line wins.
#
# config.env's values replace the environment's, as the export did: a shell
# such as zsh sets a HOST of its own, and config.env's is the one meant.
#
# ONEUPTIME_CONFIG_FILE names another file; config.env in the current folder
# is the default. Without the file, the command runs with the environment as
# it is.
#
# config.env holds every password and key, so npm start makes it readable by
# its owner alone (Scripts/Install/ConfigFileAccess.js). Run by another user,
# this says whose it is and stops, rather than run the command without it.
#
# THE FILES COMPOSE READS (#12841, #12848)
#
# ONEUPTIME_COMPOSE_OVERLAY=low-ram adds docker-compose.low-ram.yml, the
# low-RAM profile npm start and the installer offer a server with less than
# 8 GB: just after the first docker-compose.yml COMPOSE_FILE names, so the
# files after it keep their word over it, or after docker-compose.yml alone
# when COMPOSE_FILE is unset. none, or nothing, adds none; another value is
# said on stderr.
#
# Compose reads docker-compose.override.yml by itself only while COMPOSE_FILE
# is unset. When COMPOSE_FILE names files, as it does for the overlays, and
# none of Compose's override names, the override Compose would have read -
# the first of compose.override.yml, compose.override.yaml,
# docker-compose.override.yml and docker-compose.override.yaml here - goes
# last, so it keeps the last word. A `docker compose` command says so on
# stderr when it is config.env's or the environment's COMPOSE_FILE that
# leaves the override out. An empty COMPOSE_FILE names no file, and Compose
# refuses it, so it is read as unset. Scripts/Install/ComposeFiles.js does
# the same for the scripts that run Compose themselves, and
# Tests/Ops/ComposeFiles.test.js holds the two to each other.
#
# THE .env `oneuptime init` MAKES (#14015)
#
# `oneuptime init` makes .env a link to config.env, so that a plain
# `docker compose` in the folder reads the install's settings. Compose then
# reads config.env as its .env on every command, this loader's too, and it
# refuses some lines this loader takes - a // note, KEY='it''s', a quote left
# open, a${b or ${A:?} - with "failed to read .env: line N", which stopped every
# command. The loader has exported every setting already, so while .env is a
# link to the file it read, it tells Compose not to read .env
# (COMPOSE_DISABLE_ENV_FILE=true). A .env of the folder's own is left to
# Compose.
#
# No line costs a process: every step is the shell's own parameter expansion,
# so a config.env of hundreds of settings is read in a moment.

set -e

if [ "$#" -eq 0 ]; then
    echo "Usage: sh Scripts/Install/WithConfig.sh <command> [arguments...]" >&2
    exit 64
fi

_wc_file="${ONEUPTIME_CONFIG_FILE:-./config.env}"

# Sets `_wc_trimmed` to $1 without the whitespace at its ends.
trim() {
    _wc_trimmed="$1"
    _wc_trimmed="${_wc_trimmed#"${_wc_trimmed%%[![:space:]]*}"}"
    _wc_trimmed="${_wc_trimmed%"${_wc_trimmed##*[![:space:]]}"}"
}

if [ -f "$_wc_file" ] && [ ! -r "$_wc_file" ]; then
    # `ls -l`'s third field is the owner, on every system this runs on.
    _wc_owner="$(ls -ld "$_wc_file" 2>/dev/null | { read -r _wc_x _wc_x _wc_who _wc_x; echo "$_wc_who"; })"
    _wc_user="$(id -un 2>/dev/null || echo you)"
    if [ "$_wc_owner" = "$_wc_user" ]; then
        echo "$_wc_file is here, but its mode lets nobody read it. Run chmod 600 $_wc_file: then only you can." >&2
    else
        echo "$_wc_file is here, but $_wc_user cannot read it: it belongs to ${_wc_owner:-another user}, and holds OneUptime's passwords and keys, so only its owner reads it. Run this as ${_wc_owner:-its owner}, or make it yours: sudo chown $_wc_user $_wc_file" >&2
    fi
    exit 1
fi

if [ -f "$_wc_file" ]; then
    _wc_cr="$(printf '\r')"
    _wc_number=0

    while IFS= read -r _wc_line || [ -n "$_wc_line" ]; do
        _wc_number=$((_wc_number + 1))

        # A file saved with Windows line endings.
        _wc_line="${_wc_line%"$_wc_cr"}"
        trim "$_wc_line"
        _wc_line="$_wc_trimmed"

        case "$_wc_line" in
            "" | "#"* | "//"*)
                continue
                ;;
        esac

        case "$_wc_line" in
            "export "* | "export	"*)
                trim "${_wc_line#export}"
                _wc_line="$_wc_trimmed"
                ;;
        esac

        case "$_wc_line" in
            *=*) ;;
            *)
                continue
                ;;
        esac

        trim "${_wc_line%%=*}"
        _wc_name="$_wc_trimmed"
        trim "${_wc_line#*=}"
        _wc_value="$_wc_trimmed"

        case "$_wc_name" in
            "" | [0-9]* | *[!A-Za-z0-9_]*)
                echo "$_wc_file line $_wc_number: \"$_wc_name\" is not a setting name, so the line was skipped." >&2
                continue
                ;;
        esac

        # One pair of matching quotes around the value, and the spaces inside them.
        if [ "${#_wc_value}" -ge 2 ]; then
            case "$_wc_value" in
                \"*\" | \'*\')
                    _wc_value="${_wc_value#?}"
                    trim "${_wc_value%?}"
                    _wc_value="$_wc_trimmed"
                    ;;
            esac
        fi

        export "$_wc_name=$_wc_value"
    done < "$_wc_file"
fi

_wc_separator="${COMPOSE_PATH_SEPARATOR:-:}"
_wc_overrides="compose.override.yml compose.override.yaml docker-compose.override.yml docker-compose.override.yaml"

# Whether COMPOSE_FILE names a file called $1, in any folder.
names_file() {
    _wc_rest="$COMPOSE_FILE$_wc_separator"
    while [ -n "$_wc_rest" ]; do
        trim "${_wc_rest%%"$_wc_separator"*}"
        _wc_rest="${_wc_rest#*"$_wc_separator"}"
        _wc_trimmed="${_wc_trimmed##*/}"
        if [ "${_wc_trimmed##*\\}" = "$1" ]; then
            return 0
        fi
    done
    return 1
}

# Puts the file $1 last in COMPOSE_FILE.
add_last() {
    case "$COMPOSE_FILE" in
        *"$_wc_separator") export COMPOSE_FILE="$COMPOSE_FILE$1" ;;
        *) export COMPOSE_FILE="$COMPOSE_FILE$_wc_separator$1" ;;
    esac
}

# Puts the file $1 in COMPOSE_FILE just after the first docker-compose.yml it
# names, in any folder, or else last.
add_after_base() {
    _wc_rest="$COMPOSE_FILE$_wc_separator"
    _wc_files=""
    _wc_added=""
    while [ -n "$_wc_rest" ]; do
        _wc_entry="${_wc_rest%%"$_wc_separator"*}"
        _wc_rest="${_wc_rest#*"$_wc_separator"}"
        _wc_files="$_wc_files$_wc_entry$_wc_separator"
        trim "$_wc_entry"
        _wc_trimmed="${_wc_trimmed##*/}"
        if [ -z "$_wc_added" ] && [ "${_wc_trimmed##*\\}" = "docker-compose.yml" ]; then
            _wc_files="$_wc_files$1$_wc_separator"
            _wc_added="yes"
        fi
    done
    if [ -n "$_wc_added" ]; then
        export COMPOSE_FILE="${_wc_files%"$_wc_separator"}"
    else
        add_last "$1"
    fi
}

# Whether the command is one Compose reads COMPOSE_FILE for: docker compose
# with no -f before its command, or a script that is given one (StartBeside.sh).
reads_compose_file() {
    if [ "${1:-}" = "sh" ] && [ "$#" -gt 2 ]; then
        shift 2
    fi
    if [ "${1:-}" != "docker" ] || [ "${2:-}" != "compose" ]; then
        return 1
    fi
    case "${3:-}" in
        "" | -*) return 1 ;;
    esac
}

if [ -n "${COMPOSE_FILE+set}" ]; then
    trim "$COMPOSE_FILE"
    if [ -z "$_wc_trimmed" ]; then
        unset COMPOSE_FILE
    fi
fi

# The COMPOSE_FILE config.env or the environment gives.
_wc_given="${COMPOSE_FILE:-}"

trim "${ONEUPTIME_COMPOSE_OVERLAY:-}"
case "$_wc_trimmed" in
    "" | none) ;;
    low-ram)
        if [ -z "${COMPOSE_FILE:-}" ]; then
            export COMPOSE_FILE="docker-compose.yml${_wc_separator}docker-compose.low-ram.yml"
        elif ! names_file "docker-compose.low-ram.yml"; then
            add_after_base "docker-compose.low-ram.yml"
        fi
        ;;
    *)
        if reads_compose_file "$@"; then
            echo "ONEUPTIME_COMPOSE_OVERLAY=$_wc_trimmed names no overlay, so Compose runs without one: set it to low-ram, or to none." >&2
        fi
        ;;
esac

if [ -n "${COMPOSE_FILE:-}" ]; then
    _wc_named=""
    for _wc_override in $_wc_overrides; do
        if names_file "$_wc_override"; then
            _wc_named="$_wc_override"
        fi
    done

    if [ -z "$_wc_named" ]; then
        for _wc_override in $_wc_overrides; do
            if [ -f "$_wc_override" ]; then
                add_last "$_wc_override"
                # Said where it is COMPOSE_FILE's own list that leaves it out.
                if [ -n "$_wc_given" ] && reads_compose_file "$@"; then
                    echo "$_wc_override is read too, after the files COMPOSE_FILE names." >&2
                fi
                break
            fi
        done
    fi
fi

# The link `oneuptime init` makes: every setting is in the environment now.
if [ -f "$_wc_file" ] && [ -L .env ] && [ .env -ef "$_wc_file" ]; then
    export COMPOSE_DISABLE_ENV_FILE=true
fi

exec "$@"
