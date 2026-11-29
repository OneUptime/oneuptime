/**
 * @jest-environment-options {"customExportConditions": ["node", "node-addons"]}
 */

import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { execFileSync } from "child_process";
import crypto from "crypto";
import fs from "fs";
import https from "https";
import path from "path";
import DataSourceHttpFetch from "../../../../../Server/Utils/DataSource/HttpFetch";
import CrowdSecBlockDestination from "../../../../../Server/Utils/SecurityBlocklist/Destinations/CrowdSecBlockDestination";
import {
  SecurityBlockEntry,
  SecurityBlockHeldItem,
} from "../../../../../Server/Utils/SecurityBlocklist/SecurityBlockDestination";
import CrowdSecLapiClient, {
  CROWDSEC_LOGIN_HINTS,
  CrowdSecCertificateException,
  CrowdSecHeldDecision,
  CrowdSecLapiTls,
} from "../../../../../Server/Utils/SecurityEvent/Response/CrowdSecLapiClient";
import ObjectID from "../../../../../Types/ObjectID";
import {
  SecurityBlockAction,
  SecurityBlockIndicatorType,
} from "../../../../../Types/SecurityBlocklist/SecurityBlock";
import { CrowdSecScope } from "../../../../../Types/SecurityEvent/CrowdSec/CrowdSecDecisions";
import {
  approveOnLoopback,
  clearOutboundProxyEnvironmentForEachTest,
} from "../../../TestingUtils/OutboundProxyFixture";
import { startEachTestOnSelfHostedEgressPolicy } from "../../EgressPolicyEnvironment";
import {
  CrowdSecTestCertificates,
  generateCrowdSecTestCertificates,
  removeCrowdSecTestCertificates,
} from "./CrowdSecTestCertificates";

jest.mock("../../../../../Server/Utils/Logger");

/*
 * ------------------------------------------------------------------
 * A REAL CROWDSEC LOCAL API, IN DOCKER (#11516, #11517, #11519, #11520).
 *
 * Everything else holds the Local API client to a fake that answers as
 * CrowdSec v1.8.2 does; this suite holds it to CrowdSec itself, through the
 * production transport (DataSourceHttpFetch, its egress guard and pinned
 * agents carrying the request's certificates):
 *
 *   - a Local API serving a certificate the organization's own CA signed:
 *     refused without that CA and with another, reached with it;
 *   - a machine that signs in with a TLS client certificate - LAPI makes it
 *     at its first sign-in, as "<CN>@<address>" - and one of the wrong OU,
 *     or one another CA signed, refused, saying which;
 *   - a ban, a captcha and an AS's ban and captcha made, read back as
 *     OneUptime's blocks, seen by a bouncer as LAPI hands them out (a
 *     bouncer that asks for no scopes gets no AS decision), and ended;
 *   - one of CrowdSec's own decisions on an address found and ended, as
 *     lifting CrowdSec's ban of the project's own address does.
 *
 * Opt in by naming the image; the suite makes its certificates, starts a
 * Local API alone (no agent, no Central API) in a uniquely named container
 * on a loopback port, and removes it afterwards:
 *
 *   TEST_CROWDSEC_IMAGE=crowdsecurity/crowdsec:v1.8.2 \
 *     npx jest Tests/Server/Utils/SecurityEvent/Response/CrowdSecLapiRealLapi.test.ts
 * ------------------------------------------------------------------
 */

const image: string | undefined = process.env["TEST_CROWDSEC_IMAGE"];
const integration: typeof describe.skip = image ? describe : describe.skip;

jest.setTimeout(240000);

clearOutboundProxyEnvironmentForEachTest();
startEachTestOnSelfHostedEgressPolicy();

// The name the Local API is reached by: its certificate names it, and the egress guard approves it on loopback.
const HOST: string = "crowdsec-lapi.example.test";
const BOUNCER_KEY: string = `oneuptime-test-bouncer-${crypto.randomUUID()}`;
const CONNECTION_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-000000000017",
);

