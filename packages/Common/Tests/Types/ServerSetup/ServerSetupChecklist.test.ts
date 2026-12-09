import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import ServerSetupChecklistUtil, {
  FINISHED_SERVER_SETUP_STATUSES,
  getServerSetupBackupGuides,
  SERVER_SETUP_ADMIN_PATHS,
  SERVER_SETUP_BACKUP_SCRIPT_WORDS,
  SERVER_SETUP_BACKUP_STALE_AFTER_DAYS,
  SERVER_SETUP_CHECKED_WORDS,
  SERVER_SETUP_CHECKS,
  SERVER_SETUP_GUIDES,
  SERVER_SETUP_STATUS_WORDS,
  ServerInstallKind,
  ServerSetupBackupMadeBy,
  ServerSetupCheckDefinition,
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupCheckTier,
  ServerSetupChecklistAnswer,
  ServerSetupChoiceKind,
  ServerSetupChoices,
  ServerSetupFacts,
  ServerSetupStatus,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import { SERVER_SETUP_BROWSER_PUSH_WORDS } from "../../../Types/ServerSetup/ServerSetupBrowserPushWords";
import {
  WorkspaceApp,
  WorkspaceAppProblem,
  WorkspaceAppState,
  WorkspaceAppStatus,
} from "../../../Types/Workspace/WorkspaceAppHealth";
import ServerSetUpProblem, {
  SERVER_EMAIL_SETTING_NAMES,
  ServerSetUpProblemWords,
} from "../../../Types/ServerSending/ServerSetUpProblem";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import ServerAlertReachUtil, {
  ServerAlertReach,
} from "../../../Types/ServerSending/ServerAlertReach";
import {
  BackupScriptClickhouseOutcome,
  BackupScriptOffsiteOutcome,
  BackupScriptRefusal,
  BackupScriptRun,
  BackupScriptRunSource,
} from "../../../Types/Backup/BackupScriptRun";
import { SERVER_SETUP_KUBERNETES_BACKUP_WORDS } from "../../../Types/ServerSetup/ServerSetupKubernetesBackups";
import { GlobalRunnerHeartbeats } from "../../../Types/Runner/GlobalRunnerHeartbeats";
import { seededRandom, SeededRandom } from "../../Helpers/SeededRandom";

/*
 * WHAT A NEW SERVER NEEDS, AS PURE RULES (#6824).
 *
 * Every check of the server's setup checklist is decided from facts the
 * server reads - never from a form being filled in:
 *
 *   - Email is done once an email the server sent through its own settings
 *     was accepted since they were last saved (#6825's "working"); set up
 *     and untested, or failing, is not done;
 *   - HTTPS once HTTP_PROTOCOL=https; sign-ups once they are off, or an
 *     admin chose to keep them open;
 *   - SMS and calls once every channel that is set up has worked, or an
 *     admin chose email and push only - a choice that counts only while
 *     nothing is set up;
 *   - a probe once a global probe reports; backups once the last backup
 *     the server made succeeded, or an admin confirmed one; update checks
 *     while on and not failing;
 *   - browser push, an LLM provider and single sign-on: optional.
 *
 * The card counts required checks only, and "Hide" lasts until a required
 * check opens that was not open then. What is stored and what a browser
 * reads back are held to the catalogue: a choice a check does not allow is
 * neither made nor read.
 */

const NOW: Date = new Date("2026-11-11T10:00:00.000Z");

// A Markdown heading line of a docs page.
const HEADING_LINE: RegExp = /^#{1,6} /;
const EARLIER: string = "2026-11-10T09:30:00.000Z";

function channel(
  name: ServerSendingChannel,
  state: ServerSendingState,
  overrides: Partial<ServerChannelStatus> = {},
): ServerChannelStatus {
  return {
    channel: name,
    state: state,
    hasWorked: state === ServerSendingState.Working,
    lastWorkedAt: state === ServerSendingState.Working ? EARLIER : null,
    failingSince: state === ServerSendingState.Failing ? EARLIER : null,
    lastFailure:
      state === ServerSendingState.Failing ? "535 Authentication failed" : null,
    setUpProblem:
      state === ServerSendingState.NotSetUp
        ? "Nothing is set up under Settings > Emails yet."
        : null,
    ...overrides,
  };
}

// A Slack or Microsoft Teams app the server runs with, where it stands (#12944).
function workspaceApp(
  app: WorkspaceApp,
  state: WorkspaceAppState,
  overrides: Partial<WorkspaceAppStatus> = {},
): WorkspaceAppStatus {
  return {
    app: app,
    state: state,
    failures:
      state === WorkspaceAppState.Failing
        ? [
            {
              problem:
                app === WorkspaceApp.Slack
                  ? WorkspaceAppProblem.SigningSecretRefused
                  : WorkspaceAppProblem.SecretExpired,
              since: EARLIER,
              code: app === WorkspaceApp.Slack ? null : "AADSTS7000222",
              error: null,
              setting: null,
            },
          ]
        : [],
    lastWorkedAt: state === WorkspaceAppState.Working ? EARLIER : null,
    lastCheckedAt: null,
    checkProblem: null,
    ...overrides,
  };
}

function workspaceApps(
  slack: WorkspaceAppState,
  microsoftTeams: WorkspaceAppState,
): Array<WorkspaceAppStatus> {
  return [
    workspaceApp(WorkspaceApp.Slack, slack),
    workspaceApp(WorkspaceApp.MicrosoftTeams, microsoftTeams),
  ];
}

/*
 * Whom outage notifications reach (#12787): push to a master admin's
 * device, an SMS to the number given, or - on a new server - nobody.
 */
function outageReach(
  by: "push" | "sms" | "nobody",
  overrides: { isFallbackOn?: boolean } = {},
): ServerAlertReach {
  return ServerAlertReachUtil.getReach({
    settings: {
      smsNumber: by === "sms" ? "+15550100" : null,
      isPushOn: by !== "sms",
      adminNotificationEmail: null,
      isMasterAdminsFallbackOn: overrides.isFallbackOn ?? true,
    },
    answer: {
      channels: [
        channel(ServerSendingChannel.Email, ServerSendingState.Working),
        channel(ServerSendingChannel.SMS, ServerSendingState.Working),
        channel(ServerSendingChannel.Push, ServerSendingState.Working),
      ],
      globalProbes: null,
    },
    masterAdmins: 1,
    masterAdminsWithDevices: by === "push" ? 1 : 0,
    devices: by === "push" ? 2 : 0,
  });
}

// A server that has just started: nothing set up, nothing chosen.
function freshFacts(
  overrides: Partial<ServerSetupFacts> = {},
): ServerSetupFacts {
  return {
    isHttpsSetUp: false,
    areSignupsClosed: false,
    email: channel(ServerSendingChannel.Email, ServerSendingState.NotSetUp),
    sms: channel(ServerSendingChannel.SMS, ServerSendingState.NotSetUp),
    call: channel(ServerSendingChannel.Call, ServerSendingState.NotSetUp),
    emailSentThrough: null,
    smsSentThrough: "Twilio",
    callSentThrough: "Twilio",
    globalProbes: { total: 1, reporting: 0 },
    updateChecks: { isDisabled: false, lastCheckedAt: null, lastFailure: null },
    lastBackup: null,
    hasScheduledBackups: false,
    // No master admin has signed in to the app, and no number is texted.
    outageNotifications: outageReach("nobody"),
    isBrowserPushSetUp: false,
    hasAiProvider: false,
    hasSingleSignOn: false,
    choices: { choices: {}, hiddenBy: {} },
    ...overrides,
  };
}

// A server with everything done.
function finishedFacts(): ServerSetupFacts {
  return freshFacts({
    isHttpsSetUp: true,
    areSignupsClosed: true,
    email: channel(ServerSendingChannel.Email, ServerSendingState.Working),
    sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
    call: channel(ServerSendingChannel.Call, ServerSendingState.Working),
    emailSentThrough: "smtp.example.com",
    globalProbes: { total: 1, reporting: 1 },
    updateChecks: {
      isDisabled: false,
      lastCheckedAt: EARLIER,
      lastFailure: null,
    },
    lastBackup: { succeeded: true, finishedAt: EARLIER, error: null },
    outageNotifications: outageReach("push"),
    isBrowserPushSetUp: true,
    workspaceApps: workspaceApps(
      WorkspaceAppState.Working,
      WorkspaceAppState.Working,
    ),
    hasAiProvider: true,
    hasSingleSignOn: true,
  });
}

function chose(
  check: ServerSetupCheckId,
  kind: ServerSetupChoiceKind,
): ServerSetupChoices {
  return {
    choices: {
      [check]: { kind: kind, at: EARLIER, byUserId: "user-1" },
    },
    hiddenBy: {},
  };
}

function check(
  facts: ServerSetupFacts,
  id: ServerSetupCheckId,
): ServerSetupCheckResult {
  return ServerSetupChecklistUtil.evaluate(facts, NOW).find(
    (result: ServerSetupCheckResult) => {
      return result.id === id;
    },
  )!;
}

// A date this many days before NOW, as an ISO date.
function daysBeforeNow(days: number): string {
  return new Date(NOW.getTime() - days * 24 * 60 * 60 * 1000).toISOString();
}

/*
 * The global Runners as a server reads them (#12963): unread, none - Runbooks
 * and Code switched off, or the install's own turned off - one heartbeating,
 * and one silent since the alive window.
 */
const GLOBAL_RUNNERS_SEEN: Array<GlobalRunnerHeartbeats | null> = [
  null,
  { runners: [], silentBefore: daysBeforeNow(0.01) },
  {
    runners: [
      {
        id: "runner-1",
        name: "Global Runner",
        lastAlive: NOW.toISOString(),
        markedOfflineAt: null,
      },
    ],
    silentBefore: daysBeforeNow(0.01),
  },
  {
    runners: [
      {
        id: "runner-1",
        name: "Global Runner",
        lastAlive: daysBeforeNow(1),
        markedOfflineAt: daysBeforeNow(0.9),
      },
    ],
    silentBefore: daysBeforeNow(0.01),
  },
];

describe("the catalogue", () => {
  test("every check, once, in the order it matters: required, recommended, optional", () => {
    expect(
      SERVER_SETUP_CHECKS.map((definition: ServerSetupCheckDefinition) => {
        return definition.id;
      }),
    ).toEqual([
      ServerSetupCheckId.Email,
      ServerSetupCheckId.Https,
      ServerSetupCheckId.Signups,
      ServerSetupCheckId.MasterAdminTwoFactor,
      ServerSetupCheckId.SmsAndCalls,
      ServerSetupCheckId.Probes,
      ServerSetupCheckId.Backups,
      ServerSetupCheckId.UpdateChecks,
      ServerSetupCheckId.OutageNotifications,
      ServerSetupCheckId.GlobalRunners,
      ServerSetupCheckId.BrowserPush,
      ServerSetupCheckId.SlackAndMicrosoftTeams,
      ServerSetupCheckId.AiProvider,
      ServerSetupCheckId.SingleSignOn,
    ]);

    const tiers: Array<ServerSetupCheckTier> = SERVER_SETUP_CHECKS.map(
      (definition: ServerSetupCheckDefinition) => {
        return definition.tier;
      },
    );

    expect(tiers).toEqual([
      ServerSetupCheckTier.Required,
      ServerSetupCheckTier.Required,
      ServerSetupCheckTier.Required,
      ServerSetupCheckTier.Recommended,
      ServerSetupCheckTier.Recommended,
      ServerSetupCheckTier.Recommended,
      ServerSetupCheckTier.Recommended,
      ServerSetupCheckTier.Recommended,
      // Outage notifications that reach someone (#12787).
      ServerSetupCheckTier.Recommended,
      // Global Runners (#12963), browser push, Slack and Teams (#12944), LLM, SSO.
      ServerSetupCheckTier.Optional,
      ServerSetupCheckTier.Optional,
      ServerSetupCheckTier.Optional,
      ServerSetupCheckTier.Optional,
      ServerSetupCheckTier.Optional,
    ]);
  });

  test("each says where it is fixed: an Admin Dashboard page or a guide", () => {
    for (const definition of SERVER_SETUP_CHECKS) {
      expect({
        id: definition.id,
        hasFix: Boolean(definition.adminPath || definition.guidePath),
      }).toEqual({ id: definition.id, hasFix: true });
    }
  });

  test("only email, SMS and calls, and push (#7028), have test sends; only checks the server cannot decide alone take a choice", () => {
    const tested: Record<string, Array<ServerSendingChannel>> = {};
    const choices: Record<string, ServerSetupChoiceKind | null> = {};

    for (const definition of SERVER_SETUP_CHECKS) {
      if (definition.tests.length > 0) {
        tested[definition.id] = [...definition.tests];
      }
      choices[definition.id] = definition.choice;
    }

    expect(tested).toEqual({
      [ServerSetupCheckId.Email]: [ServerSendingChannel.Email],
      [ServerSetupCheckId.SmsAndCalls]: [
        ServerSendingChannel.SMS,
        ServerSendingChannel.Call,
      ],
      [ServerSetupCheckId.BrowserPush]: [ServerSendingChannel.Push],
    });
    expect(choices).toEqual({
      [ServerSetupCheckId.Email]: null,
      [ServerSetupCheckId.Https]: null,
      [ServerSetupCheckId.Signups]: ServerSetupChoiceKind.Skipped,
      [ServerSetupCheckId.MasterAdminTwoFactor]: null,
      [ServerSetupCheckId.SmsAndCalls]: ServerSetupChoiceKind.Skipped,
      [ServerSetupCheckId.Probes]: ServerSetupChoiceKind.Skipped,
      [ServerSetupCheckId.Backups]: ServerSetupChoiceKind.Confirmed,
      [ServerSetupCheckId.UpdateChecks]: ServerSetupChoiceKind.Skipped,
      [ServerSetupCheckId.OutageNotifications]: ServerSetupChoiceKind.Skipped,
      [ServerSetupCheckId.GlobalRunners]: null,
      [ServerSetupCheckId.BrowserPush]: null,
      [ServerSetupCheckId.SlackAndMicrosoftTeams]: null,
      [ServerSetupCheckId.AiProvider]: null,
      [ServerSetupCheckId.SingleSignOn]: null,
    });
  });

  test("every status a check can take has its line, with only the placeholders the page fills", () => {
    const random: SeededRandom = seededRandom(6824);
    const seen: Set<string> = new Set();

    // Every status each check takes, over many seeded servers.
    for (let i: number = 0; i < 3000; i++) {
      const states: Array<ServerSendingState> =
        Object.values(ServerSendingState);
      const pick: () => ServerSendingState = (): ServerSendingState => {
        return states[random(states.length)]!;
      };
      const facts: ServerSetupFacts = freshFacts({
        isHttpsSetUp: random(2) === 1,
        isServedCertificateRefused: random(2) === 1,
        areSignupsClosed: random(2) === 1,
        email: channel(ServerSendingChannel.Email, pick()),
        sms: channel(ServerSendingChannel.SMS, pick()),
        call: channel(ServerSendingChannel.Call, pick()),
        globalProbes:
          random(3) === 0 ? null : { total: 2, reporting: random(3) },
        // Global Runners unread, none, one heartbeating or silent (#12963).
        globalRunners: GLOBAL_RUNNERS_SEEN[i % GLOBAL_RUNNERS_SEEN.length],
        updateChecks: {
          isDisabled: random(3) === 0,
          lastCheckedAt: random(2) ? EARLIER : null,
          lastFailure: random(3) === 0 ? "unreachable" : null,
        },
        lastBackup:
          random(3) === 0
            ? null
            : {
                succeeded: random(2) === 1,
                finishedAt: EARLIER,
                error: "boom",
              },
        /*
         * npm run backup's last run: none, failed, fresh or a week old and
         * more (#7026), its ClickHouse part unsaid, ok, failed or skipped
         * (#12910), and refused for lack of disk space or not (#12897).
         */
        lastScriptBackup:
          random(2) === 0
            ? null
            : {
                at: daysBeforeNow([0.5, 3, 8, 30][random(4)]!),
                succeeded: random(3) !== 0,
                sizeInBytes: 1024,
                clickhouse: [
                  undefined,
                  BackupScriptClickhouseOutcome.Ok,
                  BackupScriptClickhouseOutcome.Failed,
                  BackupScriptClickhouseOutcome.Skipped,
                ][random(4)],
                refused: [undefined, BackupScriptRefusal.NoRoom][random(2)],
              },
        push: channel(ServerSendingChannel.Push, pick()),
        isBrowserPushSetUp: random(2) === 1,
        workspaceApps: workspaceApps(
          Object.values(WorkspaceAppState)[random(4)]!,
          Object.values(WorkspaceAppState)[random(4)]!,
        ),
        hasAiProvider: random(2) === 1,
        hasSingleSignOn: random(2) === 1,
        // Whom outage notifications reach (#12787), or not read.
        outageNotifications: [
          null,
          outageReach("push"),
          outageReach("sms"),
          outageReach("nobody"),
        ][random(4)],
        masterAdminsWithoutTwoFactor: [["admin@example.com"], [], null][
          random(3)
        ],
        choices: {
          choices: Object.fromEntries(
            SERVER_SETUP_CHECKS.filter(
              (definition: ServerSetupCheckDefinition) => {
                return definition.choice && random(2) === 1;
              },
            ).map((definition: ServerSetupCheckDefinition) => {
              return [
                definition.id,
                { kind: definition.choice!, at: EARLIER, byUserId: null },
              ];
            }),
          ),
          hiddenBy: {},
        },
      });

      for (const result of ServerSetupChecklistUtil.evaluate(facts, NOW)) {
        seen.add(`${result.id}:${result.status}`);

        const words: string = ServerSetupChecklistUtil.getStatusWords(result);

        expect({
          id: result.id,
          status: result.status,
          hasWords: Boolean(words),
        }).toEqual({
          id: result.id,
          status: result.status,
          hasWords: true,
        });

        for (const placeholder of getTemplatePlaceholders(words)) {
          expect(["time"]).toContain(placeholder);
        }
      }
    }

    // And no line is written for a status no check takes.
    for (const [id, lines] of Object.entries(SERVER_SETUP_STATUS_WORDS)) {
      for (const status of Object.keys(lines)) {
        expect(seen.has(`${id}:${status}`)).toBe(true);
      }
    }
  });

  test("the checked-against lines fill only what the page hands them", () => {
    const allowed: Record<string, Array<string>> = {
      emailAccepted: ["sentThrough", "time"],
      smsAccepted: ["sentThrough", "time"],
      callAccepted: ["sentThrough", "time"],
      providerSaid: ["sentThrough", "reason"],
      lastBackup: ["time"],
      lastUpdateCheck: ["time"],
      chosenBy: ["name", "time"],
      chosenOn: ["time"],
    };

    for (const [key, template] of Object.entries(SERVER_SETUP_CHECKED_WORDS)) {
      expect(getTemplatePlaceholders(template).sort()).toEqual(
        [...allowed[key]!].sort(),
      );
    }
  });

  test("every Admin Dashboard page a check names is one of its routes", () => {
    const routeMap: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap.ts",
      ),
      "utf8",
    );

    for (const adminPath of Object.values(SERVER_SETUP_ADMIN_PATHS)) {
      // Backups are the Enterprise Edition's page (ee/AdminDashboard/Backups).
      if (adminPath === SERVER_SETUP_ADMIN_PATHS.backups) {
        continue;
      }

      expect({
        adminPath,
        isRoute: new RegExp(
          `new Route\\(\\s*\`${adminPath}\`\\s*,?\\s*\\)`,
        ).test(routeMap),
      }).toEqual({ adminPath, isRoute: true });
    }
  });

  /*
   * #9438: every guide is a page this server serves itself, so an
   * air-gapped server's admin can open it, and it describes the version
   * the server runs. The Kubernetes backup steps were the Helm chart's
   * production checklist on GitHub's main branch.
   */
  test("every guide a check opens is a docs page this server serves, at a heading it has", () => {
    const docs: string = path.join(
      __dirname,
      "../../../../App/FeatureSet/Docs/Content/en",
    );

    for (const guide of [
      ...Object.values(SERVER_SETUP_GUIDES),
      ...SERVER_SETUP_CHECKS.map((check: ServerSetupCheckDefinition) => {
        return check.guidePath || "";
      }).filter(Boolean),
      ...[
        ServerInstallKind.DockerCompose,
        ServerInstallKind.DockerComposeQuickstart,
        ServerInstallKind.Kubernetes,
        ServerInstallKind.Unknown,
      ].flatMap((installKind: ServerInstallKind) => {
        return getServerSetupBackupGuides(installKind).map(
          (backupGuide: { path: string }) => {
            return backupGuide.path;
          },
        );
      }),
    ]) {
      // A docs page this server serves: never an address off the server.
      expect({
        guide,
        isServed: guide.startsWith("/docs/"),
      }).toEqual({ guide, isServed: true });

      const [page, anchor] = guide.replace("/docs/", "").split("#");
      const markdown: string = fs.readFileSync(
        path.join(docs, `${page}.md`),
        "utf8",
      );

      if (anchor) {
        const headings: Array<string> = markdown
          .split("\n")
          .filter((line: string) => {
            return HEADING_LINE.test(line);
          })
          .map((line: string) => {
            return line
              .replace(/^#+ /, "")
              .trim()
              .toLowerCase()
              .replace(/[^a-z0-9 -]/g, "")
              .replace(/ /g, "-");
          });

        expect({ guide, found: headings.includes(anchor) }).toEqual({
          guide,
          found: true,
        });
      }
    }
  });
});

