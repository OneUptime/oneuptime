"use strict";

/**
 * HelmChart/Public/diagnose.sh checks the gateway Service's external address
 * (check_gateway_address, #12871). A LoadBalancer Service shows EXTERNAL-IP
 * <pending> until something gives it an address: a cloud's load balancer, or
 * on bare metal MetalLB, from the pool its address-pool annotation names
 * (metalLb.ipAddressPool). Until then nobody reaches OneUptime through it:
 *
 *   - a LoadBalancer Service without an address, from its load balancer or
 *     its externalIPs, is a warning, which says
 *     what to check in MetalLB when the Service asks for one of its pools,
 *     and how to get an address on bare metal when it does not;
 *   - one with an address is fine, and a ClusterIP or NodePort Service has
 *     no address of its own to check;
 *   - what it cannot read is said so, never reported healthy.
 *
 * The script's functions are sourced with a fake kubectl (kc), so nothing
 * reaches a cluster.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "../..");
const DIAGNOSE = path.join(REPO_ROOT, "HelmChart/Public/diagnose.sh");

/*
 * Runs check_gateway_address against a gateway Service described by
 * `service`: { type, addresses, pool, legacyPool } as the jsonpath reads them
 * (type|addresses|pool legacyPool), or { error } for what kubectl says when
 * it cannot read it. Returns the script's output and the findings it added.
 */
