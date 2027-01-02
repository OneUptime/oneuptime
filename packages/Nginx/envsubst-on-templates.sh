#!/bin/sh

set -e

ME=$(basename $0)

PRIMARY_DOMAIN_LOWER=""
if [ -n "${PRIMARY_DOMAIN}" ]; then
  PRIMARY_DOMAIN_LOWER=$(printf '%s' "${PRIMARY_DOMAIN}" | tr '[:upper:]' '[:lower:]')
fi

SERVER_CERT_DIRECTORY="/etc/nginx/certs/ServerCerts"
SERVER_CERT_PATH=""
SERVER_CERT_KEY_PATH=""

if [ -n "${PRIMARY_DOMAIN_LOWER}" ]; then
  SERVER_CERT_PATH="${SERVER_CERT_DIRECTORY}/${PRIMARY_DOMAIN_LOWER}.crt"
  SERVER_CERT_KEY_PATH="${SERVER_CERT_DIRECTORY}/${PRIMARY_DOMAIN_LOWER}.key"
fi

ensure_placeholder_certificate() {
  cert_path="$1"
  key_path="$2"
  domain="$3"

  if [ -z "$cert_path" ] || [ -z "$key_path" ] || [ -z "$domain" ]; then
    return 1
  fi

  if [ -f "$cert_path" ] && [ -f "$key_path" ]; then
    return 0
  fi

  if ! command -v openssl >/dev/null 2>&1; then
    echo "$ME: ERROR: openssl not available; cannot generate placeholder certificate for '$domain'."
    return 1
  fi

  echo "$ME: Generating temporary self-signed certificate for '$domain' ${PLACEHOLDER_REASON}."

  tmp_dir=$(mktemp -d)
  if [ ! -d "$tmp_dir" ]; then
    echo "$ME: ERROR: unable to create temporary directory for placeholder certificate generation."
    return 1
  fi

  mkdir -p "$(dirname "$cert_path")"

  if ! openssl req -x509 -newkey rsa:2048 -nodes \
    -subj "/C=US/ST=CA/L=San Francisco/O=OneUptime/OU=Ingress/CN=${domain}" \
    -keyout "${tmp_dir}/placeholder.key" \
    -out "${tmp_dir}/placeholder.crt" \
    -days 3 >/dev/null 2>&1; then
      echo "$ME: ERROR: failed to generate placeholder certificate for '$domain'."
      rm -rf "$tmp_dir"
      return 1
  fi

  mv "${tmp_dir}/placeholder.crt" "$cert_path"
  mv "${tmp_dir}/placeholder.key" "$key_path"
  chmod 600 "$cert_path" "$key_path"
  rm -rf "$tmp_dir"

  return 0
}

# Listening on IPv6 as well as IPv4.
#
# The address the app counts a visitor by is the one this ingress accepts the
# connection from, so a visitor who comes over IPv6 has to reach it over IPv6.
# Where the ingress's network has IPv6 (Docker Compose with IPv6 turned on in
# docker-compose.override.yml, a dual-stack Kubernetes cluster), Docker and
# Kubernetes hand such a connection to the ingress over IPv6, with the
# visitor's own address, and only an ingress listening there accepts it. So
# unless NGINX_LISTEN_ADDRESS names the one address to listen on, every
# listen on 7849 and 7850 has an IPv6 twin on [::] (IPv6 only, next to the
# IPv4 one) whenever this kernel has IPv6 at all. On a network without IPv6
# the twin has nothing but ::1 to listen on, and nothing changes.
#
# A kernel without IPv6 (booted with ipv6.disable=1) has no
# /proc/net/if_inet6, and nginx could not open an IPv6 socket there: no twin.
NGINX_IPV6_SUPPORT_FILE="${NGINX_IPV6_SUPPORT_FILE:-/proc/net/if_inet6}"

if [ -z "${NGINX_LISTEN_ADDRESS}" ] && [ -f "${NGINX_IPV6_SUPPORT_FILE}" ]; then
  export NGINX_IPV6_LISTEN_DEFAULT_DIRECTIVE="    listen [::]:7849 default_server;"
  export NGINX_IPV6_LISTEN_SSL_DEFAULT_DIRECTIVE="    listen [::]:7850 ssl default_server;"
  export NGINX_IPV6_LISTEN_DIRECTIVE="    listen [::]:7849;"
  NGINX_IPV6_LISTEN_SSL_DIRECTIVE="    listen [::]:7850 ssl;"
  # OTLP over gRPC without TLS (#12977), where NGINX_OTLP_GRPC keeps its server.
  export NGINX_IPV6_LISTEN_OTLP_GRPC_DIRECTIVE="    listen [::]:4317 default_server;"
else
  export NGINX_IPV6_LISTEN_DEFAULT_DIRECTIVE=""
  export NGINX_IPV6_LISTEN_SSL_DEFAULT_DIRECTIVE=""
  export NGINX_IPV6_LISTEN_DIRECTIVE=""
  NGINX_IPV6_LISTEN_SSL_DIRECTIVE=""
  export NGINX_IPV6_LISTEN_OTLP_GRPC_DIRECTIVE=""
fi