describe("a server that has just started", () => {
  test("has every required check open, and the card counts them", () => {
    const answer: ServerSetupChecklistAnswer =
      ServerSetupChecklistUtil.getAnswer({
        facts: freshFacts(),
        readerUserId: "user-1",
      });

    expect(answer.openRequired).toEqual([
      ServerSetupCheckId.Email,
      ServerSetupCheckId.Https,
      ServerSetupCheckId.Signups,
    ]);
    expect(answer.isHiddenForReader).toBe(false);
    expect(
      answer.checks.map((result: ServerSetupCheckResult) => {
        return [result.id, result.status];
      }),
    ).toEqual([
      [ServerSetupCheckId.Email, ServerSetupStatus.NotSetUp],
      [ServerSetupCheckId.Https, ServerSetupStatus.NotSetUp],
      [ServerSetupCheckId.Signups, ServerSetupStatus.NotSetUp],
      [ServerSetupCheckId.SmsAndCalls, ServerSetupStatus.NotSetUp],
      [ServerSetupCheckId.Probes, ServerSetupStatus.NotSetUp],
      [ServerSetupCheckId.Backups, ServerSetupStatus.NotSetUp],
      [ServerSetupCheckId.UpdateChecks, ServerSetupStatus.Done],
      [ServerSetupCheckId.OutageNotifications, ServerSetupStatus.NotSetUp],
      [ServerSetupCheckId.BrowserPush, ServerSetupStatus.NotSetUp],
      [ServerSetupCheckId.SlackAndMicrosoftTeams, ServerSetupStatus.NotSetUp],
      [ServerSetupCheckId.AiProvider, ServerSetupStatus.NotSetUp],
      [ServerSetupCheckId.SingleSignOn, ServerSetupStatus.NotSetUp],
    ]);
  });

  test("a finished server has nothing open, and every check is finished", () => {
    const answer: ServerSetupChecklistAnswer =
      ServerSetupChecklistUtil.getAnswer({
        facts: finishedFacts(),
        readerUserId: null,
      });

    expect(answer.openRequired).toEqual([]);
    expect(
      answer.checks.every((result: ServerSetupCheckResult) => {
        return result.isFinished;
      }),
    ).toBe(true);
  });
});

/*
 * Outage notifications (#12787): recommended, and done while a master
 * admin is told when the server's email stops working - push reaches a
 * device of theirs, or an SMS goes to the number given. Their own email
 * stops with the server's, so it never counts. Not checked while who they
 * reach could not be read: never done, and never "nobody".
 */
describe("outage notifications", () => {
  const status: (facts: ServerSetupFacts) => ServerSetupStatus = (
    facts: ServerSetupFacts,
  ): ServerSetupStatus => {
    return check(facts, ServerSetupCheckId.OutageNotifications).status;
  };

  test("recommended, and set on the Emails page", () => {
    expect(
      SERVER_SETUP_CHECKS.find((definition: ServerSetupCheckDefinition) => {
        return definition.id === ServerSetupCheckId.OutageNotifications;
      }),
    ).toMatchObject({
      tier: ServerSetupCheckTier.Recommended,
      adminPath: SERVER_SETUP_ADMIN_PATHS.email,
      choice: ServerSetupChoiceKind.Skipped,
      tests: [],
    });
  });

  test("done while push reaches a master admin's device, or a number is texted", () => {
    expect(
      status(freshFacts({ outageNotifications: outageReach("push") })),
    ).toBe(ServerSetupStatus.Done);
    expect(
      status(freshFacts({ outageNotifications: outageReach("sms") })),
    ).toBe(ServerSetupStatus.Done);
  });

  test("a new server reaches nobody: not set up, unless an admin chose to do without", () => {
    expect(status(freshFacts())).toBe(ServerSetupStatus.NotSetUp);
    expect(
      status(
        freshFacts({
          choices: chose(
            ServerSetupCheckId.OutageNotifications,
            ServerSetupChoiceKind.Skipped,
          ),
        }),
      ),
    ).toBe(ServerSetupStatus.Skipped);
  });

  test("the master admins' own email does not count: it stops with the server's", () => {
    const reach: ServerAlertReach = outageReach("nobody", {
      isFallbackOn: true,
    });

    expect(reach.masterAdminsEmail.reaches).toBe(true);
    expect(status(freshFacts({ outageNotifications: reach }))).toBe(
      ServerSetupStatus.NotSetUp,
    );
  });

  test("not checked while who they reach could not be read, nor by an older server", () => {
    for (const outageNotifications of [null, undefined]) {
      const result: ServerSetupCheckResult = check(
        freshFacts({ outageNotifications: outageNotifications }),
        ServerSetupCheckId.OutageNotifications,
      );

      expect(result.status).toBe(ServerSetupStatus.Untested);
      expect(result.isFinished).toBe(false);
    }
  });
});

/*
 * The Slack and Microsoft Teams apps the server runs with (#12944): an
 * optional check, done once each app set up has worked with the settings
 * it runs with, failing while one is refused or set up in part.
 */
describe("Slack and Microsoft Teams", () => {
  test.each([
    [
      "neither set up",
      WorkspaceAppState.NotSetUp,
      WorkspaceAppState.NotSetUp,
      ServerSetupStatus.NotSetUp,
      null,
    ],
    [
      "one set up and not checked yet",
      WorkspaceAppState.Untested,
      WorkspaceAppState.NotSetUp,
      ServerSetupStatus.Untested,
      null,
    ],
    [
      "one failing, the other working",
      WorkspaceAppState.Working,
      WorkspaceAppState.Failing,
      ServerSetupStatus.Failing,
      EARLIER,
    ],
    [
      "each set up working",
      WorkspaceAppState.NotSetUp,
      WorkspaceAppState.Working,
      ServerSetupStatus.Done,
      EARLIER,
    ],
  ])(
    "%s",
    (
      _label: string,
      slack: WorkspaceAppState,
      microsoftTeams: WorkspaceAppState,
      status: ServerSetupStatus,
      time: string | null,
    ) => {
      const facts: ServerSetupFacts = freshFacts({
        workspaceApps: workspaceApps(slack, microsoftTeams),
      });
      const result: ServerSetupCheckResult = check(
        facts,
        ServerSetupCheckId.SlackAndMicrosoftTeams,
      );

      expect(result).toMatchObject({
        tier: ServerSetupCheckTier.Optional,
        status: status,
        time: time,
        canChoose: null,
        tests: [],
        workspaceApps: workspaceApps(slack, microsoftTeams),
      });
    },
  );

  test("a server that says nothing of its apps: not set up", () => {
    expect(
      check(freshFacts(), ServerSetupCheckId.SlackAndMicrosoftTeams),
    ).toMatchObject({ status: ServerSetupStatus.NotSetUp, workspaceApps: [] });
  });

  test("failing never brings the Dashboard's card back: it is optional", () => {
    const answer: ServerSetupChecklistAnswer =
      ServerSetupChecklistUtil.getAnswer({
        facts: {
          ...finishedFacts(),
          workspaceApps: workspaceApps(
            WorkspaceAppState.Failing,
            WorkspaceAppState.Failing,
          ),
        },
        readerUserId: null,
        now: NOW,
      });

    expect(answer.openRequired).toEqual([]);
  });

  test("its apps reach the browser as the server sent them", () => {
    const facts: ServerSetupFacts = freshFacts({
      workspaceApps: workspaceApps(
        WorkspaceAppState.Failing,
        WorkspaceAppState.Working,
      ),
    });
    const sent: ServerSetupChecklistAnswer = ServerSetupChecklistUtil.getAnswer(
      { facts: facts, readerUserId: null, now: NOW },
    );
    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(JSON.parse(JSON.stringify(sent)));

    expect(
      ServerSetupChecklistUtil.getCheck(
        read!,
        ServerSetupCheckId.SlackAndMicrosoftTeams,
      ),
    ).toEqual(
      ServerSetupChecklistUtil.getCheck(
        sent,
        ServerSetupCheckId.SlackAndMicrosoftTeams,
      ),
    );
    // No other check carries them.
    expect(
      ServerSetupChecklistUtil.getCheck(read!, ServerSetupCheckId.BrowserPush),
    ).not.toHaveProperty("workspaceApps");
  });
});

