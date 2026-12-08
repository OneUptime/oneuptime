import { describe, expect, it } from "@jest/globals";
import {
  AgentEventWebhookSubscription,
  MAX_MCP_EVENT_DETAILS_BYTES,
  MAX_MCP_EVENT_SUMMARY_LENGTH,
  MCP_CLOSED_LOOP_EVENT_TYPES,
  MCP_EVENT_REDACTED_PLACEHOLDER,
  McpClosedLoopEvent,
  formatSseComment,
  formatSseEvent,
  formatSseRetry,
  isValidMcpClosedLoopEventType,
  matchesMcpEventFilter,
  matchesWebhookSubscription,
  normalizeMcpEventSeverity,
  parseMcpEventFilterQuery,
  redactPrivateRecordEvent,
  sanitizeEventForDelivery,
  scrubSecretsFromRecord,
  scrubSecretsFromText,
  toPublicWebhookSubscription,
  validateMcpClosedLoopEvent,
  validateWebhookSubscriptionInput,
} from "../../../Types/Mcp/McpClosedLoopEvent";

/*
 * Dynamically built fake secret fixtures so secret scanners never mistake
 * deterministic test vectors for real credentials.
 */
const FAKE_GITHUB_PAT: string = ["ghp", "1234567890abcdef1234567890"].join("_");
const FAKE_GITHUB_FINE_PAT: string = [
  "github",
  "pat",
  "11ABCDEF0123456789_xyz1234567890",
].join("_");
const FAKE_AWS_KEY: string = ["AKIA", "IOSFODNN7EXAMPLE"].join("");
const FAKE_SLACK_TOKEN: string = ["xoxb", "1234567890", "abcdefghijkl"].join(
  "-",
);
const FAKE_OPENAI_KEY: string = [
  "sk",
  "proj",
  "abcdefghijklmnopqrstuvwxyz1234",
].join("-");
const FAKE_MCP_TOKEN: string = [
  "oumcp",
  "at",
  "0123456789abcdef0123456789abcdef",
].join("_");
const FAKE_JWT: string = [
  "eyJhbGciOiJIUzI1NiJ9",
  "eyJzdWIiOiJ1c2VyLTEyMyJ9",
  "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
].join(".");
const FAKE_WEBHOOK_SECRET: string = [
  "whsec",
  "test",
  "signing",
  "material",
  "0123456789",
].join("_");

function makeEvent(
  overrides: Partial<McpClosedLoopEvent> = {},
): McpClosedLoopEvent {
  return {
    eventId: "evt-001",
    type: "fix.regressed",
    timestamp: "2026-12-07T15:30:00.000Z",
    projectId: "proj-alpha",
    serviceId: "svc-checkout",
    serviceName: "checkout-api",
    codeRepositoryId: "repo-checkout",
    repositoryFullName: "acme/checkout",
    pullRequestNumber: 42,
    pullRequestUrl: "https://github.com/acme/checkout/pull/42",
    severity: "high",
    summary: "Fix PR #42 regressed in production after deploy v1.4.2",
    details: {
      pullRequestRecordId: "pr-rec-1",
      productionStatus: "Regressed",
      occurrencesAfterDeploy: 18,
    },
    deepLinkUrl: "https://app.example.com/proj-alpha/ai/runs/run-1",
    isPrivateRecord: false,
    ...overrides,
  };
}

