# shellcheck shell=bash
#
# The ways into the OneUptime that index.sh installs (#13255): the ones people
# have in front of theirs, an ingress controller or a Gateway of the cluster.
# Each install runs with the values configure.sh writes for its way in, and
# index.sh reaches OneUptime through that alone: from outside the cluster, at
# HOST and over HTTPS. So whatever in configure.sh, the chart or the gateway
# shuts people out, refuses what they send or loses their address fails there.

HOST="oneuptime.example.com"
CHARTS="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../Public" && pwd)"
WORK="$(mktemp -d)"

# guide <text> <n>: the nth example of docs/configuration.md after the line that
# starts with that text. What people copy from there is run as it stands.
guide() {
    awk -v text="$1" -v wanted="$2" '
        index($0, text) == 1 { section = 1 }
        section && shown && /^ *```$/ { exit }
        shown { sub(indent, ""); print }
        section && /^ *```yaml$/ && ++count == wanted { shown = 1; indent = "^" substr($0, 1, index($0, "`") - 1) }
    ' "${CHARTS}/oneuptime/docs/configuration.md"
}

# HOST's certificate, which the controllers serve from a Secret, as the values
# say. The Secret is where the chart's Ingress and where the Gateway look.
make_certificate() {
    local namespace

    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=${HOST}" \
        -addext "subjectAltName=DNS:${HOST}" \
        -keyout "${WORK}/tls.key" -out "${WORK}/tls.crt" 2>/dev/null
    for namespace in default envoy-gateway-system; do
        kubectl create secret tls oneuptime-tls --namespace "$namespace" \
            --cert "${WORK}/tls.crt" --key "${WORK}/tls.key"
    done
}

# KinD gives a Service no load balancer: the controllers are reached at the
# ports their Services have on the node, where, as with externalTrafficPolicy
# Local on a cloud, they see the address a connection comes from.
install_ingress_nginx() {
    helm install ingress-nginx ingress-nginx \
        --repo https://kubernetes.github.io/ingress-nginx --version 4.15.1 \
        --namespace ingress-nginx --create-namespace \
        --set controller.service.type=NodePort \
        --set controller.service.externalTrafficPolicy=Local \
        --wait --timeout 10m
}

# Envoy Gateway, with the Gateway that the guide shows for it, and the listener
# it shows for OTLP over gRPC. Its images are Docker Hub's, from mirror.gcr.io
# like the datastores' (ci-values.yaml).
install_envoy_gateway() {
    helm install eg oci://mirror.gcr.io/envoyproxy/gateway-helm --version 1.10.1 \
        --namespace envoy-gateway-system --create-namespace \
        --set global.imageRegistry=mirror.gcr.io \
        --set global.images.envoyProxy.image=mirror.gcr.io/envoyproxy/envoy:distroless-v1.40.2 \
        --wait --timeout 10m
    kubectl apply -f - <<'YAML'
apiVersion: gateway.networking.k8s.io/v1
kind: GatewayClass
metadata:
  name: eg
spec:
  controllerName: gateway.envoyproxy.io/gatewayclass-controller
YAML
    guide '### Gateways' 1 | kubectl apply -f -
    kubectl patch gateway eg --namespace envoy-gateway-system --type json \
        --patch "$(printf -- '- op: add\n  path: /spec/listeners/-\n  value:\n' &&
            guide '**OTLP over gRPC.**' 1 | sed 's/^-/ /; s/^/  /')"
}

# write_values <ingress|gateway>: into $WORK, configure.sh's values for whoever
# answers that people come in that way, and that HTTPS ends there (ingress.yaml),
# and the guide's for OTLP over gRPC that way (ingress-grpc.yaml).
write_values() {
    ONEUPTIME_NAMESPACE=default ONEUPTIME_HOST="$HOST" \
        ONEUPTIME_EXPOSURE="$1" ONEUPTIME_TLS=external \
        ONEUPTIME_INGRESS_CLASS=nginx \
        ONEUPTIME_GATEWAY=envoy-gateway-system/eg \
        ONEUPTIME_VALUES_FILE="${WORK}/${1}.yaml" \
        bash "${CHARTS}/configure.sh" </dev/null
    case "$1" in
        ingress) guide '**Through your ingress controller.**' 1 ;;
        gateway) guide '**OTLP over gRPC.**' 2 ;;
    esac >"${WORK}/${1}-grpc.yaml"
}