describe("Email: done when an email went out since the settings were saved", () => {
  test("not set up is open, says what is missing, and offers no test", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        email: channel(
          ServerSendingChannel.Email,
          ServerSendingState.NotSetUp,
          {
            setUpProblem: "SMTP: the Port is not set under Settings > Emails.",
          },
        ),
      }),
      ServerSetupCheckId.Email,
    );

    expect(result.status).toBe(ServerSetupStatus.NotSetUp);
    expect(result.isFinished).toBe(false);
    expect(result.reason).toBe(
      "SMTP: the Port is not set under Settings > Emails.",
    );
    expect(result.tests).toEqual([]);
  });

  test("set up but untested - the form filled in - is not done, and offers the test", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        email: channel(ServerSendingChannel.Email, ServerSendingState.Untested),
        emailSentThrough: "smtp.example.com",
      }),
      ServerSetupCheckId.Email,
    );

    expect(result.status).toBe(ServerSetupStatus.Untested);
    expect(result.isFinished).toBe(false);
    expect(result.tests).toEqual([ServerSendingChannel.Email]);
    expect(result.sentThrough).toBe("smtp.example.com");
  });

  test("working is done, with what accepted it and when", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        email: channel(ServerSendingChannel.Email, ServerSendingState.Working),
        emailSentThrough: "smtp.example.com",
      }),
      ServerSetupCheckId.Email,
    );

    expect(result.status).toBe(ServerSetupStatus.Done);
    expect(result.isFinished).toBe(true);
    expect(result.time).toBe(EARLIER);
    expect(result.sentThrough).toBe("smtp.example.com");
    expect(result.tests).toEqual([ServerSendingChannel.Email]);
  });

  test("failing is open, since when, in the mail server's words", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        email: channel(ServerSendingChannel.Email, ServerSendingState.Failing),
        emailSentThrough: "smtp.example.com",
      }),
      ServerSetupCheckId.Email,
    );

    expect(result.status).toBe(ServerSetupStatus.Failing);
    expect(result.isFinished).toBe(false);
    expect(result.time).toBe(EARLIER);
    expect(result.reason).toBe("535 Authentication failed");
  });

  test("cannot be skipped: no choice is offered or read", () => {
    const facts: ServerSetupFacts = freshFacts({
      choices: {
        choices: {
          [ServerSetupCheckId.Email]: {
            kind: ServerSetupChoiceKind.Skipped,
            at: EARLIER,
            byUserId: null,
          },
        },
        hiddenBy: {},
      },
    });

    const result: ServerSetupCheckResult = check(
      facts,
      ServerSetupCheckId.Email,
    );

    expect(result.status).toBe(ServerSetupStatus.NotSetUp);
    expect(result.canChoose).toBeNull();
    expect(result.choice).toBeNull();
  });
});

describe("HTTPS and sign-ups", () => {
  test("HTTPS is done once HTTP_PROTOCOL=https, and cannot be skipped", () => {
    expect(check(freshFacts(), ServerSetupCheckId.Https).status).toBe(
      ServerSetupStatus.NotSetUp,
    );
    expect(
      check(freshFacts({ isHttpsSetUp: true }), ServerSetupCheckId.Https)
        .status,
    ).toBe(ServerSetupStatus.Done);
    expect(check(freshFacts(), ServerSetupCheckId.Https).canChoose).toBeNull();
  });

  /*
   * #12970: HTTP_PROTOCOL=https with a certificate browsers refuse - the
   * ingress's temporary one while Let's Encrypt has not issued HOST's, or
   * an expired one at the operator's proxy - is not done: people get a
   * warning. One that could not be read from the server says nothing
   * against it.
   */
  test("HTTPS with a certificate browsers refuse is failing, not done", () => {
    const https: ServerSetupCheckResult = check(
      freshFacts({ isHttpsSetUp: true, isServedCertificateRefused: true }),
      ServerSetupCheckId.Https,
    );

    expect(https.status).toBe(ServerSetupStatus.Failing);
    expect(https.isFinished).toBe(false);
    expect(ServerSetupChecklistUtil.getStatusWords(https)).toBe(
      "Not working: browsers refuse the certificate people get at this server's address. OneUptime Health says why.",
    );
  });

  test("HTTPS is done with a valid certificate, or one that could not be read; over plain HTTP it is not set up", () => {
    for (const refused of [false, undefined]) {
      expect(
        check(
          freshFacts({
            isHttpsSetUp: true,
            isServedCertificateRefused: refused,
          }),
          ServerSetupCheckId.Https,
        ).status,
      ).toBe(ServerSetupStatus.Done);
    }

    expect(
      check(
        freshFacts({ isHttpsSetUp: false, isServedCertificateRefused: true }),
        ServerSetupCheckId.Https,
      ).status,
    ).toBe(ServerSetupStatus.NotSetUp);
  });

  test("sign-ups are done once off, or once an admin chose to keep them open", () => {
    expect(check(freshFacts(), ServerSetupCheckId.Signups).status).toBe(
      ServerSetupStatus.NotSetUp,
    );
    expect(
      check(freshFacts({ areSignupsClosed: true }), ServerSetupCheckId.Signups)
        .status,
    ).toBe(ServerSetupStatus.Done);

    const keptOpen: ServerSetupCheckResult = check(
      freshFacts({
        choices: chose(
          ServerSetupCheckId.Signups,
          ServerSetupChoiceKind.Skipped,
        ),
      }),
      ServerSetupCheckId.Signups,
    );

    expect(keptOpen.status).toBe(ServerSetupStatus.Skipped);
    expect(keptOpen.isFinished).toBe(true);
    expect(keptOpen.choice?.byUserId).toBe("user-1");
    // Still undoable.
    expect(keptOpen.canChoose).toBe(ServerSetupChoiceKind.Skipped);
  });

  test("once sign-ups are off, the old choice is neither shown nor offered", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        areSignupsClosed: true,
        choices: chose(
          ServerSetupCheckId.Signups,
          ServerSetupChoiceKind.Skipped,
        ),
      }),
      ServerSetupCheckId.Signups,
    );

    expect(result.status).toBe(ServerSetupStatus.Done);
    expect(result.choice).toBeNull();
    expect(result.canChoose).toBeNull();
  });
});

describe("SMS and calls", () => {
  test("nothing set up is open, with the choice of email and push only", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts(),
      ServerSetupCheckId.SmsAndCalls,
    );

    expect(result.status).toBe(ServerSetupStatus.NotSetUp);
    expect(result.canChoose).toBe(ServerSetupChoiceKind.Skipped);
    expect(result.tests).toEqual([]);
  });

  test("email and push only, chosen, is done while nothing is set up", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        choices: chose(
          ServerSetupCheckId.SmsAndCalls,
          ServerSetupChoiceKind.Skipped,
        ),
      }),
      ServerSetupCheckId.SmsAndCalls,
    );

    expect(result.status).toBe(ServerSetupStatus.Skipped);
    expect(result.isFinished).toBe(true);
    expect(result.choice?.kind).toBe(ServerSetupChoiceKind.Skipped);
  });

  test("once Twilio is set up, the real state decides, whatever was chosen", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        sms: channel(ServerSendingChannel.SMS, ServerSendingState.Untested),
        call: channel(ServerSendingChannel.Call, ServerSendingState.Untested),
        choices: chose(
          ServerSetupCheckId.SmsAndCalls,
          ServerSetupChoiceKind.Skipped,
        ),
      }),
      ServerSetupCheckId.SmsAndCalls,
    );

    expect(result.status).toBe(ServerSetupStatus.Untested);
    expect(result.isFinished).toBe(false);
    expect(result.choice).toBeNull();
    // A choice that would change nothing now is not offered.
    expect(result.canChoose).toBeNull();
    expect(result.tests).toEqual([
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
    ]);
  });

  test("done only once every channel that is set up has worked", () => {
    expect(
      check(
        freshFacts({
          sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
          call: channel(ServerSendingChannel.Call, ServerSendingState.Untested),
        }),
        ServerSetupCheckId.SmsAndCalls,
      ).status,
    ).toBe(ServerSetupStatus.Untested);

    expect(
      check(
        freshFacts({
          sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
          call: channel(ServerSendingChannel.Call, ServerSendingState.Working),
        }),
        ServerSetupCheckId.SmsAndCalls,
      ).status,
    ).toBe(ServerSetupStatus.Done);
  });

  test("an account used for SMS only needs no calls: its SMS working is done, and only SMS is tested", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
        call: channel(ServerSendingChannel.Call, ServerSendingState.NotSetUp),
      }),
      ServerSetupCheckId.SmsAndCalls,
    );

    expect(result.status).toBe(ServerSetupStatus.Done);
    expect(result.tests).toEqual([ServerSendingChannel.SMS]);
  });

  test("failing wins, with what refused it and why", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
        call: channel(ServerSendingChannel.Call, ServerSendingState.Failing, {
          lastFailure: "The number is not verified.",
        }),
        callSentThrough: "sms-gateway.example.com",
      }),
      ServerSetupCheckId.SmsAndCalls,
    );

    expect(result.status).toBe(ServerSetupStatus.Failing);
    expect(result.reason).toBe("The number is not verified.");
    expect(result.sentThrough).toBe("sms-gateway.example.com");
    expect(result.time).toBe(EARLIER);
  });

  test("names what took each channel", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
        call: channel(ServerSendingChannel.Call, ServerSendingState.Working),
        smsSentThrough: "Twilio",
        callSentThrough: "Twilio",
      }),
      ServerSetupCheckId.SmsAndCalls,
    );

    expect(
      result.channels.map(
        (status: ServerChannelStatus & { sentThrough: string | null }) => {
          return [status.channel, status.sentThrough, status.lastWorkedAt];
        },
      ),
    ).toEqual([
      [ServerSendingChannel.SMS, "Twilio", EARLIER],
      [ServerSendingChannel.Call, "Twilio", EARLIER],
    ]);
  });

  /*
   * GLOBAL_TWILIO_CALL_VOICE naming a voice OneUptime does not offer
   * (#11064): calls still go out, in the account's default voice, so SMS
   * and calls stand where they stood, and the problem is said beside them,
   * whatever that is.
   */
  describe("a call voice the environment variable names wrongly", () => {
    const PROBLEM: string =
      'GLOBAL_TWILIO_CALL_VOICE: "alice" is not a voice OneUptime offers, so calls speak with your Twilio account\'s default voice.';

    test.each([
      ["nothing set up", {}, ServerSetupStatus.NotSetUp],
      [
        "email and push only, chosen",
        {
          choices: chose(
            ServerSetupCheckId.SmsAndCalls,
            ServerSetupChoiceKind.Skipped,
          ),
        },
        ServerSetupStatus.Skipped,
      ],
      [
        "untested",
        {
          sms: channel(ServerSendingChannel.SMS, ServerSendingState.Untested),
          call: channel(ServerSendingChannel.Call, ServerSendingState.Untested),
        },
        ServerSetupStatus.Untested,
      ],
      [
        "failing",
        {
          sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
          call: channel(ServerSendingChannel.Call, ServerSendingState.Failing),
        },
        ServerSetupStatus.Failing,
      ],
      [
        "working",
        {
          sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
          call: channel(ServerSendingChannel.Call, ServerSendingState.Working),
        },
        ServerSetupStatus.Done,
      ],
    ] as Array<[string, Partial<ServerSetupFacts>, ServerSetupStatus]>)(
      "%s: stands as it does, and says the problem",
      (
        _label: string,
        overrides: Partial<ServerSetupFacts>,
        status: ServerSetupStatus,
      ) => {
        const without: ServerSetupCheckResult = check(
          freshFacts(overrides),
          ServerSetupCheckId.SmsAndCalls,
        );
        const withProblem: ServerSetupCheckResult = check(
          freshFacts({ ...overrides, callVoiceProblem: PROBLEM }),
          ServerSetupCheckId.SmsAndCalls,
        );

        expect(withProblem.status).toBe(status);
        expect(withProblem.notes).toEqual([PROBLEM]);
        // Everything else as it was without it.
        expect({ ...withProblem, notes: undefined }).toEqual({
          ...without,
          notes: undefined,
        });
        expect(without.notes).toBeUndefined();
      },
    );

    test("no problem, or an older server that says nothing of one: no notes at all", () => {
      for (const callVoiceProblem of [null, undefined, ""]) {
        const result: ServerSetupCheckResult = check(
          freshFacts({ callVoiceProblem: callVoiceProblem }),
          ServerSetupCheckId.SmsAndCalls,
        );

        expect(Object.keys(result)).not.toContain("notes");
      }
    });

    test("said beside SMS and calls only", () => {
      for (const result of ServerSetupChecklistUtil.evaluate(
        freshFacts({ callVoiceProblem: PROBLEM }),
        NOW,
      )) {
        if (result.id !== ServerSetupCheckId.SmsAndCalls) {
          expect(result.notes).toBeUndefined();
        }
      }
    });
  });

  /*
   * #11462: a GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE that is neither
   * true nor false keeps every project on the server's voice: calls still
   * go out, so SMS and calls stand as they do, and it is said beside them,
   * after the voice's problem when both are wrong.
   */
  describe("a GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE that does not read", () => {
    const VOICE_PROBLEM: string =
      'GLOBAL_TWILIO_CALL_VOICE: "Polly.Joanna" is not a voice OneUptime offers.';
    const SWITCH_PROBLEM: string =
      'GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE: "yes" is neither true nor false, so projects speak with the server\'s voice until it is fixed. Set it to true or false, or leave it empty to set Let projects choose their call voice in the Admin Dashboard.';

    test.each([
      ["not set up", {}, ServerSetupStatus.NotSetUp],
      [
        "working",
        {
          sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
          call: channel(ServerSendingChannel.Call, ServerSendingState.Working),
        },
        ServerSetupStatus.Done,
      ],
      [
        "failing",
        {
          sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
          call: channel(ServerSendingChannel.Call, ServerSendingState.Failing),
        },
        ServerSetupStatus.Failing,
      ],
    ] as Array<[string, Partial<ServerSetupFacts>, ServerSetupStatus]>)(
      "%s: stands as it does, and says the problem",
      (
        _label: string,
        overrides: Partial<ServerSetupFacts>,
        status: ServerSetupStatus,
      ) => {
        const without: ServerSetupCheckResult = check(
          freshFacts(overrides),
          ServerSetupCheckId.SmsAndCalls,
        );
        const withProblem: ServerSetupCheckResult = check(
          freshFacts({
            ...overrides,
            projectCallVoicesProblem: SWITCH_PROBLEM,
          }),
          ServerSetupCheckId.SmsAndCalls,
        );

        expect(withProblem.status).toBe(status);
        expect(withProblem.notes).toEqual([SWITCH_PROBLEM]);
        expect({ ...withProblem, notes: undefined }).toEqual({
          ...without,
          notes: undefined,
        });
      },
    );

    test("beside the voice's problem: both said, the voice's first", () => {
      expect(
        check(
          freshFacts({
            callVoiceProblem: VOICE_PROBLEM,
            projectCallVoicesProblem: SWITCH_PROBLEM,
          }),
          ServerSetupCheckId.SmsAndCalls,
        ).notes,
      ).toEqual([VOICE_PROBLEM, SWITCH_PROBLEM]);
    });

    test("no problem, or an older server that says nothing of one: no notes at all", () => {
      for (const projectCallVoicesProblem of [null, undefined, ""]) {
        const result: ServerSetupCheckResult = check(
          freshFacts({ projectCallVoicesProblem: projectCallVoicesProblem }),
          ServerSetupCheckId.SmsAndCalls,
        );

        expect(Object.keys(result)).not.toContain("notes");
      }
    });

    test("said beside SMS and calls only", () => {
      for (const result of ServerSetupChecklistUtil.evaluate(
        freshFacts({ projectCallVoicesProblem: SWITCH_PROBLEM }),
        NOW,
      )) {
        if (result.id !== ServerSetupCheckId.SmsAndCalls) {
          expect(result.notes).toBeUndefined();
        }
      }
    });
  });
});

