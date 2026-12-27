import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { translationKey } from "../Translator";
import { AddressCheckProxy } from "./AddressCheck";

/*
 * THE FIX FOR THE PROXY IN FRONT OF ONEUPTIME, IN ITS OWN TERMS (#12976).
 *
 * What the address check found wrong (AddressCheck) is fixed in the proxy,
 * and each proxy has its own setting for it: Nginx's client_max_body_size,
 * ingress-nginx's proxy-body-size annotation, Traefik's buffering
 * middleware, Cloudflare's WebSockets switch. When the server's check names
 * the proxy, its finding says that proxy's line; otherwise the one that names
 * the usual ones (`any`).
 *
 * The same words wherever the finding is said: Admin > Health > Network &
 * domains, `npm run doctor` and diagnose.sh all print the finding the
 * server built, and the live updates finding of OneUptime Health says the
 * WebSocket fix of the proxy the last check named. The guides
 * (self-hosted/oneuptime-health.md, "The proxy in front of OneUptime", and
 * the reverse proxy recipes) give the same lines in full.
 *
 * The standalone quickstart (compose.quickstart.yml, #13059) reads its own
 * words where its steps differ (PROXY_FIXES_ON_QUICKSTART): it opens
 * OneUptime's port 4317 for OTLP over gRPC only while its .env sets
 * ONEUPTIME_OTLP_GRPC_PORT, which the full install sets by default, and it
 * is no Helm release.
 */

export enum ProxyFixKind {
  Host = "host",
  ForwardedProto = "forwarded-proto",
  WebSocket = "websocket",
  RequestSize = "request-size",
  Grpc = "grpc",
}

export interface ProxyFixWords {
  // Whatever stands in front: names the usual proxies' settings.
  any: string;
  byProxy: Readonly<Partial<Record<AddressCheckProxy, string>>>;
}