# THE PROXY PROTOCOL (#12980)
#
# A load balancer that ends each connection itself (DigitalOcean's,
# Hetzner's, Linode's, an AWS Classic Load Balancer, HAProxy) hands the
# ingress every visitor from its own address. Most can send the PROXY
# protocol, which names the visitor at the start of each connection. With
# NGINX_PROXY_PROTOCOL "true", the ports people reach the ingress on - 7849,
# 7850 and the OTLP over gRPC port, 4317 - take only connections that open
# with it, and nginx drops any other: proxy_protocol joins
# NGINX_LISTEN_OPTIONS, which the template writes on each port's
# default_server listen (nginx takes it once per address and port), and the
# IPv6 twins of those listens. For a connection from
# NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES - IP addresses and CIDR ranges,
# separated by commas or spaces: the load balancer's - the visitor it names
# becomes the connection's address ($remote_addr, and so X-Forwarded-For and
# the edge rate limit's key); a connection from anywhere else keeps its own.
# The primary server takes this server's own requests on 7848 without it
# (the bundled probes, npm start's check, npm run doctor); Kubernetes'
# probes ask the sidecar on 7851, which is not nginx's. Anything but "true"
# leaves the rendered configuration as it is without the setting.

# Whether $1 is an IP address or a CIDR range, as set_real_ip_from takes
# it: four numbers from 0 to 255 separated by dots, or eight groups of up to
# four hex digits separated by colons (fewer around one "::"), either with a
# prefix length of up to 32 or 128 after a slash. npm start reads the
# setting the same way (Scripts/Install/ProxyProtocolCheck.js), and stops on
# an entry that is neither.
is_address_or_range() {
  local entry="$1"
  local address="${1%%/*}"
  local prefix=""
  local maximum=32
  local separators octet

  case "${entry}" in
    */*/*) return 1 ;;
    */*)
      prefix="${entry#*/}"
      case "${prefix}" in
        "" | *[!0-9]*) return 1 ;;
      esac
      ;;
  esac

  case "${address}" in
    *:*)
      maximum=128
      case "${address}" in
        *[!0-9A-Fa-f:]* | *:::* | *::*::* | :[!:]* | *[!:]:) return 1 ;;
        *[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]*) return 1 ;;
      esac
      # Eight groups have seven colons; "::" stands for one group or more,
      # and at either end it brings a colon of its own.
      separators=$(printf '%s' "${address}" | tr -cd ':')
      case "${address}" in
        ::* | *::) [ "${#separators}" -le 8 ] || return 1 ;;
        *::*) [ "${#separators}" -le 7 ] || return 1 ;;
        *) [ "${#separators}" -eq 7 ] || return 1 ;;
      esac
      ;;
    *)
      case "${address}" in
        "" | *[!0-9.]* | .* | *. | *..*) return 1 ;;
      esac
      separators=$(printf '%s' "${address}" | tr -cd '.')
      [ "${#separators}" -eq 3 ] || return 1
      for octet in $(printf '%s' "${address}" | tr '.' ' '); do
        if [ "${#octet}" -gt 3 ] || [ "${octet}" -gt 255 ]; then
          return 1
        fi
      done
      ;;
  esac

  if [ -n "${prefix}" ]; then
    if [ "${#prefix}" -gt 3 ] || [ "${prefix}" -gt "${maximum}" ]; then
      return 1
    fi
  fi

  return 0
}

NGINX_PROXY_PROTOCOL_TRUSTED_DIRECTIVES=""

if [ "${NGINX_PROXY_PROTOCOL}" = "true" ]; then
  # No file name expansion of what the setting holds.
  set -f
  for trusted_address in $(printf '%s' "${NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES}" | tr ',' ' '); do
    if is_address_or_range "${trusted_address}"; then
      NGINX_PROXY_PROTOCOL_TRUSTED_DIRECTIVES="${NGINX_PROXY_PROTOCOL_TRUSTED_DIRECTIVES}set_real_ip_from ${trusted_address}; "
    else
      echo "$ME: WARNING: NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES names \"${trusted_address}\", which is no IP address or CIDR range, so it is left out." >&2
    fi
  done
  set +f

  if [ -z "${NGINX_PROXY_PROTOCOL_TRUSTED_DIRECTIVES}" ]; then
    echo "$ME: WARNING: NGINX_PROXY_PROTOCOL is true, but NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES names no address to take visitors' addresses from, so every visitor keeps the load balancer's." >&2
  fi

  export NGINX_LISTEN_OPTIONS="${NGINX_LISTEN_OPTIONS:+${NGINX_LISTEN_OPTIONS} }proxy_protocol"

  if [ -n "${NGINX_IPV6_LISTEN_DEFAULT_DIRECTIVE}" ]; then
    export NGINX_IPV6_LISTEN_DEFAULT_DIRECTIVE="${NGINX_IPV6_LISTEN_DEFAULT_DIRECTIVE%;} proxy_protocol;"
    export NGINX_IPV6_LISTEN_SSL_DEFAULT_DIRECTIVE="${NGINX_IPV6_LISTEN_SSL_DEFAULT_DIRECTIVE%;} proxy_protocol;"
    export NGINX_IPV6_LISTEN_OTLP_GRPC_DIRECTIVE="${NGINX_IPV6_LISTEN_OTLP_GRPC_DIRECTIVE%;} proxy_protocol;"
  fi
fi

# One line: set_real_ip_from for each trusted address.
export NGINX_PROXY_PROTOCOL_TRUSTED_DIRECTIVES="${NGINX_PROXY_PROTOCOL_TRUSTED_DIRECTIVES% }"

# Prepare conditional SSL directives for templates that need them.
#
# NGINX_LISTEN_OPTIONS are options of the listening socket, which nginx takes
# once for each address and port: the template writes them on the
# default_server listen of 7849, of 7850 and of the OTLP over gRPC port, 4317
# (#12977), so the primary's own listen on 7850 below carries none.
#
# HOST's TLS server serves ServerCerts/<HOST's name>.crt and .key: the
# certificate Let's Encrypt issues with PROVISION_SSL, or your own with
# SSL_CERTIFICATE_FILE (HostCertificate.js, #12971), which run.sh and the
# certificate sidecar copy there. Until one is there, a temporary self-signed
# certificate is.
OWN_CERTIFICATE_FILE=$(printf '%s' "${SSL_CERTIFICATE_FILE:-}" | tr -d '[:space:]')
if [ -n "${OWN_CERTIFICATE_FILE}" ]; then
  PLACEHOLDER_REASON="until your own certificate (SSL_CERTIFICATE_FILE) can be served: the ingress's log says why it cannot"