# visit <path> [curl options]: one request to HOST through the way in that is
# open, with the cookies of the ones before. Prints its status, 000 without an
# answer, and leaves the answer in $WORK/answer. A path may begin with the port.
visit() {
    local path="$1"

    shift
    curl --silent --output "${WORK}/answer" --write-out '%{http_code}' \
        --max-time 120 --cacert "${WORK}/tls.crt" "${EDGE[@]}" \
        --cookie "${WORK}/cookies" --cookie-jar "${WORK}/cookies" \
        "$@" "https://${HOST}${path}" || true
}

# expect <status> <what> <path> [curl options]: visits, and ends the test on
# any other status.
expect() {
    local wanted="$1" what="$2" status

    shift 2
    status=$(visit "$@")
    if [ "$status" != "$wanted" ]; then
        echo "${what} answered ${status}, not ${wanted}: $(head -c 1000 "${WORK}/answer")"
        exit 1
    fi
    echo "${what} answered ${status}."
}

# open_way_in <ingress|gateway>: from here on requests go in that way. Waits
# until its controller has taken up the chart's Ingress or route.
open_way_in() {
    local namespace node_port port service

    case "$1" in
        ingress)
            namespace=ingress-nginx
            service=app.kubernetes.io/component=controller
            GRPC_PORT=443
            ;;
        gateway)
            namespace=envoy-gateway-system
            service=gateway.envoyproxy.io/owning-gateway-name=eg
            GRPC_PORT=4317
            ;;
    esac
    NODE=$(kubectl get nodes -o jsonpath='{.items[0].status.addresses[?(@.type=="InternalIP")].address}')
    EDGE=()
    while read -r port node_port; do
        EDGE+=(--connect-to "${HOST}:${port}:${NODE}:${node_port}")
    done < <(kubectl get services --namespace "$namespace" --selector "$service" \
        -o jsonpath='{range .items[?(@.spec.type!="ClusterIP")].spec.ports[*]}{.port} {.nodePort}{"\n"}{end}')

    echo "OneUptime through the cluster's ${1}:"
    for _ in $(seq 60); do
        if [ "$(visit /status/live)" = "200" ]; then
            return 0
        fi
        sleep 2
    done
    expect 200 "OneUptime" /status/live
}

# The account every install is used with.
ACCOUNT="\"email\":{\"_type\":\"Email\",\"value\":\"admin@example.com\"},\"password\":{\"_type\":\"HashedString\",\"value\":\"Admin-$(od -An -N12 -tx1 /dev/urandom | tr -d ' \n')\"}"

# A visitor cannot say which address they come from: this one is not believed.
sign_in() {
    expect 200 "Signing in" /api/identity/login --json "{\"data\":{${ACCOUNT}}}" \
        --header 'X-Forwarded-For: 203.0.113.9'
}

# A new install's first account becomes its admin, and only a sign-up that
# carries the server's setup token creates it (#12837): the token the chart
# keeps in its Secret, which helm install's notes say how to read. With it come
# a project, and the ingestion key that exporters and build pipelines send.
sign_up() {
    local setup_token

    setup_token=$(kubectl get secret oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)
    if [ -z "$setup_token" ]; then
        echo "The chart's Secret oneuptime-secrets holds no setup-token."
        exit 1
    fi
    expect 200 "Signing up" /api/identity/signup \
        --json "{\"data\":{${ACCOUNT},\"name\":{\"_type\":\"Name\",\"value\":\"Admin\"},\"companyName\":\"Example\",\"companyPhoneNumber\":{\"_type\":\"Phone\",\"value\":\"+15551234567\"}},\"miscDataProps\":{\"setupToken\":\"${setup_token}\"}}"
    sign_in
    make_ingestion_key
}

