"use strict";

/**
 * HelmChart/Public/configure.sh (#12868): the Helm chart's counterpart of the
 * Docker Compose installer's questions. It reads the cluster, asks the
 * install questions, and writes a commented values.yaml the chart takes.
 *
 * Held here, against a fake cluster (Tests/Ops/Utils/FakeConfigureCluster.js)
 * and the chart itself, rendered with real helm (on PATH; CI has it):
 *
 *   - it reads the cluster and changes nothing there;
 *   - with no default StorageClass, it says so and offers the classes it
 *     found;
 *   - for "my ingress controller, TLS at the ingress", the values render an
 *     Ingress for the address, an internal gateway, the visitor's address
 *     two entries in, and https:// links (kind itself is not run here);
 *   - scale: auto's choice follows the thresholds the chart keeps, which
 *     Scripts/Install/HelmScaleProfiles.js reads, and a named size is
 *     written where helm template renders the chart (Argo CD) or the nodes
 *     may not be listed;
 *   - for a GitOps tool that renders with helm template, the keys go in a
 *     Secret oneuptime-secrets.sh makes, so two renders are the same;
 *   - databases of your own, the load balancers, Gateways, Pod Security,
 *     KEDA and CloudNativePG, and DNS;
 *   - what it refuses and what it keeps;
 *   - its text: what the bash 3.2 of macOS parses.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const {
  quantityBytes,
  quantityMillicores,
  readScaleProfiles,
} = require("../../Scripts/Install/HelmScaleProfiles");
const {
  CHART,
  CONFIGURE,
  KIB_PER_GIB,
  gateway,
  ingressClass,
  loadBalancer,
  named,
  namespace,
  node,
  runConfigure,
  storageClass,
} = require("./Utils/FakeConfigureCluster");

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "configure.sh is not run: it checks its values with helm, which is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

const HOST = "oneuptime.example.com";

// kind, with ingress-nginx as its default ingress class and local-path
// storage as its default StorageClass.
const kindCluster = (overrides) => {
  return {
    context: "kind-oneuptime",
    nodes: [
      node("oneuptime-control-plane", {
        provider: "kind",
        cpu: 8,
        memory: 16 * KIB_PER_GIB,
      }),
    ],
    ingressclasses: [ingressClass("nginx", "k8s.io/ingress-nginx", true)],
    storageclasses: [storageClass("standard", "rancher.io/local-path", true)],
    ...overrides,
  };
};

// Every answer given, so that a test asks only what it is about.
const ANSWERED = {
  ONEUPTIME_HOST: HOST,
  ONEUPTIME_EXPOSURE: "ingress",
  ONEUPTIME_INGRESS_CLASS: "nginx",
  ONEUPTIME_TLS: "external",
  ONEUPTIME_PROXIES_IN_FRONT: "0",
  ONEUPTIME_GITOPS: "no",
  ONEUPTIME_SCALE: "small",
  ONEUPTIME_EXTERNAL_POSTGRES: "no",
  ONEUPTIME_EXTERNAL_CLICKHOUSE: "no",
  ONEUPTIME_EXTERNAL_VALKEY: "no",
};

// The values file's comments as one text, without the line breaks that wrap
// them.
const commentsOf = (run) => {
  expect(run.values).not.toBeNull();
  return run.values
    .split("\n")
    .filter((line) => {
      return line.startsWith("#");
    })
    .map((line) => {
      return line.replace(/^#\s*/, "");
    })
    .join(" ");
};

const valuesOf = (run) => {
  expect(run.values).not.toBeNull();
  return yaml.load(run.values);
};

// What the chart renders of a values file: its text and its objects.
const render = (valuesText) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "configure-render-"));
  const file = path.join(dir, "values.yaml");

  fs.writeFileSync(file, valuesText);

  const result = spawnSync(
    "helm",
    ["template", "oneuptime", CHART, "--namespace", "oneuptime", "-f", file],
    { encoding: "utf8", maxBuffer: 256 * 1024 * 1024 },
  );

  fs.rmSync(dir, { recursive: true, force: true });

  if (result.status !== 0) {
    throw new Error(`helm template refused the values:\n${result.stderr}`);
  }

  return {
    text: result.stdout,
    objects: yaml.loadAll(result.stdout).filter(Boolean),
  };
};

const objectOf = (rendered, kind, name) => {
  const found = rendered.objects.find((object) => {
    return object.kind === kind && (!name || object.metadata.name === name);
  });

  expect(found).toBeDefined();
  return found;
};

// The env of the app's container, by name.
const appEnv = (rendered) => {
  const app = objectOf(rendered, "Deployment", "oneuptime-app");
  const env = {};

  app.spec.template.spec.containers[0].env.forEach((entry) => {
    env[entry.name] = entry.value;
  });
  return env;
};

const expectTakenByTheChart = (run) => {
  expect(run.output).toMatch(/The chart \([^)]+\) takes them\./);
  expect(run.status).toBe(0);
};

