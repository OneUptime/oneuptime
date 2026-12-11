import { listProductFiles } from "../../../Helpers/CodeScanning";
import { REPOSITORY_DIRECTORY } from "../../../Helpers/TagStripScan";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * NO RATE LIMIT COUNTS A CLIENT BY ITS BARE ADDRESS.
 *
 * One IPv6 host is commonly given a whole /64 and can send each request from
 * another address of it, so a limit that counts each address on its own
 * holds that host to nothing. Every limit that counts a client therefore
 * counts it in one of two ways:
 *
 *  - in Redis, through ClientRateLimitCounter, which counts the client's
 *    address and, for an IPv6 client, its /64;
 *  - in a process's memory (the push relay, the website's forms), through
 *    getRateLimitClient (ClientIp), which hands over the address and the
 *    /64, and the limit counts the /64.
 *
 * Two lists below hold every other place to that, so a new limit cannot
 * quietly count the bare address:
 *
 *  - every product file that increments a Redis counter is
 *    ClientRateLimitCounter, or is listed with what it counts - something
 *    that is not a client address;
 *  - every product file that reads a client address counts through one of
 *    the two ways above, or is listed with why it reads it.
 *
 * A new file on either side fails this guard until it is sorted: a limit on
 * a client counts through ClientRateLimitCounter (or getRateLimitClient and
 * its /64); anything else is listed here with what it counts or why it
 * reads the address.
 *
 * Read from the code with its comments removed, across all product code
 * (ee/ too, when it is checked out).
 */

const COUNTER: string =
  "packages/Common/Server/Utils/RateLimit/ClientRateLimitCounter.ts";

/*
 * Every other product file that increments a Redis counter, with what the
 * counter is keyed on. None is a client address.
 */