describe("McpClosedLoopEvent", () => {
  describe("event type and severity validation", () => {
    it("accepts all five closed-loop event types and rejects unknown values", () => {
      for (const type of MCP_CLOSED_LOOP_EVENT_TYPES) {
        expect(isValidMcpClosedLoopEventType(type)).toBe(true);
      }

      expect(isValidMcpClosedLoopEventType("incident.created")).toBe(false);
      expect(isValidMcpClosedLoopEventType("")).toBe(false);
      expect(isValidMcpClosedLoopEventType(null)).toBe(false);
      expect(isValidMcpClosedLoopEventType(42)).toBe(false);
    });

    it("normalizes severity strings case-insensitively", () => {
      expect(normalizeMcpEventSeverity("High")).toBe("high");
      expect(normalizeMcpEventSeverity("CRITICAL")).toBe("critical");
      expect(normalizeMcpEventSeverity("medium")).toBe("medium");
      expect(normalizeMcpEventSeverity("Low")).toBe("low");
      expect(normalizeMcpEventSeverity("Informational")).toBe("info");
      expect(normalizeMcpEventSeverity("unknown")).toBeUndefined();
      expect(normalizeMcpEventSeverity(undefined)).toBeUndefined();
    });
  });

  describe("validateMcpClosedLoopEvent", () => {
    it("accepts a complete valid event", () => {
      const result: ReturnType<typeof validateMcpClosedLoopEvent> =
        validateMcpClosedLoopEvent(makeEvent());

      expect(result.valid).toBe(true);
      if (result.valid) {
        expect(result.event.eventId).toBe("evt-001");
        expect(result.event.type).toBe("fix.regressed");
        expect(result.event.projectId).toBe("proj-alpha");
        expect(result.event.isPrivateRecord).toBe(false);
      }
    });

    it("rejects malformed or incomplete events with descriptive errors", () => {
      expect(validateMcpClosedLoopEvent(null).valid).toBe(false);
      expect(validateMcpClosedLoopEvent([]).valid).toBe(false);

      const bad: ReturnType<typeof validateMcpClosedLoopEvent> =
        validateMcpClosedLoopEvent({
          eventId: "",
          type: "not.a.type",
          timestamp: "not-a-date",
          projectId: "",
          summary: "",
          details: "not-an-object",
          deepLinkUrl: 123,
          isPrivateRecord: "yes",
          pullRequestNumber: -5,
          severity: "bogus",
        });

      expect(bad.valid).toBe(false);
      if (!bad.valid) {
        expect(bad.errors.length).toBeGreaterThanOrEqual(8);
      }
    });
  });

  describe("parseMcpEventFilterQuery", () => {
    it("parses comma-separated and repeated filter query parameters", () => {
      const result: ReturnType<typeof parseMcpEventFilterQuery> =
        parseMcpEventFilterQuery({
          types: "fix.regressed, deploy.regressed",
          eventTypes: ["pr.ci_failed", "fix.regressed"],
          serviceId: "svc-1,svc-2",
          repositoryId: ["repo-a", "repo-b"],
        });

      expect(result).toEqual({
        valid: true,
        filter: {
          eventTypes: ["fix.regressed", "deploy.regressed", "pr.ci_failed"],
          serviceIds: ["svc-1", "svc-2"],
          codeRepositoryIds: ["repo-a", "repo-b"],
        },
      });
    });

    it("returns an empty filter when no parameters are passed", () => {
      const result: ReturnType<typeof parseMcpEventFilterQuery> =
        parseMcpEventFilterQuery({});

      expect(result).toEqual({
        valid: true,
        filter: {},
      });
    });

    it("rejects unknown event types", () => {
      const result: ReturnType<typeof parseMcpEventFilterQuery> =
        parseMcpEventFilterQuery({
          types: "fix.regressed,invalid.event",
        });

      expect(result.valid).toBe(false);
      if (!result.valid) {
        expect(result.error).toContain("invalid.event");
      }
    });

    it("enforces identifier format and filter list caps", () => {
      const badChar: ReturnType<typeof parseMcpEventFilterQuery> =
        parseMcpEventFilterQuery({
          serviceId: "svc-1; drop table",
        });
      expect(badChar.valid).toBe(false);

      const tooMany: Array<string> = Array.from(
        { length: 51 },
        (_v: unknown, idx: number): string => {
          return `svc-${idx}`;
        },
      );
      const capped: ReturnType<typeof parseMcpEventFilterQuery> =
        parseMcpEventFilterQuery({
          serviceIds: tooMany,
        });
      expect(capped.valid).toBe(false);
    });
  });

  describe("validateWebhookSubscriptionInput and public view", () => {
    it("defaults to all event types and enabled=true when omitted", () => {
      const result: ReturnType<typeof validateWebhookSubscriptionInput> =
        validateWebhookSubscriptionInput({
          url: "https://agent.example.com/webhooks/oneuptime",
        });

      expect(result.valid).toBe(true);
      if (result.valid) {
        expect(result.data.eventTypes).toEqual([
          ...MCP_CLOSED_LOOP_EVENT_TYPES,
        ]);
        expect(result.data.enabled).toBe(true);
        expect(result.data.secret).toBeUndefined();
      }
    });

    it("rejects invalid URLs, non-http schemes, embedded credentials, and weak secrets", () => {
      expect(validateWebhookSubscriptionInput({ url: "" }).valid).toBe(false);
      expect(
        validateWebhookSubscriptionInput({ url: "ftp://hooks.example.com/x" })
          .valid,
      ).toBe(false);
      expect(
        validateWebhookSubscriptionInput({
          url: "https://user:pass@hooks.example.com/x",
        }).valid,
      ).toBe(false);
      expect(
        validateWebhookSubscriptionInput({
          url: "https://hooks.example.com/x",
          secret: "too-short",
        }).valid,
      ).toBe(false);
      expect(
        validateWebhookSubscriptionInput({
          url: "https://hooks.example.com/x",
          eventTypes: [],
        }).valid,
      ).toBe(false);
      expect(
        validateWebhookSubscriptionInput({
          url: "https://hooks.example.com/x",
          eventTypes: ["unknown.event"],
        }).valid,
      ).toBe(false);
    });

    it("strips raw secret from toPublicWebhookSubscription", () => {
      const sub: AgentEventWebhookSubscription = {
        id: "wh-1",
        projectId: "proj-alpha",
        url: "https://agent.example.com/hook",
        secret: FAKE_WEBHOOK_SECRET,
        eventTypes: ["fix.regressed"],
        serviceIds: ["svc-1"],
        enabled: true,
        createdAt: "2026-12-07T15:30:00.000Z",
      };

      const pub: ReturnType<typeof toPublicWebhookSubscription> =
        toPublicWebhookSubscription(sub);

      expect(pub.hasSecret).toBe(true);
      expect("secret" in pub).toBe(false);
      expect(JSON.stringify(pub)).not.toContain(FAKE_WEBHOOK_SECRET);
    });
  });

  describe("filter matching and tenant isolation", () => {
    it("matches across eventTypes, serviceIds, and codeRepositoryIds", () => {
      const event: McpClosedLoopEvent = makeEvent();

      expect(matchesMcpEventFilter(event, {})).toBe(true);
      expect(
        matchesMcpEventFilter(event, {
          eventTypes: ["fix.regressed", "deploy.regressed"],
          serviceIds: ["SVC-CHECKOUT"],
          codeRepositoryIds: ["repo-checkout"],
        }),
      ).toBe(true);

      expect(
        matchesMcpEventFilter(event, { eventTypes: ["fix.verified"] }),
      ).toBe(false);
      expect(matchesMcpEventFilter(event, { serviceIds: ["svc-other"] })).toBe(
        false,
      );
      expect(
        matchesMcpEventFilter(event, { codeRepositoryIds: ["repo-other"] }),
      ).toBe(false);
      expect(
        matchesMcpEventFilter(makeEvent({ serviceId: undefined }), {
          serviceIds: ["svc-checkout"],
        }),
      ).toBe(false);
    });

    it("strictly enforces project isolation and enabled state on webhook subscriptions", () => {
      const subA: AgentEventWebhookSubscription = {
        id: "wh-a",
        projectId: "proj-alpha",
        url: "https://agent.example.com/hook",
        secret: FAKE_WEBHOOK_SECRET,
        eventTypes: ["fix.regressed"],
        enabled: true,
        createdAt: "2026-12-07T15:30:00.000Z",
      };

      expect(
        matchesWebhookSubscription(
          makeEvent({ projectId: "proj-alpha" }),
          subA,
        ),
      ).toBe(true);
      expect(
        matchesWebhookSubscription(makeEvent({ projectId: "proj-beta" }), subA),
      ).toBe(false);
      expect(
        matchesWebhookSubscription(makeEvent({ projectId: "proj-alpha" }), {
          ...subA,
          enabled: false,
        }),
      ).toBe(false);
    });
  });

  describe("private-record redaction and secret scrubbing", () => {
    it("redacts sensitive summaries, descriptions, stack traces, and free-form details when isPrivateRecord is true", () => {
      const privateEvent: McpClosedLoopEvent = makeEvent({
        type: "insight.code_fault",
        isPrivateRecord: true,
        serviceName: "secret-billing-service",
        repositoryFullName: "acme/private-ledger",
        pullRequestUrl: "https://github.com/acme/private-ledger/pull/99",
        summary: "Customer SSN leaked in PaymentController.ts line 88",
        details: {
          insightId: "ins-123",
          insightType: "NewException",
          classification: "code-fault",
          description: "Private incident description with customer PII",
          stackTrace:
            "TypeError: Cannot read property 'card' at /srv/app/billing.ts:42",
          exceptionMessage: "Invalid secret card token 4242",
          failureSummary: "Sensitive CI stderr dump",
          detailMarkdown: "## Raw private stack trace",
          logs: ["line 1 secret", "line 2 secret"],
        },
      });

      const redacted: McpClosedLoopEvent =
        redactPrivateRecordEvent(privateEvent);

      expect(redacted.isPrivateRecord).toBe(true);
      expect(redacted.projectId).toBe("proj-alpha");
      expect(redacted.serviceId).toBe("svc-checkout");
      expect(redacted.codeRepositoryId).toBe("repo-checkout");
      expect(redacted.deepLinkUrl).toBe(privateEvent.deepLinkUrl);
      expect(redacted.serviceName).toBeUndefined();
      expect(redacted.repositoryFullName).toBeUndefined();
      expect(redacted.pullRequestUrl).toBeUndefined();
      expect(redacted.summary).toBe(
        "A code-fault AI insight was detected. View details in OneUptime.",
      );
      expect(redacted.details).toEqual({
        redacted: true,
        insightId: "ins-123",
        insightType: "NewException",
        classification: "code-fault",
      });

      const serialized: string = JSON.stringify(redacted);
      expect(serialized).not.toContain("Customer SSN");
      expect(serialized).not.toContain("PaymentController");
      expect(serialized).not.toContain("billing.ts");
      expect(serialized).not.toContain("Sensitive CI stderr");
      expect(serialized).not.toContain("secret-billing-service");
    });

    it("scrubs a JWT where a run of its characters starts, or just after a dash in it, keeping the text before it", () => {
      expect(scrubSecretsFromText(`token ${FAKE_JWT} sent`)).toBe(
        `token ${MCP_EVENT_REDACTED_PLACEHOLDER} sent`,
      );
      expect(scrubSecretsFromText(`trace-id-${FAKE_JWT}.`)).toBe(
        `trace-id-${MCP_EVENT_REDACTED_PLACEHOLDER}.`,
      );
      // Inside a word, an "eyJ" starts no token.
      expect(scrubSecretsFromText(`trace_${FAKE_JWT}`)).toBe(
        `trace_${FAKE_JWT}`,
      );
    });

    it("scrubs tokens, keys, passwords, JWTs, URL credentials, and PEM blocks from text and nested objects", () => {
      const pemBlock: string = [
        ["-----BEGIN", "RSA", "PRIVATE", "KEY-----"].join(" "),
        "MIIEowIBAAKCAQEAnFakeTestKeyBodyLine1234567890",
        ["-----END", "RSA", "PRIVATE", "KEY-----"].join(" "),
      ].join("\n");

      const dirtyText: string = [
        `Authorization: Bearer ${FAKE_MCP_TOKEN}`,
        `gh=${FAKE_GITHUB_PAT}`,
        `gh2=${FAKE_GITHUB_FINE_PAT}`,
        `aws=${FAKE_AWS_KEY}`,
        `slack=${FAKE_SLACK_TOKEN}`,
        `llm=${FAKE_OPENAI_KEY}`,
        `jwt=${FAKE_JWT}`,
        `db=postgres://admin:supersecretpw@db.internal:5432/prod`,
        `api_key="my-secret-api-value"`,
        pemBlock,
      ].join(" ");

      const scrubbed: string = scrubSecretsFromText(dirtyText);

      expect(scrubbed).not.toContain(FAKE_MCP_TOKEN);
      expect(scrubbed).not.toContain(FAKE_GITHUB_PAT);
      expect(scrubbed).not.toContain(FAKE_GITHUB_FINE_PAT);
      expect(scrubbed).not.toContain(FAKE_AWS_KEY);
      expect(scrubbed).not.toContain(FAKE_SLACK_TOKEN);
      expect(scrubbed).not.toContain(FAKE_OPENAI_KEY);
      expect(scrubbed).not.toContain(FAKE_JWT);
      expect(scrubbed).not.toContain("supersecretpw");
      expect(scrubbed).not.toContain("my-secret-api-value");
      expect(scrubbed).not.toContain("MIIEowIBAAKCAQEA");
      expect(scrubbed).toContain(MCP_EVENT_REDACTED_PLACEHOLDER);

      const nested: Record<string, unknown> = {
        clientSecret: "top-secret-value",
        x_api_key: "another-secret",
        dsn: "https://secret@ingest.example.com/1",
        tokenCount: 420,
        nested: {
          message: `Failed calling API with ${FAKE_GITHUB_PAT}`,
          password: "hunter2-secret-password",
        },
      };

      const scrubbedRecord: Record<string, unknown> =
        scrubSecretsFromRecord(nested);

      expect(scrubbedRecord["clientSecret"]).toBe(
        MCP_EVENT_REDACTED_PLACEHOLDER,
      );
      expect(scrubbedRecord["x_api_key"]).toBe(MCP_EVENT_REDACTED_PLACEHOLDER);
      expect(scrubbedRecord["dsn"]).toBe(MCP_EVENT_REDACTED_PLACEHOLDER);
      expect(scrubbedRecord["tokenCount"]).toBe(420);
      expect(
        (scrubbedRecord["nested"] as Record<string, unknown>)["password"],
      ).toBe(MCP_EVENT_REDACTED_PLACEHOLDER);
      expect(
        (scrubbedRecord["nested"] as Record<string, unknown>)["message"],
      ).not.toContain(FAKE_GITHUB_PAT);
    });

    it("scrubs the secrets a ClickHouse statement or an Azure connection string holds, with the support bundles' rules, and keeps the words around them (#13408)", () => {
      const hidden: string = `'${MCP_EVENT_REDACTED_PLACEHOLDER}'`;
      const scrubs: Array<[string, string]> = [
        [
          "Query failed: SELECT * FROM mysql('db:3306', 'shop', 'orders', 'reader', 'mysql-pw-1') JOIN remoteSecure('ch-2:9440', shop.t, 'reader', 'remote-pw-2', rand()) USING (id)",
          `Query failed: SELECT * FROM mysql('db:3306', 'shop', 'orders', 'reader', ${hidden}) JOIN remoteSecure('ch-2:9440', shop.t, 'reader', ${hidden}, rand()) USING (id)`,
        ],
        [
          `SELECT * FROM s3('https://b.s3.amazonaws.com/x.csv', '${FAKE_AWS_KEY}', 'secret-key-3', 'session/token+3=', 'CSV')`,
          `SELECT * FROM s3('https://b.s3.amazonaws.com/x.csv', ${hidden}, ${hidden}, ${hidden}, 'CSV')`,
        ],
        [
          "SELECT * FROM azureBlobStorage('https://acct.blob.core.windows.net', 'c', 'x.csv', 'acct', 'account-key-4/Ab+Cd==', 'CSV')",
          `SELECT * FROM azureBlobStorage('https://acct.blob.core.windows.net', 'c', 'x.csv', 'acct', ${hidden}, 'CSV')`,
        ],
        [
          "SELECT * FROM azureBlobStorage(azure_conf, account_key = 'account-key-5')",
          `SELECT * FROM azureBlobStorage(azure_conf, account_key = ${MCP_EVENT_REDACTED_PLACEHOLDER})`,
        ],
        [
          "CREATE DATABASE pg_db ENGINE = PostgreSQL('pg:5432', 'shop', 'reader', 'db-engine-pw-6', 'schema_name', 1)",
          `CREATE DATABASE pg_db ENGINE = PostgreSQL('pg:5432', 'shop', 'reader', ${hidden}, 'schema_name', 1)`,
        ],
        [
          "CREATE USER app IDENTIFIED WITH sha256_password BY 'user-pw-7'",
          `CREATE USER app IDENTIFIED WITH sha256_password BY ${hidden}`,
        ],
        [
          "storage refused DefaultEndpointsProtocol=https;AccountName=acct;AccountKey=account-key-8/Ab+Cd==;EndpointSuffix=core.windows.net",
          `storage refused DefaultEndpointsProtocol=https;AccountName=acct;AccountKey=${MCP_EVENT_REDACTED_PLACEHOLDER};EndpointSuffix=core.windows.net`,
        ],
        [
          "BlobEndpoint=https://acct.blob.core.windows.net/;SharedAccessSignature=sv=2022-11-02&sig=sas-signature-9",
          `BlobEndpoint=https://acct.blob.core.windows.net/;SharedAccessSignature=${MCP_EVENT_REDACTED_PLACEHOLDER}`,
        ],
      ];

      for (const [text, scrubbed] of scrubs) {
        expect(scrubSecretsFromText(text)).toBe(scrubbed);
      }

      // A statement with nothing to hide, and a sentence, keep every word.
      const readable: Array<string> = [
        "SELECT * FROM remote('ch-1:9000', shop.orders) JOIN mysql(mysql_creds, table = 'orders') USING (id)",
        "The token is invalid and the password was rejected by mysql",
      ];

      for (const text of readable) {
        expect(scrubSecretsFromText(text)).toBe(text);
      }

      expect(
        scrubSecretsFromRecord({ storageAccountKey: "account-key-10" }),
      ).toEqual({
        storageAccountKey: MCP_EVENT_REDACTED_PLACEHOLDER,
      });
    });

    it("caps summary length, handles circular detail references, and bounds serialized details bytes", () => {
      const circular: Record<string, unknown> = { label: "ok" };
      circular["self"] = circular;

      const oversizedDetails: Record<string, unknown> = { circular };
      for (let i: number = 0; i < 40; i++) {
        oversizedDetails[`field_${i}`] = "x".repeat(800);
      }

      const sanitized: McpClosedLoopEvent = sanitizeEventForDelivery(
        makeEvent({
          summary: "a".repeat(MAX_MCP_EVENT_SUMMARY_LENGTH + 200),
          details: oversizedDetails,
        }),
      );

      expect(sanitized.summary.length).toBeLessThanOrEqual(
        MAX_MCP_EVENT_SUMMARY_LENGTH,
      );
      expect(JSON.stringify(sanitized.details).length).toBeLessThanOrEqual(
        MAX_MCP_EVENT_DETAILS_BYTES,
      );
      expect(sanitized.details["truncated"]).toBe(true);
    });
  });

  describe("SSE wire formatting", () => {
    it("formats id, event, and sanitized single-line JSON data with double newline terminator", () => {
      const frame: string = formatSseEvent(
        makeEvent({
          eventId: "evt-123\r\nevent: injected",
          summary: `Check failed with ${FAKE_GITHUB_PAT}`,
        }),
      );

      expect(frame.endsWith("\n\n")).toBe(true);
      const lines: Array<string> = frame.trimEnd().split("\n");
      expect(lines).toHaveLength(3);
      expect(lines[0]).toBe("id: evt-123  event: injected");
      expect(lines[1]).toBe("event: fix.regressed");
      expect(lines[2]?.startsWith("data: ")).toBe(true);

      const parsed: McpClosedLoopEvent = JSON.parse(
        lines[2]!.slice("data: ".length),
      ) as McpClosedLoopEvent;
      expect(parsed.summary).not.toContain(FAKE_GITHUB_PAT);
      expect(parsed.summary).toContain(MCP_EVENT_REDACTED_PLACEHOLDER);
    });

    it("formats heartbeat comments and retry hints safely without frame injection", () => {
      expect(formatSseComment("heartbeat\nevent: evil")).toBe(
        ": heartbeat event: evil\n\n",
      );
      expect(formatSseRetry(5_000)).toBe("retry: 5000\n\n");
      expect(formatSseRetry(10)).toBe("retry: 1000\n\n");
      expect(formatSseRetry(999_999)).toBe("retry: 300000\n\n");
    });
  });
});
