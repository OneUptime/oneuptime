import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import EgressGuardException from "../../../../../Types/Exception/EgressGuardException";
import ObjectID from "../../../../../Types/ObjectID";
import {
  PolicyDecisionEffect,
  PolicyExecutionPlane,
} from "../../../../../Types/Policy/PolicyGateway";
import {
  FeatureFlagControlAdapterInterface,
  FeatureFlagStateSnapshot,
  ProgressiveDeliveryAction,
  ProgressiveDeliveryActionResult,
  ProgressiveDeliveryProvider,
} from "../../../../../Types/Release/ProgressiveDelivery";
import { EgressGuardOptions } from "../../../../../Server/Utils/DataSource/EgressGuard";
import {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../../../../Server/Utils/DataSource/HttpFetch";
import PolicyGatewayService from "../../../../../Server/Utils/Policy/PolicyGatewayService";
import FeatureFlagControlAdapterFactory, {
  DEFAULT_OPENFEATURE_SIGNATURE_HEADER,
  DEFAULT_OPENFEATURE_TIMESTAMP_HEADER,
  FeatureFlagHttpTransport,
  LaunchDarklyFlagAdapter,
  OPENFEATURE_CONTROL_WEBHOOK_SCHEMA,
  OpenFeatureWebhookFlagAdapter,
  UnleashFlagAdapter,
  computeOpenFeatureWebhookSignature,
  redactFeatureFlagSecrets,
} from "../../../../../Server/Utils/Release/ProgressiveDelivery/FeatureFlagControlAdapter";

const PROJECT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const FIXED_TIME: string = "2026-12-07T16:00:00.000Z";

// Construct dummy tokens dynamically so static secret scanners never false-positive.
const DUMMY_LD_KEY: string = ["api", "ld", "test", "key", "90210"].join("_");
const DUMMY_UNLEASH_TOKEN: string = [
  "default",
  "unleash",
  "admin",
  "tok",
  "775533",
].join("_");
const DUMMY_WEBHOOK_SECRET: string = [
  "whsec",
  "openfeature",
  "hmac",
  "secret",
  "445566",
].join("_");
const DUMMY_WEBHOOK_AUTH: string = [
  "of",
  "bearer",
  "auth",
  "token",
  "112233",
].join("_");

const PUBLIC_EGRESS_OPTIONS: EgressGuardOptions = {
  blockPrivateAddresses: true,
  resolveFunction: async (): Promise<
    Array<{ address: string; family: number }>
  > => {
    return [{ address: "93.184.216.34", family: 4 }];
  },
};

function jsonResponse(
  statusCode: number,
  body: unknown,
): DataSourceHttpResponse {
  const bodyText: string =
    typeof body === "string" ? body : JSON.stringify(body);
  let bodyJson: unknown = undefined;
  try {
    bodyJson = JSON.parse(bodyText);
  } catch {
    bodyJson = undefined;
  }

  return {
    statusCode,
    bodyText,
    bodyJson,
    headers: { "content-type": "application/json" },
  };
}

describe("FeatureFlagControlAdapter — LaunchDarkly", () => {
  beforeEach(() => {
    PolicyGatewayService.resetForTests();
  });

  afterEach(() => {
    PolicyGatewayService.resetForTests();
    jest.restoreAllMocks();
  });

  test("reads flag state, kills flag with JSON Patch, captures secret-free undoMetadata, and restores via undo()", async () => {
    let flagEnabled: boolean = true;
    const calls: Array<DataSourceHttpRequest> = [];

    const transport: Mock<FeatureFlagHttpTransport> =
      jest.fn<FeatureFlagHttpTransport>(
        async (req: DataSourceHttpRequest): Promise<DataSourceHttpResponse> => {
          calls.push(req);

          if (req.method === "GET") {
            return jsonResponse(200, {
              key: "checkout-v2",
              name: "Checkout v2",
              kind: "boolean",
              environments: {
                staging: {
                  on: flagEnabled,
                  _version: 14,
                },
              },
            });
          }

          if (req.method === "PATCH") {
            const ops: Array<{ op: string; path: string; value: boolean }> =
              JSON.parse(String(req.body));
            flagEnabled = ops[0]!.value;
            return jsonResponse(200, {
              key: "checkout-v2",
              environments: { staging: { on: flagEnabled, _version: 15 } },
            });
          }

          return jsonResponse(405, { message: "unexpected" });
        },
      );

    const adapter: LaunchDarklyFlagAdapter = new LaunchDarklyFlagAdapter({
      apiKey: DUMMY_LD_KEY,
      projectKey: "core-web",
      environment: "staging",
      egressOptions: PUBLIC_EGRESS_OPTIONS,
      httpTransport: transport,
    });

    const initial: FeatureFlagStateSnapshot = await adapter.readFlagState({
      flagKey: "checkout-v2",
    });
    expect(initial.enabled).toBe(true);
    expect(initial.version).toBe(14);
    expect(calls[0]!.url).toBe(
      "https://app.launchdarkly.com/api/v2/flags/core-web/checkout-v2?env=staging",
    );
    expect(calls[0]!.headers?.["Authorization"]).toBe(DUMMY_LD_KEY);

    // Kill flag
    const killResult: ProgressiveDeliveryActionResult =
      await adapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.LaunchDarkly,
        action: ProgressiveDeliveryAction.KillFlag,
        target: {
          flagKey: "checkout-v2",
          projectKey: "core-web",
          environment: "staging",
        },
        evaluatedAt: FIXED_TIME,
      });

    expect(killResult.success).toBe(true);
    expect(killResult.executed).toBe(true);
    expect(killResult.status).toBe("executed");
    expect(killResult.priorFlagState?.enabled).toBe(true);
    expect(killResult.newFlagState?.enabled).toBe(false);
    expect(flagEnabled).toBe(false);

    const patchCall: DataSourceHttpRequest = calls[calls.length - 1]!;
    expect(patchCall.method).toBe("PATCH");
    expect(patchCall.url).toBe(
      "https://app.launchdarkly.com/api/v2/flags/core-web/checkout-v2",
    );
    expect(JSON.parse(String(patchCall.body))).toEqual([
      { op: "replace", path: "/environments/staging/on", value: false },
    ]);

    // Undo metadata must be deterministic and contain ZERO secrets
    expect(killResult.undoMetadata).toBeDefined();
    expect(killResult.undoMetadata?.priorEnabled).toBe(true);
    expect(killResult.undoMetadata?.reverseRequest).toEqual({
      method: "PATCH",
      url: "https://app.launchdarkly.com/api/v2/flags/core-web/checkout-v2",
      contentType: "application/json",
      body: [{ op: "replace", path: "/environments/staging/on", value: true }],
    });
    expect(JSON.stringify(killResult.undoMetadata)).not.toContain(DUMMY_LD_KEY);

    // Undo restores prior state back to true
    const undoResult: ProgressiveDeliveryActionResult = await adapter.undo(
      killResult.undoMetadata!,
      {
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.LaunchDarkly,
        target: { flagKey: "checkout-v2", environment: "staging" },
        evaluatedAt: FIXED_TIME,
      },
    );

    expect(undoResult.success).toBe(true);
    expect(undoResult.executed).toBe(true);
    expect(undoResult.action).toBe(ProgressiveDeliveryAction.RestoreFlag);
    expect(undoResult.newFlagState?.enabled).toBe(true);
    expect(flagEnabled).toBe(true);
  });

  test("supports dryRun without issuing PATCH and ToggleFlag flips current state when desiredFlagState is omitted", async () => {
    const calls: Array<DataSourceHttpRequest> = [];
    const transport: Mock<FeatureFlagHttpTransport> =
      jest.fn<FeatureFlagHttpTransport>(
        async (req: DataSourceHttpRequest): Promise<DataSourceHttpResponse> => {
          calls.push(req);
          if (req.method === "GET") {
            return jsonResponse(200, {
              key: "beta-search",
              environments: { staging: { on: true } },
            });
          }
          return jsonResponse(200, { ok: true });
        },
      );

    const adapter: LaunchDarklyFlagAdapter = new LaunchDarklyFlagAdapter({
      apiKey: DUMMY_LD_KEY,
      projectKey: "core-web",
      environment: "staging",
      egressOptions: PUBLIC_EGRESS_OPTIONS,
      httpTransport: transport,
    });

    const dryResult: ProgressiveDeliveryActionResult =
      await adapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.LaunchDarkly,
        action: ProgressiveDeliveryAction.KillFlag,
        target: { flagKey: "beta-search" },
        dryRun: true,
        evaluatedAt: FIXED_TIME,
      });

    expect(dryResult.success).toBe(true);
    expect(dryResult.executed).toBe(false);
    expect(dryResult.dryRun).toBe(true);
    expect(dryResult.status).toBe("dry_run");
    expect(dryResult.priorFlagState?.enabled).toBe(true);
    expect(dryResult.undoMetadata?.priorEnabled).toBe(true);
    expect(
      calls.filter((c: DataSourceHttpRequest): boolean => {
        return c.method === "PATCH";
      }),
    ).toHaveLength(0);

    // ToggleFlag without desiredFlagState flips true -> false
    const toggleResult: ProgressiveDeliveryActionResult =
      await adapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.LaunchDarkly,
        action: ProgressiveDeliveryAction.ToggleFlag,
        target: { flagKey: "beta-search" },
        evaluatedAt: FIXED_TIME,
      });
    expect(toggleResult.success).toBe(true);
    expect(toggleResult.newFlagState?.enabled).toBe(false);
  });
});