describe("probes, backups and update checks", () => {
  test("probes: done once a global probe reports; none reporting, or none at all, is open", () => {
    expect(
      check(
        freshFacts({ globalProbes: { total: 2, reporting: 1 } }),
        ServerSetupCheckId.Probes,
      ).status,
    ).toBe(ServerSetupStatus.Done);
    expect(
      check(
        freshFacts({ globalProbes: { total: 2, reporting: 0 } }),
        ServerSetupCheckId.Probes,
      ).status,
    ).toBe(ServerSetupStatus.NotSetUp);
    expect(
      check(freshFacts({ globalProbes: null }), ServerSetupCheckId.Probes)
        .status,
    ).toBe(ServerSetupStatus.NotSetUp);
    expect(
      check(
        freshFacts({
          globalProbes: null,
          choices: chose(
            ServerSetupCheckId.Probes,
            ServerSetupChoiceKind.Skipped,
          ),
        }),
        ServerSetupCheckId.Probes,
      ).status,
    ).toBe(ServerSetupStatus.Skipped);
  });

  test("backups: a backup the server made says more than a confirmation", () => {
    const confirmed: ServerSetupChoices = chose(
      ServerSetupCheckId.Backups,
      ServerSetupChoiceKind.Confirmed,
    );

    expect(check(freshFacts(), ServerSetupCheckId.Backups).status).toBe(
      ServerSetupStatus.NotSetUp,
    );
    expect(
      check(freshFacts({ choices: confirmed }), ServerSetupCheckId.Backups)
        .status,
    ).toBe(ServerSetupStatus.Confirmed);

    const made: ServerSetupCheckResult = check(
      freshFacts({
        choices: confirmed,
        lastBackup: { succeeded: true, finishedAt: EARLIER, error: null },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(made.status).toBe(ServerSetupStatus.Done);
    expect(made.time).toBe(EARLIER);
    expect(made.choice).toBeNull();

    const failed: ServerSetupCheckResult = check(
      freshFacts({
        choices: confirmed,
        lastBackup: {
          succeeded: false,
          finishedAt: EARLIER,
          error: "The bucket refused the upload.",
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(failed.status).toBe(ServerSetupStatus.Failing);
    expect(failed.reason).toBe("The bucket refused the upload.");
    expect(failed.isFinished).toBe(false);
    // A confirmation would not undo a backup that failed: not offered.
    expect(failed.canChoose).toBeNull();
  });

  test("backups say whether scheduled backups can be set up here", () => {
    expect(
      check(
        freshFacts({ hasScheduledBackups: true }),
        ServerSetupCheckId.Backups,
      ).hasScheduledBackups,
    ).toBe(true);
    expect(
      check(freshFacts(), ServerSetupCheckId.Backups).hasScheduledBackups,
    ).toBe(false);
  });

  test("backups can only be confirmed, never skipped", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        choices: {
          choices: {
            [ServerSetupCheckId.Backups]: {
              kind: ServerSetupChoiceKind.Skipped,
              at: EARLIER,
              byUserId: null,
            },
          },
          hiddenBy: {},
        },
      }),
      ServerSetupCheckId.Backups,
    );

    // A skip stored by hand counts for nothing: it reads as confirmed only if confirmed.
    expect(result.canChoose).toBe(ServerSetupChoiceKind.Confirmed);
  });

  test("update checks: on is done, off or failing is open, and either can be marked not needed", () => {
    expect(
      check(
        freshFacts({
          updateChecks: {
            isDisabled: false,
            lastCheckedAt: EARLIER,
            lastFailure: null,
          },
        }),
        ServerSetupCheckId.UpdateChecks,
      ).time,
    ).toBe(EARLIER);

    expect(
      check(
        freshFacts({
          updateChecks: {
            isDisabled: true,
            lastCheckedAt: EARLIER,
            lastFailure: null,
          },
        }),
        ServerSetupCheckId.UpdateChecks,
      ).status,
    ).toBe(ServerSetupStatus.NotSetUp);

    const failing: ServerSetupCheckResult = check(
      freshFacts({
        updateChecks: {
          isDisabled: false,
          lastCheckedAt: EARLIER,
          lastFailure: "unreachable",
        },
      }),
      ServerSetupCheckId.UpdateChecks,
    );

    expect(failing.status).toBe(ServerSetupStatus.Failing);
    expect(failing.reason).toBe("unreachable");

    expect(
      check(
        freshFacts({
          updateChecks: {
            isDisabled: true,
            lastCheckedAt: null,
            lastFailure: null,
          },
          choices: chose(
            ServerSetupCheckId.UpdateChecks,
            ServerSetupChoiceKind.Skipped,
          ),
        }),
        ServerSetupCheckId.UpdateChecks,
      ).status,
    ).toBe(ServerSetupStatus.Skipped);
  });
});

describe("optional checks", () => {
  test("browser push, an LLM provider and single sign-on: done from what the server has, never skipped", () => {
    for (const [id, field] of [
      [ServerSetupCheckId.BrowserPush, "isBrowserPushSetUp"],
      [ServerSetupCheckId.AiProvider, "hasAiProvider"],
      [ServerSetupCheckId.SingleSignOn, "hasSingleSignOn"],
    ] as Array<[ServerSetupCheckId, keyof ServerSetupFacts]>) {
      expect(check(freshFacts(), id).status).toBe(ServerSetupStatus.NotSetUp);
      expect(check(freshFacts({ [field]: true }), id).status).toBe(
        ServerSetupStatus.Done,
      );
      expect(check(freshFacts(), id).canChoose).toBeNull();
      expect(check(freshFacts(), id).tier).toBe(ServerSetupCheckTier.Optional);
    }
  });

  test("never counted by the card", () => {
    const answer: ServerSetupChecklistAnswer =
      ServerSetupChecklistUtil.getAnswer({
        facts: {
          ...finishedFacts(),
          isBrowserPushSetUp: false,
          hasAiProvider: false,
          hasSingleSignOn: false,
        },
        readerUserId: null,
      });

    expect(answer.openRequired).toEqual([]);
  });
});

describe("what is finished", () => {
  test("done, skipped and confirmed; nothing else", () => {
    expect([...FINISHED_SERVER_SETUP_STATUSES].sort()).toEqual(
      [
        ServerSetupStatus.Done,
        ServerSetupStatus.Skipped,
        ServerSetupStatus.Confirmed,
      ].sort(),
    );

    for (const status of Object.values(ServerSetupStatus)) {
      expect(ServerSetupChecklistUtil.isFinished(status)).toBe(
        FINISHED_SERVER_SETUP_STATUSES.includes(status),
      );
    }
  });
});

describe("choices", () => {
  test("a choice is kept with who made it and when, and undone with null", () => {
    const made: ServerSetupChoices = ServerSetupChecklistUtil.withChoice({
      choices: { choices: {}, hiddenBy: {} },
      check: ServerSetupCheckId.SmsAndCalls,
      kind: ServerSetupChoiceKind.Skipped,
      byUserId: "user-1",
      now: NOW,
    });

    expect(made.choices[ServerSetupCheckId.SmsAndCalls]).toEqual({
      kind: ServerSetupChoiceKind.Skipped,
      at: NOW.toISOString(),
      byUserId: "user-1",
    });

    const undone: ServerSetupChoices = ServerSetupChecklistUtil.withChoice({
      choices: made,
      check: ServerSetupCheckId.SmsAndCalls,
      kind: null,
      byUserId: "user-1",
      now: NOW,
    });

    expect(undone.choices[ServerSetupCheckId.SmsAndCalls]).toBeUndefined();
    // The one it was made on is left as it was.
    expect(made.choices[ServerSetupCheckId.SmsAndCalls]).toBeDefined();
  });

  test("a choice a check does not allow is refused", () => {
    for (const definition of SERVER_SETUP_CHECKS) {
      for (const kind of Object.values(ServerSetupChoiceKind)) {
        const make: () => ServerSetupChoices = () => {
          return ServerSetupChecklistUtil.withChoice({
            choices: { choices: {}, hiddenBy: {} },
            check: definition.id,
            kind: kind,
            byUserId: null,
            now: NOW,
          });
        };

        if (definition.choice === kind) {
          expect(make).not.toThrow();
        } else {
          expect(make).toThrow();
        }
      }
    }
  });

  test("what is read back is held to the catalogue: unknown checks, wrong kinds and bad dates are left out", () => {
    const read: ServerSetupChoices = ServerSetupChecklistUtil.readChoices({
      choices: {
        [ServerSetupCheckId.SmsAndCalls]: {
          kind: "skipped",
          at: EARLIER,
          byUserId: "user-1",
        },
        [ServerSetupCheckId.Email]: { kind: "skipped", at: EARLIER },
        [ServerSetupCheckId.Backups]: { kind: "skipped", at: EARLIER },
        [ServerSetupCheckId.Probes]: { kind: "skipped", at: "not a date" },
        "something-else": { kind: "skipped", at: EARLIER },
        [ServerSetupCheckId.UpdateChecks]: "skipped",
      },
      hiddenBy: {
        "user-1": { at: EARLIER, openRequired: ["email", "nope", 3] },
        "user-2": { at: "never" },
        "user-3": "yes",
      },
    });

    expect(read).toEqual({
      choices: {
        [ServerSetupCheckId.SmsAndCalls]: {
          kind: ServerSetupChoiceKind.Skipped,
          at: EARLIER,
          byUserId: "user-1",
        },
      },
      hiddenBy: {
        "user-1": { at: EARLIER, openRequired: [ServerSetupCheckId.Email] },
      },
    });

    for (const nothing of [null, undefined, "x", 3, [], { choices: [] }]) {
      expect(ServerSetupChecklistUtil.readChoices(nothing)).toEqual({
        choices: {},
        hiddenBy: {},
      });
    }
  });
});

describe("Hide: per admin, until something new opens", () => {
  const OPEN: Array<ServerSetupCheckId> = [
    ServerSetupCheckId.Email,
    ServerSetupCheckId.Https,
  ];

  test("hidden for the admin who hid it, and nobody else", () => {
    const hidden: ServerSetupChoices = ServerSetupChecklistUtil.withHidden({
      choices: { choices: {}, hiddenBy: {} },
      userId: "ada",
      openRequired: OPEN,
      now: NOW,
    });

    expect(hidden.hiddenBy["ada"]).toEqual({
      at: NOW.toISOString(),
      openRequired: OPEN,
    });
    expect(
      ServerSetupChecklistUtil.isHiddenFor({
        choices: hidden,
        userId: "ada",
        openRequired: OPEN,
      }),
    ).toBe(true);
    expect(
      ServerSetupChecklistUtil.isHiddenFor({
        choices: hidden,
        userId: "grace",
        openRequired: OPEN,
      }),
    ).toBe(false);
    expect(
      ServerSetupChecklistUtil.isHiddenFor({
        choices: hidden,
        userId: null,
        openRequired: OPEN,
      }),
    ).toBe(false);
  });

  test("stays hidden as checks get done, and comes back when one opens that was not open", () => {
    const hidden: ServerSetupChoices = ServerSetupChecklistUtil.withHidden({
      choices: { choices: {}, hiddenBy: {} },
      userId: "ada",
      openRequired: OPEN,
      now: NOW,
    });

    expect(
      ServerSetupChecklistUtil.isHiddenFor({
        choices: hidden,
        userId: "ada",
        openRequired: [ServerSetupCheckId.Https],
      }),
    ).toBe(true);
    expect(
      ServerSetupChecklistUtil.isHiddenFor({
        choices: hidden,
        userId: "ada",
        openRequired: [ServerSetupCheckId.Https, ServerSetupCheckId.Signups],
      }),
    ).toBe(false);
  });

  test("the answer says it for the reader", () => {
    const facts: ServerSetupFacts = freshFacts({
      choices: {
        choices: {},
        hiddenBy: {
          ada: {
            at: EARLIER,
            openRequired: [
              ServerSetupCheckId.Email,
              ServerSetupCheckId.Https,
              ServerSetupCheckId.Signups,
            ],
          },
        },
      },
    });

    expect(
      ServerSetupChecklistUtil.getAnswer({ facts, readerUserId: "ada" })
        .isHiddenForReader,
    ).toBe(true);
    expect(
      ServerSetupChecklistUtil.getAnswer({ facts, readerUserId: "grace" })
        .isHiddenForReader,
    ).toBe(false);
  });
});

describe("the answer, read in a browser", () => {
  test("reads back what the server sent, whole", () => {
    const sent: ServerSetupChecklistAnswer = ServerSetupChecklistUtil.getAnswer(
      {
        facts: freshFacts({
          email: channel(
            ServerSendingChannel.Email,
            ServerSendingState.Failing,
          ),
          emailSentThrough: "smtp.example.com",
          sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
          choices: chose(
            ServerSetupCheckId.Backups,
            ServerSetupChoiceKind.Confirmed,
          ),
          hasScheduledBackups: true,
        }),
        readerUserId: null,
      },
    );

    const named: ServerSetupChecklistAnswer = JSON.parse(JSON.stringify(sent));
    named.checks.find((result: ServerSetupCheckResult) => {
      return result.id === ServerSetupCheckId.Backups;
    })!.choice!.byName = "Ada Lovelace";

    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(JSON.parse(JSON.stringify(named)));

    expect(read).toEqual(named);
  });

  test("anything that is not an answer reads as none; a row that is not a check is left out", () => {
    for (const nothing of [null, "x", 3, {}, { checks: "x" }]) {
      expect(ServerSetupChecklistUtil.parseAnswer(nothing)).toBeNull();
    }

    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer({
        checks: [
          { id: "email", status: "done" },
          { id: "nope", status: "done" },
          { id: "https", status: "maybe" },
          "x",
        ],
        isHiddenForReader: "yes",
      });

    expect(
      read?.checks.map((result: ServerSetupCheckResult) => {
        return result.id;
      }),
    ).toEqual([ServerSetupCheckId.Email]);
    expect(read?.isHiddenForReader).toBe(false);
  });

  test("a forged choice, test or open count is held to the catalogue", () => {
    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer({
        checks: [
          {
            id: "email",
            status: "not-set-up",
            canChoose: "skipped",
            choice: { kind: "skipped", at: EARLIER },
            tests: ["sms", "email", "push"],
          },
          { id: "https", status: "done" },
        ],
        openRequired: ["https", "signups"],
      });

    const email: ServerSetupCheckResult = read!.checks[0]!;

    expect(email.canChoose).toBeNull();
    expect(email.choice).toBeNull();
    expect(email.tests).toEqual([ServerSendingChannel.Email]);
    // What is open is worked out from the rows, not taken on trust.
    expect(read!.openRequired).toEqual([ServerSetupCheckId.Email]);
  });
});

/*
 * #9217: the addresses refused while email works ride on the email check,
 * so Settings > Emails lists them beside the test - and the check stays
 * done, never failing, for them.
 */
describe("addresses refused while email works", () => {
  test("ride on the email check, which stays done, and are read back in a browser", () => {
    const refusal: {
      recipient: string;
      reason: string;
      at: string;
    } = {
      recipient: "new.user@example.com",
      reason:
        "554 Message rejected: Email address is not verified. The following identities failed the check in region US-EAST-1: new.user@example.com",
      at: EARLIER,
    };

    const sent: ServerSetupChecklistAnswer = ServerSetupChecklistUtil.getAnswer(
      {
        facts: freshFacts({
          email: {
            ...channel(ServerSendingChannel.Email, ServerSendingState.Working),
            recipientRefusals: [refusal],
          },
          emailSentThrough: "smtp.example.com",
        }),
        readerUserId: "ada",
      },
    );

    const email: ServerSetupCheckResult | null =
      ServerSetupChecklistUtil.getCheck(sent, ServerSetupCheckId.Email);

    expect(email?.status).toBe(ServerSetupStatus.Done);
    expect(email?.channels[0]?.recipientRefusals).toEqual([refusal]);
    expect(email?.channels[0]?.sentThrough).toBe("smtp.example.com");

    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(JSON.parse(JSON.stringify(sent)));

    expect(
      ServerSetupChecklistUtil.getCheck(read!, ServerSetupCheckId.Email)
        ?.channels[0]?.recipientRefusals,
    ).toEqual([refusal]);
  });
});

/*
 * #7073: the HTTPS item opens the Self-Hosting Guide's HTTPS step, which
 * has the Docker Compose and the Kubernetes steps as tabs - not the Docker
 * Compose guide's detail page, which has only the first.
 */
describe("the HTTPS item's guide", () => {
  test("is the Self-Hosting Guide's HTTPS step, with both installs' tabs", () => {
    expect(SERVER_SETUP_GUIDES.https).toBe(
      "/docs/installation/self-hosting-guide#turn-on-https",
    );
    expect(
      ServerSetupChecklistUtil.getDefinition(ServerSetupCheckId.Https)
        .guidePath,
    ).toBe(SERVER_SETUP_GUIDES.https);

    const guide: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../App/FeatureSet/Docs/Content/en/installation/self-hosting-guide.md",
      ),
      "utf8",
    );
    const step: string = guide
      .split("\n## Turn on HTTPS\n")[1]!
      .split("\n## ")[0]!;

    expect(step).toContain("@tab Docker Compose");
    expect(step).toContain("@tab Kubernetes");
  });
});

/*
 * #9378: How to back up opens steps the install can run. npm run backup is
 * the Docker Compose server's; a Kubernetes install backs its volumes up
 * as the Helm chart's production checklist says, on the server's own
 * Kubernetes and Helm page (#9438). While the server cannot tell which it
 * is, both - never a guess.
 */
describe("how to back up, by how the server was installed", () => {
  test("Docker Compose: npm run backup's steps; Kubernetes: the server's own Kubernetes page; unknown: both", () => {
    expect(getServerSetupBackupGuides(ServerInstallKind.DockerCompose)).toEqual(
      [
        {
          installKind: ServerInstallKind.DockerCompose,
          path: "/docs/installation/docker-compose#back-up-and-restore",
        },
      ],
    );
    expect(getServerSetupBackupGuides(ServerInstallKind.Kubernetes)).toEqual([
      {
        installKind: ServerInstallKind.Kubernetes,
        path: "/docs/installation/kubernetes#back-up-your-data",
      },
    ]);

    for (const unknown of [ServerInstallKind.Unknown, null, undefined]) {
      expect(
        getServerSetupBackupGuides(unknown).map(
          (guide: { installKind: ServerInstallKind }) => {
            return guide.installKind;
          },
        ),
      ).toEqual([
        ServerInstallKind.DockerCompose,
        ServerInstallKind.Kubernetes,
      ]);
    }
  });

  /*
   * #12839: the standalone quickstart has no npm run backup, and its keys
   * are in its Docker volumes: its admin is sent to the quickstart's own
   * steps, which back up the volumes with the database.
   */
  test("the standalone quickstart: the quickstart's own steps, which carry its keys", () => {
    expect(
      getServerSetupBackupGuides(ServerInstallKind.DockerComposeQuickstart),
    ).toEqual([
      {
        installKind: ServerInstallKind.DockerComposeQuickstart,
        path: "/docs/installation/docker-compose#back-up-the-quickstart",
      },
    ]);

    const guide: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
      ),
      "utf8",
    );
    const steps: string = guide
      .split("\n### Back up the quickstart\n")[1]!
      .split("\n### ")[0]!;

    expect(steps).toContain("compose.quickstart.yml");
    expect(steps).toContain("ENCRYPTION_SECRET");
    expect(steps).toContain("oneuptime-secrets");
    expect(steps).not.toContain("npm run backup");
  });

  test("the chart's checklist says how a Kubernetes install backs up, and never asks for npm run backup", () => {
    const checklist: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../../HelmChart/Public/oneuptime/docs/production-checklist.md",
      ),
      "utf8",
    );
    const section: string = checklist
      .split("\n### Back up your data\n")[1]!
      .split("\n### ")[0]!;

    expect(section).toContain("persistent volumes");
    expect(section).not.toContain("npm run backup");
  });

  /*
   * #9438: the page Server Setup opens on Kubernetes is the server's own,
   * and its Back up your data says what the chart's production checklist
   * says: the Enterprise Edition's scheduled backups, the cloud's backups
   * of the persistent volumes, CloudNativePG's volume snapshots, and the
   * keys kept with them - with values the chart's values.yaml has.
   */
  test("the server's own Kubernetes page backs up as the chart's checklist says, with the chart's own values", () => {
    const repository: string = path.join(__dirname, "../../../../..");
    const page: string = fs.readFileSync(
      path.join(
        repository,
        "packages/App/FeatureSet/Docs/Content/en/installation/kubernetes.md",
      ),
      "utf8",
    );
    const checklist: string = fs.readFileSync(
      path.join(
        repository,
        "HelmChart/Public/oneuptime/docs/production-checklist.md",
      ),
      "utf8",
    );
    const values: string = fs.readFileSync(
      path.join(repository, "HelmChart/Public/oneuptime/values.yaml"),
      "utf8",
    );

    const section: string = page
      .split("\n## Back up your data\n")[1]!
      .split("\n## ")[0]!;
    const chartSection: string = checklist
      .split("\n### Back up your data\n")[1]!
      .split("\n### ")[0]!;

    // What both say.
    for (const fact of [
      "persistent volumes",
      "CloudNativePG",
      "/installation/backups",
    ]) {
      expect({ fact, onPage: section.includes(fact) }).toEqual({
        fact,
        onPage: true,
      });
      expect({ fact, inChart: chartSection.includes(fact) }).toEqual({
        fact,
        inChart: true,
      });
    }

    expect(section).not.toContain("npm run backup");

    // The keys a backup cannot be read without, which the chart's checklist keeps with it.
    expect(chartSection).toContain("encryptionSecret");
    expect(page).toContain("## Keep your keys");
    expect(page).toContain("encryptionSecret: <random string>");

    // Every value the page sets is one the chart takes.
    expect(values).toMatch(/^oneuptimeSecret:/m);
    expect(values).toMatch(/^encryptionSecret:/m);
    expect(values).toMatch(
      /^postgresOperator:\n {2}cnpg:\n(?:.*\n)*? {4}backup:\n {6}enabled: false\n(?:.*\n)*? {6}schedule: "0 0 3 \* \* \*"/m,
    );
    expect(section).toContain('schedule: "0 0 3 * * *"');
  });

  test("the Backups check carries how the server was installed, and a browser reads it back", () => {
    for (const installKind of Object.values(ServerInstallKind)) {
      const backups: ServerSetupCheckResult = check(
        freshFacts({ installKind: installKind }),
        ServerSetupCheckId.Backups,
      );

      expect(backups.installKind).toBe(installKind);

      const read: ServerSetupChecklistAnswer | null =
        ServerSetupChecklistUtil.parseAnswer(
          JSON.parse(
            JSON.stringify({ checks: [backups], isHiddenForReader: false }),
          ),
        );

      expect(read!.checks[0]!.installKind).toBe(installKind);
    }

    // A server that does not say (an older one), or says something else: unknown.
    expect(check(freshFacts(), ServerSetupCheckId.Backups).installKind).toBe(
      ServerInstallKind.Unknown,
    );

    for (const sent of [undefined, "helm", 3]) {
      expect(
        ServerSetupChecklistUtil.parseAnswer({
          checks: [{ id: "backups", status: "not-set-up", installKind: sent }],
        })!.checks[0]!.installKind,
      ).toBe(ServerInstallKind.Unknown);
    }
  });
});