let certificates: CrowdSecTestCertificates;
let container: string = "";
let port: number = 0;

function docker(args: Array<string>): string {
  return execFileSync("docker", args, { encoding: "utf8", stdio: "pipe" });
}

function cscli(args: Array<string>): string {
  return docker(["exec", container, "cscli", ...args]);
}

// A GET of the Local API with Node's own https, for waiting and for a bouncer's view.
function rawGet(
  pathname: string,
  headers?: Record<string, string>,
): Promise<{ status: number; body: string }> {
  return new Promise(
    (
      resolve: (value: { status: number; body: string }) => void,
      reject: (error: Error) => void,
    ): void => {
      const request: ReturnType<typeof https.request> = https.request(
        {
          host: "127.0.0.1",
          servername: HOST,
          port,
          path: pathname,
          ca: certificates.ca,
          agent: false,
          headers: { "User-Agent": "OneUptime/18.0.0", ...(headers || {}) },
        },
        (response: import("http").IncomingMessage): void => {
          let body: string = "";
          response.on("data", (chunk: Buffer): void => {
            body += chunk.toString();
          });
          response.on("end", (): void => {
            resolve({ status: response.statusCode || 0, body });
          });
        },
      );
      request.on("error", reject);
      request.end();
    },
  );
}

async function waitForHealth(): Promise<void> {
  const deadline: number = Date.now() + 120000;
  let last: string = "";

  while (Date.now() < deadline) {
    try {
      if ((await rawGet("/health")).status === 200) {
        return;
      }
    } catch (error) {
      last = String(error);
    }

    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 500);
    });
  }

  throw new Error(`The Local API never answered: ${last}`);
}

function client(
  tls: CrowdSecLapiTls,
  password?: {
    machineId: string;
    password: string;
  },
): CrowdSecLapiClient {
  return new CrowdSecLapiClient({
    lapiUrl: `https://${HOST}:${port}`,
    ...(password || {}),
    tls,
    transport: DataSourceHttpFetch.fetch,
  });
}

function machineTls(): CrowdSecLapiTls {
  return {
    caCertificate: certificates.ca,
    clientCertificate: certificates.agent.certificate,
    clientKey: certificates.agent.key,
  };
}