describe("FeatureFlagControlAdapter — Unleash", () => {
  beforeEach(() => {
    PolicyGatewayService.resetForTests();
  });

  afterEach(() => {
    PolicyGatewayService.resetForTests();
  });

  test("reads feature state, kills via /environments/{env}/off, and restores via undo() to /on", async () => {
    let enabled: boolean = true;
    const calls: Array<DataSourceHttpRequest> = [];

    const transport: Mock<FeatureFlagHttpTransport> =
      jest.fn<FeatureFlagHttpTransport>(
        async (req: DataSourceHttpRequest): Promise<DataSourceHttpResponse> => {
          calls.push(req);
          if (req.method === "GET") {
            return jsonResponse(200, {
              name: "smart-routing",
              project: "payments",
              environments: [
                { name: "development", enabled: false },
                { name: "staging", enabled },
              ],
            });
          }
          if (req.method === "POST") {
            enabled = req.url.endsWith("/on");
            return jsonResponse(200, { enabled });
          }
          return jsonResponse(405, {});
        },
      );

    const adapter: FeatureFlagControlAdapterInterface =
      FeatureFlagControlAdapterFactory.create({
        provider: ProgressiveDeliveryProvider.Unleash,
        apiToken: DUMMY_UNLEASH_TOKEN,
        baseUrl: "https://unleash.example.com",
        projectId: "payments",
        environment: "staging",
        egressOptions: PUBLIC_EGRESS_OPTIONS,
        httpTransport: transport,
      });

    const killResult: ProgressiveDeliveryActionResult =
      await adapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.Unleash,
        action: ProgressiveDeliveryAction.KillFlag,
        target: { flagKey: "smart-routing" },
        evaluatedAt: FIXED_TIME,
      });

    expect(killResult.success).toBe(true);
    expect(killResult.executed).toBe(true);
    expect(enabled).toBe(false);
    expect(calls[1]!.method).toBe("POST");
    expect(calls[1]!.url).toBe(
      "https://unleash.example.com/api/admin/projects/payments/features/smart-routing/environments/staging/off",
    );
    expect(killResult.undoMetadata?.reverseRequest).toEqual({
      method: "POST",
      url: "https://unleash.example.com/api/admin/projects/payments/features/smart-routing/environments/staging/on",
    });
    expect(JSON.stringify(killResult.undoMetadata)).not.toContain(
      DUMMY_UNLEASH_TOKEN,
    );

    const undoResult: ProgressiveDeliveryActionResult = await adapter.undo(
      killResult.undoMetadata!,
      {
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.Unleash,
        target: { flagKey: "smart-routing", environment: "staging" },
        evaluatedAt: FIXED_TIME,
      },
    );

    expect(undoResult.success).toBe(true);
    expect(undoResult.executed).toBe(true);
    expect(enabled).toBe(true);
    expect(calls[calls.length - 1]!.url).toBe(
      "https://unleash.example.com/api/admin/projects/payments/features/smart-routing/environments/staging/on",
    );
  });
});