/*
 * #7026: npm run backup tells the server it ran, so on the Community
 * Edition the Backups item is measured, as the Enterprise Edition's
 * scheduled backups are: done while the last run is less than a week old,
 * out of date after, failing when pg_dump did not finish.
 */
describe("backups npm run backup made", () => {
  test("a run that succeeded is done, says what made it, and is no choice", () => {
    const backups: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: true,
          sizeInBytes: 2048,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(backups.status).toBe(ServerSetupStatus.Done);
    expect(backups.isFinished).toBe(true);
    expect(backups.time).toBe(daysBeforeNow(1));
    expect(backups.backupMadeBy).toBe(ServerSetupBackupMadeBy.Script);
    expect(backups.canChoose).toBeNull();
    expect(ServerSetupChecklistUtil.getStatusWords(backups)).toBe(
      SERVER_SETUP_BACKUP_SCRIPT_WORDS.done,
    );
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.done).toBe(
      "Backed up with npm run backup.",
    );
  });

  test("more than a week old is out of date: open, not failing, and the admin may still say it is backed up", () => {
    const justInside: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(SERVER_SETUP_BACKUP_STALE_AFTER_DAYS - 0.01),
          succeeded: true,
          sizeInBytes: 2048,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(justInside.status).toBe(ServerSetupStatus.Done);

    const stale: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(SERVER_SETUP_BACKUP_STALE_AFTER_DAYS + 0.01),
          succeeded: true,
          sizeInBytes: 2048,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(SERVER_SETUP_BACKUP_STALE_AFTER_DAYS).toBe(7);
    expect(stale.status).toBe(ServerSetupStatus.Stale);
    expect(stale.isFinished).toBe(false);
    expect(stale.time).toBe(
      daysBeforeNow(SERVER_SETUP_BACKUP_STALE_AFTER_DAYS + 0.01),
    );
    expect(stale.canChoose).toBe(ServerSetupChoiceKind.Confirmed);
    expect(ServerSetupChecklistUtil.getStatusWords(stale)).toBe(
      "Out of date: the last backup finished on {{time}}, more than a week ago.",
    );
  });

  test("a run whose dump failed is failing, with what to do, and the admin may still say it is backed up", () => {
    const failed: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: false,
          sizeInBytes: null,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(failed.status).toBe(ServerSetupStatus.Failing);
    expect(failed.reason).toBe(SERVER_SETUP_BACKUP_SCRIPT_WORDS.failed);
    expect(failed.canChoose).toBe(ServerSetupChoiceKind.Confirmed);
    expect(ServerSetupChecklistUtil.getStatusWords(failed)).toBe(
      "Failing: the last backup failed on {{time}}.",
    );
  });

  /*
   * #12910: a run asked to back up ClickHouse said pg_dump's outcome alone,
   * so a ClickHouse backup that failed every night read "Backed up with npm
   * run backup.". PostgreSQL backed up and ClickHouse failed is failing,
   * and says which part failed.
   */
  test("a run that backed up PostgreSQL but failed its ClickHouse part is failing, and says which part failed", () => {
    const failed: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: true,
          sizeInBytes: 2048,
          clickhouse: BackupScriptClickhouseOutcome.Failed,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(failed.status).toBe(ServerSetupStatus.Failing);
    expect(failed.isFinished).toBe(false);
    expect(failed.backupMadeBy).toBe(ServerSetupBackupMadeBy.Script);
    expect(failed.reason).toBe(
      SERVER_SETUP_BACKUP_SCRIPT_WORDS.clickhouseFailed,
    );
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.clickhouseFailed).toBe(
      "PostgreSQL was backed up, but the ClickHouse backup failed. Run npm run backup on the server to see why.",
    );
    // As a failed dump: the admin may still say the server is backed up.
    expect(failed.canChoose).toBe(ServerSetupChoiceKind.Confirmed);
    expect(ServerSetupChecklistUtil.getStatusWords(failed)).toBe(
      "Failing: the last backup failed on {{time}}.",
    );

    // Out of date as well: the failure is what it says.
    expect(
      check(
        freshFacts({
          lastScriptBackup: {
            at: daysBeforeNow(SERVER_SETUP_BACKUP_STALE_AFTER_DAYS + 1),
            succeeded: true,
            sizeInBytes: 2048,
            clickhouse: BackupScriptClickhouseOutcome.Failed,
          },
        }),
        ServerSetupCheckId.Backups,
      ).status,
    ).toBe(ServerSetupStatus.Failing);
  });

  /*
   * #12897: backup.sh refuses a dump the disk has no room for, so that it
   * never fills the disk the database lives on. That run failed, and says
   * why: for lack of disk space, and what to do about it.
   */
  test("a run refused for lack of disk space is failing, and says so in its status and its reason", () => {
    const refused: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: false,
          sizeInBytes: null,
          clickhouse: BackupScriptClickhouseOutcome.Skipped,
          refused: BackupScriptRefusal.NoRoom,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(refused.status).toBe(ServerSetupStatus.Failing);
    expect(refused.backupMadeBy).toBe(ServerSetupBackupMadeBy.Script);
    expect(refused.backupRefused).toBe(BackupScriptRefusal.NoRoom);
    expect(refused.reason).toBe(SERVER_SETUP_BACKUP_SCRIPT_WORDS.noRoom);
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.noRoom).toBe(
      "There was not enough free disk space for the next backup, so nothing was written. Free some space, or keep fewer days of backups (BACKUP_KEEP_DAYS in config.env). Run npm run backup on the server to see how much it needs.",
    );
    expect(ServerSetupChecklistUtil.getStatusWords(refused)).toBe(
      "Failing: the last backup failed on {{time}} for lack of disk space.",
    );
    expect(refused.canChoose).toBe(ServerSetupChoiceKind.Confirmed);

    // Read back in a browser as the server said it; anything else is left out.
    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(JSON.stringify({ checks: [refused] })),
      );

    expect(read!.checks[0]!.backupRefused).toBe(BackupScriptRefusal.NoRoom);
    expect(ServerSetupChecklistUtil.getStatusWords(read!.checks[0]!)).toBe(
      SERVER_SETUP_BACKUP_SCRIPT_WORDS.failedForRoom,
    );
    expect(
      ServerSetupChecklistUtil.parseAnswer({
        checks: [{ id: "backups", status: "failing", backupRefused: "full" }],
      })!.checks[0]!.backupRefused,
    ).toBeUndefined();
  });

  test("a failed dump that was not refused says the dump failed, as before", () => {
    const failed: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: false,
          sizeInBytes: null,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(failed.reason).toBe(SERVER_SETUP_BACKUP_SCRIPT_WORDS.failed);
    expect(failed.backupRefused).toBeUndefined();
    expect(ServerSetupChecklistUtil.getStatusWords(failed)).toBe(
      "Failing: the last backup failed on {{time}}.",
    );
  });

  test("a failed dump says the dump failed, whatever the ClickHouse part said", () => {
    const failed: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: false,
          sizeInBytes: null,
          clickhouse: BackupScriptClickhouseOutcome.Skipped,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(failed.status).toBe(ServerSetupStatus.Failing);
    expect(failed.reason).toBe(SERVER_SETUP_BACKUP_SCRIPT_WORDS.failed);
  });

  test("a run without ClickHouse, or whose ClickHouse part was backed up, or from a script that never said, is done as before", () => {
    for (const clickhouse of [
      BackupScriptClickhouseOutcome.Ok,
      BackupScriptClickhouseOutcome.Skipped,
      undefined,
    ]) {
      const done: ServerSetupCheckResult = check(
        freshFacts({
          lastScriptBackup: {
            at: daysBeforeNow(1),
            succeeded: true,
            sizeInBytes: 2048,
            clickhouse: clickhouse,
          },
        }),
        ServerSetupCheckId.Backups,
      );

      expect(done.status).toBe(ServerSetupStatus.Done);
      expect(done.reason).toBeNull();
      expect(ServerSetupChecklistUtil.getStatusWords(done)).toBe(
        SERVER_SETUP_BACKUP_SCRIPT_WORDS.done,
      );
    }
  });

  /*
   * #12899: with BACKUP_OFFSITE_DESTINATION set, backup.sh copies each good
   * dump off the server. A backup copied off is told from one on the
   * server only, and a copy that failed is failing - said apart from the
   * backup, which is there.
   */
  test("a backup copied off the server says so; one on the server only says that, and where to copy it", () => {
    const backups: (
      offsite: BackupScriptOffsiteOutcome | undefined,
    ) => ServerSetupCheckResult = (
      offsite: BackupScriptOffsiteOutcome | undefined,
    ): ServerSetupCheckResult => {
      return check(
        freshFacts({
          lastScriptBackup: {
            at: daysBeforeNow(1),
            succeeded: true,
            sizeInBytes: 2048,
            clickhouse: BackupScriptClickhouseOutcome.Skipped,
            offsite: offsite,
          },
        }),
        ServerSetupCheckId.Backups,
      );
    };
    const copied: ServerSetupCheckResult = backups(
      BackupScriptOffsiteOutcome.Ok,
    );
    const hereOnly: ServerSetupCheckResult = backups(
      BackupScriptOffsiteOutcome.Skipped,
    );
    const neverSaid: ServerSetupCheckResult = backups(undefined);

    for (const done of [copied, hereOnly, neverSaid]) {
      expect(done.status).toBe(ServerSetupStatus.Done);
      expect(done.isFinished).toBe(true);
      expect(done.reason).toBeNull();
    }

    expect(copied.backupOffsite).toBe(BackupScriptOffsiteOutcome.Ok);
    expect(ServerSetupChecklistUtil.getStatusWords(copied)).toBe(
      "Backed up with npm run backup, and copied off the server.",
    );
    expect(hereOnly.backupOffsite).toBe(BackupScriptOffsiteOutcome.Skipped);
    expect(ServerSetupChecklistUtil.getStatusWords(hereOnly)).toBe(
      "Backed up with npm run backup, on this server only.",
    );
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.hereOnly).toBe(
      "A backup on the same disk as the database does not survive the loss of that disk. Set BACKUP_OFFSITE_DESTINATION in config.env to copy each backup off the server.",
    );
    // A script from before it copied says nothing of it.
    expect(neverSaid.backupOffsite).toBeUndefined();
    expect(ServerSetupChecklistUtil.getStatusWords(neverSaid)).toBe(
      SERVER_SETUP_BACKUP_SCRIPT_WORDS.done,
    );
  });

  /*
   * #13028: the dump's ClickHouse export goes off the server with it, and a
   * copy of it that failed is a failed copy; a native ClickHouse backup
   * stays where ClickHouse wrote it, which the backup says, done all the same.
   */
  test("a backup copied off the server but for its native ClickHouse backup says so, and is done", () => {
    const result: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: true,
          sizeInBytes: 2048,
          clickhouse: BackupScriptClickhouseOutcome.Ok,
          offsite: BackupScriptOffsiteOutcome.ClickhouseNotCopied,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(result.status).toBe(ServerSetupStatus.Done);
    expect(result.isFinished).toBe(true);
    expect(result.reason).toBeNull();
    expect(result.backupOffsite).toBe(
      BackupScriptOffsiteOutcome.ClickhouseNotCopied,
    );
    expect(ServerSetupChecklistUtil.getStatusWords(result)).toBe(
      "Backed up with npm run backup, and copied off the server, except its ClickHouse part.",
    );
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.clickhouseNotCopied).toBe(
      "ClickHouse's native backup is not copied with it: it stays where CLICKHOUSE_BACKUP_DESTINATION put it, and File(...) is ClickHouse's volume, on this server. To have it off the server too, back ClickHouse up to S3(...), or with --with-clickhouse, whose export is copied with each backup.",
    );

    // A ClickHouse export whose copy failed is a failed copy, said as one.
    const failed: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: true,
          sizeInBytes: 2048,
          clickhouse: BackupScriptClickhouseOutcome.Ok,
          offsite: BackupScriptOffsiteOutcome.Failed,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(failed.status).toBe(ServerSetupStatus.Failing);
    expect(failed.reason).toBe(SERVER_SETUP_BACKUP_SCRIPT_WORDS.copyFailed);
    expect(ServerSetupChecklistUtil.getStatusWords(failed)).toBe(
      SERVER_SETUP_BACKUP_SCRIPT_WORDS.failedCopy,
    );
  });

  test("a copy off the server that failed is failing, says the backup is on the server, and is read back so in a browser", () => {
    const failed: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: true,
          sizeInBytes: 2048,
          clickhouse: BackupScriptClickhouseOutcome.Skipped,
          offsite: BackupScriptOffsiteOutcome.Failed,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(failed.status).toBe(ServerSetupStatus.Failing);
    expect(failed.isFinished).toBe(false);
    expect(failed.time).toBe(daysBeforeNow(1));
    expect(failed.backupOffsite).toBe(BackupScriptOffsiteOutcome.Failed);
    expect(failed.reason).toBe(SERVER_SETUP_BACKUP_SCRIPT_WORDS.copyFailed);
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.copyFailed).toBe(
      "The backup is on this server, but copying it off the server failed. Run npm run backup on the server to see why.",
    );
    // Not "the last backup failed": it did not.
    expect(ServerSetupChecklistUtil.getStatusWords(failed)).toBe(
      "Failing: the last backup, on {{time}}, was not copied off the server.",
    );
    expect(failed.canChoose).toBe(ServerSetupChoiceKind.Confirmed);

    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(JSON.stringify({ checks: [failed] })),
      );

    expect(read!.checks[0]!.backupOffsite).toBe(
      BackupScriptOffsiteOutcome.Failed,
    );
    expect(ServerSetupChecklistUtil.getStatusWords(read!.checks[0]!)).toBe(
      SERVER_SETUP_BACKUP_SCRIPT_WORDS.failedCopy,
    );
    expect(
      ServerSetupChecklistUtil.parseAnswer({
        checks: [{ id: "backups", status: "done", backupOffsite: "true" }],
      })!.checks[0]!.backupOffsite,
    ).toBeUndefined();
  });

  test("a failed ClickHouse part is said first; a failed dump was copied nowhere", () => {
    const both: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: true,
          sizeInBytes: 2048,
          clickhouse: BackupScriptClickhouseOutcome.Failed,
          offsite: BackupScriptOffsiteOutcome.Failed,
        },
      }),
      ServerSetupCheckId.Backups,
    );
    const noDump: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: false,
          sizeInBytes: null,
          offsite: BackupScriptOffsiteOutcome.Skipped,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(both.status).toBe(ServerSetupStatus.Failing);
    expect(both.reason).toBe(SERVER_SETUP_BACKUP_SCRIPT_WORDS.clickhouseFailed);
    expect(ServerSetupChecklistUtil.getStatusWords(both)).toBe(
      "Failing: the last backup failed on {{time}}.",
    );
    expect(noDump.reason).toBe(SERVER_SETUP_BACKUP_SCRIPT_WORDS.failed);
    expect(noDump.backupOffsite).toBeUndefined();
  });

  test("the latest word wins: a confirmation after the run says more than it, and the next run more than the confirmation", () => {
    const ranThenConfirmed: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(30),
          succeeded: false,
          sizeInBytes: null,
        },
        choices: {
          choices: {
            [ServerSetupCheckId.Backups]: {
              kind: ServerSetupChoiceKind.Confirmed,
              at: daysBeforeNow(2),
              byUserId: "ada",
            },
          },
          hiddenBy: {},
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(ranThenConfirmed.status).toBe(ServerSetupStatus.Confirmed);
    expect(ranThenConfirmed.choice?.byUserId).toBe("ada");
    // Undone, it falls back to what the run said.
    expect(ranThenConfirmed.canChoose).toBe(ServerSetupChoiceKind.Confirmed);

    const confirmedThenRan: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: false,
          sizeInBytes: null,
        },
        choices: chose(
          ServerSetupCheckId.Backups,
          ServerSetupChoiceKind.Confirmed,
        ),
      }),
      ServerSetupCheckId.Backups,
    );

    expect(confirmedThenRan.status).toBe(ServerSetupStatus.Failing);
    expect(confirmedThenRan.choice).toBeNull();
  });

  test("of a scheduled backup and a script's run, the newer decides", () => {
    const scriptNewer: ServerSetupCheckResult = check(
      freshFacts({
        hasScheduledBackups: true,
        lastBackup: {
          succeeded: false,
          finishedAt: daysBeforeNow(3),
          error: "The bucket refused the upload.",
        },
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: true,
          sizeInBytes: 10,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(scriptNewer.status).toBe(ServerSetupStatus.Done);
    expect(scriptNewer.backupMadeBy).toBe(ServerSetupBackupMadeBy.Script);

    const scheduleNewer: ServerSetupCheckResult = check(
      freshFacts({
        hasScheduledBackups: true,
        lastBackup: {
          succeeded: false,
          finishedAt: daysBeforeNow(1),
          error: "The bucket refused the upload.",
        },
        lastScriptBackup: {
          at: daysBeforeNow(3),
          succeeded: true,
          sizeInBytes: 10,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(scheduleNewer.status).toBe(ServerSetupStatus.Failing);
    expect(scheduleNewer.reason).toBe("The bucket refused the upload.");
    expect(scheduleNewer.backupMadeBy).toBe(ServerSetupBackupMadeBy.Schedule);
    // A scheduled backup that failed is not undone by a confirmation (#6824).
    expect(scheduleNewer.canChoose).toBeNull();
    expect(ServerSetupChecklistUtil.getStatusWords(scheduleNewer)).toBe(
      "Failing: the last backup failed on {{time}}.",
    );

    const scheduled: ServerSetupCheckResult = check(
      freshFacts({
        lastBackup: { succeeded: true, finishedAt: EARLIER, error: null },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(ServerSetupChecklistUtil.getStatusWords(scheduled)).toBe(
      "Backed up on a schedule.",
    );
  });

  test("a server the script never told reads as it did: the admin's word, or not set up", () => {
    expect(check(freshFacts(), ServerSetupCheckId.Backups).status).toBe(
      ServerSetupStatus.NotSetUp,
    );
    expect(
      check(
        freshFacts({
          lastScriptBackup: null,
          choices: chose(
            ServerSetupCheckId.Backups,
            ServerSetupChoiceKind.Confirmed,
          ),
        }),
        ServerSetupCheckId.Backups,
      ).status,
    ).toBe(ServerSetupStatus.Confirmed);
  });

  test("who made it is read back in a browser, and anything else is left out", () => {
    const done: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: true,
          sizeInBytes: 1,
        },
      }),
      ServerSetupCheckId.Backups,
    );

    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(JSON.stringify({ checks: [done] })),
      );

    expect(read!.checks[0]!.backupMadeBy).toBe(ServerSetupBackupMadeBy.Script);
    expect(read!.checks[0]!.status).toBe(ServerSetupStatus.Done);

    expect(
      ServerSetupChecklistUtil.parseAnswer({
        checks: [{ id: "backups", status: "done", backupMadeBy: "cron" }],
      })!.checks[0]!.backupMadeBy,
    ).toBeUndefined();
  });
});

/*
 * #7028: Send test push, on the push row, whenever push is not turned off
 * for the server - done or not: browsers set up says nothing of phones.
 */

/*
 * #12904: a Kubernetes install's own backups tell the server they ran, as
 * npm run backup does - the chart's CronJob for CloudNativePG's, any other
 * tool with the request the docs give - dated when each backup finished.
 * The Backups item is then measured without an admin's click: done in
 * their own words, failing, or out of date a week after the last one
 * finished, saying where to look in the cluster.
 */
describe("backups a Kubernetes install's own backups reported", () => {
  function reported(overrides: Partial<BackupScriptRun> = {}): BackupScriptRun {
    return {
      at: daysBeforeNow(1),
      succeeded: true,
      sizeInBytes: null,
      source: BackupScriptRunSource.Kubernetes,
      ...overrides,
    };
  }

  test("one that completed is done, measured, in their words, with no admin's click", () => {
    const backups: ServerSetupCheckResult = check(
      freshFacts({
        installKind: ServerInstallKind.Kubernetes,
        lastScriptBackup: reported(),
      }),
      ServerSetupCheckId.Backups,
    );

    expect(backups.status).toBe(ServerSetupStatus.Done);
    expect(backups.isFinished).toBe(true);
    expect(backups.time).toBe(daysBeforeNow(1));
    expect(backups.backupMadeBy).toBe(ServerSetupBackupMadeBy.Kubernetes);
    expect(backups.canChoose).toBeNull();
    expect(ServerSetupChecklistUtil.getStatusWords(backups)).toBe(
      SERVER_SETUP_KUBERNETES_BACKUP_WORDS.done,
    );
    expect(SERVER_SETUP_KUBERNETES_BACKUP_WORDS.done).toBe(
      "Backed up, as your Kubernetes backups reported.",
    );
  });

  test("once none has finished for a week, out of date; the admin may still say it is backed up", () => {
    const justInside: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: reported({
          at: daysBeforeNow(SERVER_SETUP_BACKUP_STALE_AFTER_DAYS - 0.01),
        }),
      }),
      ServerSetupCheckId.Backups,
    );

    expect(justInside.status).toBe(ServerSetupStatus.Done);

    const stale: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: reported({
          at: daysBeforeNow(SERVER_SETUP_BACKUP_STALE_AFTER_DAYS + 0.01),
        }),
      }),
      ServerSetupCheckId.Backups,
    );

    expect(stale.status).toBe(ServerSetupStatus.Stale);
    expect(stale.isFinished).toBe(false);
    expect(stale.backupMadeBy).toBe(ServerSetupBackupMadeBy.Kubernetes);
    expect(stale.canChoose).toBe(ServerSetupChoiceKind.Confirmed);
    expect(ServerSetupChecklistUtil.getStatusWords(stale)).toBe(
      "Out of date: the last backup finished on {{time}}, more than a week ago.",
    );
  });

  test("one that failed is failing, saying where to look - in the cluster, never npm run backup", () => {
    const failed: ServerSetupCheckResult = check(
      freshFacts({ lastScriptBackup: reported({ succeeded: false }) }),
      ServerSetupCheckId.Backups,
    );

    expect(failed.status).toBe(ServerSetupStatus.Failing);
    expect(failed.backupMadeBy).toBe(ServerSetupBackupMadeBy.Kubernetes);
    expect(failed.reason).toBe(SERVER_SETUP_KUBERNETES_BACKUP_WORDS.failed);
    expect(failed.canChoose).toBe(ServerSetupChoiceKind.Confirmed);
    expect(ServerSetupChecklistUtil.getStatusWords(failed)).toBe(
      "Failing: the last backup failed on {{time}}.",
    );

    for (const words of Object.values(SERVER_SETUP_KUBERNETES_BACKUP_WORDS)) {
      expect(words).not.toContain("npm run backup");
      expect(words).not.toContain("config.env");
    }
  });

  test("an admin's word from before the backup finished says less than it; one from after says more, until the next backup", () => {
    const confirmedBefore: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: reported({ at: daysBeforeNow(1) }),
        choices: {
          choices: {
            [ServerSetupCheckId.Backups]: {
              kind: ServerSetupChoiceKind.Confirmed,
              at: daysBeforeNow(20),
              byUserId: "ada",
            },
          },
          hiddenBy: {},
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(confirmedBefore.status).toBe(ServerSetupStatus.Done);
    expect(confirmedBefore.backupMadeBy).toBe(
      ServerSetupBackupMadeBy.Kubernetes,
    );

    const confirmedAfter: ServerSetupCheckResult = check(
      freshFacts({
        lastScriptBackup: reported({ at: daysBeforeNow(20) }),
        choices: {
          choices: {
            [ServerSetupCheckId.Backups]: {
              kind: ServerSetupChoiceKind.Confirmed,
              at: daysBeforeNow(1),
              byUserId: "ada",
            },
          },
          hiddenBy: {},
        },
      }),
      ServerSetupCheckId.Backups,
    );

    expect(confirmedAfter.status).toBe(ServerSetupStatus.Confirmed);
  });

  test("who made it is read back in a browser, with its words", () => {
    const done: ServerSetupCheckResult = check(
      freshFacts({ lastScriptBackup: reported() }),
      ServerSetupCheckId.Backups,
    );

    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(JSON.stringify({ checks: [done] })),
      );

    expect(read!.checks[0]!.backupMadeBy).toBe(
      ServerSetupBackupMadeBy.Kubernetes,
    );
    expect(ServerSetupChecklistUtil.getStatusWords(read!.checks[0]!)).toBe(
      SERVER_SETUP_KUBERNETES_BACKUP_WORDS.done,
    );
  });
});