const COUNTERS_NOT_KEYED_ON_A_CLIENT: Record<string, string> = {
  "packages/Common/Server/Middleware/SubscriberNotificationTestSendRateLimit.ts":
    "test emails per signed-in user",
  "packages/Common/Server/Middleware/SubscriberNotificationPreviewRateLimit.ts":
    "previews per signed-in user",
  "packages/Common/Server/Utils/OpenStack/OpenStackEventRecorder.ts":
    "feed lines per OpenStack cloud per hour",
  "packages/Common/Server/Utils/Telemetry/TelemetryIngestionKeyRateLimiter.ts":
    "telemetry per ingestion key",
  "packages/Common/Server/Utils/Telemetry/TelemetryIngestionBudgetCounter.ts":
    "telemetry bytes and requests per project or ingestion key with a budget of its own, signal and day, and their per-second rate",
  "packages/Common/Server/Utils/Telemetry/TelemetryIngestAttributionCounter.ts":
    "ingested telemetry bytes per team or label with a budget of its own, signal and day, and per resource and signal every five minutes for the usage metrics (#6386, #6355): what was sent, never who sent it",
  "packages/Common/Server/Utils/Telemetry/TelemetryWriterShedMetrics.ts":
    "telemetry writes shed per minute, for the instance's health",
  "packages/Common/Server/Utils/Telemetry/NotificationDeliveryLedger.ts":
    "every project's notifications per channel, settings, outcome and reason code, by the minute and the hour, for OneUptime Health's Delivery page (#12948): how messages went, never to whom",
  "packages/Common/Server/Utils/SessionReplay/SessionReplayHealthCounters.ts":
    "session replay refusals per project and reason, for its health page",
  "packages/Common/Server/Utils/Realtime/RealtimeConnectionErrors.ts":
    "the live updates connections every App server refused, per five-minute window and why, for the doctor (#12776): what was refused, never who connected",
  "packages/Common/Server/Utils/InstanceHealth/QueueJobFailures.ts":
    "the background jobs that failed for good, per queue, job name and minute, for OneUptime Health (#12932): which job failed, never who added it",
  "packages/Common/Server/Utils/InstanceHealth/ScheduledJobRuns.ts":
    "each scheduled job's runs skipped or failed in a row, for OneUptime Health (#12929): a job's own runs, never a client",
  "packages/App/FeatureSet/Telemetry/Utils/SessionReplayRateLimiter.ts":
    "session replay chunks and bytes per project and application",
  "packages/App/FeatureSet/Telemetry/Utils/IncomingRequestPendingStore.ts":
    "an Incoming Request monitor's waiting requests: their bytes, the requests skipped over its limits and each one's failed evaluations, per monitor, keyed by the hash of its secret key (#10582); never who sent them",
  "packages/App/FeatureSet/Telemetry/Services/ProductAnalyticsEventIngestService.ts":
    "product analytics events and metric points per project and minute",
  "packages/App/FeatureSet/Workers/Jobs/Rum/FinalizeSessions.ts":
    "the project a worker run starts from",
  "packages/Common/Server/Infrastructure/GlobalCache.ts":
    "the counters its callers name: certificate orders, production review AI reads, cloud live reads, Cloud AI agent registrations and on-call test pages, below",
  "packages/Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewRunner.ts":
    "OneUptime AI's production review reads per repository and day",
  "packages/Common/Server/Utils/Greenlock/CertificateOrder.ts":
    "certificate orders per budget",
  "packages/Common/Server/Utils/Greenlock/CertificateOrderBudget.ts":
    "certificate orders for the instance's ACME account",
  "packages/Common/Server/Utils/TwoFactorWrongCodes.ts":
    "wrong two factor codes per account, wherever they come from",
  "packages/Common/Server/Utils/EmailChange/EmailChangeConfirmation.ts":
    "changes of email address per signed-in account, and per new address, an hour (#9821)",
  "packages/Common/Server/Utils/Reauthentication/Reauthentication.ts":
    "wrong attempts to confirm it's you per signed-in session (#10155); its attempts per person and client are counted by IdentityRateLimit",
  "packages/Common/Server/Utils/Reauthentication/SignedOutEmail.ts":
    "emails about sessions signed out for getting Confirm It's You wrong, per account and day (#10218), so nobody can fill an owner's inbox with them",
  "packages/Common/Server/Utils/Telemetry/ChangeDetection/TelemetryChangeDetector.ts":
    "deploys and rollouts recorded per service or workload and hour",
  "packages/Common/Server/Utils/CloudConnection/LiveRead/CloudLiveReadRateLimit.ts":
    "OneUptime AI's live reads per cloud account and minute",
  "packages/Common/Server/Utils/CloudConnection/CloudAiAgentKeyAuthentication.ts":
    "Cloud AI agent registrations per cloud account and minute, counted once its key is right",
  "packages/Common/Server/Utils/Form/FormFileAllowance.ts":
    "megabytes of files a form takes in per hour, every address together",
  "packages/Common/Server/API/MattermostAPI.ts":
    "Mattermost sign-in links sent per OneUptime user in 15 minutes",
  "packages/Common/Server/Services/OnCallTestPageService.ts":
    "on-call test pages sent per project and hour",
  "packages/Common/Server/Utils/Workspace/WorkspaceCreatedMessageLine.ts":
    "the tickets of a new record's line, where its workspace messages wait for its Created message, per record (#11198): a place in a queue, never who sent anything",
  "packages/Common/Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp.ts":
    "the follow-up jobs a project queued for its new incidents and alerts, kept ten minutes after its last, so each job waits in its project's place (#12323): what a project created, never who sent anything",
  "packages/App/FeatureSet/Workflow/Services/QueueWorkflow.ts":
    "rolling 30-day workflow run count per project for plan quota caching",
  "packages/Common/Server/Services/RunnerJobService.ts":
    "pending job sequence counter per runner or project scope for idle-poll wakeup hints",
  "packages/Common/Server/Utils/AI/AiDailyUsageCounter.ts":
    "a project's AI tokens and billed cents per UTC day, and its incident and alert lanes' tokens, for its daily AI limits (#12384): what its AI used, never who asked",
  "packages/Common/Server/Services/PayAsYouGoBillingService.ts":
    "the generation of a project's shared answer to whether it may incur usage charges, moved on when its payment setup changes: a project's, never a client's",
  "packages/Common/Server/Utils/Telemetry/ProbeReadAgentData.ts":
    "datapoints left out per probe-read resource and day when reporting partial reads",
  "packages/Common/Server/Utils/Probe/ProbeDevicePollRate.ts":
    "network devices a probe claims to poll per minute, every copy of it together, for what a behind probe's page says to set (#11880): what a probe polls, never who sent it",
  "packages/Common/Server/Utils/Probe/ProbeAgreementStore.ts":
    "a probe's checks per minute of monitors another probe saw up, and those it failed, for whether it fails what the other probes pass (#12957): what a probe checks, never who sent it",
  "packages/Common/Server/Utils/TelemetryUsage/TelemetryUsageIngestTracker.ts":
    "ingested telemetry rows and bytes per signal, project, UTC day and entity (#11741)",
  "packages/Common/Server/Utils/TwilioCallbackHealth.ts":
    "the Twilio callbacks OneUptime refused, per kind of callback and hour, for OneUptime Health (#12940): what Twilio sent and why it was refused, never who sent it",
  "packages/Common/Server/Utils/Realtime/RealtimeTransports.ts":
    "the live updates connections every App server accepted, per hour and the transport they opened on, for OneUptime Health (#12976): how pages connected, never who connected",
};

