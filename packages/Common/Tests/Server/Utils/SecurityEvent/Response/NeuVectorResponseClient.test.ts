import { describe, expect, test } from "@jest/globals";
import { generateKeyPairSync } from "crypto";
import {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../../../../Server/Utils/DataSource/HttpFetch";
import NeuVectorResponseClient, {
  NeuVectorContainmentOutcome,
  NeuVectorSystemSummary,
  NeuVectorWorkloadLookupResult,
  normalizeNeuVectorControllerUrl,
  validateNeuVectorApiKey,
  validateNeuVectorCaCertificate,
} from "../../../../../Server/Utils/SecurityEvent/Response/NeuVectorResponseClient";
import { ConnectorTransport } from "../../../../../Server/Utils/SecurityEvent/Connectors/Types";

interface FakeControllerWorkload {
  id: string;
  name: string;
  display_name: string;
  pod_name: string;
  domain: string;
  host_name: string;
  state: string;
  cap_quarantine: boolean;
  share_ns_with: string;
  children?: Array<{
    id: string;
    name: string;
    display_name: string;
    state: string;
  }>;
}

/*
 * Faithfully models NeuVector v5.7.0's controller/rest/auth.go,
 * controller/rest/workload.go and controller/rest/system.go:
 *   - X-Auth-Apikey: <name>:<secret> OR POST /v1/auth -> X-Auth-Token + DELETE /v1/auth
 *   - GET /v1/system/summary
 *   - GET /v1/workload?brief=true&view=pod(&f_domain=...)
 *   - GET /v1/workload/{id}
 *   - PATCH /v1/workload/{id} refusing child containers (share_ns_with !== "")
 *     and cap_quarantine === false, mutating state to "quarantined"/"protect"
 */
function createFakeNeuVectorTransport(options: {
  validApiKey?: string;
  validUsername?: string;
  validPassword?: string;
  workloads: Array<FakeControllerWorkload>;
  forbidWrite?: boolean;
}): {
  transport: ConnectorTransport;
  requests: Array<DataSourceHttpRequest>;
  activeTokens: Set<string>;
} {
  const requests: Array<DataSourceHttpRequest> = [];
  const activeTokens: Set<string> = new Set();
  const byId: Map<string, FakeControllerWorkload> = new Map(
    options.workloads.map((wl: FakeControllerWorkload) => {
      return [wl.id, wl];
    }),
  );

  const isAuthorized: (req: DataSourceHttpRequest) => boolean = (
    req: DataSourceHttpRequest,
  ): boolean => {
    const apiKey: string | undefined = req.headers?.["X-Auth-Apikey"];
    const token: string | undefined = req.headers?.["X-Auth-Token"];

    if (options.validApiKey && apiKey === options.validApiKey) {
      return true;
    }

    if (token && activeTokens.has(token)) {
      return true;
    }

    return false;
  };

  const jsonResponse: (
    statusCode: number,
    payload: unknown,
  ) => DataSourceHttpResponse = (
    statusCode: number,
    payload: unknown,
  ): DataSourceHttpResponse => {
    const bodyText: string = JSON.stringify(payload);

    return { statusCode, bodyText, bodyJson: payload };
  };

  const transport: ConnectorTransport = async (
    req: DataSourceHttpRequest,
  ): Promise<DataSourceHttpResponse> => {
    requests.push(req);
    const parsed: URL = new URL(req.url);

    if (req.method === "POST" && parsed.pathname === "/v1/auth") {
      const body: { password?: { username?: string; password?: string } } =
        JSON.parse(String(req.body || "{}"));

      if (
        body?.password?.username === options.validUsername &&
        body?.password?.password === options.validPassword
      ) {
        const token: string = "nv-session-token-secret-12345";
        activeTokens.add(token);

        return jsonResponse(200, { token: { token } });
      }

      return jsonResponse(401, { message: "Authentication failed" });
    }

    if (req.method === "DELETE" && parsed.pathname === "/v1/auth") {
      const token: string | undefined = req.headers?.["X-Auth-Token"];

      if (token) {
        activeTokens.delete(token);
      }

      return jsonResponse(200, {});
    }

    if (!isAuthorized(req)) {
      return jsonResponse(401, { message: "Unauthorized" });
    }

    if (req.method === "GET" && parsed.pathname === "/v1/system/summary") {
      return jsonResponse(200, {
        summary: {
          hosts: 3,
          enforcers: 3,
          running_workloads: 42,
          running_pods: 18,
          platform: "Kubernetes",
          kube_version: "1.31.2",
        },
      });
    }

    if (req.method === "GET" && parsed.pathname === "/v1/workload") {
      const domainFilter: string | null = parsed.searchParams.get("f_domain");
      const podView: boolean = parsed.searchParams.get("view") === "pod";
      const list: Array<FakeControllerWorkload> = options.workloads.filter(
        (wl: FakeControllerWorkload): boolean => {
          if (podView && wl.share_ns_with) {
            return false;
          }
          if (domainFilter && wl.domain !== domainFilter) {
            return false;
          }
          return true;
        },
      );

      return jsonResponse(200, { workloads: list });
    }

    const wlMatch: RegExpMatchArray | null = parsed.pathname.match(
      /^\/v1\/workload\/([^/]+)$/,
    );

    if (wlMatch && wlMatch[1]) {
      const id: string = decodeURIComponent(wlMatch[1]);
      const wl: FakeControllerWorkload | undefined = byId.get(id);

      if (!wl) {
        return jsonResponse(404, { message: "Object not found" });
      }

      if (req.method === "GET") {
        return jsonResponse(200, { workload: wl });
      }

      if (req.method === "PATCH") {
        if (options.forbidWrite) {
          return jsonResponse(403, { message: "Access denied" });
        }

        const body: { config?: { quarantine?: boolean } } = JSON.parse(
          String(req.body || "{}"),
        );
        const quarantine: boolean = Boolean(body?.config?.quarantine);

        if (quarantine) {
          if (wl.share_ns_with) {
            return jsonResponse(404, {
              message: "Only the pod container can be quarantined",
            });
          }
          if (!wl.cap_quarantine) {
            return jsonResponse(400, {
              message: "Unable to quarantine the container",
            });
          }
          wl.state = "quarantined";
        } else {
          wl.state = "protect";
        }

        return jsonResponse(200, {});
      }
    }

    return jsonResponse(404, { message: "Not found" });
  };

  return { transport, requests, activeTokens };
}

describe("NeuVectorResponseClient validation helpers", () => {
  test("normalizes valid controller URLs and rejects embedded credentials or bad schemes", () => {
    expect(
      normalizeNeuVectorControllerUrl(
        "https://neuvector.example.com:10443/v1/",
      ),
    ).toBe("https://neuvector.example.com:10443");
    expect(normalizeNeuVectorControllerUrl("https://nv.local:10443/")).toBe(
      "https://nv.local:10443",
    );
    expect(() => {
      normalizeNeuVectorControllerUrl("ftp://nv.local:10443");
    }).toThrow(/https:\/\//);
    expect(() => {
      normalizeNeuVectorControllerUrl("https://admin:pass@nv.local:10443");
    }).toThrow(/Keep credentials out/);
  });

  test("validates NeuVector name:secret API key format", () => {
    expect(validateNeuVectorApiKey("oneuptime:sec_123456")).toBe(
      "oneuptime:sec_123456",
    );
    expect(() => {
      validateNeuVectorApiKey("noseparator");
    }).toThrow(/name:secret/);
    expect(() => {
      validateNeuVectorApiKey(":missingname");
    }).toThrow(/name:secret/);
    expect(() => {
      validateNeuVectorApiKey("name:with space");
    }).toThrow(/name:secret/);
  });

  test("rejects CA certificate over http or holding a private key", () => {
    const { privateKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
    const privatePem: string = privateKey
      .export({ type: "pkcs8", format: "pem" })
      .toString();

    expect(() => {
      validateNeuVectorCaCertificate({
        caCertificate:
          "-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----",
        isHttps: false,
        fieldTitle: "CA certificate",
      });
    }).toThrow(/only over https/);

    expect(() => {
      validateNeuVectorCaCertificate({
        caCertificate: privatePem,
        isHttps: true,
        fieldTitle: "CA certificate",
      });
    }).toThrow(/private key/);
  });
});

describe("NeuVectorResponseClient against fake NeuVector v5.7.0 controller", () => {
  const podId: string = "a".repeat(64);
  const childId: string = "b".repeat(64);

  test("authenticates with API key, reads system summary, resolves child container ID to parent pod, and quarantines + releases idempotently", async () => {
    const fake: ReturnType<typeof createFakeNeuVectorTransport> =
      createFakeNeuVectorTransport({
        validApiKey: "oneuptime:supersecretapikey",
        workloads: [
          {
            id: podId,
            name: "k8s_POD_payments-api-1_payments",
            display_name: "payments-api-1",
            pod_name: "payments-api-1",
            domain: "payments",
            host_name: "node-1",
            state: "protect",
            cap_quarantine: true,
            share_ns_with: "",
            children: [
              {
                id: childId,
                name: "k8s_app_payments-api-1_payments",
                display_name: "app",
                state: "protect",
              },
            ],
          },
          {
            id: childId,
            name: "k8s_app_payments-api-1_payments",
            display_name: "app",
            pod_name: "payments-api-1",
            domain: "payments",
            host_name: "node-1",
            state: "protect",
            cap_quarantine: true,
            share_ns_with: podId,
          },
        ],
      });

    const client: NeuVectorResponseClient = new NeuVectorResponseClient({
      controllerUrl: "https://nv.example.com:10443",
      apiKey: "oneuptime:supersecretapikey",
      transport: fake.transport,
    });

    const summary: NeuVectorSystemSummary = await client.readSystemSummary();
    expect(summary).toEqual({
      hosts: 3,
      enforcers: 3,
      runningWorkloads: 42,
      runningPods: 18,
      platform: "Kubernetes",
      kubeVersion: "1.31.2",
    });

    // Given the child container ID, resolves to the parent pod container via share_ns_with.
    const foundByChild: NeuVectorWorkloadLookupResult =
      await client.findWorkload(childId);
    expect(foundByChild.status).toBe("found");
    if (foundByChild.status === "found") {
      expect(foundByChild.workload.id).toBe(podId);
      expect(await client.quarantineWorkload(foundByChild.workload)).toBe(
        NeuVectorContainmentOutcome.Done,
      );
    }

    // Re-reading by namespace/pod sees it is already quarantined.
    const foundByName: NeuVectorWorkloadLookupResult =
      await client.findWorkload("payments/payments-api-1");
    expect(foundByName.status).toBe("found");
    if (foundByName.status === "found") {
      expect(foundByName.workload.state).toBe("quarantined");
      expect(await client.quarantineWorkload(foundByName.workload)).toBe(
        NeuVectorContainmentOutcome.AlreadyDone,
      );
      expect(await client.unquarantineWorkload(foundByName.workload)).toBe(
        NeuVectorContainmentOutcome.Done,
      );
    }

    // Unquarantining again is idempotent.
    const afterRelease: NeuVectorWorkloadLookupResult =
      await client.findWorkload("payments/payments-api-1");
    expect(afterRelease.status).toBe("found");
    if (afterRelease.status === "found") {
      expect(await client.unquarantineWorkload(afterRelease.workload)).toBe(
        NeuVectorContainmentOutcome.AlreadyDone,
      );
    }
  });

  test("authenticates with username/password and logs out cleanly via DELETE /v1/auth", async () => {
    const fake: ReturnType<typeof createFakeNeuVectorTransport> =
      createFakeNeuVectorTransport({
        validUsername: "oneuptime",
        validPassword: "my-secret-password",
        workloads: [],
      });

    const client: NeuVectorResponseClient = new NeuVectorResponseClient({
      controllerUrl: "https://nv.example.com:10443",
      username: "oneuptime",
      password: "my-secret-password",
      transport: fake.transport,
    });

    await client.readSystemSummary();
    expect(fake.activeTokens.size).toBe(1);

    await client.close();
    expect(fake.activeTokens.size).toBe(0);
    expect(
      fake.requests.some((req: DataSourceHttpRequest): boolean => {
        return req.method === "DELETE" && req.url.endsWith("/v1/auth");
      }),
    ).toBe(true);
  });

  test("refuses ambiguous bare container names matching multiple namespaces and reports exited or unquarantinable pods", async () => {
    const fake: ReturnType<typeof createFakeNeuVectorTransport> =
      createFakeNeuVectorTransport({
        validApiKey: "oneuptime:secret123",
        workloads: [
          {
            id: "c".repeat(64),
            name: "api-1",
            display_name: "api-1",
            pod_name: "api-1",
            domain: "staging",
            host_name: "node-1",
            state: "protect",
            cap_quarantine: true,
            share_ns_with: "",
          },
          {
            id: "d".repeat(64),
            name: "api-1",
            display_name: "api-1",
            pod_name: "api-1",
            domain: "production",
            host_name: "node-2",
            state: "protect",
            cap_quarantine: true,
            share_ns_with: "",
          },
          {
            id: "e".repeat(64),
            name: "old-pod",
            display_name: "old-pod",
            pod_name: "old-pod",
            domain: "production",
            host_name: "node-2",
            state: "exit",
            cap_quarantine: true,
            share_ns_with: "",
          },
          {
            id: "f".repeat(64),
            name: "hostnet-pod",
            display_name: "hostnet-pod",
            pod_name: "hostnet-pod",
            domain: "kube-system",
            host_name: "node-2",
            state: "protect",
            cap_quarantine: false,
            share_ns_with: "",
          },
        ],
      });

    const client: NeuVectorResponseClient = new NeuVectorResponseClient({
      controllerUrl: "https://nv.example.com:10443",
      apiKey: "oneuptime:secret123",
      transport: fake.transport,
    });

    const ambiguous: NeuVectorWorkloadLookupResult =
      await client.findWorkload("api-1");
    expect(ambiguous).toEqual({
      status: "ambiguous",
      matchCount: 2,
      namespaces: ["staging", "production"],
    });

    const exited: NeuVectorWorkloadLookupResult =
      await client.findWorkload("production/old-pod");
    expect(exited.status).toBe("exited");

    const hostnet: NeuVectorWorkloadLookupResult = await client.findWorkload(
      "kube-system/hostnet-pod",
    );
    expect(hostnet.status).toBe("found");
    if (hostnet.status === "found") {
      await expect(client.quarantineWorkload(hostnet.workload)).rejects.toThrow(
        /host-network pod or system container/,
      );
    }
  });

  test("scrubs API key and password secrets from transport error messages", async () => {
    const secret: string = "very-sensitive-nv-secret-999";
    const failingTransport: ConnectorTransport = async () => {
      throw new Error(`Connection failed with key oneuptime:${secret}`);
    };

    const client: NeuVectorResponseClient = new NeuVectorResponseClient({
      controllerUrl: "https://nv.example.com:10443",
      apiKey: `oneuptime:${secret}`,
      transport: failingTransport,
    });

    await expect(client.readSystemSummary()).rejects.toThrow(/\[REDACTED\]/);
    try {
      await client.readSystemSummary();
    } catch (error) {
      expect(String(error)).not.toContain(secret);
    }
  });

  test("passes a configured CA certificate as tls.ca and turns TLS errors into clear guidance", async () => {
    const receivedRequests: Array<DataSourceHttpRequest> = [];
    const fakePem: string =
      "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----";
    const okTransport: ConnectorTransport = async (
      req: DataSourceHttpRequest,
    ): Promise<DataSourceHttpResponse> => {
      receivedRequests.push(req);
      return {
        statusCode: 200,
        bodyText: JSON.stringify({ summary: { hosts: 1 } }),
        bodyJson: { summary: { hosts: 1 } },
      };
    };

    const client: NeuVectorResponseClient = new NeuVectorResponseClient({
      controllerUrl: "https://nv.example.com:10443",
      apiKey: "oneuptime:secret123",
      caCertificate: fakePem,
      transport: okTransport,
    });

    await client.readSystemSummary();
    expect(receivedRequests[0]!.tls).toEqual({ ca: fakePem });

    const cases: Array<{ code: string; pattern: RegExp }> = [
      {
        code: "SELF_SIGNED_CERT_IN_CHAIN",
        pattern: /TLS certificate is not trusted/,
      },
      {
        code: "CERT_HAS_EXPIRED",
        pattern: /expired or not yet valid/,
      },
      {
        code: "ERR_TLS_CERT_ALTNAME_INVALID",
        pattern: /does not match the Controller URL hostname/,
      },
    ];

    for (const item of cases) {
      const tlsFailClient: NeuVectorResponseClient =
        new NeuVectorResponseClient({
          controllerUrl: "https://nv.example.com:10443",
          apiKey: "oneuptime:secret123",
          transport: async (): Promise<DataSourceHttpResponse> => {
            const err: NodeJS.ErrnoException = new Error(item.code);
            err.code = item.code;
            throw err;
          },
        });

      await expect(tlsFailClient.readSystemSummary()).rejects.toThrow(
        item.pattern,
      );
    }
  });
});