else
  PLACEHOLDER_REASON="while awaiting ACME provisioning"
fi
if [ -n "${PROVISION_SSL}" ] || [ -n "${OWN_CERTIFICATE_FILE}" ]; then
  if [ -n "${SERVER_CERT_PATH}" ] && [ -n "${SERVER_CERT_KEY_PATH}" ]; then
    if ensure_placeholder_certificate "${SERVER_CERT_PATH}" "${SERVER_CERT_KEY_PATH}" "${PRIMARY_DOMAIN_LOWER}"; then
      export PROVISION_SSL_LISTEN_DIRECTIVE="    listen ${NGINX_LISTEN_ADDRESS}7850 ssl;"
      export PROVISION_SSL_IPV6_LISTEN_DIRECTIVE="${NGINX_IPV6_LISTEN_SSL_DIRECTIVE}"
      export PROVISION_SSL_CERTIFICATE_DIRECTIVE="    ssl_certificate ${SERVER_CERT_PATH};"
      export PROVISION_SSL_CERTIFICATE_KEY_DIRECTIVE="    ssl_certificate_key ${SERVER_CERT_KEY_PATH};"
    else
      echo "$ME: WARNING: failed to ensure placeholder certificate for '${PRIMARY_DOMAIN_LOWER}'. HTTPS directives disabled to keep nginx healthy."
      export PROVISION_SSL_LISTEN_DIRECTIVE=""
      export PROVISION_SSL_IPV6_LISTEN_DIRECTIVE=""
      export PROVISION_SSL_CERTIFICATE_DIRECTIVE=""
      export PROVISION_SSL_CERTIFICATE_KEY_DIRECTIVE=""
    fi
  else
    echo "$ME: WARNING: PRIMARY_DOMAIN not set; cannot enable HTTPS provisioning."
    export PROVISION_SSL_LISTEN_DIRECTIVE=""
    export PROVISION_SSL_IPV6_LISTEN_DIRECTIVE=""
    export PROVISION_SSL_CERTIFICATE_DIRECTIVE=""
    export PROVISION_SSL_CERTIFICATE_KEY_DIRECTIVE=""
  fi
else
  export PROVISION_SSL_LISTEN_DIRECTIVE=""
  export PROVISION_SSL_IPV6_LISTEN_DIRECTIVE=""
  export PROVISION_SSL_CERTIFICATE_DIRECTIVE=""
  export PROVISION_SSL_CERTIFICATE_KEY_DIRECTIVE=""
fi

auto_envsubst() {

  echo "$ME: Running auto_envsubst"

  local template_dir="${NGINX_ENVSUBST_TEMPLATE_DIR:-/etc/nginx/templates}"
  local suffix="${NGINX_ENVSUBST_TEMPLATE_SUFFIX:-.template}"
  local output_dir="${NGINX_ENVSUBST_OUTPUT_DIR:-/etc/nginx/conf.d}"

  local template defined_envs relative_path output_path subdir
  defined_envs=$(printf '${%s} ' $(env | cut -d= -f1))
  [ -d "$template_dir" ] || return 0
  if [ ! -w "$output_dir" ]; then
    echo "$ME: ERROR: $template_dir exists, but $output_dir is not writable"
    return 0
  fi
  find "$template_dir" -follow -type f -name "*$suffix" -print | while read -r template; do
    relative_path="${template#$template_dir/}"
    output_path="$output_dir/${relative_path%$suffix}"
    subdir=$(dirname "$relative_path")
    # create a subdirectory where the template file exists
    mkdir -p "$output_dir/$subdir"

    # Make a temp copy to allow conditional line removal
    tmpfile=$(mktemp)
    cp "$template" "$tmpfile"

    # If hash tuning envs are not set, remove their lines from the template
    if [ -z "${SERVER_NAMES_HASH_BUCKET_SIZE}" ]; then
      sed -i '/^[[:space:]]*server_names_hash_bucket_size[[:space:]]/d' "$tmpfile"
    fi
    if [ -z "${SERVER_NAMES_HASH_MAX_SIZE}" ]; then
      sed -i '/^[[:space:]]*server_names_hash_max_size[[:space:]]/d' "$tmpfile"
    fi

    # Upstream keepalive is off (Docker Compose and the Helm chart turn it on
    # unless told otherwise): strip the upstream{} pool blocks so nginx uses
    # the resolver + per-request $backend_app path.
    if [ "${NGINX_UPSTREAM_KEEPALIVE}" != "true" ]; then
      sed -i '/# BEGIN upstream-keepalive/,/# END upstream-keepalive/d' "$tmpfile"
    fi

    # Edge proxy_cache micro-cache for public status-page GET routes. Kept only
    # for "true", which Docker Compose and the Helm chart pass unless told
    # otherwise (#12394).
    if [ "${NGINX_STATUS_PAGE_PROXY_CACHE}" != "true" ]; then
      sed -i '/# BEGIN status-page-proxy-cache/,/# END status-page-proxy-cache/d' "$tmpfile"
    fi

    # Opt-in edge rate limiting for public status-page/dashboard traffic.
    if [ "${NGINX_EDGE_RATE_LIMIT}" != "true" ]; then
      sed -i '/# BEGIN edge-rate-limit/,/# END edge-rate-limit/d' "$tmpfile"
    fi

    # OTLP over gRPC without TLS, on 4317 (#12977). Kept only for "true",
    # which Docker Compose passes while ONEUPTIME_OTLP_GRPC_PORT publishes a
    # port, and the Helm chart while nginx.ports.otlpGrpc names one.
    if [ "${NGINX_OTLP_GRPC}" != "true" ]; then
      sed -i '/# BEGIN otlp-grpc/,/# END otlp-grpc/d' "$tmpfile"
    fi

    # The PROXY protocol (#12980): the local port and the visitor's address
    # are kept only for "true", the address only with one to trust.
    if [ "${NGINX_PROXY_PROTOCOL}" != "true" ]; then
      sed -i '/# BEGIN proxy-protocol-/,/# END proxy-protocol-/d' "$tmpfile"
    elif [ -z "${NGINX_PROXY_PROTOCOL_TRUSTED_DIRECTIVES}" ]; then
      sed -i '/# BEGIN proxy-protocol-realip/,/# END proxy-protocol-realip/d' "$tmpfile"
    fi

    # Custom-domain HTTP isolation and primary localhost/ingress alias guard
    # (#14866): active whenever HOST names a real host (HOST_SERVER_NAME is
    # non-empty). Stripped when HOST is localhost, ingress, or unset so stock
    # self-hosted installs reached via localhost or a LAN IP keep working
    # unchanged. HTTPS custom domains (7850, StatusPageCerts) always isolate
    # control-plane routes regardless of HOST.
    if [ -z "${HOST_SERVER_NAME}" ]; then
      sed -i '/# BEGIN primary-internal-host-guard/,/# END primary-internal-host-guard/d' "$tmpfile"
      sed -i '/# BEGIN custom-domain-http-guard/,/# END custom-domain-http-guard/d' "$tmpfile"
    fi

    # HOST only through a trusted edge: kept only for "true" (below).
    if [ "${NGINX_TRUSTED_EDGE_ONLY}" != "true" ]; then
      sed -i '/# BEGIN trusted-edge-only/,/# END trusted-edge-only/d' "$tmpfile"
    fi

    echo "$ME: Running envsubst on $template to $output_path"
    envsubst "$defined_envs" < "$tmpfile" > "$output_path"
    rm -f "$tmpfile"
  done
}

