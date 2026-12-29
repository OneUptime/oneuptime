#!/usr/bin/env bash
#
# Runs, inside an Iron Bank image of OneUptime that the Iron Bank Preflight
# workflow built, what the service needs before it can serve. A library, a
# binary or a module that did not come across from the release, or that Iron
# Bank's base image lacks, then fails here instead of in a DoD installation.
#
#   App      the Rust `oneuptime` binary runs, `oneuptime-healthcheck` is
#            present, every bundled PostgreSQL 16/17/18 `pg_dump` and
#            `pg_restore` links cleanly against PGDG `libpq.so.5` (with
#            `LD_BIND_NOW=1`), and it runs as nonroot (1000). Full boot
#            against datastores is also run by Tests/Ops/AppImageRuntime.test.js.
#   Ingress  nginx loads nginx.conf and its modules (njs links libxml2, which
#            Iron Bank's nginx image does not install). nginx.conf includes
#            conf.d/default.conf, which run.sh renders from a template and the
#            deployment's settings at start, so an empty one stands in for it.
#            And the certificate sidecar, oneuptime-ingress, runs, and bash,
#            envsubst and openssl run: run.sh needs them.
#   Runner   the Rust `oneuptime-runner` binary, kubectl, git, ssh, node, npm
#            and tini run, and it runs as nonroot (1000) in a home it can
#            write to.
#   Probe    the Rust `oneuptime` binary, `oneuptime-healthcheck`, and the
#            network tools (`ping`, `traceroute`, `tcpdump`) run, it runs as
#            nonroot (65532), `oneuptime-network-rights` starts it with the
#            rights to ping and to open port 162, and no program has the
#            setuid or setgid bit.
#
# Usage:
#   bash Scripts/IronBank/smoke_test.sh <App|Ingress|Runner|Probe> <image>

set -euo pipefail

PROJECT="${1:?Usage: smoke_test.sh <App|Ingress|Runner|Probe> <image>}"
IMAGE="${2:?Usage: smoke_test.sh <App|Ingress|Runner|Probe> <image>}"

# Runs one command in the image, from its WORKDIR, as its user.
run() {
	echo "▶ $*"
	docker run --rm --entrypoint "$1" "$IMAGE" "${@:2}"
}

case "$PROJECT" in
App)
	run /usr/local/bin/oneuptime --version
	run sh -c 'test -x /usr/local/bin/oneuptime-healthcheck'
	run sh -c 'set -eu; for major in 16 17 18; do for tool in pg_dump pg_restore; do LD_BIND_NOW=1 "/usr/lib/postgresql/${major}/bin/${tool}" --version; done; done'
	run sh -c 'test "$(id -u)" = 1000 && echo "runs as nonroot (1000)"'
	;;
Ingress)
	run sh -c 'touch /etc/nginx/conf.d/default.conf && nginx -t'
	run oneuptime-ingress host-certificate --check
	run bash -c 'command -v envsubst && openssl version'
	run sh -c 'test -x /etc/nginx/envsubst-on-templates.sh && test -x /usr/src/app/run.sh'
	;;
Runner)
	run /usr/local/bin/oneuptime-runner --version
	run kubectl version --client
	run git --version
	run ssh -V
	run node --version
	run npm --version
	run tini --version
	run sh -c 'test "$(id -u)" = 1000 && test -w ~ && echo "runs as nonroot (1000)"'
	;;
Probe)
	run /usr/local/bin/oneuptime --version
	run sh -c 'test -x /usr/local/bin/oneuptime-healthcheck && ping -V && traceroute --version && tcpdump --version'
	run /usr/local/bin/oneuptime-network-rights sh -c 'ping -c 1 127.0.0.1 && fping 127.0.0.1'
	run sh -c 'getcap /usr/local/bin/oneuptime-network-rights | grep -F cap_net_bind_service,cap_net_raw=p'
	run sh -c 'test -z "$(find / -xdev -type f -perm /6000 2>/dev/null)"'
	run sh -c 'test "$(id -u)" = 65532 && echo "runs as nonroot (65532)"'
	;;
*)
	echo "Unknown Iron Bank project: ${PROJECT}" >&2
	exit 1
	;;
esac

echo "✅ ${IMAGE} (${PROJECT}) passes its smoke test"