describe("the test push", () => {
  test("is offered while push is on, set up or not; never while it is off, or on a server that does not say", () => {
    for (const state of [
      ServerSendingState.Untested,
      ServerSendingState.Working,
      ServerSendingState.Failing,
    ]) {
      for (const isBrowserPushSetUp of [true, false]) {
        expect(
          check(
            freshFacts({
              isBrowserPushSetUp: isBrowserPushSetUp,
              push: channel(ServerSendingChannel.Push, state),
            }),
            ServerSetupCheckId.BrowserPush,
          ).tests,
        ).toEqual([ServerSendingChannel.Push]);
      }
    }

    expect(
      check(
        freshFacts({
          push: channel(ServerSendingChannel.Push, ServerSendingState.NotSetUp),
        }),
        ServerSetupCheckId.BrowserPush,
      ).tests,
    ).toEqual([]);
    expect(check(freshFacts(), ServerSetupCheckId.BrowserPush).tests).toEqual(
      [],
    );
  });

  test("a browser reads it back, and no other row takes it", () => {
    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer({
        checks: [
          { id: "browser-push", status: "done", tests: ["push", "email"] },
          { id: "email", status: "untested", tests: ["email", "push"] },
        ],
      });

    expect(read!.checks[0]!.tests).toEqual([ServerSendingChannel.Push]);
    expect(read!.checks[1]!.tests).toEqual([ServerSendingChannel.Email]);
  });
});