describeWithHelm("configure.sh reads the cluster", () => {
  test("and changes nothing there: kubectl get, the context's name and the API's groups, each with a timeout", () => {
    const run = runConfigure({
      cluster: kindCluster(),
      env: { ONEUPTIME_HOST: HOST },
    });

    expectTakenByTheChart(run);
    expect(run.calls.length).toBeGreaterThan(10);
    run.calls.forEach((call) => {
      expect(call).toMatch(
        /^--request-timeout=15s (get |config current-context$|api-resources --api-group=)/,
      );
    });
  });

  test("of the kubectl context ONEUPTIME_KUBE_CONTEXT names, and says which in the values", () => {
    const run = runConfigure({
      cluster: kindCluster({ context: "not-this-one" }),
      env: { ONEUPTIME_HOST: HOST, ONEUPTIME_KUBE_CONTEXT: "staging" },
    });

    expectTakenByTheChart(run);
    run.calls.forEach((call) => {
      expect(call).toMatch(/^--context staging --request-timeout=15s /);
    });
    expect(commentsOf(run)).toContain(
      "for the cluster of kubectl context staging,",
    );
  });

  /*
   * #22198: in a pod kubectl has no context, and reads the pod's service
   * account only while no flag changes its configuration. With a time limit it
   * asked localhost, and the cluster was never read.
   */
  test("from inside a pod, where kubectl has no context: without the time limit, which keeps kubectl from the cluster", () => {
    const run = runConfigure({
      cluster: kindCluster({ context: null }),
      env: { ONEUPTIME_HOST: HOST },
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain("kubectl context (none), namespace");
    expect(run.output).not.toContain("kubectl cannot reach your cluster");
    expect(commentsOf(run)).toContain("for the cluster of kubectl context");
    expect(run.calls[0]).toBe("--request-timeout=15s config current-context");
    expect(run.calls.length).toBeGreaterThan(10);
    run.calls.slice(1).forEach((call) => {
      expect(call).toMatch(/^(get |api-resources --api-group=)/);
    });
  });

  test("it cannot reach: says so, and writes the values from the answers alone", () => {
    const run = runConfigure({
      cluster: kindCluster({ unreachable: true }),
      env: {
        ...ANSWERED,
        ONEUPTIME_EXPOSURE: "loadBalancer",
        ONEUPTIME_TLS: "letsEncrypt",
      },
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain("kubectl cannot reach your cluster");
    expect(commentsOf(run)).toContain("without reading a cluster");
    expect(valuesOf(run)).toMatchObject({
      host: HOST,
      exposure: "loadBalancer",
      tls: "letsEncrypt",
    });
  });
});

describeWithHelm("configure.sh and StorageClasses", () => {
  const twoClasses = [
    storageClass("standard", "rancher.io/local-path", false),
    storageClass("fast", "pd.csi.storage.gke.io", false),
  ];

  test("with no default StorageClass, says so and offers the classes the cluster has", () => {
    const run = runConfigure({
      cluster: kindCluster({ storageclasses: twoClasses }),
      env: ANSWERED,
      answers: ["2"],
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain(
      "This cluster has no default StorageClass, so the databases' volumes would wait for one. These are the classes it has: standard (rancher.io/local-path), fast (pd.csi.storage.gke.io).",
    );
    expect(run.output).toMatch(
      /Which StorageClass for the databases' volumes\?\n\s+1\) standard\s+rancher\.io\/local-path\n\s+2\) fast\s+pd\.csi\.storage\.gke\.io\n/,
    );
    expect(valuesOf(run).global).toEqual({ storageClass: "fast" });
    expect(render(run.values).text).toMatch(/storageClassName: "?fast"?\n/);
  });

  test("with nobody to ask, says to name one, or takes ONEUPTIME_STORAGE_CLASS", () => {
    const unnamed = runConfigure({
      cluster: kindCluster({ storageclasses: twoClasses }),
      env: ANSWERED,
    });

    expect(unnamed.output).toContain(
      "Set ONEUPTIME_STORAGE_CLASS to one of them and run this again, or name it in global.storageClass.",
    );
    expect(valuesOf(unnamed).global).toBeUndefined();

    const named = runConfigure({
      cluster: kindCluster({ storageclasses: twoClasses }),
      env: { ...ANSWERED, ONEUPTIME_STORAGE_CLASS: "standard" },
    });

    expectTakenByTheChart(named);
    expect(valuesOf(named).global).toEqual({ storageClass: "standard" });
  });

  test("with no StorageClass at all, says what to install", () => {
    const run = runConfigure({
      cluster: kindCluster({ storageclasses: [] }),
      env: ANSWERED,
    });

    expect(run.output).toContain(
      "This cluster has no StorageClass, so the databases' volumes would never be made",
    );
  });

  test("that you may not list: turns the chart's check of them at install off", () => {
    const run = runConfigure({
      cluster: kindCluster({ refused: ["list storageclasses"] }),
      env: ANSWERED,
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain(
      "You may not list the cluster's StorageClasses",
    );
    expect(valuesOf(run).global).toEqual({ storageClassCheck: false });
  });

  test("with the default one, says it is used and sets none", () => {
    const run = runConfigure({ cluster: kindCluster(), env: ANSWERED });

    expect(run.output).toContain(
      "The databases' volumes use the default StorageClass, standard.",
    );
    expect(valuesOf(run).global).toBeUndefined();
  });
});

describeWithHelm("configure.sh and how people reach OneUptime", () => {
  test("your ingress controller, TLS at the ingress: an Ingress for the address, an internal gateway, the visitor's address two in, https links", () => {
    // The questions in order: the address, how people reach OneUptime, the
    // ingress class, where HTTPS ends, proxies in front, GitOps, the size,
    // and a database of your own for each of the three.
    const run = runConfigure({
      cluster: kindCluster(),
      answers: [
        HOST,
        "ingress",
        "",
        "external",
        "",
        "",
        "small",
        "no",
        "no",
        "no",
      ],
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain(
      "On kind, a LoadBalancer Service gets an address only while cloud-provider-kind runs.",
    );
    expect(valuesOf(run)).toEqual({
      host: HOST,
      exposure: "ingress",
      tls: "external",
      ingress: {
        className: "nginx",
        tls: [{ secretName: "oneuptime-tls", hosts: [HOST] }],
      },
      scale: "small",
    });

    const rendered = render(run.values);
    const ingress = objectOf(rendered, "Ingress");

    expect(ingress.spec.ingressClassName).toBe("nginx");
    expect(ingress.spec.rules[0].host).toBe(HOST);
    expect(ingress.spec.rules[0].http.paths[0].backend.service.name).toBe(
      "oneuptime-nginx",
    );
    expect(ingress.spec.tls).toEqual([
      { secretName: "oneuptime-tls", hosts: [HOST] },
    ]);
    expect(objectOf(rendered, "Service", "oneuptime-nginx").spec.type).toBe(
      "ClusterIP",
    );
    expect(appEnv(rendered)).toMatchObject({
      TRUSTED_PROXY_HOPS: "2",
      HTTP_PROTOCOL: "https",
    });
  });

  test("a ClusterIssuer of cert-manager's gets the Ingress its certificate", () => {
    const run = runConfigure({
      cluster: kindCluster({
        clusterissuers: [
          named("letsencrypt-staging"),
          named("letsencrypt-prod"),
        ],
      }),
      env: ANSWERED,
    });

    expectTakenByTheChart(run);
    expect(valuesOf(run).ingress.annotations).toEqual({
      "cert-manager.io/cluster-issuer": "letsencrypt-prod",
    });
    expect(
      objectOf(render(run.values), "Ingress").metadata.annotations[
        "cert-manager.io/cluster-issuer"
      ],
    ).toBe("letsencrypt-prod");
  });

  test("Google Cloud: the chart's own load balancer, keeping each visitor's address, and Let's Encrypt's certificate", () => {
    const run = runConfigure({
      cluster: {
        nodes: [
          node("gke-a", { provider: "gce" }),
          node("gke-b", { provider: "gce" }),
        ],
        storageclasses: [
          storageClass("standard-rwo", "pd.csi.storage.gke.io", true),
        ],
      },
      env: {
        ONEUPTIME_HOST: HOST,
        ONEUPTIME_LETS_ENCRYPT_EMAIL: "ops@example.com",
      },
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain(
      "Google Cloud gives LoadBalancer Services an address.",
    );
    expect(valuesOf(run)).toMatchObject({
      exposure: "loadBalancer",
      tls: "letsEncrypt",
      letsEncrypt: { email: "ops@example.com" },
      nginx: { service: { externalTrafficPolicy: "Local" } },
    });

    const rendered = render(run.values);
    const service = objectOf(rendered, "Service", "oneuptime-nginx");

    expect(service.spec.type).toBe("LoadBalancer");
    expect(service.spec.externalTrafficPolicy).toBe("Local");
    expect(appEnv(rendered).HTTP_PROTOCOL).toBe("https");
  });

  test("AWS: a Network Load Balancer, which passes each visitor's address through", () => {
    const run = runConfigure({
      cluster: { nodes: [node("ip-10-0-0-1", { provider: "aws" })] },
      env: { ONEUPTIME_HOST: HOST },
    });

    expectTakenByTheChart(run);
    expect(valuesOf(run).nginx.service).toEqual({
      annotations: {
        "service.beta.kubernetes.io/aws-load-balancer-type": "nlb",
      },
      externalTrafficPolicy: "Local",
    });

    const service = objectOf(render(run.values), "Service", "oneuptime-nginx");

    expect(
      service.metadata.annotations[
        "service.beta.kubernetes.io/aws-load-balancer-type"
      ],
    ).toBe("nlb");
    expect(service.spec.externalTrafficPolicy).toBe("Local");
  });

  test("MetalLB without an address pool: the chart makes one, from the addresses given", () => {
    const run = runConfigure({
      cluster: { nodes: [node("metal-1")], ipaddresspools: [] },
      env: {
        ONEUPTIME_HOST: HOST,
        ONEUPTIME_METALLB_ADDRESSES: "192.0.2.10-192.0.2.20",
      },
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain("MetalLB runs here, with no address pool yet");
    expect(valuesOf(run)).toMatchObject({
      exposure: "loadBalancer",
      metalLb: {
        ipAddressPool: { enabled: true, addresses: ["192.0.2.10-192.0.2.20"] },
      },
      nginx: { service: { externalTrafficPolicy: "Local" } },
    });
    expect(
      objectOf(render(run.values), "IPAddressPool").spec.addresses,
    ).toEqual(["192.0.2.10-192.0.2.20"]);
  });

  test("DigitalOcean, whose load balancers hide each visitor's address: your ingress controller first", () => {
    const run = runConfigure({
      cluster: {
        nodes: [node("pool-a", { provider: "digitalocean" })],
        ingressclasses: [ingressClass("nginx", "k8s.io/ingress-nginx", true)],
      },
      env: { ONEUPTIME_HOST: HOST },
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain(
      "DigitalOcean's load balancers show the gateway their own address, not each visitor's, so your ingress controller comes first",
    );
    expect(valuesOf(run).exposure).toBe("ingress");
  });

  test("nothing to give a load balancer an address, and no ingress controller: a node port, over plain HTTP", () => {
    const run = runConfigure({
      cluster: { nodes: [node("bare-1")] },
      env: { ONEUPTIME_HOST: "192.0.2.7" },
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain(
      "Nothing here seems to give a LoadBalancer Service an address",
    );
    expect(valuesOf(run)).toMatchObject({ exposure: "nodePort", tls: "none" });

    const rendered = render(run.values);

    expect(objectOf(rendered, "Service", "oneuptime-nginx").spec.type).toBe(
      "NodePort",
    );
    expect(appEnv(rendered).HTTP_PROTOCOL).toBe("http");
  });

  test("your Gateway: OneUptime's routes attach to it, in its own namespace", () => {
    const run = runConfigure({
      cluster: {
        nodes: [node("n1")],
        gateways: [gateway("envoy-gateway-system", "eg", "eg")],
      },
      env: { ONEUPTIME_HOST: HOST },
    });

    expectTakenByTheChart(run);
    expect(valuesOf(run)).toMatchObject({
      exposure: "gateway",
      tls: "external",
      gatewayApi: {
        parentRefs: [{ name: "eg", namespace: "envoy-gateway-system" }],
      },
    });
    expect(run.output).toContain(
      "Its listener has to take routes from namespace oneuptime",
    );

    const rendered = render(run.values);

    expect(objectOf(rendered, "HTTPRoute").spec.parentRefs).toEqual([
      { name: "eg", namespace: "envoy-gateway-system" },
    ]);
    expect(objectOf(rendered, "Service", "oneuptime-nginx").spec.type).toBe(
      "ClusterIP",
    );
    expect(appEnv(rendered)).toMatchObject({
      TRUSTED_PROXY_HOPS: "2",
      HTTP_PROTOCOL: "https",
    });
  });

  test("Gateway API with no Gateway yet: names its classes, and says to make one", () => {
    const run = runConfigure({
      cluster: {
        nodes: [node("n1")],
        gateways: [],
        gatewayclasses: [named("eg")],
      },
      env: { ONEUPTIME_HOST: HOST, ONEUPTIME_EXPOSURE: "gateway" },
      answers: ["gateways/oneuptime"],
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain(
      "Gateway API is installed, with no Gateway yet; its Gateway classes: eg.",
    );
    expect(run.output).toContain("No Gateway here yet: make one of class eg");
    expect(valuesOf(run).gatewayApi.parentRefs).toEqual([
      { name: "oneuptime", namespace: "gateways" },
    ]);
  });

  test("CDNs in front of the chart's load balancer: trustedProxyHops counts them", () => {
    const run = runConfigure({
      cluster: { nodes: [node("gke-a", { provider: "gce" })] },
      env: {
        ONEUPTIME_HOST: HOST,
        ONEUPTIME_TLS: "external",
        ONEUPTIME_PROXIES_IN_FRONT: "2",
      },
    });

    expectTakenByTheChart(run);
    expect(valuesOf(run).trustedProxyHops).toBe(3);
    expect(appEnv(render(run.values)).TRUSTED_PROXY_HOPS).toBe("3");
  });

  test("the address resolving to a LoadBalancer Service here: says which", () => {
    const run = runConfigure({
      cluster: kindCluster({
        services: [
          loadBalancer(
            "ingress-nginx",
            "ingress-nginx-controller",
            "203.0.113.7",
          ),
        ],
        dns: { [HOST]: ["203.0.113.7"] },
      }),
      env: ANSWERED,
    });

    expect(run.output).toContain(
      `${HOST} resolves to 203.0.113.7, the address of ingress-nginx/ingress-nginx-controller.`,
    );
  });

  test("an address that does not resolve: says to point it at the ingress controller", () => {
    const run = runConfigure({ cluster: kindCluster(), env: ANSWERED });

    expect(run.output).toContain(
      `${HOST} does not resolve yet. Point it at the address people will come in through: your ingress controller's address.`,
    );
  });
});

describeWithHelm("configure.sh and the size", () => {
  // What scale: auto needs to choose medium, as the chart keeps it.
  const { autoThresholds } = readScaleProfiles();
  const cpu = quantityMillicores(autoThresholds.medium.cpu);
  const memory = quantityBytes(autoThresholds.medium.memory) / 1024;

  // Two nodes with `less` millicores fewer than medium's threshold between
  // them, and a large one that scale: auto does not count.
  const nodesShortBy = (less, uncounted) => {
    return [
      node("a", { cpu: `${cpu - 1000 - less}m`, memory: memory - KIB_PER_GIB }),
      node("b", { cpu: "1000m", memory: KIB_PER_GIB }),
      node("big", { cpu: 64, memory: 256 * KIB_PER_GIB, ...uncounted }),
    ];
  };

  test.each([
    [
      "at its threshold, beside one tainted NoSchedule",
      0,
      { taints: ["NoSchedule"] },
      "medium",
    ],
    [
      "a millicore short of it, beside one tainted NoSchedule",
      1,
      { taints: ["NoSchedule"] },
      "small",
    ],
    [
      "a millicore short of it, beside one tainted NoExecute",
      1,
      { taints: ["NoExecute"] },
      "small",
    ],
    [
      "a millicore short of it, beside one cordoned",
      1,
      { unschedulable: true },
      "small",
    ],
    [
      "a millicore short of it, beside one not ready",
      1,
      { ready: false },
      "small",
    ],
    /*
     * Every pod pins kubernetes.io/os: linux, so a Windows node of a mixed
     * cluster runs none of them: it was counted all the same.
     */
    [
      "at its threshold, beside one that runs Windows",
      0,
      { os: "windows" },
      "medium",
    ],
    [
      "a millicore short of it, beside one that runs Windows",
      1,
      { os: "windows" },
      "small",
    ],
  ])(
    "scale: auto's choice follows the chart's thresholds: nodes %s",
    (_name, less, uncounted, profile) => {
      const run = runConfigure({
        cluster: { nodes: nodesShortBy(less, uncounted) },
        env: { ...ANSWERED, ONEUPTIME_SCALE: "" },
      });

      expectTakenByTheChart(run);
      expect(run.output).toContain(
        `scale: auto would choose ${profile} here, from 2 node(s)`,
      );
      expect(valuesOf(run).scale).toBe("auto");
    },
  );

  /*
   * The chart's partials, its thresholds among them, are a library subchart
   * now (#13471). ONEUPTIME_CHART may name a chart from before, which keeps
   * them in its templates/.
   */
  test.each([
    ["its partials, a library subchart", false, "medium"],
    ["a chart from before them, in its templates/", true, "medium"],
  ])(
    "scale: auto's choice follows the thresholds of %s",
    (_name, asBefore, profile) => {
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), "configure-chart-"));
      const chart = path.join(dir, "oneuptime");
      const library = path.join(chart, "charts", "oneuptime-partials");

      try {
        fs.cpSync(CHART, chart, {
          recursive: true,
          filter: (source) => {
            return !source.startsWith(path.join(CHART, "tests"));
          },
        });
        if (asBefore) {
          for (const partial of fs.readdirSync(
            path.join(library, "templates"),
          )) {
            fs.renameSync(
              path.join(library, "templates", partial),
              path.join(chart, "templates", partial),
            );
          }
          fs.rmSync(library, { recursive: true, force: true });
          const chartYaml = path.join(chart, "Chart.yaml");
          const metadata = yaml.load(fs.readFileSync(chartYaml, "utf8"));
          metadata.dependencies = metadata.dependencies.filter((dependency) => {
            return dependency.name !== "oneuptime-partials";
          });
          fs.writeFileSync(chartYaml, yaml.dump(metadata));
        }

        const run = runConfigure({
          cluster: { nodes: nodesShortBy(0, { taints: ["NoSchedule"] }) },
          env: { ...ANSWERED, ONEUPTIME_SCALE: "", ONEUPTIME_CHART: chart },
        });

        expectTakenByTheChart(run);
        expect(run.output).toContain(
          `scale: auto would choose ${profile} here, from 2 node(s)`,
        );
      } finally {
        fs.rmSync(dir, { recursive: true, force: true });
      }
    },
  );

  test("says the nodes of another OS are left out, and counts a node with no OS label as it always did", () => {
    const mixed = runConfigure({
      cluster: {
        nodes: [
          node("unlabelled", { os: null }),
          node("linux-1"),
          node("windows-1", { os: "windows" }),
        ],
      },
      env: { ...ANSWERED, ONEUPTIME_SCALE: "" },
    });

    expect(mixed.output).toContain(
      "3 node(s); OneUptime can run on 2 of them, with 8.0 CPUs and 32.0 GiB to allocate. It runs on Linux nodes only, which leaves out 1.",
    );

    const windowsOnly = runConfigure({
      cluster: { nodes: [node("windows-1", { os: "windows" })] },
      env: { ...ANSWERED, ONEUPTIME_SCALE: "" },
    });

    expect(windowsOnly.output).toContain(
      "1 node(s), none of which OneUptime can run on: cordoned, tainted NoSchedule or NoExecute, not ready, or not Linux.",
    );
  });

  test("rendered with helm template (Argo CD), the profile auto would choose, as auto would run small", () => {
    const run = runConfigure({
      cluster: { nodes: nodesShortBy(0, { taints: ["NoSchedule"] }) },
      env: { ...ANSWERED, ONEUPTIME_GITOPS: "argocd", ONEUPTIME_SCALE: "" },
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain(
      "Rendered with helm template, auto cannot see the nodes and runs small: this offers medium instead.",
    );
    expect(valuesOf(run)).toMatchObject({ scale: "medium", gitops: "argocd" });
  });

  test("nodes you may not list: a named size, as scale: auto would fail", () => {
    const offered = runConfigure({
      cluster: kindCluster({ refused: ["list nodes"] }),
      env: { ...ANSWERED, ONEUPTIME_SCALE: "" },
    });

    expectTakenByTheChart(offered);
    expect(offered.output).toContain(
      'You may not list the nodes, which scale: auto does as it installs: helm install would fail with "nodes is forbidden".',
    );
    expect(valuesOf(offered).scale).toBe("small");

    const insisted = runConfigure({
      cluster: kindCluster({ refused: ["list nodes"] }),
      env: { ...ANSWERED, ONEUPTIME_SCALE: "auto" },
    });

    expect(insisted.output).toContain(
      'scale: auto lists the nodes as it installs, which you may not do: helm install would fail with "nodes is forbidden".',
    );
  });

  test("says what the size asks of the nodes, from the chart's sizing report, and when they have less", () => {
    const run = runConfigure({
      cluster: {
        nodes: [node("small-1", { cpu: 2, memory: 4 * KIB_PER_GIB })],
      },
      env: { ...ANSWERED, ONEUPTIME_SCALE: "medium" },
    });

    expectTakenByTheChart(run);
    expect(run.output).toMatch(
      /At their fewest, medium's services request \d+ pods, [\d.]+ CPUs and [\d.]+ GiB, besides the databases \(the chart's sizing report\)\./,
    );
    expect(run.output).toContain(
      "Your nodes have 2.0 CPUs and 4.0 GiB to allocate, less than that: some of medium's pods would wait for room.",
    );
  });
});

describeWithHelm("configure.sh, GitOps and databases of your own", () => {
  test("Argo CD: gitops: argocd, which makes the keys in the cluster, and no Secrets to make", () => {
    const run = runConfigure({
      cluster: kindCluster(),
      env: { ...ANSWERED, ONEUPTIME_GITOPS: "argocd" },
    });

    expectTakenByTheChart(run);
    expect(valuesOf(run).gitops).toBe("argocd");
    expect(run.secrets).toBeNull();
    expect(run.output).toContain(
      "kubectl get secret oneuptime-secrets --namespace oneuptime -o jsonpath='{.data.setup-token}'",
    );
  });

  test("another tool that renders with helm template: every key in a Secret made once, so two renders are the same", () => {
    const run = runConfigure({
      cluster: kindCluster(),
      env: { ...ANSWERED, ONEUPTIME_GITOPS: "other" },
    });

    expectTakenByTheChart(run);
    expect(render(run.values).text).toBe(render(run.values).text);

    // Each key the values read from the Secret is one the script makes.
    const keys = [];
    const collect = (value) => {
      if (value && typeof value === "object") {
        if (value.name === "oneuptime-keys" && value.passwordKey) {
          keys.push(value.passwordKey);
        }
        Object.values(value).forEach(collect);
      }
    };

    collect(valuesOf(run));
    expect(keys.sort()).toEqual([
      "clickhouse-password",
      "encryption-secret",
      "global-runner-key",
      "oneuptime-secret",
      "postgres-password",
      "probe-one",
      "register-probe-key",
      "setup-token",
      "valkey-password",
    ]);
    keys.forEach((key) => {
      expect(run.secrets).toContain(`--from-literal=${key}="$(key)"`);
    });
    expect(run.secrets).toContain(
      'kc create secret generic oneuptime-keys --namespace "$NAMESPACE"',
    );
    expect(spawnSync("bash", ["-n"], { input: run.secrets }).status).toBe(0);
    expect(run.output).toContain("bash ./oneuptime-secrets.sh");
  });

  test("databases of your own: the chart's off, their passwords in Secrets the script asks for without showing them", () => {
    const run = runConfigure({
      cluster: kindCluster(),
      env: {
        ...ANSWERED,
        ONEUPTIME_EXTERNAL_POSTGRES: "db.example.com:6432",
        ONEUPTIME_EXTERNAL_POSTGRES_USER: "oneuptime",
        ONEUPTIME_EXTERNAL_POSTGRES_DATABASE: "oneuptimedb",
        ONEUPTIME_EXTERNAL_CLICKHOUSE: "clickhouse.example.com",
        ONEUPTIME_EXTERNAL_CLICKHOUSE_HTTPS: "yes",
        ONEUPTIME_EXTERNAL_CLICKHOUSE_USER: "oneuptime",
        ONEUPTIME_EXTERNAL_CLICKHOUSE_DATABASE: "oneuptime",
        ONEUPTIME_EXTERNAL_VALKEY: "cache.example.com",
        ONEUPTIME_EXTERNAL_VALKEY_PASSWORD: "yes",
      },
    });

    expectTakenByTheChart(run);

    const values = valuesOf(run);
    const secret = (name) => {
      return {
        name: `oneuptime-external-${name}-password`,
        passwordKey: "password",
      };
    };

    expect(values).toMatchObject({
      postgresql: { enabled: false },
      externalPostgres: {
        host: "db.example.com",
        port: 6432,
        username: "oneuptime",
        database: "oneuptimedb",
        existingSecret: secret("postgres"),
      },
      clickhouse: { enabled: false },
      externalClickhouse: {
        host: "clickhouse.example.com",
        port: 8443,
        isHostHttps: true,
        existingSecret: secret("clickhouse"),
      },
      valkey: { enabled: false },
      externalValkey: {
        host: "cache.example.com",
        port: 6379,
        existingSecret: secret("valkey"),
      },
    });
    ["postgres", "clickhouse", "valkey"].forEach((name) => {
      expect(run.secrets).toContain(
        `kc create secret generic oneuptime-external-${name}-password`,
      );
    });
    expect(run.secrets).toContain('IFS= read -r -s -p "$1: " value </dev/tty');
    expect(spawnSync("bash", ["-n"], { input: run.secrets }).status).toBe(0);

    const rendered = render(run.values);

    expect(
      rendered.objects.filter((object) => {
        return object.kind === "StatefulSet";
      }),
    ).toEqual([]);
  });
});

describeWithHelm("configure.sh and what already runs in the cluster", () => {
  test.each([
    [
      "a namespace enforcing Pod Security restricted",
      { namespaces: [namespace("oneuptime", "restricted")] },
      "restricted",
    ],
    ["OpenShift", { openshift: true }, "openshift"],
    [
      "GKE Autopilot",
      { nodes: [node("gk3-autopilot-pool-1-abc", { provider: "gce" })] },
      "gke-autopilot",
    ],
  ])("%s: platform.preset %s", (_name, overrides, preset) => {
    const run = runConfigure({
      cluster: kindCluster(overrides),
      env: ANSWERED,
    });

    expectTakenByTheChart(run);
    expect(valuesOf(run).platform).toEqual({ preset: preset });
  });

  // Pod Security baseline takes every pod of the chart as it is
  // (HelmPodSecurityPresets.test.js).
  test.each([
    ["without a Pod Security level", "", "no Pod Security level"],
    ["enforcing Pod Security baseline", "baseline", "baseline"],
  ])("a namespace %s: no preset", (_name, level, said) => {
    const run = runConfigure({
      cluster: kindCluster({
        namespaces: [
          level ? namespace("oneuptime", level) : namespace("oneuptime"),
        ],
      }),
      env: ANSWERED,
    });

    expect(run.output).toContain(
      `Nothing to set: namespace oneuptime enforces ${said}, and neither KEDA nor CloudNativePG runs here.`,
    );
    expect(valuesOf(run).platform).toBeUndefined();
  });

  test("KEDA and CloudNativePG already running: KEDA is not installed again, and highAvailability is said to install a second CloudNativePG", () => {
    const run = runConfigure({
      cluster: kindCluster({
        crds: ["scaledobjects.keda.sh", "clusters.postgresql.cnpg.io"],
      }),
      env: ANSWERED,
    });

    expectTakenByTheChart(run);
    expect(valuesOf(run).keda).toEqual({ install: false });
    expect(run.output).toContain(
      "CloudNativePG already runs here: leave highAvailability and postgresOperator.cnpg off",
    );
  });
});

describeWithHelm("configure.sh refuses and keeps", () => {
  test.each([
    [
      { ONEUPTIME_EXPOSURE: "elb" },
      "ONEUPTIME_EXPOSURE=elb is not one of loadBalancer, ingress, gateway and nodePort.",
    ],
    [
      { ONEUPTIME_GITOPS: "jenkins" },
      "ONEUPTIME_GITOPS=jenkins is not one of no, argocd, flux and other.",
    ],
    [
      { ONEUPTIME_TLS: "letsEncrypt" },
      "tls letsEncrypt has the chart's gateway get the certificate, which nobody reaches behind your ingress controller",
    ],
    [
      {
        ONEUPTIME_HOST: "192.0.2.7",
        ONEUPTIME_EXPOSURE: "loadBalancer",
        ONEUPTIME_TLS: "letsEncrypt",
      },
      "Let's Encrypt gives certificates to domain names, and the address is 192.0.2.7",
    ],
    [{ ONEUPTIME_HOST: "2001:db8::1" }, "is an IPv6 address without brackets"],
    [{ ONEUPTIME_PROXIES_IN_FRONT: "two" }, '"two" is not a number of proxies'],
    [
      { ONEUPTIME_EXTERNAL_POSTGRES: "db.example.com:pg" },
      '"db.example.com:pg" names no port',
    ],
  ])("%j", (env, message) => {
    const run = runConfigure({
      cluster: kindCluster(),
      env: { ...ANSWERED, ...env },
    });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain(message);
    expect(run.files).toEqual([]);
  });

  test("with nobody to ask and no address, stops and names ONEUPTIME_HOST", () => {
    const run = runConfigure({ cluster: kindCluster(), env: {} });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain("No address to write: set ONEUPTIME_HOST");
  });

  test("takes an address as people type it, without its scheme, path or capitals", () => {
    const run = runConfigure({
      cluster: kindCluster(),
      env: {
        ...ANSWERED,
        ONEUPTIME_HOST: " https://OneUptime.example.com/dashboard ",
      },
    });

    expectTakenByTheChart(run);
    expect(valuesOf(run).host).toBe(HOST);
  });

  test("runs as curl ... | bash runs it, reading none of the script it is given", () => {
    const run = runConfigure({
      cluster: kindCluster(),
      env: ANSWERED,
      piped: true,
    });

    expectTakenByTheChart(run);
    expect(run.output).toContain(
      "helm upgrade --install oneuptime oneuptime/oneuptime",
    );
    expect(valuesOf(run).host).toBe(HOST);
  });

  test("keeps a values file already there, beside the new one", () => {
    const run = runConfigure({
      cluster: kindCluster(),
      env: ANSWERED,
      files: { "values.yaml": "host: old.example.com\n" },
    });

    expectTakenByTheChart(run);
    expect(run.files).toHaveLength(2);
    expect(run.files[0]).toBe("values.yaml");
    expect(run.files[1]).toMatch(/^values\.yaml\.\d{14}\.bak$/);
    expect(run.output).toContain(
      `values.yaml was there already: it is now ${run.files[1]}.`,
    );
  });

  test("stops when the chart refuses the values, says why, and leaves them to change", () => {
    const helm = path.join(
      fs.mkdtempSync(path.join(os.tmpdir(), "fake-helm-")),
      "helm",
    );

    fs.writeFileSync(
      helm,
      [
        "#!/usr/bin/env bash",
        'for arg in "$@"; do',
        '  if [ "$arg" = "-f" ]; then',
        "    echo 'Error: execution error at (oneuptime/templates/nginx.yaml:1:4): something in these values' >&2",
        "    exit 1",
        "  fi",
        "done",
        "",
      ].join("\n"),
      { mode: 0o755 },
    );

    const run = runConfigure({
      cluster: kindCluster(),
      env: { ...ANSWERED, ONEUPTIME_HELM: helm },
    });

    fs.rmSync(path.dirname(helm), { recursive: true, force: true });
    expect(run.status).toBe(1);
    expect(run.stderr).toContain("The chart refuses these values:");
    expect(run.stderr).toContain(
      "execution error at (oneuptime/templates/nginx.yaml:1:4): something in these values",
    );
    expect(run.files).toEqual(["values.yaml"]);
  });

  test("--help says how to use it, and reads no cluster", () => {
    const run = runConfigure({ cluster: kindCluster(), args: ["--help"] });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "curl -fsSL https://helm-chart.oneuptime.com/configure.sh | bash",
    );
    expect(run.stdout).toContain("ONEUPTIME_HOST=oneuptime.example.com");
    expect(run.stdout).not.toMatch(/^#/m);
    expect(run.calls).toEqual([]);
    expect(run.files).toEqual([]);
  });
});

describe("configure.sh's text", () => {
  const source = fs.readFileSync(CONFIGURE, "utf8");
  // Its lines of shell, numbered, without the comment lines.
  const shell = source
    .split("\n")
    .map((line, index) => {
      return { number: index + 1, line: line };
    })
    .filter((entry) => {
      return !entry.line.trim().startsWith("#");
    });
  const offending = (pattern) => {
    return shell
      .filter((entry) => {
        return pattern.test(entry.line);
      })
      .map((entry) => {
        return `${entry.number}: ${entry.line.trim()}`;
      });
  };

  test("parses", () => {
    expect(
      spawnSync("bash", ["-n", CONFIGURE], { encoding: "utf8" }).stderr,
    ).toBe("");
  });

  test("holds nothing the bash 3.2 of macOS cannot parse or run", () => {
    // Before 4.0, the ) of a case pattern ends the $(...) the case is in.
    expect(offending(/\$\(\s*case\s/)).toEqual([]);
    // Associative arrays, case conversion, mapfile, |& and &>> came in 4.
    expect(
      offending(
        /declare -A|\$\{[A-Za-z_]+(,,|\^\^)|\bmapfile\b|\breadarray\b|\|&|&>>/,
      ),
    ).toEqual([]);
    // [[ ]] would run, but [ ] alone keeps the script's tests one kind.
    expect(offending(/\[\[ /)).toEqual([]);
  });
});