# The primary server block's name: HOST without its port.
#
# nginx compares a server name with the Host a request names minus its port,
# so a name that keeps HOST's port never matches. HOST keeps one when people
# reach OneUptime on it (HOST=oneuptime.example.com:8080): the app builds its
# links with the port and drops it when it tells its own address from a status
# page's. Named by HOST itself, the primary server answered none of the
# requests people sent to HOST: they fell to the status-page default_server,
# which does not route /identity, and signing up or in answered
# "Page not found - /identity/signup".
#
# The port follows the one ":" of a name or an IPv4 address. An IPv6 address
# with a port is written in brackets ("[2001:db8::1]:8080"), and nginx keeps
# them when it reads such a Host: the server is named "[2001:db8::1]". Cut at
# its first ":" it was named "[2001", which no request names (#7889). An IPv6
# address without brackets has no port: all its colons are its own. The rule
# of run.sh's PRIMARY_DOMAIN, and of the app's (HostAddressUtil.stripPort in
# Common).
#
# Such a HOST never works (#8022): a browser names the address in brackets,
# which this server name never matches, and nginx answers 400 to a Host
# without them. npm start and the Helm chart refuse it before anything starts;
# a HOST that came another way (Compose run by hand, a deployment of one's
# own) is said here, in the ingress's log, and nginx starts as it did.
case "${HOST}" in
  \[*\]*) export HOST_WITHOUT_PORT="${HOST%%]*}]" ;;
  *:*:*)
    export HOST_WITHOUT_PORT="${HOST}"
    echo "$ME: WARNING: HOST is ${HOST}, an IPv6 address without brackets, so no browser can open OneUptime at it. Set HOST=[${HOST}], with any port after the brackets, such as [2001:db8::1]:8080."
    ;;
  *) export HOST_WITHOUT_PORT="${HOST%:*}" ;;
esac

# HOST's place in the primary server's name, after localhost and ingress
# (`server_name localhost ingress ${HOST_SERVER_NAME};` in the template):
# HOST without its port, or nothing when that is localhost or ingress, which
# the name lists already.
#
# A server name listed twice for one address and port draws a warning from
# nginx, once for each: under the default HOST=localhost the name read
# "localhost ingress localhost", and every start logged
# 'conflicting server name "localhost" on 0.0.0.0:7849, ignored' for 7849
# and 7850, IPv4 and IPv6: four warnings in every install's log, where a real
# problem was easy to miss (#8023). nginx ignored the second "localhost", so
# leaving it out changes nothing nginx routes. nginx reads server names in
# lower case, so "LOCALHOST" is "localhost" too.
HOST_WITHOUT_PORT_LOWER=$(printf '%s' "${HOST_WITHOUT_PORT}" | tr '[:upper:]' '[:lower:]')
case "${HOST_WITHOUT_PORT_LOWER}" in
  localhost | ingress) export HOST_SERVER_NAME="" ;;
  *) export HOST_SERVER_NAME="${HOST_WITHOUT_PORT}" ;;
esac

# HOST ONLY THROUGH A TRUSTED EDGE
#
# A CDN such as Cloudflare in front of HOST guards it only while nobody can
# go around it. The ingress's own address takes every connection, as status
# pages and dashboards on custom domains point there directly, so a client
# that connects to it and names HOST skips the CDN. With
# NGINX_TRUSTED_EDGE_ONLY "true", the primary server - HOST, localhost and
# ingress - answers 403 to a connection from anywhere but
# NGINX_TRUSTED_EDGE_ADDRESSES (IP addresses and CIDR ranges, separated by
# commas or spaces: the CDN's) and the private networks of this host and the
# cluster, which the template's geo lists. The servers of custom domains and
# the OTLP over gRPC port take every connection as before. Anything but
# "true" leaves the rendered configuration as it is without the setting.
#
# The template decides by the address each connection reached the ingress
# from, so the ingress has to see it: under Kubernetes' default
# externalTrafficPolicy, Cluster, every visitor arrives from a node's
# private address, and is let in.
NGINX_TRUSTED_EDGE_GEO_ENTRIES=""