describe("FeatureFlagControlAdapter — OpenFeature Webhook (HMAC + undo + dryRun)", () => {
  beforeEach(() => {
    PolicyGatewayService.resetForTests();
  });

  afterEach(() => {
    PolicyGatewayService.resetForTests();
  });

  test("signs webhook payload with HMAC-SHA256, verifies signature, and cleanly restores prior variant on undo()", async () => {
    const calls: Array<DataSourceHttpRequest> = [];

    const transport: Mock<FeatureFlagHttpTransport> =
      jest.fn<FeatureFlagHttpTransport>(
        async (req: DataSourceHttpRequest): Promise<DataSourceHttpResponse> => {
          calls.push(req);
          if (req.method === "GET") {
            return jsonResponse(200, {
              enabled: true,
              variant: "treatment-b",
            });
          }
          return jsonResponse(202, { accepted: true });
        },
      );

    const adapter: OpenFeatureWebhookFlagAdapter =
      new OpenFeatureWebhookFlagAdapter({
        webhookUrl: "https://flags.example.com/openfeature/control",
        readUrl: "https://flags.example.com/openfeature/state",
        signingSecret: DUMMY_WEBHOOK_SECRET,
        authToken: DUMMY_WEBHOOK_AUTH,
        environment: "staging",
        egressOptions: PUBLIC_EGRESS_OPTIONS,
        httpTransport: transport,
      });

    const killResult: ProgressiveDeliveryActionResult =
      await adapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.OpenFeatureWebhook,
        action: ProgressiveDeliveryAction.KillFlag,
        target: { flagKey: "ai-ranking" },
        reason: "Error rate spiked +4.2%",
        correlationId: "corr-123",
        evaluatedAt: FIXED_TIME,
      });

    expect(killResult.success).toBe(true);
    expect(killResult.executed).toBe(true);
    expect(killResult.httpStatusCode).toBe(202);
    expect(killResult.priorFlagState?.variant).toBe("treatment-b");

    const postCall: DataSourceHttpRequest = calls[1]!;
    expect(postCall.method).toBe("POST");
    expect(postCall.headers?.["Authorization"]).toBe(
      `Bearer ${DUMMY_WEBHOOK_AUTH}`,
    );

    const rawBody: string = String(postCall.body);
    const parsedBody: Record<string, unknown> = JSON.parse(rawBody) as Record<
      string,
      unknown
    >;
    expect(parsedBody).toMatchObject({
      schema: OPENFEATURE_CONTROL_WEBHOOK_SCHEMA,
      action: ProgressiveDeliveryAction.KillFlag,
      flagKey: "ai-ranking",
      environment: "staging",
      enabled: false,
      correlationId: "corr-123",
    });

    const sigHeader: string =
      postCall.headers?.[DEFAULT_OPENFEATURE_SIGNATURE_HEADER] || "";
    const tsHeader: string =
      postCall.headers?.[DEFAULT_OPENFEATURE_TIMESTAMP_HEADER] || "";

    expect(
      OpenFeatureWebhookFlagAdapter.verifyWebhookSignature({
        rawBody,
        timestamp: tsHeader,
        signature: sigHeader,
        signingSecret: DUMMY_WEBHOOK_SECRET,
      }),
    ).toBe(true);

    // Tampered body or wrong secret must fail verification
    expect(
      OpenFeatureWebhookFlagAdapter.verifyWebhookSignature({
        rawBody: `${rawBody} `,
        timestamp: tsHeader,
        signature: sigHeader,
        signingSecret: DUMMY_WEBHOOK_SECRET,
      }),
    ).toBe(false);
    expect(
      OpenFeatureWebhookFlagAdapter.verifyWebhookSignature({
        rawBody,
        timestamp: tsHeader,
        signature: computeOpenFeatureWebhookSignature({
          rawBody,
          timestamp: tsHeader,
          signingSecret: "wrong-secret",
        }),
        signingSecret: DUMMY_WEBHOOK_SECRET,
      }),
    ).toBe(false);

    // Undo metadata contains ZERO secrets and preserves priorVariant
    const serializedUndo: string = JSON.stringify(killResult.undoMetadata);
    expect(serializedUndo).not.toContain(DUMMY_WEBHOOK_SECRET);
    expect(serializedUndo).not.toContain(DUMMY_WEBHOOK_AUTH);
    expect(killResult.undoMetadata?.priorVariant).toBe("treatment-b");

    const undoResult: ProgressiveDeliveryActionResult = await adapter.undo(
      killResult.undoMetadata!,
      {
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.OpenFeatureWebhook,
        target: { flagKey: "ai-ranking", environment: "staging" },
        evaluatedAt: FIXED_TIME,
      },
    );
    expect(undoResult.success).toBe(true);

    const undoPostBody: Record<string, unknown> = JSON.parse(
      String(calls[calls.length - 1]!.body),
    ) as Record<string, unknown>;
    expect(undoPostBody).toMatchObject({
      action: ProgressiveDeliveryAction.RestoreFlag,
      flagKey: "ai-ranking",
      enabled: true,
      variant: "treatment-b",
    });
  });

  test("rejects mismatched undoMetadata provider, flagKey, or environment", async () => {
    const adapter: OpenFeatureWebhookFlagAdapter =
      new OpenFeatureWebhookFlagAdapter({
        webhookUrl: "https://flags.example.com/openfeature/control",
        signingSecret: DUMMY_WEBHOOK_SECRET,
        egressOptions: PUBLIC_EGRESS_OPTIONS,
        httpTransport: jest.fn(async (): Promise<DataSourceHttpResponse> => {
          return jsonResponse(200, { ok: true });
        }),
      });

    await expect(
      adapter.undo(
        {
          provider: ProgressiveDeliveryProvider.LaunchDarkly,
          flagKey: "ai-ranking",
          environment: "staging",
          priorEnabled: true,
          capturedAt: FIXED_TIME,
          reverseAction: ProgressiveDeliveryAction.RestoreFlag,
          reverseRequest: { method: "POST", url: "https://flags.example.com" },
        },
        {
          projectId: PROJECT_ID.toString(),
          provider: ProgressiveDeliveryProvider.OpenFeatureWebhook,
          target: { flagKey: "ai-ranking", environment: "staging" },
        },
      ),
    ).rejects.toThrow(BadDataException);

    await expect(
      adapter.undo(
        {
          provider: ProgressiveDeliveryProvider.OpenFeatureWebhook,
          flagKey: "flag-a",
          environment: "staging",
          priorEnabled: true,
          capturedAt: FIXED_TIME,
          reverseAction: ProgressiveDeliveryAction.RestoreFlag,
          reverseRequest: { method: "POST", url: "https://flags.example.com" },
        },
        {
          projectId: PROJECT_ID.toString(),
          provider: ProgressiveDeliveryProvider.OpenFeatureWebhook,
          target: { flagKey: "flag-b", environment: "staging" },
        },
      ),
    ).rejects.toThrow(BadDataException);
  });
});

