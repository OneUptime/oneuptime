import fs from "fs";
import path from "path";
import { describe, expect, test } from "@jest/globals";

/*
 * Every route that sends a test asks the one rule (Server/API/TestSendAccess)
 * - and a new one cannot be added without saying which rule it asks.
 *
 * The scan reads every API source on the server - Common's, the App's
 * feature sets' and the Enterprise Edition's - finds each route whose path
 * names a test send ("/test", "/test/:id", "send-test", "test-notification",
 * "test-email-report"), and holds it to the rule its kind asks:
 *
 *  - project:  a test of something a project creates (a notification rule,
 *              a summary, an SMTP or Twilio config, a channel or chat). The
 *              handler calls TestSendAccess.assertMaySendTest exactly once,
 *              before it reads anything as OneUptime or sends;
 *  - setting:  a test of a setting of a record (a status page's email
 *              report): TestSendAccess.assertMaySendTestOfSetting, once;
 *  - self:     a test a person sends to their own notification method or
 *              inbox: TestSendAccess.assertMaySendTestToSelf or getCaller;
 *  - instance: a test of the instance's own setup (WhatsApp, Telegram,
 *              broadcast email), a master administrator's: the route runs
 *              MasterAdminAuthorization and never bills a project the request
 *              names;
 *  - cluster:  the Notification service's half of an instance test that
 *              another service hands it (the SMS and call gateway's): only
 *              OneUptime's own services reach it, with the cluster key
 *              (ClusterKeyAuthorization), and it reads nothing of the
 *              request - it tests the setup as saved, for nobody's project;
 *  - check:    a connection check that sends nobody a message (an LLM
 *              provider, a data source, a security event connection, a
 *              cluster's AI access, the Teams bot's configuration). Each
 *              keeps its own rule; listed so a new one is a decision, not an
 *              accident.
 *
 * A route the scan finds that the table does not list fails, and so does an
 * entry the scan no longer finds.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");

type Rule = "project" | "setting" | "self" | "instance" | "cluster" | "check";

interface KnownTestRoute {
  file: string;
  // The route's path as written, `${...}` parts dropped.
  path: string;
  rule: Rule;
  why: string;
}

const ALL_KNOWN_TEST_ROUTES: ReadonlyArray<KnownTestRoute> = [
  {
    file: "packages/Common/Server/API/WorkspaceNotificationRuleAPI.ts",
    path: "/test/:workspaceNotifcationRuleId",
    rule: "project",
    why: "Test Rule posts a rule's test message into its channels.",
  },
  {
    file: "packages/Common/Server/API/WorkspaceNotificationSummaryAPI.ts",
    path: "/test/:workspaceNotificationSummaryId",
    rule: "project",
    why: "Send Test Now posts a summary into its channels.",
  },
  {
    file: "packages/Common/Server/API/SlackAPI.ts",
    path: "/slack/channels/test",
    rule: "project",
    why: "Posts into a Slack channel, as a notification rule does.",
  },
  {
    file: "packages/Common/Server/API/MicrosoftTeamsAPI.ts",
    path: "/microsoft-teams/channels/test",
    rule: "project",
    why: "Posts into a Teams channel, as a notification rule does.",
  },
  {
    file: "packages/Common/Server/API/MicrosoftTeamsAPI.ts",
    path: "/microsoft-teams/chats/test",
    rule: "project",
    why: "Posts into a Teams chat, as a notification rule does.",
  },
  {
    file: "packages/Common/Server/API/MattermostAPI.ts",
    path: "/mattermost/channels/test",
    rule: "project",
    why: "Posts into a Mattermost channel, as a notification rule does.",
  },
  {
    file: "packages/App/FeatureSet/Notification/API/SMTPConfig.ts",
    path: "/test",
    rule: "project",
    why: "Sends an email through a project's own SMTP server.",
  },
  {
    file: "packages/App/FeatureSet/Notification/API/SMS.ts",
    path: "/test",
    rule: "project",
    why: "Sends an SMS through a project's own Twilio account.",
  },
  {
    file: "packages/App/FeatureSet/Notification/API/Call.ts",
    path: "/test",
    rule: "project",
    why: "Places a call through a project's own Twilio account.",
  },
  {
    file: "packages/Common/Server/API/StatusPageAPI.ts",
    path: "/test-email-report",
    rule: "setting",
    why: "Sends a status page's email report, a setting of the page.",
  },
  {
    file: "packages/Common/Server/API/UserSlackAPI.ts",
    path: "/test",
    rule: "self",
    why: "A direct message to the caller's own Slack account.",
  },
  {
    file: "packages/Common/Server/API/UserMicrosoftTeamsAPI.ts",
    path: "/test",
    rule: "self",
    why: "A direct message to the caller's own Teams account.",
  },
  {
    file: "packages/Common/Server/API/UserMattermostAPI.ts",
    path: "/test",
    rule: "self",
    why: "A direct message to the caller's own Mattermost account.",
  },
  {
    file: "packages/Common/Server/API/UserWebhookAPI.ts",
    path: "/test",
    rule: "self",
    why: "A request to the caller's own webhook.",
  },
  {
    file: "packages/Common/Server/API/CustomNotificationChannelAPI.ts",
    path: "/test",
    rule: "self",
    why: "A request about the caller, through a custom channel the server's admin set up for everyone.",
  },
  {
    file: "packages/Common/Server/API/CustomNotificationChannelAPI.ts",
    path: "/instance/test",
    rule: "instance",
    why: "A master admin trying a custom channel they set up, from the Admin Dashboard.",
  },
  {
    file: "packages/Common/Server/API/UserPushAPI.ts",
    path: "/user-push/:deviceId/test-notification",
    rule: "self",
    why: "A push to the caller's own device.",
  },
  {
    file: "packages/App/FeatureSet/Notification/API/SubscriberNotificationPreview.ts",
    path: "SubscriberNotificationPreview.sendTestPath",
    rule: "self",
    why: "A status page's email, to the caller's own verified inbox.",
  },
  {
    file: "packages/App/FeatureSet/Notification/API/WhatsApp.ts",
    path: "/test",
    rule: "instance",
    why: "Tests the instance's WhatsApp setup.",
  },
  {
    file: "packages/App/FeatureSet/Notification/API/Telegram.ts",
    path: "/test",
    rule: "instance",
    why: "Tests the instance's Telegram bot.",
  },
  {
    file: "packages/App/FeatureSet/Notification/API/BroadcastEmail.ts",
    path: "/send-test",
    rule: "instance",
    why: "A broadcast email's test, from the Admin Dashboard.",
  },
  {
    file: "packages/Common/Server/API/GlobalConfigAPI.ts",
    path: "/call-and-sms-gateway/test",
    rule: "instance",
    why: "A master admin trying the server's SMS and call gateway as saved, from the Admin Dashboard: one request to it, to nobody.",
  },
  {
    file: "packages/App/FeatureSet/Notification/API/CallAndSmsGateway.ts",
    path: "/test",
    rule: "cluster",
    why: "The Notification service posts the gateway test GlobalConfigAPI asks for, with the cluster key; it reads the gateway as saved and nothing of the request.",
  },
  {
    file: "packages/Common/Server/API/LlmProviderAPI.ts",
    path: "/test",
    rule: "check",
    why: "Asks an LLM provider for a reply, as whoever may change it in its project or a server administrator for a global one (LlmProviderTestAccess); sends nobody a message.",
  },
  {
    file: "packages/Common/Server/API/DataSourceAPI.ts",
    path: "/test",
    rule: "check",
    why: "Connects to a data source; sends nobody a message.",
  },
  {
    file: "packages/Common/Server/API/SecurityEventConnectionAPI.ts",
    path: "/test",
    rule: "check",
    why: "Reads from a security event source; sends nobody a message.",
  },
  {
    file: "packages/Common/Server/API/SecurityEventDestinationAPI.ts",
    path: "/test",
    rule: "check",
    why: "Sends one event marked as a test to the project's SIEM, as whoever may change the destination; sends nobody a message.",
  },
  {
    file: "packages/Common/Server/API/SecurityCaseAPI.ts",
    path: "/setup/test",
    rule: "check",
    why: "Runs a simulated attack through the project's own security pipeline, as a role that may create security events and detection rules and read cases; it never alerts, pages or notifies anybody.",
  },
  {
    file: "packages/Common/Server/API/VideoCallConnectionAPI.ts",
    path: "/test",
    rule: "check",
    why: "Starts a test meeting at a video call provider; sends nobody a message.",
  },
  {
    file: "packages/Common/Server/API/LlmObservabilityConnectionAPI.ts",
    path: "/test",
    rule: "check",
    why: "Reads a few days of an AI provider account's usage, or counts a company AI tool's newest chats, as whoever may change the connection; imports nothing and sends nobody a message.",
  },
  {
    file: "packages/Common/Server/API/NetworkControllerConnectionAPI.ts",
    path: "/test",
    rule: "check",
    why: "Signs in to a Meraki organization with a key and counts its networks, as whoever may edit network controller connections (assertCanOperate), through the data source transport; stores nothing and sends nobody a message.",
  },
  {
    file: "packages/Common/Server/API/DeviceManagementConnectionAPI.ts",
    path: "/test",
    rule: "check",
    why: "Signs in to an Esper tenant with a key and counts its Android devices, as whoever may edit device management connections (assertCanOperate), through the data source transport; stores nothing and sends nobody a message.",
  },
  {
    file: "packages/Common/Server/API/CloudConnectionAPI.ts",
    path: "/test",
    rule: "check",
    why: "Signs in to an AWS account, Azure subscription or Google Cloud project with read-only access and counts a few of its resources, as a Project Owner or Project Admin; imports nothing and sends nobody a message.",
  },
  {
    file: "packages/Common/Server/API/ExternalMcpServerAPI.ts",
    path: "/test",
    rule: "check",
    why: "Connects to an outside MCP server and lists its tools, as whoever may change the server (findOneUpdatableById); calls none of them and sends nobody a message.",
  },
  {
    file: "packages/Common/Server/API/KubernetesClusterAiAccessAPI.ts",
    path: "/kubernetes-cluster/ai-access/test",
    rule: "check",
    why: "Runs a read-only command through a cluster's agent.",
  },
  {
    file: "packages/Common/Server/API/MicrosoftTeamsAPI.ts",
    path: "/microsoft-bot/test",
    rule: "check",
    why: "Reports which bot this deployment is configured as.",
  },
  {
    file: "packages/Common/Server/API/MatrixAPI.ts",
    path: "/matrix/test",
    rule: "check",
    why: "Asks a Matrix homeserver whose bot account an access token typed into the connect form is, and how many rooms it has joined, as whoever may connect the project to Matrix (what /matrix/connect asks, as Mattermost's /mattermost/teams does); keeps nothing and sends nobody a message.",
  },
  {
    file: "packages/App/FeatureSet/Telemetry/API/ProbeIngest/VMwareCollection.ts",
    path: "/probe/vmware/test",
    rule: "check",
    why: "A probe reports the vCenter connection test it ran, as the probe the test names; sends nobody a message.",
  },
  {
    file: "packages/App/FeatureSet/Telemetry/API/ProbeIngest/OpenStackCollection.ts",
    path: "/probe/openstack/test",
    rule: "check",
    why: "A probe reports the cloud connection test it ran, as the probe the test names; sends nobody a message.",
  },
  {
    file: "packages/App/FeatureSet/Telemetry/API/ProbeIngest/StorageArrayCollection.ts",
    path: "/probe/storage-array/test",
    rule: "check",
    why: "A probe reports the storage array connection test it ran (#11242), as the probe the test names; sends nobody a message.",
  },
  {
    file: "packages/App/FeatureSet/Telemetry/API/ProbeIngest/XcpNgCollection.ts",
    path: "/probe/xcp-ng/test",
    rule: "check",
    why: "A probe reports the Xen Orchestra or pool connection test it ran (#11222), as the probe the test names; sends nobody a message.",
  },
  {
    file: "packages/App/FeatureSet/Telemetry/API/ProbeIngest/HostCollection.ts",
    path: "/probe/host/test",
    rule: "check",
    why: "A probe reports the agentless host connection test it ran (#13605), as the probe the test names, while the test still waits for it; sends nobody a message.",
  },
  {
    file: "ee/Server/AuditLogExport/API/AuditLogExportAPI.ts",
    path: "/audit-log-export/test",
    rule: "check",
    why: "Writes one test entry to a project's audit log destination (a file in its bucket, a request to its webhook, a syslog message), asking what creating an export asks (checkCallerMayCreate); sends nobody a message.",
  },
  {
    file: "ee/Server/AuditLogExport/API/AuditLogExportAPI.ts",
    path: "/audit-log-export/instance/test",
    rule: "instance",
    why: "Writes one test entry to the instance's audit log destination, from the Admin Dashboard.",
  },
  {
    file: "ee/Server/Backup/API/BackupAPI.ts",
    path: "/backup/test",
    rule: "instance",
    why: "Writes, reads and deletes a test file at the instance's backup destination, and has ClickHouse write a test backup there, from the Admin Dashboard; sends nobody a message.",
  },
];

/*
 * The Common Test job runs with ee/ deleted: the routes listed in ee/ are
 * held to the table only where ee/ is checked out (the Enterprise Edition
 * Test workflow runs this file with it).
 */
