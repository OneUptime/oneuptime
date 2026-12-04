"use strict";

/**
 * HelmChart/Public/diagnose.sh says how visitors reach OneUptime
 * (check_routing, #12855). Behind the release's Ingress it checks what the
 * chart sets up for the ingress controller in front of OneUptime:
 *
 *   - the address OneUptime reads for each visitor, TRUSTED_PROXY_HOPS, is at
 *     least what the Ingress's class needs (2 for nginx, traefik and alb, 3
 *     for gce and gce-internal, one less when the Ingress forwards to the app
 *     itself); with fewer, everyone who comes through the controller is one
 *     visitor;
 *   - the gateway's own Service is no second way in around the controller,
 *     where past one entry a visitor writes the address OneUptime reads;
 *   - ingress-nginx passes request bodies of up to 50m, where it refuses more
 *     than 1m by default.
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
 * Runs check_routing against a cluster described by `cluster`:
 *   ingress   the Ingress's class|annotated class|backend|body size|F5 body size,
 *             or null for none
 *   ingressError  what kubectl says when it cannot read the Ingress
 *   hops      the app Deployment's TRUSTED_PROXY_HOPS
 *   service   the gateway Service's type|externalIPs, or null for none
 * and returns the script's output and the findings it added.
 */
const runRouting = (cluster) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-routing-"));
  const write = (name, text) => {
    fs.writeFileSync(path.join(directory, name), text || "");
  };

  try {
    write("ingress.txt", cluster.ingress);
    write("ingress-error.txt", cluster.ingressError || "");
    write("hops.txt", cluster.hops === undefined ? "" : String(cluster.hops));
    write("service.txt", cluster.service);

    const script = [
      `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
      "NAMESPACE=oneuptime",
      "RELEASE=oneuptime",
      "kc() {",
      '  echo "$@" >> "' + directory + '/kc-args.txt"',
      '  case "$1 $2 $3" in',
      '    "get ingress oneuptime-ingress")',
      '      if [ -s "' +
        directory +
        '/ingress-error.txt" ]; then cat "' +
        directory +
        '/ingress-error.txt" >&2; return 1; fi',
      '      if [ ! -s "' +
        directory +
        '/ingress.txt" ]; then echo \'Error from server (NotFound): ingresses.networking.k8s.io "oneuptime-ingress" not found\' >&2; return 1; fi',
      '      cat "' + directory + '/ingress.txt" ;;',
      '    "get deployment oneuptime-app") cat "' + directory + '/hops.txt" ;;',
      '    "get service oneuptime-nginx")',
      '      if [ ! -s "' + directory + '/service.txt" ]; then return 1; fi',
      '      cat "' + directory + '/service.txt" ;;',
      "    *) return 1 ;;",
      "  esac",
      "}",
      "check_routing",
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

const hasBash = spawnSync("bash", ["--version"]).status === 0;
const describeWithBash = hasBash ? describe : describe.skip;

describeWithBash("diagnose.sh says how visitors reach OneUptime", () => {
  test("without an Ingress it says visitors come in through the gateway, and finds nothing", () => {
    const result = runRouting({ ingress: null });

    expect(result.status).toBe(0);
    expect(result.findings).toEqual([]);
    expect(result.stdout).toContain(
      "No Ingress oneuptime-ingress: visitors come in through the gateway's Service, oneuptime-nginx.",
    );
  });

  test("an Ingress it cannot read is said so, never reported healthy", () => {
    const result = runRouting({
      ingress: null,
      ingressError:
        'Error from server (Forbidden): ingresses.networking.k8s.io "oneuptime-ingress" is forbidden: User "x" cannot get resource "ingresses"',
    });

    // Listed under COULD NOT CHECK (#12816).
    expect(result.findings).toEqual([
      expect.stringMatching(
        /^SKIP\|ingress\|Could not read the Ingress oneuptime-ingress, so this does not check it \(Error from server \(Forbidden\)/,
      ),
    ]);
    expect(result.stdout).toContain(
      "Could not read the Ingress oneuptime-ingress, so this does not check it: Error from server (Forbidden)",
    );
    expect(result.stdout).not.toContain("OK ");
  });

  test("what the chart sets up behind ingress-nginx passes", () => {
    const result = runRouting({
      ingress: "nginx||oneuptime-nginx|50m|50m",
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.findings).toEqual([]);
    expect(result.stdout).toContain(
      "Ingress oneuptime-ingress: ingress class nginx, to the Service oneuptime-nginx",
    );
    expect(result.stdout).toContain(
      "OK    TRUSTED_PROXY_HOPS is 2 behind the Ingress, and oneuptime-nginx is internal (ClusterIP)",
    );
    expect(result.stdout).toContain(
      "OK    The Ingress lets ingress-nginx pass request bodies of up to 50m",
    );
    // It asks for exactly what it reads.
    expect(result.kcArgs).toContain(
      'get deployment oneuptime-app -o jsonpath={.spec.template.spec.containers[0].env[?(@.name=="TRUSTED_PROXY_HOPS")].value}',
    );
  });

  test("one hop behind ingress-nginx and the gateway makes every visitor one visitor", () => {
    const result = runRouting({
      ingress: "nginx||oneuptime-nginx|50m|",
      hops: 1,
      service: "ClusterIP|",
    });

    expect(result.findings).toEqual([
      "WARN|ingress|TRUSTED_PROXY_HOPS is 1, below the 2 that visitors who come through your ingress controller (ingress class nginx) need, so OneUptime sees them all at one address: one visitor's failed sign-ins lock out the others, and IP allowlists match nobody.|Remove trustedProxyHops from your Helm values so the chart sets it from ingress.className, or set it to 2 (1 more for each proxy or CDN in front of the controller), and make the gateway's Service internal (nginx.service.type ClusterIP). Then run helm upgrade.",
    ]);
  });

  test("Google's load balancers need 3, read from the annotation GKE uses", () => {
    const result = runRouting({
      ingress: "|gce|oneuptime-nginx||",
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.findings).toHaveLength(1);
    expect(result.findings[0]).toContain(
      "WARN|ingress|TRUSTED_PROXY_HOPS is 2, below the 3 that visitors who come through your ingress controller (ingress class gce) need",
    );
    // No body size check for a class that is not nginx.
    expect(result.stdout).not.toContain("request bodies");
  });

  test("an Ingress to the app itself counts no gateway", () => {
    const result = runRouting({
      ingress: "alb||oneuptime-app||",
      hops: 1,
      service: null,
    });

    expect(result.findings).toEqual([]);
    expect(result.stdout).toContain(
      "OK    TRUSTED_PROXY_HOPS is 1 behind the Ingress",
    );
    expect(result.kcArgs).not.toContain("get service");
  });

  test("a class it does not know needs at least the controller and the gateway", () => {
    const result = runRouting({
      ingress: "||oneuptime-nginx||",
      hops: 1,
      service: "ClusterIP|",
    });

    expect(result.findings).toHaveLength(1);
    expect(result.findings[0]).toContain(
      "TRUSTED_PROXY_HOPS is 1, below the at least 2 that visitors who come through your ingress controller (the cluster's default ingress class) need",
    );
  });

  test("the gateway's own LoadBalancer beside the Ingress is a warning while the hops stay at 1", () => {
    const result = runRouting({
      ingress: "nginx||oneuptime-nginx|50m|",
      hops: 1,
      service: "LoadBalancer|",
    });

    expect(result.findings).toEqual([
      "WARN|ingress|The gateway's own Service, oneuptime-nginx (LoadBalancer), takes visitors from outside the cluster around your ingress controller, so TRUSTED_PROXY_HOPS stays at 1 and OneUptime sees everyone who comes through the controller at one address.|Point DNS records, the CNAME records of status pages and dashboards on custom domains, probes and OpenTelemetry exporters at your ingress controller. Then run helm upgrade with nginx.service.type=ClusterIP and without nginx.service.externalIPs: the chart then sets trustedProxyHops from ingress.className.",
    ]);
  });

  test("and critical once the hops are past 1, since whoever connects to it chooses their address", () => {
    const result = runRouting({
      ingress: "nginx||oneuptime-nginx|50m|",
      hops: 2,
      service: "NodePort|",
    });

    expect(result.findings).toHaveLength(1);
    expect(result.findings[0]).toContain(
      "CRIT|ingress|The gateway's own Service, oneuptime-nginx (NodePort), takes visitors from outside the cluster around your ingress controller, and with TRUSTED_PROXY_HOPS at 2 whoever connects to it directly chooses the address OneUptime sees",
    );
  });

  test("externalIPs make an internal gateway a way in too", () => {
    const result = runRouting({
      ingress: "traefik||oneuptime-nginx||",
      hops: 2,
      service: 'ClusterIP|["203.0.113.5"]',
    });

    expect(result.findings).toHaveLength(1);
    expect(result.findings[0]).toContain(
      "CRIT|ingress|The gateway's own Service, oneuptime-nginx (ClusterIP)",
    );
  });

  test("a gateway Service it cannot read is said so, and the hops are not judged", () => {
    const result = runRouting({
      ingress: "nginx||oneuptime-nginx|50m|",
      hops: 1,
      service: null,
    });

    expect(result.findings).toEqual([]);
    expect(result.stdout).toContain(
      "Could not read the Service oneuptime-nginx the Ingress forwards to, so this does not check TRUSTED_PROXY_HOPS",
    );
  });

  test("a hop count it cannot read is said so", () => {
    const result = runRouting({
      ingress: "nginx||oneuptime-nginx|50m|",
      service: "ClusterIP|",
    });

    expect(result.findings).toEqual([]);
    expect(result.stdout).toContain(
      "Could not read TRUSTED_PROXY_HOPS from the Deployment oneuptime-app",
    );
  });

  test("ingress-nginx's own 1m limit is a warning", () => {
    const result = runRouting({
      ingress: "nginx||oneuptime-nginx||",
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.findings).toEqual([
      "WARN|ingress|The Ingress lets ingress-nginx refuse request bodies over 1m (its default, with no proxy-body-size annotation): OpenTelemetry batches, profiles and attachments over it fail with HTTP 413 before they reach OneUptime.|Set nginx.ingress.kubernetes.io/proxy-body-size to 50m in ingress.annotations, or remove it from your Helm values so the chart sets it for className nginx. Then run helm upgrade.",
    ]);
  });

  test("so is a limit set below 50m", () => {
    const result = runRouting({
      ingress: "nginx||oneuptime-nginx|8M|",
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.findings).toHaveLength(1);
    expect(result.findings[0]).toContain(
      "refuse request bodies over 8M (its proxy-body-size annotation)",
    );
  });

  test("no limit, or a larger one, passes", () => {
    const unlimited = runRouting({
      ingress: "nginx||oneuptime-nginx|0|",
      hops: 2,
      service: "ClusterIP|",
    });
    const larger = runRouting({
      ingress: "nginx||oneuptime-nginx|1g|",
      hops: 2,
      service: "ClusterIP|",
    });

    expect(unlimited.findings).toEqual([]);
    expect(unlimited.stdout).toContain(
      "OK    The Ingress lets ingress-nginx pass request bodies of any size",
    );
    expect(larger.findings).toEqual([]);
  });

  test("a limit it cannot read is said so, never reported as passing", () => {
    const result = runRouting({
      ingress: "nginx||oneuptime-nginx|1.5g|",
      hops: 2,
      service: "ClusterIP|",
    });

    expect(result.findings).toEqual([]);
    expect(result.stdout).toContain(
      "Could not read the Ingress's body size limit, 1.5g",
    );
  });

  test("the check runs before the gateway's log check", () => {
    const source = fs.readFileSync(DIAGNOSE, "utf8");
    const main = source.slice(source.lastIndexOf("\ndiscover\n"));

    expect(main).toContain(
      "\ncheck_routing\ncheck_gateway_routes\ncheck_ingress\n",
    );
  });
});