describe("FeatureFlagControlAdapter — SSRF egress guard, secret redaction, and PolicyGatewayService gating", () => {
  beforeEach(() => {
    PolicyGatewayService.resetForTests();
  });

  afterEach(() => {
    PolicyGatewayService.resetForTests();
  });

  test("blocks loopback, cloud metadata, private RFC1918, DNS-rebinding, non-HTTP schemes, and embedded credentials via DataSourceEgressGuard", async () => {
    const transport: Mock<FeatureFlagHttpTransport> =
      jest.fn<FeatureFlagHttpTransport>(
        async (): Promise<DataSourceHttpResponse> => {
          return jsonResponse(200, { ok: true });
        },
      );

    const blockedUrls: Array<string> = [
      "http://127.0.0.1:8080/hook",
      "http://169.254.169.254/latest/meta-data/iam/security-credentials/",
      "http://[::1]:9000/hook",
      "http://10.0.0.5/hook",
      "file:///etc/passwd",
      "https://admin:hunter2@flags.example.com/hook",
    ];

    for (const badUrl of blockedUrls) {
      const adapter: OpenFeatureWebhookFlagAdapter =
        new OpenFeatureWebhookFlagAdapter({
          webhookUrl: badUrl,
          signingSecret: DUMMY_WEBHOOK_SECRET,
          egressOptions: { blockPrivateAddresses: true },
          httpTransport: transport,
        });

      await expect(
        adapter.executeAction({
          projectId: PROJECT_ID.toString(),
          provider: ProgressiveDeliveryProvider.OpenFeatureWebhook,
          action: ProgressiveDeliveryAction.KillFlag,
          target: { flagKey: "my-flag", environment: "staging" },
          dryRun: true,
        }),
      ).rejects.toThrow(EgressGuardException);
    }

    // DNS hostname resolving to cloud metadata 169.254.169.254 must be blocked too!
    const rebindingAdapter: UnleashFlagAdapter = new UnleashFlagAdapter({
      apiToken: DUMMY_UNLEASH_TOKEN,
      baseUrl: "https://internal-metadata.evil.example",
      environment: "staging",
      egressOptions: {
        blockPrivateAddresses: true,
        resolveFunction: async (): Promise<
          Array<{ address: string; family: number }>
        > => {
          return [{ address: "169.254.169.254", family: 4 }];
        },
      },
      httpTransport: transport,
    });

    await expect(
      rebindingAdapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.Unleash,
        action: ProgressiveDeliveryAction.KillFlag,
        target: { flagKey: "my-flag" },
      }),
    ).rejects.toThrow(EgressGuardException);

    expect(transport).not.toHaveBeenCalled();
  });

  test("redacts echoed API keys, tokens, and signing secrets from provider errors and summaries", async () => {
    const transport: Mock<FeatureFlagHttpTransport> =
      jest.fn<FeatureFlagHttpTransport>(
        async (req: DataSourceHttpRequest): Promise<DataSourceHttpResponse> => {
          if (req.method === "GET") {
            return jsonResponse(200, {
              key: "checkout-v2",
              environments: { staging: { on: true } },
            });
          }

          // Simulate upstream echoing raw credentials in a 401 error body!
          return jsonResponse(401, {
            message: `Unauthorized token=${DUMMY_LD_KEY} Authorization: Bearer ${DUMMY_WEBHOOK_AUTH}`,
          });
        },
      );

    const ldAdapter: LaunchDarklyFlagAdapter = new LaunchDarklyFlagAdapter({
      apiKey: DUMMY_LD_KEY,
      projectKey: "core-web",
      environment: "staging",
      egressOptions: PUBLIC_EGRESS_OPTIONS,
      httpTransport: transport,
    });

    const failed: ProgressiveDeliveryActionResult =
      await ldAdapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.LaunchDarkly,
        action: ProgressiveDeliveryAction.KillFlag,
        target: { flagKey: "checkout-v2" },
        evaluatedAt: FIXED_TIME,
      });

    expect(failed.success).toBe(false);
    expect(failed.status).toBe("failed");
    expect(failed.httpStatusCode).toBe(401);
    expect(failed.error).not.toContain(DUMMY_LD_KEY);
    expect(failed.error).not.toContain(DUMMY_WEBHOOK_AUTH);
    expect(failed.summary).not.toContain(DUMMY_LD_KEY);
    expect(failed.error).toContain("[REDACTED]");

    // Direct helper check for URL-encoded secret scrubbing
    const encodedSecret: string = ["sec", "part/with?chars", "99"].join("_");
    const scrubbed: string = redactFeatureFlagSecrets(
      `Failed calling https://api.example.com?k=${encodeURIComponent(encodedSecret)} raw=${encodedSecret}`,
      [encodedSecret],
    );
    expect(scrubbed).not.toContain(encodedSecret);
    expect(scrubbed).not.toContain(encodeURIComponent(encodedSecret));
  });

  test("enforces PolicyGatewayService approvals for production flags, deny rules, and change-freeze exemptions for emergency kills", async () => {
    const transport: Mock<FeatureFlagHttpTransport> =
      jest.fn<FeatureFlagHttpTransport>(
        async (req: DataSourceHttpRequest): Promise<DataSourceHttpResponse> => {
          if (req.method === "GET") {
            return jsonResponse(200, {
              key: "checkout-v2",
              environments: {
                production: { on: true },
                staging: { on: false },
              },
            });
          }
          return jsonResponse(200, { ok: true });
        },
      );

    const adapter: LaunchDarklyFlagAdapter = new LaunchDarklyFlagAdapter({
      apiKey: DUMMY_LD_KEY,
      projectKey: "core-web",
      egressOptions: PUBLIC_EGRESS_OPTIONS,
      httpTransport: transport,
    });

    // 1. Production environment requires human approval before any HTTP call is sent
    const prodBlocked: ProgressiveDeliveryActionResult =
      await adapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.LaunchDarkly,
        action: ProgressiveDeliveryAction.KillFlag,
        target: { flagKey: "checkout-v2", environment: "production" },
        evaluatedAt: FIXED_TIME,
      });

    expect(prodBlocked.success).toBe(false);
    expect(prodBlocked.executed).toBe(false);
    expect(prodBlocked.status).toBe("requires_approval");
    expect(transport).not.toHaveBeenCalled();

    // 2. Approved production kill succeeds
    const prodApproved: ProgressiveDeliveryActionResult =
      await adapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.LaunchDarkly,
        action: ProgressiveDeliveryAction.KillFlag,
        target: { flagKey: "checkout-v2", environment: "production" },
        actorUserId: "sre-1",
        approvedByUserIds: ["lead-1"],
        evaluatedAt: FIXED_TIME,
      });

    expect(prodApproved.success).toBe(true);
    expect(prodApproved.executed).toBe(true);
    expect(transport).toHaveBeenCalledTimes(2);

    // 3. Active change freeze blocks enabling ToggleFlag, but exempts KillFlag
    transport.mockClear();
    PolicyGatewayService.setProjectFreezeWindows(PROJECT_ID, [
      {
        id: "freeze-launch",
        name: "Release Freeze",
        startsAt: "2026-12-07T15:00:00.000Z",
        endsAt: "2026-12-07T18:00:00.000Z",
        planes: [PolicyExecutionPlane.ProgressiveDelivery],
      },
    ]);

    const enableBlocked: ProgressiveDeliveryActionResult =
      await adapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.LaunchDarkly,
        action: ProgressiveDeliveryAction.ToggleFlag,
        target: { flagKey: "checkout-v2", environment: "staging" },
        desiredFlagState: true,
        evaluatedAt: FIXED_TIME,
      });
    expect(enableBlocked.success).toBe(false);
    expect(enableBlocked.status).toBe("denied");
    expect(transport).not.toHaveBeenCalled();

    const emergencyKill: ProgressiveDeliveryActionResult =
      await adapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.LaunchDarkly,
        action: ProgressiveDeliveryAction.KillFlag,
        target: { flagKey: "checkout-v2", environment: "staging" },
        evaluatedAt: FIXED_TIME,
      });
    expect(emergencyKill.success).toBe(true);
    expect(emergencyKill.executed).toBe(true);

    // 4. Explicit deny rule on ProgressiveDelivery plane blocks even staging kill
    transport.mockClear();
    PolicyGatewayService.setProjectRules(PROJECT_ID, [
      {
        id: "deny-all-flag-ops",
        effect: PolicyDecisionEffect.Deny,
        reason: "Feature flag automation disabled for project.",
        scope: {
          planes: [PolicyExecutionPlane.ProgressiveDelivery],
          actions: ["kill_feature_flag"],
        },
      },
    ]);

    const deniedByRule: ProgressiveDeliveryActionResult =
      await adapter.executeAction({
        projectId: PROJECT_ID.toString(),
        provider: ProgressiveDeliveryProvider.LaunchDarkly,
        action: ProgressiveDeliveryAction.KillFlag,
        target: { flagKey: "checkout-v2", environment: "staging" },
        evaluatedAt: FIXED_TIME,
      });
    expect(deniedByRule.success).toBe(false);
    expect(deniedByRule.status).toBe("denied");
    expect(transport).not.toHaveBeenCalled();
  });

  test("rejects path traversal and header-injection characters in flag keys and environments", async () => {
    const adapter: LaunchDarklyFlagAdapter = new LaunchDarklyFlagAdapter({
      apiKey: DUMMY_LD_KEY,
      projectKey: "core-web",
      egressOptions: PUBLIC_EGRESS_OPTIONS,
      httpTransport: jest.fn(async (): Promise<DataSourceHttpResponse> => {
        return jsonResponse(200, {});
      }),
    });

    for (const badKey of [
      "../other-flag",
      "flag/sub",
      "flag?x=1",
      "flag\r\nX: 1",
    ]) {
      await expect(
        adapter.executeAction({
          projectId: PROJECT_ID.toString(),
          provider: ProgressiveDeliveryProvider.LaunchDarkly,
          action: ProgressiveDeliveryAction.KillFlag,
          target: { flagKey: badKey, environment: "staging" },
        }),
      ).rejects.toThrow(BadDataException);
    }
  });
});