/*
 * Every product file that reads a client address and does not count it
 * itself, with why it reads it. A route whose limit is a middleware - its
 * attempts counted by a limiter that counts through ClientRateLimitCounter -
 * reads the address only for what it records.
 */
const ADDRESS_READERS_THAT_DO_NOT_COUNT: Record<string, string> = {
  "packages/Common/Server/Utils/Express.ts":
    "defines getClientIp, the address requests are recorded and logged with",
  "packages/Common/Server/API/SecurityBlockAPI.ts":
    "tells the person checking a block whether it covers the address they are using now, so they do not block themselves out of their own app (#10338); it counts nothing",
  "packages/App/FeatureSet/Telemetry/Middleware/ProbeAuthorization.ts":
    "records on an authenticated probe the address its requests come from, the address its checks leave from, so the blocklist never blocks it (#10338); it counts nothing",
  "packages/Common/Types/SecurityBlocklist/SecurityBlockCloudWaf.ts":
    "names the header a cloud WAF reads a client's address from, for the rule OneUptime writes there (#10344); it reads no request and counts nothing",
  "packages/Common/Utils/SecurityEvent/ClientAddressTrust.ts":
    "decides which client address a recorded request's telemetry names is its sender's (client.address, http.client_ip, X-Forwarded-For, Forwarded), for a security event (#10416); it reads no live request and counts nothing",
  "packages/Common/Utils/SecurityEvent/LogParsers/WebAttackLogParser.ts":
    "parses the client address an access log line records (its client, remoteAddress, X-Forwarded-For and Forwarded fields) into a security event (#10416); it reads no live request and counts nothing",
  "packages/Common/Server/API/SecurityBlocklistFeedAPI.ts":
    "holds a firewall's fetch of a blocklist feed to the feed's allowlist and records the address of each fetch (#10345); its fetches are counted by SecurityBlocklistFeedRateLimit, per feed and address and per address",
  "packages/App/FeatureSet/Identity/API/Authentication.ts":
    "records the address of a sign-in and hands it to the captcha check; its attempts are counted by IdentityRateLimit",
  "packages/App/FeatureSet/Identity/API/StatusPageAuthentication.ts":
    "records the address of a status page sign-in; its attempts are counted by IdentityRateLimit",
  "packages/App/FeatureSet/Identity/API/SsoSignInLinks.ts":
    "hands the address to the captcha check; its requests are counted by PublicMessageRateLimit, per caller and per address",
  "packages/App/FeatureSet/Identity/API/SSO.ts":
    "records the address of a single sign-on",
  "packages/App/FeatureSet/Identity/API/GlobalSSO.ts":
    "records the address of a single sign-on",
  "packages/App/FeatureSet/Identity/API/OIDC.ts":
    "records the address of a single sign-on",
  "packages/App/FeatureSet/Identity/API/GlobalOIDC.ts":
    "records the address of a single sign-on",
  "packages/App/FeatureSet/Identity/Utils/ProviderSignIn.ts":
    "records the address of a Microsoft or Google sign-in",
  "packages/App/FeatureSet/Identity/API/StatusPageSSO.ts":
    "records the address of a status page single sign-on",
  "packages/App/FeatureSet/Identity/API/StatusPageOIDC.ts":
    "records the address of a status page single sign-on",
  "packages/App/FeatureSet/Identity/API/DashboardPrivateUserAuthentication.ts":
    "records the address of a dashboard private user's sign-in (#10250); its attempts are counted by IdentityRateLimit, and its password resets by PublicMessageRateLimit",
  "packages/App/FeatureSet/Identity/API/DashboardSSO.ts":
    "records the address of a dashboard single sign-on",
  "packages/App/FeatureSet/Identity/API/DashboardOIDC.ts":
    "records the address of a dashboard single sign-on",
  "packages/App/FeatureSet/Identity/API/FormPrivateUserAuthentication.ts":
    "records the address of a form private user's sign-in (#10249); its attempts are counted by IdentityRateLimit, and its password resets by PublicMessageRateLimit",
  "packages/App/FeatureSet/Identity/API/FormSSO.ts":
    "records the address of a form single sign-on",
  "packages/App/FeatureSet/Identity/API/FormOIDC.ts":
    "records the address of a form single sign-on",
  "packages/App/FeatureSet/Identity/Utils/FormSignIn.ts":
    "holds a form's sign-in to the form's IP allowlist, as every public form route is held",
  "packages/App/FeatureSet/Notification/API/Telegram.ts":
    "hands the address to VerificationCodeRateLimit.consume, which counts through ClientRateLimitCounter",
  "packages/App/FeatureSet/Runbook/API/RunbookWebhook.ts":
    "records the caller of a run; its calls are counted by RunbookWebhookRateLimit",
  "ee/Server/CloudMarketplace/API/VercelSignIn.ts":
    "records the address of a sign-in from Vercel Marketplace",
  "ee/Server/LicenseServer/CustomerAccess/EnterpriseLicensePageAPI.ts":
    "hands the address of a request for a license page link to the captcha check (#13779); its routes are counted by LicenseServerRateLimit, per link and per address, and its link requests by PublicMessageRateLimit, per address asked for and per caller",
  "packages/Common/Server/API/FormAPI.ts":
    "checks the form's IP allowlist; its requests are counted by FormRateLimit",
  "packages/Common/Server/API/StatusPageAPI.ts":
    "checks the IP allowlist of each form a status page attaches, and hands the address to the form's captcha check (#13478); the forms' routes are counted by FormRateLimit, and the people a follow-up adds by PublicMessageRateLimit",
  "packages/Common/Server/API/UserAPI.ts":
    "hands the address of a session confirming it's its person's to Utils/Reauthentication, whose attempts are counted by IdentityRateLimit (#10155)",
  "packages/App/FeatureSet/Frontend/Index.ts":
    "checks a form's IP allowlist before its own domain's page is titled with the form's name",
  "packages/Common/Server/API/TelemetryAPI.ts":
    "records who watched a session replay",
  "packages/Common/Server/Services/DashboardService.ts":
    "checks a dashboard's IP allowlist",
  "packages/Common/Server/Services/StatusPageService.ts":
    "checks a status page's IP allowlist",
  "packages/Common/Server/Utils/StatusPage/StatusPageRssFeed.ts":
    "forwards the feed reader's address with the feed's reads of the page, so the page's IP allowlist judges the reader",
  "packages/Common/Server/Utils/RequestOrigin/RequestOriginUtil.ts":
    "writes the address a security email's request came from into that email, beside roughly where and on which device; it counts nothing",
  "packages/Common/Server/Utils/AuditLog/FailedSignInAuditLog.ts":
    "keeps a failed sign-in's origin for the audit log entry it writes once the route has answered; what it counts is each account's attempts, keyed on the account, and the sign-in's are counted per client by IdentityRateLimit",
  "packages/Probe/Services/SyslogReceiver.ts":
    "records the address a syslog message arrived from",
  "packages/SipVoiceGateway/src/SipInboundServer.ts":
    "checks the address a SIP request arrived from against the PBX addresses the gateway takes calls from, answers it there, and binds the call's audio by it (#13383); it counts nothing",
  "packages/Probe/Utils/ProbeApiDiagnostics.ts":
    "reports the address an outbound connection to the API reached",
  "packages/Common/Server/Utils/CustomDomain/CustomDomainServerReadiness.ts":
    "counts how many addresses X-Forwarded-For held in the address check's own request, to tell how many proxies stand in front of OneUptime (#12976); it never reads an address, and counts no client",
  "packages/Common/Types/InstallationHealth/AddressCheck.ts":
    "names the headers proxies write a client's address in (CF-Connecting-IP, X-Original-Forwarded-For) to tell which proxy stands in front of OneUptime (#12976); it reads no live request and counts nothing",
  "packages/Common/Server/Utils/RateLimit/WrongComponentKeyLimit.ts":
    "caches recent failure windows per component and client address or IPv6 /64 to skip post-verify Redis reads on valid keys; all wrong-key counting is done in Redis by WrongKeyLimit through ClientRateLimitCounter",
};