/*
 * #6881: the server now knows how its own pushes go. While they fail - the
 * push relay out of reach, the server's keys refused - the push row says
 * so, since when and why, whatever the VAPID keys, and offers the test push
 * that shows they work again. It stays optional: the Dashboard's card is
 * for the required checks.
 */
describe("the push row, while the server's pushes fail", () => {
  const RELAY_DOWN: string =
    "Request failed to https://oneuptime.com/api/notification/push-relay/send. Connection refused";

  const failingPush: () => ServerChannelStatus = (): ServerChannelStatus => {
    return channel(ServerSendingChannel.Push, ServerSendingState.Failing, {
      lastFailure: RELAY_DOWN,
    });
  };

  test("is failing, since when and why, with or without the VAPID keys", () => {
    for (const isBrowserPushSetUp of [true, false]) {
      const push: ServerSetupCheckResult = check(
        freshFacts({
          isBrowserPushSetUp: isBrowserPushSetUp,
          push: failingPush(),
        }),
        ServerSetupCheckId.BrowserPush,
      );

      expect(push.status).toBe(ServerSetupStatus.Failing);
      expect(push.isFinished).toBe(false);
      expect(push.time).toBe(EARLIER);
      expect(push.reason).toBe(RELAY_DOWN);
      expect(push.tests).toEqual([ServerSendingChannel.Push]);
      expect(ServerSetupChecklistUtil.getStatusWords(push)).toBe(
        "Failing: push notifications have not gone out since {{time}}.",
      );
    }
  });

  test("is what the keys say while the pushes go out, or nothing is known yet", () => {
    for (const state of [
      ServerSendingState.Working,
      ServerSendingState.Untested,
    ]) {
      expect(
        check(
          freshFacts({
            isBrowserPushSetUp: true,
            push: channel(ServerSendingChannel.Push, state),
          }),
          ServerSetupCheckId.BrowserPush,
        ).status,
      ).toBe(ServerSetupStatus.Done);
      expect(
        check(
          freshFacts({ push: channel(ServerSendingChannel.Push, state) }),
          ServerSetupCheckId.BrowserPush,
        ).status,
      ).toBe(ServerSetupStatus.NotSetUp);
    }

    // An older server says nothing of push: the keys alone.
    expect(
      check(
        freshFacts({ isBrowserPushSetUp: true }),
        ServerSetupCheckId.BrowserPush,
      ).status,
    ).toBe(ServerSetupStatus.Done);
  });

  test("stays optional: it never counts among the required checks the card counts", () => {
    const answer: ServerSetupChecklistAnswer =
      ServerSetupChecklistUtil.getAnswer({
        facts: freshFacts({ push: failingPush() }),
        readerUserId: null,
        now: NOW,
      });

    expect(answer.openRequired).not.toContain(ServerSetupCheckId.BrowserPush);
  });

  test("a browser reads it back: failing, when and why", () => {
    const push: ServerSetupCheckResult = check(
      freshFacts({ push: failingPush() }),
      ServerSetupCheckId.BrowserPush,
    );

    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(JSON.stringify({ checks: [push] })),
      );

    expect(read!.checks[0]!.status).toBe(ServerSetupStatus.Failing);
    expect(read!.checks[0]!.reason).toBe(RELAY_DOWN);
    expect(read!.checks[0]!.time).toBe(EARLIER);
  });
});

/*
 * #12793: browser push needs VAPID keys, which go in config.env on Docker
 * Compose and in the Helm values on Kubernetes. The push row said
 * config.env to every server, a Kubernetes one too. Not set up, it now
 * names this install's place, and both, each named, while the server
 * cannot tell; a browser reads the install back with the row.
 */
describe("where the push row says the VAPID keys go", () => {
  const notSetUp: (
    installKind: ServerInstallKind | undefined,
  ) => ServerSetupCheckResult = (
    installKind: ServerInstallKind | undefined,
  ): ServerSetupCheckResult => {
    return check(
      freshFacts(installKind ? { installKind: installKind } : {}),
      ServerSetupCheckId.BrowserPush,
    );
  };

  const BOTH: string = SERVER_SETUP_STATUS_WORDS[
    ServerSetupCheckId.BrowserPush
  ][ServerSetupStatus.NotSetUp] as string;

  test("config.env on Docker Compose, the Helm values on Kubernetes, and both while the server cannot tell", () => {
    const dockerCompose: string = ServerSetupChecklistUtil.getStatusWords(
      notSetUp(ServerInstallKind.DockerCompose),
    );
    const kubernetes: string = ServerSetupChecklistUtil.getStatusWords(
      notSetUp(ServerInstallKind.Kubernetes),
    );

    expect(dockerCompose).toBe(
      SERVER_SETUP_BROWSER_PUSH_WORDS.notSetUpOnDockerCompose,
    );
    expect(dockerCompose).toContain("config.env");
    expect(dockerCompose).not.toContain("Helm");

    expect(kubernetes).toBe(
      SERVER_SETUP_BROWSER_PUSH_WORDS.notSetUpOnKubernetes,
    );
    expect(kubernetes).toContain("in the Helm values");
    expect(kubernetes).toContain("vapid.publicKey and vapid.privateKey");
    expect(kubernetes).not.toContain("config.env");

    for (const unknown of [ServerInstallKind.Unknown, undefined]) {
      expect(ServerSetupChecklistUtil.getStatusWords(notSetUp(unknown))).toBe(
        BOTH,
      );
    }

    expect(BOTH).toContain("in config.env on Docker Compose");
    expect(BOTH).toContain("in the Helm values on Kubernetes");
  });

  test("each says what the keys are for, that a phone needs none, and takes no value", () => {
    for (const sentence of [
      SERVER_SETUP_BROWSER_PUSH_WORDS.notSetUpOnDockerCompose,
      SERVER_SETUP_BROWSER_PUSH_WORDS.notSetUpOnKubernetes,
      BOTH,
    ]) {
      expect(sentence).toMatch(
        /^Not set up: browser notifications need VAPID keys.* Mobile push works without them\.$/,
      );
      expect(getTemplatePlaceholders(sentence)).toEqual([]);
    }
  });

  test("set up, or failing, it says the same on every install", () => {
    for (const installKind of Object.values(ServerInstallKind)) {
      expect(
        ServerSetupChecklistUtil.getStatusWords(
          check(
            freshFacts({ installKind: installKind, isBrowserPushSetUp: true }),
            ServerSetupCheckId.BrowserPush,
          ),
        ),
      ).toBe("Set up: people can get alerts as browser notifications.");
      expect(
        ServerSetupChecklistUtil.getStatusWords(
          check(
            freshFacts({
              installKind: installKind,
              push: channel(
                ServerSendingChannel.Push,
                ServerSendingState.Failing,
              ),
            }),
            ServerSetupCheckId.BrowserPush,
          ),
        ),
      ).toBe("Failing: push notifications have not gone out since {{time}}.");
    }
  });

  test("the push row carries how the server was installed, and a browser reads it back", () => {
    for (const installKind of Object.values(ServerInstallKind)) {
      const push: ServerSetupCheckResult = notSetUp(installKind);

      expect(push.installKind).toBe(installKind);

      const read: ServerSetupChecklistAnswer | null =
        ServerSetupChecklistUtil.parseAnswer(
          JSON.parse(
            JSON.stringify({ checks: [push], isHiddenForReader: false }),
          ),
        );

      expect(read!.checks[0]!.installKind).toBe(installKind);
      expect(ServerSetupChecklistUtil.getStatusWords(read!.checks[0]!)).toBe(
        ServerSetupChecklistUtil.getStatusWords(push),
      );
    }

    // A server that does not say (an older one), or says something else: unknown, so both.
    expect(notSetUp(undefined).installKind).toBe(ServerInstallKind.Unknown);

    for (const sent of [undefined, "helm", 3]) {
      const read: ServerSetupCheckResult = ServerSetupChecklistUtil.parseAnswer(
        {
          checks: [
            { id: "browser-push", status: "not-set-up", installKind: sent },
          ],
        },
      )!.checks[0]!;

      expect(read.installKind).toBe(ServerInstallKind.Unknown);
      expect(ServerSetupChecklistUtil.getStatusWords(read)).toBe(BOTH);
    }
  });
});