const hasEe: boolean = fs.existsSync(path.join(REPO_ROOT, "ee"));

const KNOWN_TEST_ROUTES: ReadonlyArray<KnownTestRoute> =
  ALL_KNOWN_TEST_ROUTES.filter((route: KnownTestRoute): boolean => {
    return hasEe || !route.file.startsWith("ee/");
  });

// The calls that send a test to the caller's own method.
const SELF_TEST_SENDS: ReadonlyArray<string> = [
  "sendDirectMessageToUser(",
  "deliverTestWebhook(",
  "sendPushNotification(",
  "sendCustomChannelTest(",
];

// The directories whose sources register API routes.
const SCANNED_ROOTS: ReadonlyArray<string> = [
  "packages/Common/Server/API",
  "packages/App/FeatureSet",
  "ee/Server",
];

const ROUTE_REGISTRATION: RegExp =
  /\b(?:router|this\.router)\s*\.\s*(?:get|post|put|patch|delete)\s*\(\s*(`[^`]*`|"[^"]*"|'[^']*'|[A-Za-z_][\w.]*)/g;

const TEST_SEND_PATH: RegExp =
  /(^|\/)test(\/|$)|send-test|test-notification|test-email-report|sendTestPath/i;

interface FoundRoute {
  file: string;
  path: string;
  // The registration and its handler, up to the next registration.
  source: string;
}

const listSources: (directory: string) => Array<string> = (
  directory: string,
): Array<string> => {
  const absolute: string = path.join(REPO_ROOT, directory);

  if (!fs.existsSync(absolute)) {
    return [];
  }

  const files: Array<string> = [];

  for (const entry of fs.readdirSync(absolute, { withFileTypes: true })) {
    const relative: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      if (
        entry.name === "node_modules" ||
        entry.name === "Tests" ||
        entry.name === "build" ||
        entry.name === "dist" ||
        entry.name === "src"
      ) {
        continue;
      }

      files.push(...listSources(relative));
      continue;
    }

    if (entry.name.endsWith(".ts") && !entry.name.endsWith(".test.ts")) {
      files.push(relative);
    }
  }

  return files;
};

const normalizePath: (raw: string) => string = (raw: string): string => {
  if (raw.startsWith("`") || raw.startsWith('"') || raw.startsWith("'")) {
    return raw.slice(1, -1).replace(/\$\{[^`]*?\}(?=\/|$)/g, "");
  }

  return raw;
};

const findTestRoutes: () => Array<FoundRoute> = (): Array<FoundRoute> => {
  const found: Array<FoundRoute> = [];

  for (const root of SCANNED_ROOTS) {
    for (const file of listSources(root)) {
      const text: string = fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
      const registrations: Array<{ index: number; path: string }> = [];

      for (const match of text.matchAll(ROUTE_REGISTRATION)) {
        registrations.push({
          index: match.index || 0,
          path: normalizePath(match[1] || ""),
        });
      }

      registrations.forEach(
        (registration: { index: number; path: string }, position: number) => {
          if (!TEST_SEND_PATH.test(registration.path)) {
            return;
          }

          const end: number =
            position + 1 < registrations.length
              ? registrations[position + 1]!.index
              : text.length;

          found.push({
            file: file.split(path.sep).join("/"),
            path: registration.path,
            source: text.slice(registration.index, end),
          });
        },
      );
    }
  }

  return found;
};

const FOUND: Array<FoundRoute> = findTestRoutes();

const key: (route: { file: string; path: string }) => string = (route: {
  file: string;
  path: string;
}): string => {
  return `${route.file} ${route.path}`;
};

const countOf: (source: string, needle: string) => number = (
  source: string,
  needle: string,
): number => {
  return source.split(needle).length - 1;
};

const sourceOf: (route: KnownTestRoute) => string = (
  route: KnownTestRoute,
): string => {
  const match: FoundRoute | undefined = FOUND.find(
    (candidate: FoundRoute): boolean => {
      return key(candidate) === key(route);
    },
  );

  if (!match) {
    throw new Error(`${key(route)} was not found by the scan`);
  }

  return match.source;
};

describe("every route that sends a test asks the one rule", () => {
  test("the scan finds the test routes it is meant to (it is not vacuous)", () => {
    expect(FOUND.length).toBeGreaterThanOrEqual(KNOWN_TEST_ROUTES.length);
  });

  test("every test route on the server is listed with the rule it asks", () => {
    const known: Array<string> = KNOWN_TEST_ROUTES.map(key);
    const unlisted: Array<string> = FOUND.map(key).filter(
      (found: string): boolean => {
        return !known.includes(found);
      },
    );

    expect(unlisted).toEqual([]);
  });

  test("every listed route still exists", () => {
    const found: Array<string> = FOUND.map(key);
    const stale: Array<string> = KNOWN_TEST_ROUTES.map(key).filter(
      (known: string): boolean => {
        return !found.includes(known);
      },
    );

    expect(stale).toEqual([]);
  });

  test.each(
    KNOWN_TEST_ROUTES.filter((route: KnownTestRoute): boolean => {
      return route.rule === "project";
    }),
  )(
    "$file $path asks the project rule once, before reading anything as OneUptime or sending",
    (route: KnownTestRoute) => {
      const source: string = sourceOf(route);

      expect(countOf(source, "TestSendAccess.assertMaySendTest(")).toBe(1);

      const ruleAt: number = source.indexOf(
        "TestSendAccess.assertMaySendTest(",
      );
      const rootReadAt: number = source.indexOf("isRoot: true");

      // Anything read as OneUptime - the secrets a send needs - comes after.
      expect(rootReadAt === -1 || rootReadAt > ruleAt).toBe(true);

      // The rule reads the caller's props itself; the route asks nothing else.
      expect(source).not.toContain("getDatabaseCommonInteractionProps(");
      expect(source).not.toContain("assertAuthenticatedProjectMember(");
    },
  );

  test.each(
    KNOWN_TEST_ROUTES.filter((route: KnownTestRoute): boolean => {
      return route.rule === "setting";
    }),
  )(
    "$file $path asks the setting rule once, before sending",
    (route: KnownTestRoute) => {
      const source: string = sourceOf(route);

      expect(
        countOf(source, "TestSendAccess.assertMaySendTestOfSetting("),
      ).toBe(1);
      expect(source).not.toContain("getDatabaseCommonInteractionProps(");
    },
  );

  test.each(
    KNOWN_TEST_ROUTES.filter((route: KnownTestRoute): boolean => {
      return route.rule === "self";
    }),
  )(
    "$file $path asks the send-to-self rule, which refuses a read-only credential",
    (route: KnownTestRoute) => {
      const source: string = sourceOf(route);

      const asksToSelf: number = countOf(
        source,
        "TestSendAccess.assertMaySendTestToSelf(",
      );

      expect(asksToSelf + countOf(source, "TestSendAccess.getCaller(")).toBe(1);

      if (asksToSelf === 0) {
        // getCaller: a member of the project the request names already.
        return;
      }

      /*
       * A method of the caller's own is sent in its project: after the
       * method is read, and before anything is sent, the caller must still
       * be a member there.
       */
      expect(countOf(source, "TestSendAccess.assertSenderIsMemberOf(")).toBe(1);

      const readAt: number = source.indexOf("findOneById(");
      const memberAt: number = source.indexOf(
        "TestSendAccess.assertSenderIsMemberOf(",
      );
      const sendAt: number = Math.min(
        ...SELF_TEST_SENDS.map((send: string): number => {
          const at: number = source.indexOf(send);
          return at === -1 ? Number.MAX_SAFE_INTEGER : at;
        }),
      );

      expect(readAt).toBeGreaterThan(-1);
      expect(memberAt).toBeGreaterThan(readAt);
      expect(sendAt).toBeLessThan(Number.MAX_SAFE_INTEGER);
      expect(memberAt).toBeLessThan(sendAt);
    },
  );

  test.each(
    KNOWN_TEST_ROUTES.filter((route: KnownTestRoute): boolean => {
      return route.rule === "instance";
    }),
  )(
    "$file $path is a master administrator's, and bills no project the request names",
    (route: KnownTestRoute) => {
      const source: string = sourceOf(route);

      expect(source).toContain(
        "MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware",
      );
      expect(source).not.toContain('body["projectId"]');
    },
  );

  test.each(
    KNOWN_TEST_ROUTES.filter((route: KnownTestRoute): boolean => {
      return route.rule === "cluster";
    }),
  )(
    "$file $path is reached by OneUptime's own services alone, and reads nothing of the request",
    (route: KnownTestRoute) => {
      const source: string = sourceOf(route);

      expect(
        countOf(
          source,
          "ClusterKeyAuthorization.isAuthorizedServiceMiddleware",
        ),
      ).toBe(1);
      expect(source).not.toContain("UserMiddleware");
      expect(source).not.toContain("req.body");
      expect(source).not.toContain("req.query");
      expect(source).not.toContain("req.params");
    },
  );

  test("every cluster route is the Notification service's half of an instance test", () => {
    const cluster: Array<KnownTestRoute> = KNOWN_TEST_ROUTES.filter(
      (route: KnownTestRoute): boolean => {
        return route.rule === "cluster";
      },
    );

    expect(cluster.length).toBeGreaterThan(0);

    for (const route of cluster) {
      expect(
        route.file.startsWith("packages/App/FeatureSet/Notification/API/"),
      ).toBe(true);
    }

    // The SMS and call gateway's: a master admin asks GlobalConfigAPI, which asks the cluster route.
    expect(
      KNOWN_TEST_ROUTES.find((route: KnownTestRoute): boolean => {
        return (
          route.file === "packages/Common/Server/API/GlobalConfigAPI.ts" &&
          route.path === "/call-and-sms-gateway/test"
        );
      })?.rule,
    ).toBe("instance");
  });

  test("every entry says why it is the kind it is", () => {
    for (const route of KNOWN_TEST_ROUTES) {
      expect([key(route), route.why.length > 10]).toEqual([key(route), true]);
    }
  });
});
