#!/usr/bin/env bash
# Signs in to a real SQL Server the way a monitor set to Windows Integrated Authentication does
# (#14533). It starts a Samba domain controller and a SQL Server that trusts its domain, each in
# a container, and runs the probe's own test on this machine, with the keytab of an account of
# that domain. The same SQL Server then says how it reads the queries that a monitor sends it
# (#18613).
#
# Needs docker, and what builds the probe with Kerberos: libkrb5-dev and libclang-dev.
# .github/workflows/test.probe-sql-server-kerberos.yaml runs it.
#
#   bash Scripts/GHA/test_sql_server_kerberos.sh
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
dc_image="${DC_IMAGE:-mirror.gcr.io/library/debian:bookworm-slim}"
sql_image="${SQL_IMAGE:-mcr.microsoft.com/mssql/server:2022-latest}"
name="ou-sql-server-kerberos-$$"
work="$(mktemp -d)"

cleanup() {
  docker rm --force "$name-sql" "$name-dc" >/dev/null 2>&1 || true
  docker network rm "$name" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

password() {
  echo "Aa1!$(head -c 24 /dev/urandom | base64 | tr -d '/+=')"
}

# Runs a command until it succeeds, for at most the seconds given.
wait_for() {
  local what="$1" seconds="$2"
  shift 2
  for _ in $(seq "$seconds"); do
    if "$@" >"$work/last.log" 2>&1; then
      return 0
    fi
    sleep 1
  done
  echo "$what did not come up in $seconds seconds. It last said:" >&2
  cat "$work/last.log" >&2
  return 1
}

# The port is part of the SQL Server's service principal name, so it is picked first.
port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
sa_password="$(password)"
docker network create "$name" >/dev/null

echo "Starting a domain controller for PROBE.TEST"
docker run --detach --name "$name-dc" --network "$name" --hostname dc.probe.test \
  --publish 127.0.0.1::88/tcp "$dc_image" sleep infinity >/dev/null
docker exec --interactive --env DEBIAN_FRONTEND=noninteractive \
  --env ADMIN_PASSWORD="$(password)" --env SQL_PASSWORD="$(password)" \
  --env PROBE_PASSWORD="$(password)" --env PORT="$port" \
  "$name-dc" sh -eu >"$work/dc.log" 2>&1 <<'EOF' || { cat "$work/dc.log" >&2; exit 1; }
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  krb5-user samba samba-ad-dc samba-ad-provision samba-dsdb-modules samba-vfs-modules winbind
rm -f /etc/samba/smb.conf
# user.NTACL: without it the permissions need a capability the container does not have.
samba-tool domain provision --realm=PROBE.TEST --domain=PROBETEST --server-role=dc \
  --dns-backend=SAMBA_INTERNAL --adminpass="$ADMIN_PASSWORD" \
  --option="acl_xattr:security_acl_name=user.NTACL"
samba-tool user create sqlserver "$SQL_PASSWORD"
samba-tool user create oneuptime-probe "$PROBE_PASSWORD"
samba-tool spn add "MSSQLSvc/localhost:$PORT" sqlserver
mkdir /keytabs
samba-tool domain exportkeytab /keytabs/mssql.keytab --principal=sqlserver
samba-tool domain exportkeytab /keytabs/mssql.keytab --principal="MSSQLSvc/localhost:$PORT"
samba-tool domain exportkeytab /keytabs/probe.keytab --principal=oneuptime-probe
chmod 644 /keytabs/*
EOF
docker exec --detach "$name-dc" samba --foreground --no-process-group
docker cp --quiet "$name-dc:/keytabs/." "$work"
dc_address="$(docker inspect --format "{{(index .NetworkSettings.Networks \"$name\").IPAddress}}" "$name-dc")"
kdc="$(docker port "$name-dc" 88/tcp | head -n 1)"

# Kerberos's configuration: the SQL Server's, and this machine's.
krb5_conf() {
  cat <<EOF
[libdefaults]
  default_realm = PROBE.TEST
  dns_lookup_kdc = false
  dns_lookup_realm = false
  rdns = false
  udp_preference_limit = 1
[realms]
  PROBE.TEST = {
    kdc = $1
  }
[domain_realm]
  .probe.test = PROBE.TEST
  probe.test = PROBE.TEST
EOF
}
krb5_conf dc.probe.test >"$work/sql-krb5.conf"
krb5_conf "$kdc" >"$work/krb5.conf"
cat >"$work/mssql.conf" <<'EOF'
[network]
disablesssd = true
enablekdcfromkrb5conf = true
kerberoskeytabfile = /var/opt/mssql/secrets/mssql.keytab
privilegedadaccount = sqlserver
EOF
chmod 755 "$work"
chmod 644 "$work"/*.conf

echo "Starting a SQL Server that trusts it, on port $port"
# It finds the domain by its short name as a host (PROBETEST).
docker run --detach --name "$name-sql" --network "$name" --hostname sql.probe.test \
  --dns "$dc_address" --dns-search probe.test --add-host "dc.probe.test:$dc_address" \
  --add-host "probe.test:$dc_address" --add-host "probetest:$dc_address" \
  --publish "127.0.0.1:$port:1433" \
  --env ACCEPT_EULA=Y --env MSSQL_PID=Developer --env MSSQL_SA_PASSWORD="$sa_password" \
  --volume "$work/sql-krb5.conf:/etc/krb5.conf:ro" \
  --volume "$work/mssql.conf:/var/opt/mssql/mssql.conf:ro" \
  --volume "$work/mssql.keytab:/var/opt/mssql/secrets/mssql.keytab:ro" \
  "$sql_image" >/dev/null
sql() {
  docker exec --env SQLCMDPASSWORD="$sa_password" "$name-sql" \
    /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -b -Q "$1"
}
wait_for "SQL Server" 180 sql "SELECT 1"
wait_for "The domain's account" 60 sql "CREATE LOGIN [PROBETEST\\oneuptime-probe] FROM WINDOWS"

echo "Signing in as PROBETEST\\oneuptime-probe, and asking how SQL Server reads a query"
cd "$root/rust"
RUSTFLAGS="${RUSTFLAGS:-} --cfg ou_mssql_integrated_auth" \
  KRB5_CONFIG="$work/krb5.conf" \
  KRB5_CLIENT_KTNAME="FILE:$work/probe.keytab" \
  KRB5CCNAME="FILE:$work/ticket" \
  OU_TEST_KERBEROS_SQL_SERVER="localhost:$port" \
  OU_TEST_KERBEROS_LOGIN='PROBETEST\oneuptime-probe' \
  OU_TEST_MSSQL_URL="mssql://sa:$sa_password@127.0.0.1:$port" \
  cargo test --package ou-probe --lib -- \
  windows_authentication_signs_in_as_the_probe_s_domain_account \
  sql_server_answers_one_select_and_nothing_is_written | tee "$work/test.log"
# A test that is not there passes too, as none.
grep -q "2 passed" "$work/test.log"