if [ "${NGINX_TRUSTED_EDGE_ONLY}" = "true" ]; then
  # No file name expansion of what the setting holds.
  set -f
  trusted_edge_seen=" "
  trusted_edge_count=0
  for edge_address in $(printf '%s' "${NGINX_TRUSTED_EDGE_ADDRESSES}" | tr ',' ' '); do
    if ! is_address_or_range "${edge_address}"; then
      echo "$ME: WARNING: NGINX_TRUSTED_EDGE_ADDRESSES names \"${edge_address}\", which is no IP address or CIDR range, so it is left out." >&2
      continue
    fi

    # Each once: nginx warns of a network a geo lists twice.
    case "${trusted_edge_seen}" in
      *" ${edge_address} "*) continue ;;
    esac
    trusted_edge_seen="${trusted_edge_seen}${edge_address} "
    trusted_edge_count=$((trusted_edge_count + 1))

    NGINX_TRUSTED_EDGE_GEO_ENTRIES="${NGINX_TRUSTED_EDGE_GEO_ENTRIES}    ${edge_address} 1;
"
  done
  set +f

  if [ "${trusted_edge_count}" -eq 0 ]; then
    echo "$ME: WARNING: NGINX_TRUSTED_EDGE_ONLY is true, but NGINX_TRUSTED_EDGE_ADDRESSES names no address or range, so ${HOST_WITHOUT_PORT:-HOST} answers only this host, the cluster and its private networks: everyone else gets 403." >&2
  else
    echo "$ME: ${HOST_WITHOUT_PORT:-HOST} answers 403 to a connection from anywhere but the ${trusted_edge_count} addresses and ranges of NGINX_TRUSTED_EDGE_ADDRESSES and the private networks of this host and the cluster (NGINX_TRUSTED_EDGE_ONLY). Status pages and dashboards on custom domains take every connection."
  fi

  # Behind a load balancer that sends the PROXY protocol, every connection
  # comes from the load balancer, a private address, unless nginx takes the
  # visitor's from the protocol (#12980).
  if [ "${NGINX_PROXY_PROTOCOL}" = "true" ] && [ -z "${NGINX_PROXY_PROTOCOL_TRUSTED_DIRECTIVES}" ]; then
    echo "$ME: WARNING: NGINX_TRUSTED_EDGE_ONLY is true and the PROXY protocol is on, but NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES names no address, so every connection is the load balancer's, which ${HOST_WITHOUT_PORT:-HOST} lets in. Set NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES to the load balancer's addresses." >&2
  fi

  # HOST localhost or ingress: the primary server answers those two names
  # alone, which no CDN proxies, and people reach OneUptime at the default
  # server, which the setting leaves as it is.
  if [ -z "${HOST_SERVER_NAME}" ]; then
    echo "$ME: WARNING: NGINX_TRUSTED_EDGE_ONLY is true, but HOST is \"${HOST}\", which no CDN proxies, so it guards nothing. Set HOST to the name your CDN serves OneUptime at." >&2
  fi
fi

# The trusted edge's lines of the template's geo, one for each address.
export NGINX_TRUSTED_EDGE_GEO_ENTRIES="${NGINX_TRUSTED_EDGE_GEO_ENTRIES%?}"

# Dedicated ingest tier defaults to the app backend when unset so Docker
# Compose and single-tier Helm behave identically to a single upstream.
export SERVER_INGEST_HOSTNAME="${SERVER_INGEST_HOSTNAME:-${SERVER_APP_HOSTNAME}}"
export INGEST_PORT="${INGEST_PORT:-${APP_PORT}}"

# The app's pods, each by its own address (#12595): the Helm chart's
# <release>-app-headless Service, by which the backend_app_realtime pool keeps
# a page's long-polling requests on one pod. Unset, the app's own address:
# Docker Compose runs one app.
export SERVER_APP_REALTIME_HOSTNAME="${SERVER_APP_REALTIME_HOSTNAME:-${SERVER_APP_HOSTNAME}}"

# Upstream connection pooling (keepalive), on in Docker Compose and the Helm
# chart unless told otherwise (#12139). When enabled, proxy_pass targets the
# named upstream{} pools (kept in the template above) with nginx 1.27.3+ native
# `zone` + `resolve` so DNS changes re-resolve automatically without pinning a
# stale container/pod IP: nginx starts while the name does not resolve yet, and
# looks it up again every 30 seconds. Set NGINX_UPSTREAM_RESOLVE=false to omit
# `resolve` if a deployment runs behind a static IP without DNS. When keepalive
# is disabled, we fall back to the resolver + per-request $backend_app /
# $backend_ingest variables already baked into the template.
if [ "${NGINX_UPSTREAM_KEEPALIVE}" = "true" ]; then
  export BACKEND_APP_TARGET="http://backend_app"
  # backend_app or backend_app_realtime, by the request (#12595).
  export BACKEND_APP_REALTIME_TARGET="http://\$realtime_backend"
  export BACKEND_APP_GRPC_TARGET="grpc://backend_app_grpc"
  export BACKEND_INGEST_TARGET="http://backend_ingest"
  export BACKEND_INGEST_GRPC_TARGET="grpc://backend_ingest_grpc"
  export NGINX_UPSTREAM_KEEPALIVE_CONNECTIONS="${NGINX_UPSTREAM_KEEPALIVE_CONNECTIONS:-64}"
  if [ "${NGINX_UPSTREAM_RESOLVE}" = "false" ] || [ "${NGINX_UPSTREAM_RESOLVE}" = "off" ]; then
    export NGINX_UPSTREAM_SERVER_PARAMS=""
    # Without `resolve`, nginx looks each name up once, as it starts, and does
    # not start while one does not resolve: it could not follow the app's pods
    # as they come and go, so long-polling goes to the app's own address, as
    # every other request does.
    export SERVER_APP_REALTIME_HOSTNAME="${SERVER_APP_HOSTNAME}"
  else
    export NGINX_UPSTREAM_SERVER_PARAMS="resolve"
  fi