/*
 * #9437: what Email's settings are missing reaches a page as words too - a
 * sentence every language the Admin Dashboard speaks has, and what fills
 * it - beside the English sentence, which a page of an older version and
 * `npm run doctor` keep reading. A failure's reason is the provider's own,
 * and has none.
 */
describe("what is missing, in words a page says in its reader's language", () => {
  const missingApiKey: ServerSetUpProblemWords =
    ServerSetUpProblem.emailSettingNotSet(
      "SendGrid",
      SERVER_EMAIL_SETTING_NAMES.apiKey,
    );

  const notSetUpEmail: () => ServerChannelStatus = (): ServerChannelStatus => {
    return channel(ServerSendingChannel.Email, ServerSendingState.NotSetUp, {
      setUpProblem: ServerSetUpProblem.toEnglish(missingApiKey),
      setUpProblemWords: missingApiKey,
    });
  };

  test("Email not set up carries the words of what its settings are missing", () => {
    const email: ServerSetupCheckResult = check(
      freshFacts({ email: notSetUpEmail() }),
      ServerSetupCheckId.Email,
    );

    expect(email.reason).toBe(
      "SendGrid: the API Key is not set under Settings > Emails.",
    );
    expect(email.reasonWords).toEqual(missingApiKey);
  });

  test("a failure's reason is the provider's own, with no words; nor has a problem sent without any", () => {
    expect(
      check(
        freshFacts({
          email: channel(
            ServerSendingChannel.Email,
            ServerSendingState.Failing,
            { setUpProblemWords: missingApiKey },
          ),
        }),
        ServerSetupCheckId.Email,
      ).reasonWords,
    ).toBeUndefined();

    // An older server's status, or an environment variable's problem: the sentence alone.
    expect(
      check(freshFacts(), ServerSetupCheckId.Email).reasonWords,
    ).toBeUndefined();
  });

  test("a browser reads the words back beside their sentence, and only words it knows", () => {
    const email: ServerSetupCheckResult = check(
      freshFacts({ email: notSetUpEmail() }),
      ServerSetupCheckId.Email,
    );

    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(JSON.stringify({ checks: [email] })),
      );

    expect(read!.checks[0]!.reasonWords).toEqual(missingApiKey);
    expect(read!.checks[0]!.channels[0]!.setUpProblemWords).toEqual(
      missingApiKey,
    );

    for (const reasonWords of [
      { template: "Something new.", values: {} },
      { ...missingApiKey, values: { provider: "Postfix", field: "API Key" } },
      "SendGrid: the API Key is not set under Settings > Emails.",
    ]) {
      expect(
        ServerSetupChecklistUtil.parseAnswer({
          checks: [
            {
              id: "email",
              status: "not-set-up",
              reason: "SendGrid: the API Key is not set.",
              reasonWords: reasonWords,
            },
          ],
        })!.checks[0]!.reasonWords,
      ).toBeUndefined();
    }

    // Words with no sentence beside them say nothing.
    expect(
      ServerSetupChecklistUtil.parseAnswer({
        checks: [
          { id: "email", status: "not-set-up", reasonWords: missingApiKey },
        ],
      })!.checks[0]!.reasonWords,
    ).toBeUndefined();
  });
});

/*
 * #12936: a channel can fail with every message going out - Twilio takes
 * each SMS, and the carriers refuse it (30034); Expo takes each push, and
 * Apple refuses the app's credentials. Its row says what was sent was not
 * delivered, since when and why, rather than that nothing went out.
 */
describe("a row whose messages went out and were not delivered", () => {
  const A2P: string =
    "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.";

  const CREDENTIALS: string =
    "Apple or Google refused the push credentials of the OneUptime push relay (InvalidCredentials). Contact OneUptime support.";

  test("SMS: failing, since when and why, in words that say they were not delivered", () => {
    const sms: ServerSetupCheckResult = check(
      freshFacts({
        sms: channel(ServerSendingChannel.SMS, ServerSendingState.Failing, {
          lastFailure: A2P,
          isUndelivered: true,
        }),
      }),
      ServerSetupCheckId.SmsAndCalls,
    );

    expect(sms.status).toBe(ServerSetupStatus.Failing);
    expect(sms.time).toBe(EARLIER);
    expect(sms.reason).toBe(A2P);
    expect(sms.isUndelivered).toBe(true);
    expect(ServerSetupChecklistUtil.getStatusWords(sms)).toBe(
      "Failing: SMS or calls sent since {{time}} were not delivered.",
    );
  });

  test("push: the same, for push notifications", () => {
    const push: ServerSetupCheckResult = check(
      freshFacts({
        isBrowserPushSetUp: true,
        push: channel(ServerSendingChannel.Push, ServerSendingState.Failing, {
          lastFailure: CREDENTIALS,
          isUndelivered: true,
        }),
      }),
      ServerSetupCheckId.BrowserPush,
    );

    expect(push.status).toBe(ServerSetupStatus.Failing);
    expect(push.reason).toBe(CREDENTIALS);
    expect(ServerSetupChecklistUtil.getStatusWords(push)).toBe(
      "Failing: push notifications sent since {{time}} were not delivered.",
    );
  });

  test("a channel whose sends are refused keeps the words it had", () => {
    const sms: ServerSetupCheckResult = check(
      freshFacts({
        sms: channel(ServerSendingChannel.SMS, ServerSendingState.Failing),
      }),
      ServerSetupCheckId.SmsAndCalls,
    );

    expect(sms.isUndelivered).toBeUndefined();
    expect(ServerSetupChecklistUtil.getStatusWords(sms)).toBe(
      "Failing: SMS or calls have not gone out since {{time}}.",
    );
  });

  test("a browser reads it back as it was said; on a row that does not fail, it is not read", () => {
    const sms: ServerSetupCheckResult = check(
      freshFacts({
        sms: channel(ServerSendingChannel.SMS, ServerSendingState.Failing, {
          lastFailure: A2P,
          isUndelivered: true,
        }),
      }),
      ServerSetupCheckId.SmsAndCalls,
    );

    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(JSON.stringify({ checks: [sms] })),
      );

    expect(read!.checks[0]!.isUndelivered).toBe(true);
    expect(ServerSetupChecklistUtil.getStatusWords(read!.checks[0]!)).toBe(
      "Failing: SMS or calls sent since {{time}} were not delivered.",
    );

    const done: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(
          JSON.stringify({
            checks: [
              {
                ...check(finishedFacts(), ServerSetupCheckId.SmsAndCalls),
                isUndelivered: true,
              },
            ],
          }),
        ),
      );

    expect(done!.checks[0]!.status).toBe(ServerSetupStatus.Done);
    expect(done!.checks[0]!.isUndelivered).toBeUndefined();
  });
});

/*
 * #12788: outage notifications read the Backups step alone, from the facts
 * it reads, so the step and the notification never disagree.
 */
describe("the Backups step alone", () => {
  test("is the step the whole checklist answers, whatever the backups", () => {
    const cases: Array<ServerSetupFacts> = [
      freshFacts(),
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(1),
          succeeded: false,
          sizeInBytes: null,
          refused: BackupScriptRefusal.NoRoom,
        },
      }),
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(SERVER_SETUP_BACKUP_STALE_AFTER_DAYS + 1),
          succeeded: true,
          sizeInBytes: 2048,
        },
        installKind: ServerInstallKind.DockerCompose,
      }),
      freshFacts({
        lastScriptBackup: {
          at: daysBeforeNow(2),
          succeeded: false,
          sizeInBytes: null,
        },
        choices: chose(
          ServerSetupCheckId.Backups,
          ServerSetupChoiceKind.Confirmed,
        ),
      }),
      freshFacts({
        hasScheduledBackups: true,
        lastBackup: {
          succeeded: false,
          finishedAt: EARLIER,
          error: "pg_dump: connection refused",
        },
      }),
      finishedFacts(),
    ];

    for (const facts of cases) {
      expect(ServerSetupChecklistUtil.getBackupsCheck(facts, NOW)).toEqual(
        check(facts, ServerSetupCheckId.Backups),
      );
    }
  });
});

/*
 * #12949: a channel whose provider refused the server's credentials when
 * they were checked, without sending, says that, and when they were
 * checked - nothing may have been sent, so "have not gone out since" would
 * say what did not happen.
 */
describe("a row whose credentials were refused when they were checked", () => {
  const CHECKED: string = "2026-11-11T07:00:00.000Z";
  const TWILIO_REFUSED: string =
    "Twilio error 20003: Twilio did not accept the account's credentials.";

  function refused(name: ServerSendingChannel): ServerChannelStatus {
    return channel(name, ServerSendingState.Failing, {
      failingSince: EARLIER,
      lastFailure: TWILIO_REFUSED,
      credentialsCheckedAt: CHECKED,
      isCredentialsRefused: true,
    });
  }

  test("SMS and calls: failing, when they were checked, and in Twilio's words", () => {
    const sms: ServerSetupCheckResult = check(
      freshFacts({
        sms: refused(ServerSendingChannel.SMS),
        call: refused(ServerSendingChannel.Call),
      }),
      ServerSetupCheckId.SmsAndCalls,
    );

    expect(sms.status).toBe(ServerSetupStatus.Failing);
    expect(sms.time).toBe(CHECKED);
    expect(sms.reason).toBe(TWILIO_REFUSED);
    expect(sms.sentThrough).toBe("Twilio");
    expect(sms.isCredentialsRefused).toBe(true);
    expect(ServerSetupChecklistUtil.getStatusWords(sms)).toBe(
      "Failing: {{sentThrough}} refused this server's credentials when they were checked on {{time}}.",
    );
  });

  test("Email: the same, through the mail server it names", () => {
    const email: ServerSetupCheckResult = check(
      freshFacts({
        email: channel(ServerSendingChannel.Email, ServerSendingState.Failing, {
          lastFailure:
            "SendGrid did not accept the API key (HTTP 401): authorization required",
          credentialsCheckedAt: CHECKED,
          isCredentialsRefused: true,
        }),
        emailSentThrough: "SendGrid",
      }),
      ServerSetupCheckId.Email,
    );

    expect(email.status).toBe(ServerSetupStatus.Failing);
    expect(email.time).toBe(CHECKED);
    expect(email.isCredentialsRefused).toBe(true);
    expect(ServerSetupChecklistUtil.getStatusWords(email)).toBe(
      "Failing: {{sentThrough}} refused this server's credentials when they were checked on {{time}}.",
    );
  });

  test("a channel whose sends are refused keeps the words it had, and its time", () => {
    const sms: ServerSetupCheckResult = check(
      freshFacts({
        sms: channel(ServerSendingChannel.SMS, ServerSendingState.Failing, {
          credentialsCheckedAt: CHECKED,
        }),
      }),
      ServerSetupCheckId.SmsAndCalls,
    );

    expect(sms.time).toBe(EARLIER);
    expect(sms.isCredentialsRefused).toBeUndefined();
    expect(ServerSetupChecklistUtil.getStatusWords(sms)).toBe(
      "Failing: SMS or calls have not gone out since {{time}}.",
    );
  });

  test("a browser reads it back as it was said, with when each channel was checked; on a row that does not fail, it is not read", () => {
    const sms: ServerSetupCheckResult = check(
      freshFacts({
        sms: refused(ServerSendingChannel.SMS),
        call: refused(ServerSendingChannel.Call),
      }),
      ServerSetupCheckId.SmsAndCalls,
    );

    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(JSON.stringify({ checks: [sms] })),
      );

    expect(read!.checks[0]!.isCredentialsRefused).toBe(true);
    expect(read!.checks[0]!.time).toBe(CHECKED);
    expect(
      read!.checks[0]!.channels.map(
        (status: ServerSetupCheckResult["channels"][number]) => {
          return [
            status.channel,
            status.credentialsCheckedAt,
            status.isCredentialsRefused,
          ];
        },
      ),
    ).toEqual([
      [ServerSendingChannel.SMS, CHECKED, true],
      [ServerSendingChannel.Call, CHECKED, true],
    ]);

    const done: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(
          JSON.stringify({
            checks: [
              {
                ...check(finishedFacts(), ServerSetupCheckId.SmsAndCalls),
                isCredentialsRefused: true,
              },
            ],
          }),
        ),
      );

    expect(done!.checks[0]!.status).toBe(ServerSetupStatus.Done);
    expect(done!.checks[0]!.isCredentialsRefused).toBeUndefined();
  });
});