/*
 * The limits that count a client in Redis, each through
 * ClientRateLimitCounter.count - or countDifferent, which counts the
 * different values a client presents under its address and /64 alike: the
 * wrong keys it sent, counted by WrongKeyLimit, on which the cluster key's
 * limit (WrongClusterKeyLimit) and the probe, Runner and AI agent keys'
 * (WrongComponentKeyLimit) are built, and which leaves a key from a private
 * network address uncounted for all of them. Each one's behaviour under a host that
 * rotates through its /64 is driven in RateLimitsCountIpv6Networks.test.ts
 * (and LicenseServerRateLimit.test.ts in ee/).
 */
const REDIS_LIMITS: Array<string> = [
  "packages/Common/Server/Middleware/IdentityRateLimit.ts",
  "packages/Common/Server/Middleware/VerificationCodeRateLimit.ts",
  "packages/Common/Server/Middleware/PublicDashboardRateLimit.ts",
  "packages/Common/Server/Middleware/FormRateLimit.ts",
  "packages/Common/Server/Middleware/OnCallCalendarFeedRateLimit.ts",
  "packages/Common/Server/Middleware/SecurityBlocklistFeedRateLimit.ts",
  "packages/Common/Server/Middleware/McpOAuthRateLimit.ts",
  "packages/Common/Server/Utils/Runbook/RunbookWebhookRateLimit.ts",
  "packages/Common/Server/Utils/RateLimit/PublicMessageRateLimit.ts",
  "packages/Common/Server/Utils/RateLimit/WrongKeyLimit.ts",
  "ee/Server/LicenseServer/LicenseServerRateLimit.ts",
  // A proxy's question whether to order a domain's certificate (#12981).
  "packages/App/API/CustomDomainAllowed.ts",
];