else
  export BACKEND_APP_TARGET="\$backend_app"
  export BACKEND_APP_REALTIME_TARGET="\$backend_app"
  export BACKEND_APP_GRPC_TARGET="\$backend_app_grpc"
  export BACKEND_INGEST_TARGET="\$backend_ingest"
  export BACKEND_INGEST_GRPC_TARGET="\$backend_ingest_grpc"
  export NGINX_UPSTREAM_SERVER_PARAMS=""
fi

# HTTP/2 for HOST: NGINX_HTTP2, the primary server's `http2` directive.
#
# With PROVISION_SSL the primary serves HOST over HTTPS on 7850, and offers
# HTTP/2 there through ALPN. OTLP over gRPC to HOST needs it, as gRPC runs
# over HTTP/2 only; browsers and OTLP over HTTP work over HTTP/1.1 as well.
# Nothing else speaks HTTP/2: the status-page servers leave it off, and on
# 7849 their default server decides for every plaintext connection.
#
# NGINX_HTTP2=off turns it off for HOST, and changes nothing else. It is for
# an install that sends no OTLP over gRPC to HOST, when nginx fixes a
# vulnerability in HTTP/2 and OneUptime cannot be upgraded yet (nginx 1.30.7
# fixed two, CVE-2026-123007 and CVE-2026-123633: #9709, #9846). Upgrading is
# the fix. Set in config.env or the Helm chart's nginx.http2, it lasts
# through restarts and upgrades, where editing the rendered config did not.
#
# on, true, yes and 1 (in any case), or nothing, keep HTTP/2 on, as it always
# was; off, false, no and 0 turn it off. Anything else keeps it on, and says
# so here: the ingress has to start, and gRPC ingest must not stop on a typo.
# The script says when it is off, so the ingress's log shows the setting took.
nginx_http2_setting=$(printf '%s' "${NGINX_HTTP2}" | tr -d '[:space:]' | tr '[:upper:]' '[:lower:]')
case "${nginx_http2_setting}" in
  "" | on | true | yes | 1) export NGINX_HTTP2="on" ;;
  off | false | no | 0) export NGINX_HTTP2="off" ;;
  *)
    echo "$ME: WARNING: NGINX_HTTP2 is \"${NGINX_HTTP2}\", which is neither on nor off, so HTTP/2 stays on. Set NGINX_HTTP2=off to turn it off."
    export NGINX_HTTP2="on"
    ;;
esac

if [ "${NGINX_HTTP2}" = "off" ]; then
  if [ -n "${PROVISION_SSL_LISTEN_DIRECTIVE}" ]; then
    echo "$ME: HTTP/2 is off for ${HOST_WITHOUT_PORT} (NGINX_HTTP2=off): OTLP over gRPC to it stops, and OTLP over HTTP and browsers keep working over HTTP/1.1."
  elif [ "${NGINX_OTLP_GRPC}" != "true" ]; then
    echo "$ME: NGINX_HTTP2 is off, which changes nothing here: the ingress serves no HTTPS for HOST, and so speaks only HTTP/1.1 to it."
  fi
  # The OTLP over gRPC port speaks HTTP/2 under the same switch (#12977).
  if [ "${NGINX_OTLP_GRPC}" = "true" ]; then
    echo "$ME: HTTP/2 is off on the OTLP over gRPC port too (NGINX_HTTP2=off): OTLP over gRPC without TLS stops there, and OTLP over HTTP keeps working."
  fi
fi

# The edge rate limit's rate and burst (NGINX_EDGE_RATE_LIMIT=true): how many
# requests a second each visitor address may send to the public status page
# and dashboard APIs, and how many more at once, before nginx answers 429.
#
# Whole numbers, up to 999999: at least 1 request a second, a burst of 1 or
# more (nginx refuses burst=0). Unset or empty, they are 60 and 120. Anything else keeps those too,
# and says so here: nginx refuses a rate it cannot read, and the ingress has
# to start whatever its rate limit says.
edge_rate_limit_number() {
  setting_name="$1"
  setting_value=$(printf '%s' "$2" | tr -d '[:space:]')
  setting_default="$3"
  setting_minimum="$4"

  if [ -z "${setting_value}" ]; then
    printf '%s' "${setting_default}"
    return 0
  fi

  case "${setting_value}" in
    *[!0-9]*) ;;
    *)
      # Without leading zeros, as nginx reads a number.
      setting_value=$(printf '%s' "${setting_value}" | sed 's/^0*\([0-9]\)/\1/')
      if [ "${#setting_value}" -le 6 ] && [ "${setting_value}" -ge "${setting_minimum}" ]; then
        printf '%s' "${setting_value}"
        return 0
      fi
      ;;
  esac

  echo "$ME: WARNING: ${setting_name} is \"$2\", which is not a whole number from ${setting_minimum} to 999999, so it stays ${setting_default}." >&2
  printf '%s' "${setting_default}"
}

export NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND="$(edge_rate_limit_number NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND "${NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND}" 60 1)"
export NGINX_EDGE_RATE_LIMIT_BURST="$(edge_rate_limit_number NGINX_EDGE_RATE_LIMIT_BURST "${NGINX_EDGE_RATE_LIMIT_BURST}" 120 1)"

# TLS protocol policy and key-exchange groups (ssl_protocols, ssl_ecdh_curve).
#
# NGINX_SSL_PROTOCOLS defaults to "TLSv1.2 TLSv1.3" and also accepts "TLSv1.3"
# for strict TLS 1.3-only deployments. Deprecated protocols (SSLv3, TLSv1,
# TLSv1.1) and malformed strings are rejected with a warning so the ingress
# always starts with a safe configuration.
DEFAULT_NGINX_SSL_PROTOCOLS="TLSv1.2 TLSv1.3"
nginx_ssl_protocols_normalized=$(printf '%s' "${NGINX_SSL_PROTOCOLS}" | tr '\t\r\n' '   ' | sed 's/^ *//;s/ *$//;s/  */ /g' | tr '[:upper:]' '[:lower:]')
case "${nginx_ssl_protocols_normalized}" in
  "" | "tlsv1.2 tlsv1.3" | "tlsv1.3 tlsv1.2")
    export NGINX_SSL_PROTOCOLS="TLSv1.2 TLSv1.3"
    ;;
  "tlsv1.3")
    export NGINX_SSL_PROTOCOLS="TLSv1.3"
    ;;
  *)
    echo "$ME: WARNING: NGINX_SSL_PROTOCOLS is \"${NGINX_SSL_PROTOCOLS}\", which is not supported (use \"TLSv1.2 TLSv1.3\" or \"TLSv1.3\"), so it stays \"${DEFAULT_NGINX_SSL_PROTOCOLS}\"." >&2
    export NGINX_SSL_PROTOCOLS="${DEFAULT_NGINX_SSL_PROTOCOLS}"
    ;;
esac

# NGINX_SSL_ECDH_CURVE prioritizes IETF/NIST post-quantum hybrid ML-KEM groups
# (X25519MLKEM768, SecP256r1MLKEM768, SecP384r1MLKEM1024) ahead of classical
# ECDHE fallback (X25519, prime256v1, secp384r1, secp521r1). Operators can
# override it with any OpenSSL TLS group list (or "auto"); values containing
# whitespace or nginx syntax characters are rejected so a typo cannot break
# startup or inject directives.
DEFAULT_NGINX_SSL_ECDH_CURVE="X25519MLKEM768:SecP256r1MLKEM768:SecP384r1MLKEM1024:X25519:prime256v1:secp384r1:secp521r1"
nginx_ssl_ecdh_curve_trimmed=$(printf '%s' "${NGINX_SSL_ECDH_CURVE}" | sed 's/^[[:space:]]*//;s/[[:space:]]*$//')
if [ -z "${nginx_ssl_ecdh_curve_trimmed}" ]; then
  export NGINX_SSL_ECDH_CURVE="${DEFAULT_NGINX_SSL_ECDH_CURVE}"
else
  case "${nginx_ssl_ecdh_curve_trimmed}" in
    *[!A-Za-z0-9_.:/?*-]*)
      echo "$ME: WARNING: NGINX_SSL_ECDH_CURVE is \"${NGINX_SSL_ECDH_CURVE}\", which contains disallowed characters, so it stays \"${DEFAULT_NGINX_SSL_ECDH_CURVE}\"." >&2
      export NGINX_SSL_ECDH_CURVE="${DEFAULT_NGINX_SSL_ECDH_CURVE}"
      ;;
    *[A-Za-z0-9]*)
      export NGINX_SSL_ECDH_CURVE="${nginx_ssl_ecdh_curve_trimmed}"
      ;;
    *)
      echo "$ME: WARNING: NGINX_SSL_ECDH_CURVE is \"${NGINX_SSL_ECDH_CURVE}\", which is not a valid OpenSSL group list, so it stays \"${DEFAULT_NGINX_SSL_ECDH_CURVE}\"." >&2
      export NGINX_SSL_ECDH_CURVE="${DEFAULT_NGINX_SSL_ECDH_CURVE}"
      ;;
  esac
fi

# Whether the nginx in the image takes NGINX_SSL_ECDH_CURVE (#13985).
#
# OpenSSL refuses a whole group list for one group it does not know, and
# nginx then does not start: "SSL_CTX_set1_curves_list(...) failed". The
# default list's ML-KEM groups need OpenSSL 3.5, which an nginx linked
# against an older one (Iron Bank's nginx-alpine, say) does not have, and an
# operator's own list can hold a typo. So the list is first tried on this
# nginx: `nginx -t` on a config of its own whose one server answers no TLS
# handshake (ssl_reject_handshake), so it needs no certificate. Taken, it
# stays as it is. Refused, each of its groups is tried alone, and the
# ingress keeps those nginx takes, in their order, and says which it left
# out - or offers "auto", OpenSSL's own choice, when it takes none. When
# nginx cannot be asked - none on PATH, no folder for the config, or
# prime256v1 refused too, which every OpenSSL with TLS knows - the list
# stays as it is.
nginx_takes_ecdh_curve() {
  cat > "${ecdh_curve_probe_directory}/nginx.conf" <<PROBE
error_log stderr;
events {}
http {
    server {
        listen 127.0.0.1:443 ssl;
        ssl_reject_handshake on;
        ssl_ecdh_curve $1;
    }
}
PROBE
  nginx -t -q -e stderr -p "${ecdh_curve_probe_directory}/" -c "${ecdh_curve_probe_directory}/nginx.conf" >/dev/null 2>&1
}

