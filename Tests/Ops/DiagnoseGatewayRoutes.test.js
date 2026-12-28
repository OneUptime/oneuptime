"use strict";

/**
 * HelmChart/Public/diagnose.sh checks the release's Gateway API routes
 * (check_gateway_routes, #12867). With gatewayApi.enabled, people come in
 * through a Gateway of theirs by the HTTPRoute <release>-http (and, when they
 * are on, <release>-custom-domains and the GRPCRoute <release>-otlp-grpc). A
 * route takes visitors only once each Gateway it attaches to has accepted it
 * and found the Service it forwards to, which its status says:
 *
 *   - a Gateway that refuses a route (Accepted False) or cannot reach its
 *     Service (ResolvedRefs False) is critical, with what the reason means;
 *   - a route no Gateway has taken, or one not accepted yet, is a warning;
 *   - what it cannot read is said so, never reported healthy;
 *   - behind the Gateway, TRUSTED_PROXY_HOPS and the gateway's own Service
 *     are judged as behind an Ingress: 2 with the gateway, and the gateway's
 *     own Service is no second way in.
 *
 * The script's functions are sourced with a fake kubectl (kc), so nothing
 * reaches a cluster. What the fake answers is the jsonpath each read asks for.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "../..");
const DIAGNOSE = path.join(REPO_ROOT, "HelmChart/Public/diagnose.sh");

/*
 * Runs check_gateway_routes against a cluster described by `cluster`:
 *   routes   for each route, by "<kind> <name>" (httproute oneuptime-http):
 *            { backend, status } - the Service its first rule forwards to,
 *            and one line per Gateway of
 *            gateway|Accepted|its reason|ResolvedRefs|its reason - or
 *            { error } for what kubectl says when it cannot read it. A route
 *            not listed is not there.
 *   hops     the app Deployment's TRUSTED_PROXY_HOPS
 *   service  the gateway Service's type|externalIPs, or null for none
 * and returns the script's output and the findings it added.
 */