/*
 * The limits that count only keys that are not a client - a signed-in
 * person, say - through ClientRateLimitCounter.countFixed, with what they
 * count. A limit that counts a client as well (count or countDifferent) is
 * in REDIS_LIMITS above. Listed so that a fixed key is never quietly a
 * client's address: none of them may read one.
 */
const FIXED_KEY_LIMITS: Record<string, string> = {
  "packages/Common/Server/Middleware/AutoRemediationRoundRateLimit.ts":
    "reads of an AI fix's round and presses of Try again, per signed-in user (#6525)",
  "packages/Common/Server/Middleware/CompatibleQueryRateLimit.ts":
    "requests to the Prometheus- and Loki-compatible query APIs, and the queries among them that are worked out rather than answered from what was kept, per project and API, a minute at a time (#7700, #12690): what a project's dashboards read with its keys",
};

/*
 * The limits that count a client in a process's memory: each reads the
 * client's /64 from getRateLimitClient and counts it.
 */
const IN_MEMORY_LIMITS: Array<string> = [
  "packages/App/FeatureSet/Notification/API/PushRelay.ts",
  "packages/Home/API/ResellerInquiryAPI.ts",
];

const CODE_FILE: RegExp = /\.(?:ts|tsx)$/;
const CLIENT_IP_MODULE: string = "packages/Common/Server/Utils/ClientIp.ts";