if command -v nginx >/dev/null 2>&1 &&
  ecdh_curve_probe_directory=$(mktemp -d "${TMPDIR:-/tmp}/oneuptime-ecdh-curve.XXXXXX" 2>/dev/null); then
  if ! nginx_takes_ecdh_curve "${NGINX_SSL_ECDH_CURVE}" && nginx_takes_ecdh_curve prime256v1; then
    ecdh_curve_taken=""
    ecdh_curve_left_out=""
    ecdh_curve_left_out_count=0
    # Its groups, split at each ":", and at each "/" of OpenSSL 3.5's tuples.
    ecdh_curve_rest="${NGINX_SSL_ECDH_CURVE}:"
    while [ -n "${ecdh_curve_rest}" ]; do
      ecdh_curve_group="${ecdh_curve_rest%%[/:]*}"
      ecdh_curve_rest="${ecdh_curve_rest#*[/:]}"
      if [ -z "${ecdh_curve_group}" ]; then
        continue
      fi
      if nginx_takes_ecdh_curve "${ecdh_curve_group}"; then
        ecdh_curve_taken="${ecdh_curve_taken:+${ecdh_curve_taken}:}${ecdh_curve_group}"
      else
        ecdh_curve_left_out="${ecdh_curve_left_out:+${ecdh_curve_left_out}, }${ecdh_curve_group}"
        ecdh_curve_left_out_count=$((ecdh_curve_left_out_count + 1))
      fi
    done
    if [ -n "${ecdh_curve_taken}" ]; then
      ecdh_curve_them="them"
      if [ "${ecdh_curve_left_out_count}" -eq 1 ]; then
        ecdh_curve_them="it"
      fi
      echo "$ME: WARNING: NGINX_SSL_ECDH_CURVE is \"${NGINX_SSL_ECDH_CURVE}\", and the OpenSSL this nginx links does not know ${ecdh_curve_left_out}, so the ingress leaves ${ecdh_curve_them} out and offers \"${ecdh_curve_taken}\"." >&2
    else
      ecdh_curve_taken="auto"
      echo "$ME: WARNING: NGINX_SSL_ECDH_CURVE is \"${NGINX_SSL_ECDH_CURVE}\", and the OpenSSL this nginx links knows none of its groups, so the ingress offers \"auto\", OpenSSL's own choice." >&2
    fi
    export NGINX_SSL_ECDH_CURVE="${ecdh_curve_taken}"
  fi
  rm -rf "${ecdh_curve_probe_directory}" || true
fi

# How long nginx caches DNS answers for upstream hosts (e.g. `app`).
# Defaults to 30s (used by Kubernetes where ClusterIP Services stay fixed).
# Docker Compose sets 5s so nginx follows a recreated `app` container to its
# new bridge IP within 5 seconds instead of timing out against the old IP for
# up to 30 seconds. Accepts whole nginx duration tokens (e.g. 5s, 30s, 1m);
# malformed values fall back to 30s with a warning so nginx always starts.
DEFAULT_NGINX_RESOLVER_VALID="30s"
nginx_resolver_valid_trimmed=$(printf '%s' "${NGINX_RESOLVER_VALID}" | tr -d '[:space:]')
if [ -z "${nginx_resolver_valid_trimmed}" ]; then
  export NGINX_RESOLVER_VALID="${DEFAULT_NGINX_RESOLVER_VALID}"
else
  case "${nginx_resolver_valid_trimmed}" in
    *[!0-9smhd]*)
      echo "$ME: WARNING: NGINX_RESOLVER_VALID is \"${NGINX_RESOLVER_VALID}\", which is not a valid duration (such as 5s or 30s), so it stays \"${DEFAULT_NGINX_RESOLVER_VALID}\"." >&2
      export NGINX_RESOLVER_VALID="${DEFAULT_NGINX_RESOLVER_VALID}"
      ;;
    *[smhd])
      nginx_resolver_valid_amount="${nginx_resolver_valid_trimmed%?}"
      case "${nginx_resolver_valid_amount}" in
        "" | *[!0-9]*)
          echo "$ME: WARNING: NGINX_RESOLVER_VALID is \"${NGINX_RESOLVER_VALID}\", which is not a valid duration (such as 5s or 30s), so it stays \"${DEFAULT_NGINX_RESOLVER_VALID}\"." >&2
          export NGINX_RESOLVER_VALID="${DEFAULT_NGINX_RESOLVER_VALID}"
          ;;
        *)
          nginx_resolver_valid_unit="${nginx_resolver_valid_trimmed#${nginx_resolver_valid_amount}}"
          nginx_resolver_valid_amount=$(printf '%s' "${nginx_resolver_valid_amount}" | sed 's/^0*\([0-9]\)/\1/')
          if [ "${#nginx_resolver_valid_amount}" -le 6 ] && [ "${nginx_resolver_valid_amount}" -ge 1 ]; then
            export NGINX_RESOLVER_VALID="${nginx_resolver_valid_amount}${nginx_resolver_valid_unit}"
          else
            echo "$ME: WARNING: NGINX_RESOLVER_VALID is \"${NGINX_RESOLVER_VALID}\", which is not a valid duration (such as 5s or 30s), so it stays \"${DEFAULT_NGINX_RESOLVER_VALID}\"." >&2
            export NGINX_RESOLVER_VALID="${DEFAULT_NGINX_RESOLVER_VALID}"
          fi
          ;;
      esac
      ;;
    *)
      echo "$ME: WARNING: NGINX_RESOLVER_VALID is \"${NGINX_RESOLVER_VALID}\", which is not a valid duration (such as 5s or 30s), so it stays \"${DEFAULT_NGINX_RESOLVER_VALID}\"." >&2
      export NGINX_RESOLVER_VALID="${DEFAULT_NGINX_RESOLVER_VALID}"
      ;;
  esac
fi

auto_envsubst

exit 0