integration("a real CrowdSec Local API", () => {
  beforeAll(async () => {
    certificates = generateCrowdSecTestCertificates(HOST);

    // The container reads them as root, whatever it maps us to.
    for (const name of fs.readdirSync(certificates.workDir)) {
      fs.chmodSync(path.join(certificates.workDir, name), 0o644);
    }

    fs.writeFileSync(
      path.join(certificates.workDir, "ca.pem"),
      certificates.ca,
    );
    fs.writeFileSync(
      path.join(certificates.workDir, "lapi.crt"),
      certificates.server.certificate,
    );
    fs.writeFileSync(
      path.join(certificates.workDir, "lapi.key"),
      certificates.server.key,
    );
    fs.chmodSync(path.join(certificates.workDir, "lapi.key"), 0o644);

    container = `oneuptime-crowdsec-test-${process.pid}-${crypto.randomUUID().slice(0, 8)}`;

    docker([
      "run",
      "-d",
      "--name",
      container,
      "-e",
      "USE_TLS=true",
      "-e",
      "LAPI_CERT_FILE=/certs/lapi.crt",
      "-e",
      "LAPI_KEY_FILE=/certs/lapi.key",
      "-e",
      "CACERT_FILE=/certs/ca.pem",
      "-e",
      "AGENTS_ALLOWED_OU=agent-ou",
      "-e",
      "BOUNCERS_ALLOWED_OU=bouncer-ou",
      "-e",
      "LOCAL_API_URL=https://127.0.0.1:8080",
      "-e",
      "DISABLE_AGENT=true",
      "-e",
      "DISABLE_ONLINE_API=true",
      "-e",
      "CROWDSEC_BYPASS_DB_VOLUME_CHECK=true",
      "-e",
      `BOUNCER_KEY_oneuptimetest=${BOUNCER_KEY}`,
      "-v",
      `${certificates.workDir}:/certs:ro`,
      "-p",
      "127.0.0.1::8080",
      image!,
    ]);

    port = Number(docker(["port", container, "8080"]).trim().split(":").pop());
    await waitForHealth();

    // A machine that signs in with a password, over the same TLS.
    cscli([
      "machines",
      "add",
      "oneuptime-password",
      "--password",
      "a-long-password-for-the-test-0123",
      "-f",
      "/dev/null",
      "--force",
    ]);
  });

  afterAll(() => {
    if (container) {
      try {
        docker(["rm", "-f", container]);
      } catch {
        // Gone already.
      }
    }

    removeCrowdSecTestCertificates(certificates);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function approve(): void {
    approveOnLoopback({ [HOST]: ["127.0.0.1"] });
  }

  describe("a Local API whose certificate the organization's own CA signed", () => {
    test("is refused without that CA, and with another's, naming the certificate", async () => {
      approve();

      await expect(
        client({
          clientCertificate: certificates.agent.certificate,
          clientKey: certificates.agent.key,
        }).readHealth(),
      ).rejects.toThrow(
        "The Local API's certificate is signed by a CA OneUptime does not trust (UNABLE_TO_VERIFY_LEAF_SIGNATURE)",
      );

      await expect(
        client({ caCertificate: certificates.otherCa }).readHealth(),
      ).rejects.toThrow(
        "The Local API's certificate is not signed by the CA certificate the connection holds",
      );
    });

    test("is reached with it, through the production transport", async () => {
      approve();

      await expect(
        client({ caCertificate: certificates.ca }).readHealth(),
      ).resolves.toBeUndefined();
    });

    test("signs in a machine with its password, over the same TLS", async () => {
      approve();
      const lapiClient: CrowdSecLapiClient = client(
        { caCertificate: certificates.ca },
        {
          machineId: "oneuptime-password",
          password: "a-long-password-for-the-test-0123",
        },
      );

      await lapiClient.login();
      expect(lapiClient.getSignedInMachineId()).toBe("oneuptime-password");
    });
  });

  describe("a machine that signs in with a TLS client certificate", () => {
    test("is made by LAPI at its first sign-in, named by its certificate, validated", async () => {
      approve();
      const lapiClient: CrowdSecLapiClient = client(machineTls());

      await lapiClient.login();

      const machineId: string = lapiClient.getSignedInMachineId() || "";
      expect(machineId).toMatch(/^oneuptime@\d+\.\d+\.\d+\.\d+$/);

      const machines: Array<{
        machineId: string;
        auth_type: string;
        isValidated: boolean;
      }> = JSON.parse(cscli(["machines", "list", "-o", "json"]));
      expect(
        machines.find((machine: { machineId: string }): boolean => {
          return machine.machineId === machineId;
        }),
      ).toEqual(
        expect.objectContaining({ auth_type: "tls", isValidated: true }),
      );
    });

    test("of an OU LAPI keeps for bouncers is refused, saying which OU to use", async () => {
      approve();

      const failure: Error = (await client({
        caCertificate: certificates.ca,
        clientCertificate: certificates.bouncerOu.certificate,
        clientKey: certificates.bouncerOu.key,
      })
        .login()
        .catch((error: Error) => {
          return error;
        })) as Error;

      expect(failure.message).toContain(
        "client certificate OU [bouncer-ou] doesn't match expected OU [agent-ou]",
      );
      expect(failure.message).toContain(CROWDSEC_LOGIN_HINTS.certificateOu);
    });

    test("that another CA signed is refused at the handshake, naming the client certificate", async () => {
      approve();

      const failure: Error = (await client({
        caCertificate: certificates.ca,
        clientCertificate: certificates.otherAgent.certificate,
        clientKey: certificates.otherAgent.key,
      })
        .readHealth()
        .catch((error: Error) => {
          return error;
        })) as Error;

      expect(failure).toBeInstanceOf(CrowdSecCertificateException);
      expect(failure.message).toContain(
        "The Local API refused the client certificate: it is not signed by the CA the Local API trusts for machines",
      );
    });
  });

  describe("OneUptime's decisions, as CrowdSec holds them", () => {
    let nextBlock: number = 1;

    function entry(data: {
      value: string;
      indicatorType: SecurityBlockIndicatorType;
      action: SecurityBlockAction;
    }): SecurityBlockEntry {
      return {
        securityBlockId: new ObjectID(
          `bbbbbbbb-bbbb-4bbb-8bbb-${String(nextBlock++).padStart(12, "0")}`,
        ),
        indicatorType: data.indicatorType,
        value: data.value,
        action: data.action,
        expiresAt: new Date(Date.now() + 60 * 60 * 1000),
        comment: "OneUptime blocklist, real Local API test",
      };
    }

    async function bouncerSees(
      query: string,
    ): Promise<Array<{ scope: string; value: string; type: string }>> {
      const answer: { status: number; body: string } = await rawGet(
        `/v1/decisions/stream?startup=true${query}`,
        { "X-Api-Key": BOUNCER_KEY },
      );

      expect(answer.status).toBe(200);

      return (JSON.parse(answer.body)["new"] || []) as Array<{
        scope: string;
        value: string;
        type: string;
      }>;
    }

    test("a ban, a captcha, and an AS's ban and captcha: made, read back as blocks, seen by bouncers as LAPI hands them out, and ended", async () => {
      approve();
      const destination: CrowdSecBlockDestination =
        new CrowdSecBlockDestination({
          connectionId: CONNECTION_ID,
          name: "CrowdSec",
          client: client(machineTls()),
          canChallenge: true,
        });

      await destination.prepare();

      const entries: Array<SecurityBlockEntry> = [
        entry({
          value: "198.51.100.71",
          indicatorType: SecurityBlockIndicatorType.IpAddress,
          action: SecurityBlockAction.Block,
        }),
        entry({
          value: "198.51.100.71",
          indicatorType: SecurityBlockIndicatorType.IpAddress,
          action: SecurityBlockAction.Challenge,
        }),
        entry({
          value: "AS64500",
          indicatorType: SecurityBlockIndicatorType.Asn,
          action: SecurityBlockAction.Block,
        }),
        entry({
          value: "AS64501",
          indicatorType: SecurityBlockIndicatorType.Asn,
          action: SecurityBlockAction.Challenge,
        }),
      ];

      for (const one of entries) {
        expect(destination.supports(one).isSupported).toBe(true);
      }

      expect(
        (await destination.apply(entries)).every(
          (result: { isDone: boolean }): boolean => {
            return result.isDone;
          },
        ),
      ).toBe(true);

      const held: Array<SecurityBlockHeldItem> = await destination.readBack();
      expect(
        held
          .map((item: SecurityBlockHeldItem): string => {
            return `${item.action} ${item.value}`;
          })
          .sort(),
      ).toEqual([
        "Block 198.51.100.71",
        "Block AS64500",
        "Challenge 198.51.100.71",
        "Challenge AS64501",
      ]);

      // A bouncer that asks for no scopes - the firewall, nginx and Traefik bouncers - gets addresses and ranges alone.
      const plain: Array<{ scope: string; value: string; type: string }> =
        await bouncerSees("");
      expect(
        plain
          .map((decision: { scope: string; value: string; type: string }) => {
            return `${decision.scope} ${decision.type} ${decision.value}`;
          })
          .sort(),
      ).toEqual(["Ip ban 198.51.100.71", "Ip captcha 198.51.100.71"]);

      // One that asks for AS decisions - the Cloudflare Worker bouncer - gets the networks, by their numbers.
      const withNetworks: Array<{
        scope: string;
        value: string;
        type: string;
      }> = await bouncerSees("&scopes=ip,range,as");
      expect(
        withNetworks
          .filter((decision: { scope: string }): boolean => {
            return decision.scope === "AS";
          })
          .map((decision: { scope: string; value: string; type: string }) => {
            return `${decision.type} ${decision.value}`;
          })
          .sort(),
      ).toEqual(["ban 64500", "captcha 64501"]);

      const removed: Array<{ isDone: boolean }> =
        await destination.remove(held);
      expect(
        removed.every((result: { isDone: boolean }): boolean => {
          return result.isDone;
        }),
      ).toBe(true);
      expect(await destination.readBack()).toEqual([]);
    });

    test("CrowdSec's own decision on an address is found by its value, and ended", async () => {
      approve();
      const lapiClient: CrowdSecLapiClient = client(machineTls());
      const at: string = new Date().toISOString().replace(/\.\d{3}Z$/, "Z");

      // A scenario's ban, as CrowdSec's agent sends one: origin crowdsec, no OneUptime meta.
      await lapiClient.login();
      const posted: { statusCode: number } = await DataSourceHttpFetch.fetch({
        method: "POST",
        url: `https://${HOST}:${port}/v1/alerts`,
        headers: {
          "User-Agent": "OneUptime/18.0.0",
          Authorization: `Bearer ${await tokenOf(lapiClient)}`,
        },
        body: JSON.stringify([
          {
            scenario: "crowdsecurity/http-probing",
            scenario_hash: "",
            scenario_version: "",
            message: "Ip 192.0.2.10 performed 'crowdsecurity/http-probing'",
            events_count: 11,
            events: [],
            start_at: at,
            stop_at: at,
            capacity: 10,
            leakspeed: "10s",
            simulated: false,
            remediation: true,
            source: { scope: "Ip", value: "192.0.2.10", ip: "192.0.2.10" },
            decisions: [
              {
                duration: "4h",
                origin: "crowdsec",
                scenario: "crowdsecurity/http-probing",
                scope: "Ip",
                type: "ban",
                value: "192.0.2.10",
              },
            ],
          },
        ]),
        tls: {
          ca: certificates.ca,
          cert: certificates.agent.certificate,
          key: certificates.agent.key,
        },
      });
      expect(posted.statusCode).toBe(201);

      const found: Array<CrowdSecHeldDecision> =
        await lapiClient.findDecisionsOn({
          scope: CrowdSecScope.Ip,
          value: "192.0.2.10",
        });
      expect(found).toHaveLength(1);
      expect(found[0]).toEqual(
        expect.objectContaining({
          origin: "crowdsec",
          scenario: "crowdsecurity/http-probing",
          type: "ban",
          value: "192.0.2.10",
        }),
      );

      await lapiClient.deleteDecision(found[0]!.id);
      expect(
        await lapiClient.findDecisionsOn({
          scope: CrowdSecScope.Ip,
          value: "192.0.2.10",
        }),
      ).toEqual([]);
    });
  });
});

// The token a client signed in with, by signing in again as it: what a raw request of the test sends.
async function tokenOf(lapiClient: CrowdSecLapiClient): Promise<string> {
  const answer: { statusCode: number; bodyJson: unknown } =
    await DataSourceHttpFetch.fetch({
      method: "POST",
      url: `${lapiClient.getBaseUrl()}/v1/watchers/login`,
      headers: { "User-Agent": "OneUptime/18.0.0" },
      body: JSON.stringify({ scenarios: [] }),
      tls: {
        ca: certificates.ca,
        cert: certificates.agent.certificate,
        key: certificates.agent.key,
      },
    });

  return String((answer.bodyJson as { token?: string })["token"] || "");
}