const runAddress = (service) => {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "diagnose-gateway-address-"),
  );
  const write = (name, text) => {
    fs.writeFileSync(path.join(directory, name), text || "");
  };

  try {
    if (service.error) {
      write("service.err", service.error);
    } else {
      write(
        "service.txt",
        `${service.type || ""}|${service.addresses || ""}|${service.pool || ""} ${service.legacyPool || ""}`,
      );
    }

    const d = directory;
    const script = [
      `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
      "NAMESPACE=oneuptime",
      "RELEASE=oneuptime",
      "kc() {",
      `  echo "$@" >> "${d}/kc-args.txt"`,
      '  case "$1 $2 $3" in',
      '    "get service oneuptime-nginx")',
      `      if [ -f "${d}/service.err" ]; then cat "${d}/service.err" >&2; return 1; fi`,
      `      cat "${d}/service.txt" ;;`,
      "    *) return 1 ;;",
      "  esac",
      "}",
      "check_gateway_address",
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

const pendingFix =
  "kubectl describe service oneuptime-nginx --namespace oneuptime shows why. In a cloud, the cloud's load balancer gives it one. On bare metal, or a cluster without a load balancer, nothing does: install MetalLB and set metalLb.ipAddressPool (see \"MetalLB\" in the chart's docs/configuration.md), or set nginx.service.type to NodePort. Then run helm upgrade.";

const poolFix = (pool) => {
  return `kubectl describe service oneuptime-nginx --namespace oneuptime shows MetalLB's reason. Check that MetalLB runs, and that the pool ${pool} exists and has an address no other Service holds (kubectl get ipaddresspools --all-namespaces). The chart creates that pool from metalLb.ipAddressPool.addresses: see "MetalLB" in the chart's docs/configuration.md.`;
};

describe("diagnose.sh: the gateway Service's address", () => {
  test("reads the gateway Service's type, addresses and MetalLB pool", () => {
    const result = runAddress({ type: "ClusterIP" });

    expect(result.status).toBe(0);
    expect(result.kcArgs).toContain(
      "get service oneuptime-nginx -o jsonpath={.spec.type}|{.status.loadBalancer.ingress[*].ip} {.status.loadBalancer.ingress[*].hostname} {.spec.externalIPs[*]}|{.metadata.annotations.metallb\\.io/address-pool} {.metadata.annotations.metallb\\.universe\\.tf/address-pool}",
    );
  });

  test("warns when a LoadBalancer Service has no address, and says how to get one", () => {
    const result = runAddress({ type: "LoadBalancer" });

    expect(result.status).toBe(0);
    expect(result.stdout).toContain(
      "The Service oneuptime-nginx has no external address yet (EXTERNAL-IP <pending>)",
    );
    expect(result.findings).toEqual([
      `WARN|nginx|The Service oneuptime-nginx has no external address yet (EXTERNAL-IP <pending>), so nobody reaches OneUptime through it.|${pendingFix}`,
    ]);
  });

  test("says what to check in MetalLB when the Service asks for its pool", () => {
    const result = runAddress({
      type: "LoadBalancer",
      pool: "oneuptime-metallb-address-pool",
      legacyPool: "oneuptime-metallb-address-pool",
    });

    expect(result.findings).toEqual([
      `WARN|nginx|The Service oneuptime-nginx has no external address yet (EXTERNAL-IP <pending>), so nobody reaches OneUptime through it: MetalLB has given it none from the pool oneuptime-metallb-address-pool.|${poolFix("oneuptime-metallb-address-pool")}`,
    ]);
  });

  test("reads the pool from MetalLB's older annotation alone", () => {
    const result = runAddress({
      type: "LoadBalancer",
      legacyPool: "my-pool",
    });

    expect(result.findings).toEqual([
      `WARN|nginx|The Service oneuptime-nginx has no external address yet (EXTERNAL-IP <pending>), so nobody reaches OneUptime through it: MetalLB has given it none from the pool my-pool.|${poolFix("my-pool")}`,
    ]);
  });

  test("passes a LoadBalancer Service with an address", () => {
    const result = runAddress({
      type: "LoadBalancer",
      addresses: "203.0.113.7 ",
    });

    expect(result.stdout).toContain(
      "The Service oneuptime-nginx has the external address 203.0.113.7",
    );
    expect(result.stdout).not.toContain("MetalLB");
    expect(result.findings).toEqual([]);
  });

  test("names the MetalLB pool the address came from", () => {
    const result = runAddress({
      type: "LoadBalancer",
      addresses: "192.0.2.10 ",
      pool: "oneuptime-metallb-address-pool",
      legacyPool: "oneuptime-metallb-address-pool",
    });

    expect(result.stdout).toContain(
      "The Service oneuptime-nginx has the external address 192.0.2.10, from the MetalLB pool oneuptime-metallb-address-pool",
    );
    expect(result.findings).toEqual([]);
  });

  test("passes a load balancer that gives a name rather than an address", () => {
    const result = runAddress({
      type: "LoadBalancer",
      addresses: " a1b2c3.elb.us-east-1.amazonaws.com",
    });

    expect(result.stdout).toContain(
      "The Service oneuptime-nginx has the external address a1b2c3.elb.us-east-1.amazonaws.com",
    );
    expect(result.findings).toEqual([]);
  });

  test("counts the Service's externalIPs as its addresses", () => {
    const result = runAddress({
      type: "LoadBalancer",
      addresses: "  198.51.100.4",
    });

    expect(result.stdout).toContain(
      "The Service oneuptime-nginx has the external address 198.51.100.4",
    );
    expect(result.findings).toEqual([]);
  });

  test("has no address to check on a ClusterIP or NodePort Service", () => {
    for (const type of ["ClusterIP", "NodePort"]) {
      const result = runAddress({ type: type });

      expect(result.stdout).toContain(
        `The Service oneuptime-nginx is ${type}, so it has no external address of its own to check.`,
      );
      expect(result.findings).toEqual([]);
    }
  });

  test("says when the chart's gateway is off", () => {
    const result = runAddress({
      error:
        'Error from server (NotFound): services "oneuptime-nginx" not found',
    });

    expect(result.stdout).toContain(
      "No Service oneuptime-nginx: the chart's gateway is off (nginx.enabled), so it has no address to check.",
    );
    expect(result.findings).toEqual([]);
  });

  test("says it could not check what it cannot read, rather than pass it", () => {
    const result = runAddress({
      error:
        'Error from server (Forbidden): services "oneuptime-nginx" is forbidden: User "viewer" cannot get resource "services"',
    });

    expect(result.stdout).toContain(
      'Could not read the Service oneuptime-nginx, so this does not check its address: Error from server (Forbidden): services "oneuptime-nginx" is forbidden',
    );
    expect(result.stdout).not.toContain("has the external address");
    // Listed under COULD NOT CHECK, as WP21's checks list theirs (#12816).
    expect(result.findings).toEqual([
      expect.stringMatching(
        /^SKIP\|nginx\|Could not read the Service oneuptime-nginx, so this does not check its address \(Error from server \(Forbidden\)/,
      ),
    ]);
  });

  test("the check runs before the checks of how visitors reach OneUptime", () => {
    const source = fs.readFileSync(DIAGNOSE, "utf8");
    const main = source.slice(source.lastIndexOf("\ndiscover\n"));

    expect(main).toContain(
      "\ncheck_autoscaling\ncheck_gateway_address\ncheck_routing\n",
    );
  });
});