const REDIS_INCREMENT: RegExp =
  /(?:\.(?:incr|incrby|incrbyfloat|hincrby|hincrbyfloat|zincrby)\s*\(|\bincrementWithExpiry\s*\(|\bincrementIfBelow\s*\(|["'`](?:INCR|INCRBY|HINCRBY)["'`])/;

/*
 * Reading a client address: importing the ClientIp module (from any
 * folder), calling Express's getClientIp, or a limiter's resolveClientIp or
 * getAddressKey - or reading one around them: a request's ip or ips, a
 * socket's remoteAddress, or a header a proxy names the client in.
 */
const CLIENT_ADDRESS_READ: RegExp =
  /(?:from\s+["'](?:[^"']*\/)?ClientIp["']|\bgetClientIp\s*\(|\.resolveClientIp\s*\(|\.getAddressKey\s*\(|\b(?:req|request)\??\.ips?\b|\.remoteAddress\b|["'`](?:x-forwarded-for|x-real-ip|cf-connecting-ip|true-client-ip|x-client-ip|fastly-client-ip)["'`])/i;

/*
 * ClientRateLimitCounter.count(...) or .countDifferent(...), with or
 * without its type argument.
 */
const COUNTS_THROUGH_COUNTER: RegExp =
  /\bClientRateLimitCounter\.count(?:Different)?(?:<[^<>()]*>)?\(/;
// ClientRateLimitCounter.countFixed(...), with or without its type argument.
const COUNTS_FIXED_KEYS: RegExp =
  /\bClientRateLimitCounter\.countFixed(?:<[^<>()]*>)?\(/;
// From any folder, or from its own (a limit next to it in RateLimit/).
const IMPORTS_COUNTER: RegExp =
  /from\s+["'](?:[^"']*\/)?(?:RateLimit\/|\.\/)ClientRateLimitCounter["']/;
const READS_RATE_LIMIT_CLIENT: RegExp = /\bgetRateLimitClient\s*\(/;
const COUNTS_THE_NETWORK: RegExp = /\.ipv6Network64\b/;

const hasEe: boolean = fs.existsSync(path.join(REPOSITORY_DIRECTORY, "ee"));

// The code of a file, its comments removed by TypeScript's own printer.
function codeOf(relativePath: string): string {
  const source: string = fs.readFileSync(
    path.join(REPOSITORY_DIRECTORY, relativePath),
    "utf8",
  );
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    path.basename(relativePath),
    source,
    ts.ScriptTarget.Latest,
    true,
    relativePath.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );

  return ts.createPrinter({ removeComments: true }).printFile(sourceFile);
}

let productCodeFiles: Array<string> | null = null;

function productFiles(): Array<string> {
  if (!productCodeFiles) {
    productCodeFiles = listProductFiles(REPOSITORY_DIRECTORY, [
      "packages",
      "ee",
    ]).filter((relativePath: string): boolean => {
      return CODE_FILE.test(relativePath);
    });
  }

  return productCodeFiles;
}

// Product files whose raw text matches (a cheap first pass), then whose code does.
function productFilesWhoseCodeMatches(pattern: RegExp): Array<string> {
  return productFiles()
    .filter((relativePath: string): boolean => {
      return pattern.test(
        fs.readFileSync(path.join(REPOSITORY_DIRECTORY, relativePath), "utf8"),
      );
    })
    .filter((relativePath: string): boolean => {
      return pattern.test(codeOf(relativePath));
    });
}

// A listed file that should be in this checkout: ee/ only when it is there.
function isCheckedOut(relativePath: string): boolean {
  return hasEe || !relativePath.startsWith("ee/");
}

describe("every Redis counter is the client counter, or counts something that is not a client", () => {
  const incrementers: Array<string> =
    productFilesWhoseCodeMatches(REDIS_INCREMENT);

  test("the client counter is one of them", () => {
    expect(incrementers).toContain(COUNTER);
  });

  test("every other file that increments a Redis counter is listed with what it counts", () => {
    const unlisted: Array<string> = incrementers.filter(
      (relativePath: string): boolean => {
        return (
          relativePath !== COUNTER &&
          COUNTERS_NOT_KEYED_ON_A_CLIENT[relativePath] === undefined
        );
      },
    );

    expect(unlisted).toEqual([]);
  });

  test("every listed file still increments a counter, so the list cannot rot", () => {
    for (const relativePath of Object.keys(COUNTERS_NOT_KEYED_ON_A_CLIENT)) {
      if (!isCheckedOut(relativePath)) {
        continue;
      }

      expect([relativePath, incrementers.includes(relativePath)]).toEqual([
        relativePath,
        true,
      ]);
    }
  });

  test("no listed counter reads a client address", () => {
    for (const relativePath of Object.keys(COUNTERS_NOT_KEYED_ON_A_CLIENT)) {
      if (!isCheckedOut(relativePath)) {
        continue;
      }

      expect([
        relativePath,
        CLIENT_ADDRESS_READ.test(codeOf(relativePath)),
      ]).toEqual([relativePath, false]);
    }
  });

  test("the limits that count a client through the counter are the ones known, and increment nothing themselves", () => {
    const counterUsers: Array<string> = productFilesWhoseCodeMatches(
      COUNTS_THROUGH_COUNTER,
    );

    expect(counterUsers).toEqual([...REDIS_LIMITS].filter(isCheckedOut).sort());

    for (const relativePath of counterUsers) {
      expect([
        relativePath,
        REDIS_INCREMENT.test(codeOf(relativePath)),
      ]).toEqual([relativePath, false]);
    }
  });

  test("the limits that count only fixed keys through the counter are listed with what they count, and read no client address", () => {
    const fixedOnly: Array<string> = productFilesWhoseCodeMatches(
      COUNTS_FIXED_KEYS,
    ).filter((relativePath: string): boolean => {
      return !REDIS_LIMITS.includes(relativePath);
    });

    expect(fixedOnly).toEqual(
      Object.keys(FIXED_KEY_LIMITS).filter(isCheckedOut).sort(),
    );

    for (const relativePath of fixedOnly) {
      const code: string = codeOf(relativePath);

      expect([relativePath, CLIENT_ADDRESS_READ.test(code)]).toEqual([
        relativePath,
        false,
      ]);
      expect([relativePath, REDIS_INCREMENT.test(code)]).toEqual([
        relativePath,
        false,
      ]);
    }
  });
});

describe("every file that reads a client address counts its /64, or does not count at all", () => {
  const readers: Array<string> = productFilesWhoseCodeMatches(
    CLIENT_ADDRESS_READ,
  ).filter((relativePath: string): boolean => {
    return relativePath !== CLIENT_IP_MODULE && relativePath !== COUNTER;
  });

  function countsThroughCounter(relativePath: string): boolean {
    const code: string = codeOf(relativePath);

    return IMPORTS_COUNTER.test(code) && COUNTS_THROUGH_COUNTER.test(code);
  }

  test("each one is a limit that counts through ClientRateLimitCounter, an in-memory limit that counts the /64, or is listed with why it reads the address", () => {
    const unsorted: Array<string> = readers.filter(
      (relativePath: string): boolean => {
        return (
          !countsThroughCounter(relativePath) &&
          !IN_MEMORY_LIMITS.includes(relativePath) &&
          ADDRESS_READERS_THAT_DO_NOT_COUNT[relativePath] === undefined
        );
      },
    );

    expect(unsorted).toEqual([]);
  });

  test("the limits that count in memory read the client's /64 and count it", () => {
    for (const relativePath of IN_MEMORY_LIMITS) {
      const code: string = codeOf(relativePath);

      expect([relativePath, READS_RATE_LIMIT_CLIENT.test(code)]).toEqual([
        relativePath,
        true,
      ]);
      expect([relativePath, COUNTS_THE_NETWORK.test(code)]).toEqual([
        relativePath,
        true,
      ]);
    }
  });

  test("every limit known to count a client address reads it, and counts it through ClientRateLimitCounter", () => {
    for (const relativePath of REDIS_LIMITS) {
      if (!isCheckedOut(relativePath)) {
        continue;
      }

      expect([relativePath, readers.includes(relativePath)]).toEqual([
        relativePath,
        true,
      ]);
      expect([relativePath, countsThroughCounter(relativePath)]).toEqual([
        relativePath,
        true,
      ]);
    }
  });

  test("every listed reader still reads a client address and counts nothing, so the list cannot rot", () => {
    for (const relativePath of Object.keys(ADDRESS_READERS_THAT_DO_NOT_COUNT)) {
      if (!isCheckedOut(relativePath)) {
        continue;
      }

      expect([relativePath, readers.includes(relativePath)]).toEqual([
        relativePath,
        true,
      ]);
      expect([
        relativePath,
        REDIS_INCREMENT.test(codeOf(relativePath)),
      ]).toEqual([relativePath, false]);
    }
  });
});

describe("the guard's own patterns", () => {
  test("see a Redis counter however it is incremented", () => {
    for (const code of [
      "await client.incr(`limit:${ip}`);",
      "client.pipeline().incr(key).exec();",
      "await client.incrby(key, 5);",
      "await redis.hincrby(key, field, 1);",
      "await GlobalCache.incrementWithExpiry(namespace, key, options);",
      "await GlobalCache.incrementIfBelow(namespace, key, options);",
      "redis.call('INCR', KEYS[1])",
    ]) {
      expect([code, REDIS_INCREMENT.test(code)]).toEqual([code, true]);
    }

    expect(REDIS_INCREMENT.test("const increment: number = 1;")).toBe(false);
  });

  test("see a client address read however it is imported", () => {
    for (const code of [
      'import resolveClientIp from "Common/Server/Utils/ClientIp";',
      'import { resolveClientIp } from "../Utils/ClientIp";',
      'import resolveTrustedClientIp, { ClientIpRequestLike } from "../ClientIp";',
      'import { getRateLimitClient } from "./ClientIp";',
      "const ip: string | undefined = getClientIp(req);",
      "const ip: string = IdentityRateLimit.resolveClientIp(req);",
      "const key: string = RunbookWebhookRateLimit.getAddressKey(req);",
    ]) {
      expect([code, CLIENT_ADDRESS_READ.test(code)]).toEqual([code, true]);
    }

    expect(
      CLIENT_ADDRESS_READ.test('import IP from "../../Types/IP/IP";'),
    ).toBe(false);
  });

  test("see a client address read around the ClientIp module", () => {
    for (const code of [
      "const key: string = `limit:${req.ip}`;",
      "const chain: Array<string> = req.ips;",
      "const ip: string | undefined = request?.ip;",
      "const peer: string | undefined = req.socket.remoteAddress;",
      "const peer: string | undefined = connection.remoteAddress;",
      'const header: unknown = req.headers["x-forwarded-for"];',
      'const header: unknown = req.get("X-Forwarded-For");',
      'const header: unknown = req.headers["x-real-ip"];',
      "const header: unknown = req.headers['cf-connecting-ip'];",
      'const header: unknown = req.header("True-Client-IP");',
    ]) {
      expect([code, CLIENT_ADDRESS_READ.test(code)]).toEqual([code, true]);
    }

    for (const code of [
      "const ip: string = monitor.ipAddress;",
      "const ips: Array<string> = section.ips;",
      'const legend: string = "Forwarded";',
      "const requestIp: string = data.requestIp;",
    ]) {
      expect([code, CLIENT_ADDRESS_READ.test(code)]).toEqual([code, false]);
    }
  });

  test("see the client counter imported from any folder, and from its own", () => {
    for (const code of [
      'import ClientRateLimitCounter from "../Utils/RateLimit/ClientRateLimitCounter";',
      'import ClientRateLimitCounter, { ClientRateLimitRefusal } from "../RateLimit/ClientRateLimitCounter";',
      'import ClientRateLimitCounter from "Common/Server/Utils/RateLimit/ClientRateLimitCounter";',
      'import ClientRateLimitCounter from "./ClientRateLimitCounter";',
    ]) {
      expect([code, IMPORTS_COUNTER.test(code)]).toEqual([code, true]);
    }

    for (const code of [
      'import OtherClientRateLimitCounter from "./OtherClientRateLimitCounter";',
      'import ClientRateLimitCounter from "../Elsewhere/ClientRateLimitCounter";',
    ]) {
      expect([code, IMPORTS_COUNTER.test(code)]).toEqual([code, false]);
    }
  });

  test("see a count through the client counter, with or without its type argument", () => {
    expect(
      COUNTS_THROUGH_COUNTER.test("await ClientRateLimitCounter.count({"),
    ).toBe(true);
    expect(
      COUNTS_THROUGH_COUNTER.test(
        "await ClientRateLimitCounter.count<IdentityRateLimitScope>({",
      ),
    ).toBe(true);
    expect(
      COUNTS_THROUGH_COUNTER.test(
        "await ClientRateLimitCounter.countDifferent<string>({",
      ),
    ).toBe(true);
    expect(
      COUNTS_THROUGH_COUNTER.test(
        "await ClientRateLimitCounter.countDifferent({",
      ),
    ).toBe(true);
    expect(
      COUNTS_THROUGH_COUNTER.test("await ClientRateLimitCounter.countFixed({"),
    ).toBe(false);
    expect(
      COUNTS_THROUGH_COUNTER.test(
        "await ClientRateLimitCounter.countDifferentThings({",
      ),
    ).toBe(false);
  });

  test("see a count of fixed keys, with or without its type argument", () => {
    for (const code of [
      "await ClientRateLimitCounter.countFixed({",
      "await ClientRateLimitCounter.countFixed<AutoRemediationRoundRateLimitBucket>(",
    ]) {
      expect([code, COUNTS_FIXED_KEYS.test(code)]).toEqual([code, true]);
    }

    for (const code of [
      "await ClientRateLimitCounter.count({",
      "await ClientRateLimitCounter.uncountFixed({",
      "await ClientRateLimitCounter.countFixedKeys({",
    ]) {
      expect([code, COUNTS_FIXED_KEYS.test(code)]).toEqual([code, false]);
    }
  });
});