export const PROXY_FIXES: Readonly<Record<ProxyFixKind, ProxyFixWords>> = {
  [ProxyFixKind.Host]: {
    any: translationKey(
      "Have the proxy pass on the Host header the browser sent: Nginx with proxy_set_header Host $host; and Apache with ProxyPreserveHost On. Caddy, Traefik and cloud load balancers pass it on unless told otherwise.",
    ),
    byProxy: {
      [AddressCheckProxy.Nginx]: translationKey(
        "In Nginx, add proxy_set_header Host $host; where it passes requests on to OneUptime, then reload Nginx.",
      ),
      [AddressCheckProxy.Apache]: translationKey(
        "In Apache, add ProxyPreserveHost On to the virtual host that passes requests on to OneUptime, then reload Apache.",
      ),
      [AddressCheckProxy.Traefik]: translationKey(
        "In Traefik, set passHostHeader: true on OneUptime's service, or remove the line that turns it off, then restart Traefik.",
      ),
      [AddressCheckProxy.Caddy]: translationKey(
        "In Caddy, remove the header_up Host line from OneUptime's reverse_proxy: Caddy passes the browser's Host header on by itself. Then reload Caddy.",
      ),
      [AddressCheckProxy.IngressNginx]: translationKey(
        "Remove the nginx.ingress.kubernetes.io/upstream-vhost annotation from OneUptime's Ingress: ingress-nginx passes the browser's Host header on by itself.",
      ),
      [AddressCheckProxy.Cloudflare]: translationKey(
        "In the Cloudflare dashboard, remove the Origin Rule that overrides the Host header for this address.",
      ),
    },
  },
  [ProxyFixKind.ForwardedProto]: {
    any: translationKey(
      "Have the proxy send X-Forwarded-Proto: https. Caddy, Traefik and cloud load balancers send it; in Nginx, add proxy_set_header X-Forwarded-Proto $scheme; where it passes requests on to OneUptime.",
    ),
    byProxy: {
      [AddressCheckProxy.Nginx]: translationKey(
        "In Nginx, add proxy_set_header X-Forwarded-Proto $scheme; where it passes requests on to OneUptime, then reload Nginx.",
      ),
      [AddressCheckProxy.Apache]: translationKey(
        'In Apache, add RequestHeader set X-Forwarded-Proto "https" to the virtual host on port 443, then reload Apache.',
      ),
      [AddressCheckProxy.HaProxy]: translationKey(
        "In HAProxy, add http-request set-header X-Forwarded-Proto https if { ssl_fc } to OneUptime's frontend, then reload HAProxy.",
      ),
      [AddressCheckProxy.IngressNginx]: translationKey(
        'ingress-nginx sends X-Forwarded-Proto when it ends TLS itself. Behind a load balancer that ends TLS before it, set use-forwarded-headers: "true" in the ingress-nginx ConfigMap.',
      ),
      [AddressCheckProxy.Traefik]: translationKey(
        "Traefik sends X-Forwarded-Proto by itself. Behind another proxy that ends TLS, list that proxy's addresses in forwardedHeaders.trustedIPs on Traefik's entry point, then restart Traefik.",
      ),
    },
  },
  [ProxyFixKind.WebSocket]: {
    any: translationKey(
      'Have the proxy pass on the Upgrade and Connection headers for /realtime/: in Nginx, proxy_http_version 1.1;, proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection "upgrade"; Caddy, Traefik, HAProxy and cloud load balancers pass them on unless told otherwise.',
    ),
    byProxy: {
      [AddressCheckProxy.Nginx]: translationKey(
        'In Nginx, add proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection "upgrade"; with proxy_http_version 1.1; where it passes requests on to OneUptime, then reload Nginx.',
      ),
      [AddressCheckProxy.IngressNginx]: translationKey(
        "ingress-nginx passes WebSocket connections on by itself: remove any snippet annotation on OneUptime's Ingress that sets the Upgrade or Connection header. With F5's NGINX Ingress Controller, name OneUptime's Service in the nginx.org/websocket-services annotation, as the chart does for the nginx class.",
      ),
      [AddressCheckProxy.Apache]: translationKey(
        "In Apache 2.4.47 or later, add upgrade=websocket to the ProxyPass line that passes requests on to OneUptime, then reload Apache.",
      ),
      [AddressCheckProxy.Traefik]: translationKey(
        "Traefik passes WebSocket connections on by itself: remove any middleware on OneUptime's router that sets or removes the Upgrade or Connection header, then restart Traefik.",
      ),
      [AddressCheckProxy.Caddy]: translationKey(
        "Caddy passes WebSocket connections on by itself: remove any header_up line on OneUptime's reverse_proxy that sets the Upgrade or Connection header, then reload Caddy.",
      ),
      [AddressCheckProxy.HaProxy]: translationKey(
        "HAProxy passes WebSocket connections on in mode http: put OneUptime's frontend and backend in mode http, and set timeout tunnel 1h so they stay open, then reload HAProxy.",
      ),
      [AddressCheckProxy.Cloudflare]: translationKey(
        "In the Cloudflare dashboard, turn on WebSockets under Network for this address's zone.",
      ),
      [AddressCheckProxy.AwsLoadBalancer]: translationKey(
        "An AWS Application Load Balancer passes WebSocket connections on, a Classic Load Balancer only through a TCP listener: send this address through an Application Load Balancer's HTTP or HTTPS listener.",
      ),
      [AddressCheckProxy.GoogleLoadBalancer]: translationKey(
        "Google Cloud's Application Load Balancer passes WebSocket connections on: check that nothing between it and OneUptime drops the Upgrade header, and set the backend service's timeout to at least 300 seconds so they stay open.",
      ),
    },
  },
  [ProxyFixKind.RequestSize]: {
    any: translationKey(
      "Raise the proxy's limit on request bodies to 50 MB: client_max_body_size 50M; in Nginx, the nginx.ingress.kubernetes.io/proxy-body-size: 50m annotation with ingress-nginx, LimitRequestBody 52428800 in Apache. Caddy, Traefik and HAProxy set no limit unless told to.",
    ),
    byProxy: {
      [AddressCheckProxy.Nginx]: translationKey(
        "In Nginx, set client_max_body_size 50M; in the server block that passes requests on to OneUptime, then reload Nginx.",
      ),
      [AddressCheckProxy.IngressNginx]: translationKey(
        "Set the annotation nginx.ingress.kubernetes.io/proxy-body-size: 50m on OneUptime's Ingress, as the chart does for the nginx class, then run helm upgrade.",
      ),
      [AddressCheckProxy.Traefik]: translationKey(
        "In Traefik, raise maxRequestBodyBytes to 52428800 in the buffering middleware on OneUptime's router, or remove that middleware, then restart Traefik.",
      ),
      [AddressCheckProxy.Apache]: translationKey(
        "In Apache, set LimitRequestBody 52428800 in the virtual host that passes requests on to OneUptime, then reload Apache.",
      ),
      [AddressCheckProxy.Caddy]: translationKey(
        "In Caddy, raise max_size in the request_body directive for OneUptime to 50MB, or remove that directive, then reload Caddy.",
      ),
      [AddressCheckProxy.HaProxy]: translationKey(
        "In HAProxy, remove the rule that denies requests over a size, such as http-request deny if { req.body_size gt ... }, for OneUptime, then reload HAProxy.",
      ),
      [AddressCheckProxy.Cloudflare]: translationKey(
        "Cloudflare takes requests of up to 100 MB on every plan: in the Cloudflare dashboard, look for a WAF custom rule on this address that blocks larger requests, and remove it.",
      ),
      [AddressCheckProxy.AwsLoadBalancer]: translationKey(
        "An AWS Application Load Balancer sets no limit on request bodies: look at the AWS WAF web ACL attached to it, whose size rules can block larger requests, and allow up to 50 MB for this address.",
      ),
    },
  },
  [ProxyFixKind.Grpc]: {
    any: translationKey(
      "If exporters send OTLP over gRPC to this address, have the proxy speak HTTP/2 and pass the /opentelemetry.proto.collector. paths on to OneUptime's port 4317 as HTTP/2 without TLS, as the guide shows. Otherwise there is nothing to change: OTLP over HTTP at /otlp works.",
    ),
    byProxy: {
      [AddressCheckProxy.Nginx]: translationKey(
        "In Nginx, change listen 443 ssl; to listen 443 ssl http2; and add a location /opentelemetry.proto.collector. with grpc_pass grpc://127.0.0.1:4317;, then reload Nginx.",
      ),
      [AddressCheckProxy.Caddy]: translationKey(
        "In Caddy, add @otlpGrpc path /opentelemetry.proto.collector.* and reverse_proxy @otlpGrpc h2c://localhost:4317 to the site, then reload Caddy.",
      ),
      [AddressCheckProxy.Traefik]: translationKey(
        "In Traefik, add a router for PathPrefix(`/opentelemetry.proto.collector.`) to a service whose server URL is h2c://127.0.0.1:4317, then restart Traefik.",
      ),
      [AddressCheckProxy.Cloudflare]: translationKey(
        "In the Cloudflare dashboard, turn on gRPC under Network for this address's zone.",
      ),
    },
  },
};