make_ingestion_key() {
    local project

    expect 200 "Creating a project" /api/project --json '{"data":{"name":"Example"}}'
    project=$(jq --raw-output ._id "${WORK}/answer")
    expect 200 "Creating an ingestion key" /api/telemetry-ingestion-key \
        --header "tenantid: ${project}" \
        --json "{\"data\":{\"name\":\"Example\",\"projectId\":{\"_type\":\"ObjectID\",\"value\":\"${project}\"}}}"
    INGESTION_KEY=$(jq --raw-output '.secretKey | .value? // .' "${WORK}/answer")
}

# What people, exporters and build pipelines do at HOST.
check_way_in() {
    local own seen

    # Each sign-in keeps the address it came from. This machine's is the one
    # it has on the node's network.
    sign_in
    own=$(ip route get "$NODE" | sed -n 's/.* src \([^ ]*\).*/\1/p')
    seen=$(kubectl exec oneuptime-postgresql-0 -- psql --username postgres --dbname oneuptimedb \
        --no-align --tuples-only --command 'SELECT "ipAddress" FROM "UserSession" ORDER BY "createdAt" DESC LIMIT 1')
    if [ "$seen" != "$own" ]; then
        echo "OneUptime counts this machine by the address ${seen}, and it came from ${own}."
        exit 1
    fi
    echo "OneUptime counts this machine by its own address, ${own}."

    # Live updates.
    expect 101 "A WebSocket" '/realtime/socket/?EIO=4&transport=websocket' \
        --http1.1 --max-time 10 --header 'Connection: Upgrade' --header 'Upgrade: websocket' \
        --header 'Sec-WebSocket-Version: 13' --header 'Sec-WebSocket-Key: MDEyMzQ1Njc4OWFiY2RlZg=='

    # Telemetry over gRPC: a call that carries no record. OneUptime answers with
    # a message, and after it with the status that the call ends with.
    printf '\0\0\0\0\0' >"${WORK}/call"
    expect 200 "A gRPC call" ":${GRPC_PORT}/opentelemetry.proto.collector.logs.v1.LogsService/Export" \
        --http2 --ignore-content-length --dump-header "${WORK}/head" \
        --header "x-oneuptime-token: ${INGESTION_KEY}" --header 'TE: trailers' \
        --header 'Content-Type: application/grpc' --data-binary "@${WORK}/call"
    if ! grep '^grpc-status: 0' "${WORK}/head"; then
        echo "The gRPC call did not end with the status 0: $(cat "${WORK}/head")"
        exit 1
    fi

    # 10 MB of logs. Compressed they are between the 1 MB that ingress-nginx
    # takes unless told otherwise and the 4 MB that OneUptime takes.
    od -An -v -tx1 -w128 -N1280000 /dev/urandom | tr -d ' ' |
        jq --raw-input --null-input --compact-output --arg now "$(date +%s)000000000" \
            '{resourceLogs: [{resource: {attributes: [{key: "service.name", value: {stringValue: "example"}}]},
              scopeLogs: [{logRecords: [inputs | {timeUnixNano: $now, body: {stringValue: (. + " example" * 90)}}]}]}]}' |
        gzip >"${WORK}/logs.json.gz"
    expect 200 "A batch of logs" /otlp/v1/logs --header "x-oneuptime-token: ${INGESTION_KEY}" \
        --header 'Content-Type: application/json' --header 'Content-Encoding: gzip' \
        --data-binary "@${WORK}/logs.json.gz"

    # A source map of 20 MB, as a build pipeline uploads it.
    {
        printf '{"version":3,"sources":["main.ts"],"names":[],"mappings":"AAAA","sourcesContent":["'
        head -c 15000000 /dev/urandom | base64 --wrap=0
        printf '"]}'
    } >"${WORK}/main.js.map"
    expect 200 "A source map" /source-maps/v1/upload --header "x-oneuptime-token: ${INGESTION_KEY}" \
        --form serviceName=example --form serviceVersion=1 \
        --form "sourcemap=@${WORK}/main.js.map;type=application/json"
}
