#!/bin/sh
#
# Deletes the permissions OneUptime caches in Valkey, as the Enterprise
# restore does once it has switched databases (ee/Server/Backup/BackupCaches.ts):
# each user-<user id> key, a user's global permissions with the projects they
# belong to, and each project-permissions-... key, their permissions in a
# project. Built from the data before a restore, they would keep someone the
# restored data no longer lets in, and lock out someone it puts back, for up
# to a day. Nothing else goes: the job queues, sessions and locks stay, and
# so do the other keys that start with user- (user-last-active-...).
#
# restore.sh runs it in the Valkey container, which has valkey-cli and the
# password (VALKEY_PASSWORD), with the database OneUptime uses (VALKEY_DB) in
# RESTORE_VALKEY_DB:
#
#   docker compose exec -T -e RESTORE_VALKEY_DB=0 valkey sh -s < Scripts/Install/ClearPermissionCaches.sh
#
# It prints how many keys it deleted, and fails when Valkey does not answer.
# A key with anything in it but letters, digits and - _ : . is left to expire:
# OneUptime writes none.

set -e

if [ -n "${VALKEY_PASSWORD:-}" ]; then
    REDISCLI_AUTH="$VALKEY_PASSWORD"
    export REDISCLI_AUTH
fi

database="${RESTORE_VALKEY_DB:-0}"

if [ "$(valkey-cli -n "$database" PING 2>/dev/null)" != "PONG" ]; then
    echo "Valkey did not answer PING." >&2
    exit 1
fi

{
    valkey-cli -n "$database" --scan --pattern 'project-permissions-*' |
        grep -E '^project-permissions-[A-Za-z0-9_:.-]+$' || true
    valkey-cli -n "$database" --scan --pattern 'user-*' |
        grep -E '^user-[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$' || true
} | xargs -r -n 500 valkey-cli -n "$database" UNLINK | awk '{ deleted += $1 } END { print deleted + 0 }'