const runRoutes = (cluster) => {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "diagnose-gateway-routes-"),
  );
  const write = (name, text) => {
    fs.writeFileSync(path.join(directory, name), text || "");
  };

  try {
    for (const [route, read] of Object.entries(cluster.routes || {})) {
      const base = `route-${route.replace(" ", "-")}`;
      if (read.error) {
        write(`${base}.err`, read.error);
        continue;
      }
      write(`${base}.backend`, read.backend);
      write(`${base}.status`, read.status);
    }
    // As the read prints it, VALUE|VALUE FROM (#13100).
    write("hops.txt", cluster.hops === undefined ? "" : `${cluster.hops}|\n`);
    write("service.txt", cluster.service);

    const d = directory;
    const script = [
      `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
      "NAMESPACE=oneuptime",
      "RELEASE=oneuptime",
      `KUBE_ERR_FILE="${d}/kube-error.txt"`,
      "kc() {",
      `  echo "$@" >> "${d}/kc-args.txt"`,
      '  case "$1 $2" in',
      '    "get httproute"|"get grpcroute")',
      `      local base="${d}/route-$2-$3"`,
      '      if [ -f "$base.err" ]; then cat "$base.err" >&2; return 1; fi',
      '      if [ ! -f "$base.status" ]; then echo "Error from server (NotFound): $2s.gateway.networking.k8s.io \\"$3\\" not found" >&2; return 1; fi',
      '      case "$5" in',
      '        *backendRefs*) cat "$base.backend" ;;',
      '        *) cat "$base.status" ;;',
      "      esac ;;",
      `    "get deployment") cat "${d}/hops.txt" ;;`,
      '    "get service")',
      `      if [ ! -s "${d}/service.txt" ]; then echo 'Error from server (NotFound): services "oneuptime-nginx" not found' >&2; return 1; fi`,
      `      cat "${d}/service.txt" ;;`,
      "    *) return 1 ;;",
      "  esac",
      "}",
      "check_gateway_routes",
      'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
    ].join("\n");
    const result = spawnSync("bash", ["--norc", "-c", script], {
      cwd: directory,
      encoding: "utf8",
      env: { PATH: process.env.PATH, HOME: directory },
    });
    const kcArgs = fs.existsSync(path.join(directory, "kc-args.txt"))
      ? fs.readFileSync(path.join(directory, "kc-args.txt"), "utf8")
      : "";

    return {
      stdout: result.stdout,
      stderr: result.stderr,
      status: result.status,
      kcArgs: kcArgs,
      findings: result.stdout
        .split("\n")
        .filter((line) => {
          return line.startsWith("FINDING ");
        })
        .map((line) => {
          return line.slice("FINDING ".length);
        }),
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

// The HTTPRoute as the chart renders it, which the Gateway eg has taken.
const takenHttpRoute = {
  backend: "oneuptime-nginx",
  status: "eg|True|Accepted|True|ResolvedRefs\n",
};

const hasBash = spawnSync("bash", ["--version"]).status === 0;
const describeWithBash = hasBash ? describe : describe.skip;

describeWithBash("diagnose.sh checks the release's Gateway API routes", () => {
  test("without the HTTPRoute it says people do not come in that way, and checks nothing more", () => {
    const result = runRoutes({ routes: {} });

    expect(result.status).toBe(0);
    expect(result.findings).toEqual([]);
    expect(result.stdout).toContain(
      "No HTTPRoute oneuptime-http: people do not come in through Gateway API routes (gatewayApi.enabled).",
    );
    expect(result.kcArgs).not.toContain("get deployment");
  });

  test("a cluster without Gateway API is said so", () => {
    const result = runRoutes({
      routes: {
        "httproute oneuptime-http": {
          error: 'error: the server doesn\'t have a resource type "httproute"',
        },
      },
    });

    expect(result.findings).toEqual([]);
    expect(result.stdout).toContain(
      "This cluster serves no Gateway API routes (no HTTPRoute resource type), so OneUptime has none.",
    );
  });

  test("a route it cannot read is said so, never reported healthy", () => {
    const result = runRoutes({
      routes: {
        "httproute oneuptime-http": {
          error:
            'Error from server (Forbidden): httproutes.gateway.networking.k8s.io "oneuptime-http" is forbidden: User "x" cannot get resource "httproutes"',
        },
      },
    });

    // Listed under COULD NOT CHECK (#12816).
    expect(result.findings).toEqual([
      expect.stringMatching(
        /^SKIP\|gateway-api\|Could not read the HTTPRoute oneuptime-http, so this does not check the routes \(Error from server \(Forbidden\)/,
      ),
    ]);
    expect(result.stdout).toContain(
      "Could not read the HTTPRoute oneuptime-http, so this does not check the routes: Error from server (Forbidden)",
    );
    expect(result.stdout).not.toContain("OK ");
  });

  test("what the chart sets up behind a Gateway that took the route passes", () => {
    const result = runRoutes({
      routes: { "httproute oneuptime-http": takenHttpRoute },
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.findings).toEqual([]);
    expect(result.stdout).toContain(
      "HTTPRoute oneuptime-http: to the Service oneuptime-nginx",
    );
    expect(result.stdout).toContain(
      "OK    The Gateway eg takes the HTTPRoute oneuptime-http",
    );
    expect(result.stdout).toContain(
      "OK    TRUSTED_PROXY_HOPS is 2 behind the Gateway, and oneuptime-nginx is internal (ClusterIP)",
    );
    // The routes the chart renders only when their values are on are not
    // missed when they are off.
    expect(result.stdout).not.toContain("oneuptime-custom-domains");
    expect(result.stdout).not.toContain("oneuptime-otlp-grpc");
    // It asks for exactly what it reads.
    expect(result.kcArgs).toContain(
      'get httproute oneuptime-http -o jsonpath={range .status.parents[*]}{.parentRef.name}|{.conditions[?(@.type=="Accepted")].status}|{.conditions[?(@.type=="Accepted")].reason}|{.conditions[?(@.type=="ResolvedRefs")].status}|{.conditions[?(@.type=="ResolvedRefs")].reason}{"\\n"}{end}',
    );
  });

  test("a Gateway that refuses the route is critical, with what its reason means", () => {
    const result = runRoutes({
      routes: {
        "httproute oneuptime-http": {
          backend: "oneuptime-nginx",
          status: "eg|False|NotAllowedByListeners|True|ResolvedRefs\n",
        },
      },
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.findings).toEqual([
      "CRIT|gateway-api|The Gateway eg refuses the HTTPRoute oneuptime-http (Accepted False, NotAllowedByListeners), so nobody reaches OneUptime that way: no listener of the Gateway takes routes from namespace oneuptime: a listener's allowedRoutes must let it attach (from: All, or a selector that matches it).|kubectl describe httproute oneuptime-http --namespace oneuptime gives the Gateway's own words. Then set gatewayApi.parentRefs and gatewayApi.hostnames to a listener and names the Gateway takes, or change the Gateway, and run helm upgrade.",
    ]);
    expect(result.stdout).toContain(
      "CRIT  The Gateway eg refuses the HTTPRoute oneuptime-http: NotAllowedByListeners",
    );
  });

  test("so is one that cannot reach the Service the route forwards to", () => {
    const result = runRoutes({
      routes: {
        "httproute oneuptime-http": {
          backend: "oneuptime-nginx",
          status: "eg|True|Accepted|False|BackendNotFound\n",
        },
      },
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.findings).toEqual([
      "CRIT|gateway-api|The Gateway eg accepts the HTTPRoute oneuptime-http but cannot reach the Service it forwards to (ResolvedRefs False, BackendNotFound), so it answers every request with an error: the Service the route forwards to does not exist.|kubectl describe httproute oneuptime-http --namespace oneuptime gives the Gateway's own words; kubectl get services --namespace oneuptime lists the Services the chart made.",
    ]);
  });

  test("a route no Gateway has taken is a warning", () => {
    const result = runRoutes({
      routes: {
        "httproute oneuptime-http": { backend: "oneuptime-nginx", status: "" },
      },
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.findings).toEqual([
      "WARN|gateway-api|No Gateway has taken the HTTPRoute oneuptime-http: its status names none, so no controller routes anyone by it. gatewayApi.parentRefs may name a Gateway that does not exist, or one whose controller is not running.|Check that kubectl get gateways --all-namespaces lists the Gateway gatewayApi.parentRefs names, and that it is PROGRAMMED. kubectl describe httproute oneuptime-http --namespace oneuptime shows the route as the cluster has it.",
    ]);
  });

  test("and so is one a Gateway has not accepted yet", () => {
    const result = runRoutes({
      routes: {
        "httproute oneuptime-http": {
          backend: "oneuptime-nginx",
          status: "eg|Unknown|Pending||\n",
        },
      },
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.findings).toHaveLength(1);
    expect(result.findings[0]).toContain(
      "WARN|gateway-api|The Gateway eg has not accepted the HTTPRoute oneuptime-http yet (Unknown, Pending)",
    );
  });

  test("each Gateway the route attaches to is judged on its own", () => {
    const result = runRoutes({
      routes: {
        "httproute oneuptime-http": {
          backend: "oneuptime-nginx",
          status:
            "eg|True|Accepted|True|ResolvedRefs\ninternal|False|NoMatchingListenerHostname|True|ResolvedRefs\n",
        },
      },
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.stdout).toContain(
      "OK    The Gateway eg takes the HTTPRoute oneuptime-http",
    );
    expect(result.findings).toHaveLength(1);
    expect(result.findings[0]).toContain(
      "CRIT|gateway-api|The Gateway internal refuses the HTTPRoute oneuptime-http (Accepted False, NoMatchingListenerHostname), so nobody reaches OneUptime that way: no listener of the Gateway takes the route's names",
    );
  });

  test("the GRPCRoute and the route for custom domains are checked when they are there", () => {
    const result = runRoutes({
      routes: {
        "httproute oneuptime-http": takenHttpRoute,
        "httproute oneuptime-custom-domains": {
          status: "eg|True|Accepted|True|ResolvedRefs\n",
        },
        "grpcroute oneuptime-otlp-grpc": {
          status: "eg|False|NotAllowedByListeners|True|ResolvedRefs\n",
        },
      },
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.stdout).toContain(
      "OK    The Gateway eg takes the HTTPRoute oneuptime-custom-domains",
    );
    expect(result.findings).toHaveLength(1);
    expect(result.findings[0]).toContain(
      "CRIT|gateway-api|The Gateway eg refuses the GRPCRoute oneuptime-otlp-grpc (Accepted False, NotAllowedByListeners)",
    );
    expect(result.findings[0]).toContain(
      "kubectl describe grpcroute oneuptime-otlp-grpc --namespace oneuptime",
    );
  });

  test("a cluster without GRPCRoutes says nothing of the GRPCRoute", () => {
    const result = runRoutes({
      routes: {
        "httproute oneuptime-http": takenHttpRoute,
        "grpcroute oneuptime-otlp-grpc": {
          error: 'error: the server doesn\'t have a resource type "grpcroute"',
        },
      },
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.findings).toEqual([]);
    expect(result.stdout).not.toContain("GRPCRoute");
  });

  test("one hop behind the Gateway and the gateway makes every visitor one visitor", () => {
    const result = runRoutes({
      routes: { "httproute oneuptime-http": takenHttpRoute },
      hops: 1,
      service: "ClusterIP|",
    });

    expect(result.findings).toEqual([
      "WARN|gateway-api|TRUSTED_PROXY_HOPS is 1, below the 2 that visitors who come through your Gateway need, so OneUptime sees them all at one address: one visitor's failed sign-ins lock out the others, and IP allowlists match nobody.|Remove trustedProxyHops from your Helm values so the chart sets it for a Gateway, with gatewayApi.extraProxyHops, or set it to 2 (1 more for each proxy or CDN in front of the Gateway), and make the gateway's Service internal (nginx.service.type ClusterIP). Then run helm upgrade.",
    ]);
  });

  test("the gateway's own LoadBalancer beside the Gateway is critical once the hops are past 1", () => {
    const result = runRoutes({
      routes: { "httproute oneuptime-http": takenHttpRoute },
      hops: 2,
      service: "LoadBalancer|",
    });

    expect(result.findings).toEqual([
      "CRIT|gateway-api|The gateway's own Service, oneuptime-nginx (LoadBalancer), takes visitors from outside the cluster around your Gateway, and with TRUSTED_PROXY_HOPS at 2 whoever connects to it directly chooses the address OneUptime sees: IP allowlists and sign-in limits stop meaning anything.|Point DNS records, the CNAME records of status pages and dashboards on custom domains, probes and OpenTelemetry exporters at your Gateway. Then run helm upgrade with nginx.service.type=ClusterIP and without nginx.service.externalIPs: the chart then sets trustedProxyHops for a Gateway, with gatewayApi.extraProxyHops.",
    ]);
  });

  test("routes to the app itself count no gateway", () => {
    const result = runRoutes({
      routes: {
        "httproute oneuptime-http": {
          backend: "oneuptime-app",
          status: "eg|True|Accepted|True|ResolvedRefs\n",
        },
      },
      hops: 1,
      service: null,
    });

    expect(result.findings).toEqual([]);
    expect(result.stdout).toContain(
      "OK    TRUSTED_PROXY_HOPS is 1 behind the Gateway",
    );
    expect(result.kcArgs).not.toContain("get service");
  });

  test("the check runs after the Ingress's, before the gateway's log check", () => {
    const source = fs.readFileSync(DIAGNOSE, "utf8");
    const main = source.slice(source.lastIndexOf("\ndiscover\n"));

    expect(main).toContain(
      "\ncheck_routing\ncheck_gateway_routes\ncheck_ingress\n",
    );
  });
});