/*
 * The standalone quickstart's own words (#13059), read on it before those
 * above; a proxy they do not name reads the words above, which hold there.
 *
 *   - OTLP over gRPC: its port 4317 is closed until its .env sets
 *     ONEUPTIME_OTLP_GRPC_PORT, so the proxy's lines come after the step
 *     that opens it. Cloudflare passes gRPC on to the HTTPS OneUptime
 *     serves itself, on port 443, where its ingress takes it: nothing to
 *     open.
 *   - ingress-nginx's request size: the chart's annotation and helm
 *     upgrade are not the quickstart's, so it reads the words that name
 *     ingress-nginx's annotation among the usual proxies'.
 */
export const PROXY_FIXES_ON_QUICKSTART: Readonly<
  Partial<Record<ProxyFixKind, ProxyFixWords>>
> = {
  [ProxyFixKind.Grpc]: {
    any: translationKey(
      "If exporters send OTLP over gRPC to this address, open OneUptime's port 4317 with ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317 in .env beside compose.quickstart.yml (4317 for a proxy on another machine), then run docker compose -f compose.quickstart.yml up -d. Have the proxy speak HTTP/2 and pass the /opentelemetry.proto.collector. paths on to that port as HTTP/2 without TLS, as the guide shows. Otherwise there is nothing to change: OTLP over HTTP at /otlp works.",
    ),
    byProxy: {
      [AddressCheckProxy.Nginx]: translationKey(
        "Open OneUptime's port 4317 with ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317 in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. In Nginx, change listen 443 ssl; to listen 443 ssl http2; and add a location /opentelemetry.proto.collector. with grpc_pass grpc://127.0.0.1:4317;, then reload Nginx.",
      ),
      [AddressCheckProxy.Caddy]: translationKey(
        "Open OneUptime's port 4317 with ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317 in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. In Caddy, add @otlpGrpc path /opentelemetry.proto.collector.* and reverse_proxy @otlpGrpc h2c://localhost:4317 to the site, then reload Caddy.",
      ),
      [AddressCheckProxy.Traefik]: translationKey(
        "Open OneUptime's port 4317 with ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317 in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. In Traefik, add a router for PathPrefix(`/opentelemetry.proto.collector.`) to a service whose server URL is h2c://127.0.0.1:4317, then restart Traefik.",
      ),
    },
  },
  [ProxyFixKind.RequestSize]: {
    any: PROXY_FIXES[ProxyFixKind.RequestSize].any,
    byProxy: {
      [AddressCheckProxy.IngressNginx]:
        PROXY_FIXES[ProxyFixKind.RequestSize].any,
    },
  },
};

/*
 * The fix for this kind, for the proxy the answers named, or for any
 * proxy; on the standalone quickstart (`installKind`), its own words
 * where it has them.
 */
export const getProxyFix: (
  kind: ProxyFixKind,
  proxy: AddressCheckProxy | null | undefined,
  installKind?: ServerInstallKind | null | undefined,
) => string = (
  kind: ProxyFixKind,
  proxy: AddressCheckProxy | null | undefined,
  installKind?: ServerInstallKind | null | undefined,
): string => {
  const words: ProxyFixWords = PROXY_FIXES[kind];
  const quickstart: ProxyFixWords | undefined =
    installKind === ServerInstallKind.DockerComposeQuickstart
      ? PROXY_FIXES_ON_QUICKSTART[kind]
      : undefined;

  if (quickstart) {
    return (
      (proxy && quickstart.byProxy[proxy]) ||
      (proxy && words.byProxy[proxy]) ||
      quickstart.any
    );
  }

  return (proxy && words.byProxy[proxy]) || words.any;
};
