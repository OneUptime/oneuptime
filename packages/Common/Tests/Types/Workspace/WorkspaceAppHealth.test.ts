import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import WorkspaceAppHealthUtil, {
  EntraErrorReading,
  MICROSOFT_TEAMS_CHECK_INTERVAL_MS,
  MICROSOFT_TEAMS_RECHECK_INTERVAL_MS,
  MicrosoftTeamsAppHealthEntry,
  MicrosoftTeamsIncomingOutcome,
  MicrosoftTeamsPostOutcome,
  SLACK_REFUSALS_FAILING_AFTER_MS,
  SlackAppHealthEntry,
  WORKSPACE_APP_GUIDES,
  WORKSPACE_APP_PROBLEM_WORDS,
  WORKSPACE_APP_SETTING_NAMES,
  WORKSPACE_APP_SETUP_WORDS,
  WORKSPACE_APP_TITLES,
  WorkspaceApp,
  WorkspaceAppFinding,
  WorkspaceAppProblem,
  WorkspaceAppSetting,
  WorkspaceAppSetupLine,
  WorkspaceAppState,
  WorkspaceAppStatus,
} from "../../../Types/Workspace/WorkspaceAppHealth";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";
import { JSONObject } from "../../../Types/JSON";

/*
 * THE SLACK AND MICROSOFT TEAMS APPS A SERVER RUNS WITH, AND WHEN THEY STOP
 * WORKING (#12944).
 *
 * An expired Entra client secret, or a Slack signing secret that does not
 * match, breaks Slack or Teams in every project at once, and only the log
 * said so. These are the rules OneUptime Health and the Server Setup page
 * say it by: what counts, when it is news worth a write, where each app
 * stands, and the words and fix of each problem.
 */

const T0: Date = new Date("2026-12-04T08:00:00.000Z");
const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;

function at(offset: number): Date {
  return new Date(T0.getTime() + offset);
}

function iso(offset: number): string {
  return at(offset).toISOString();
}

const SLACK_FINGERPRINTS: { signingSecret: string; client: string } = {
  signingSecret: "signing-1",
  client: "client-1",
};
const TEAMS_FINGERPRINT: string = "teams-1";

function emptySlack(): SlackAppHealthEntry {
  return WorkspaceAppHealthUtil.getCurrentSlackEntry(
    WorkspaceAppHealthUtil.readSlackEntry(null),
    SLACK_FINGERPRINTS,
  );
}

function emptyTeams(): MicrosoftTeamsAppHealthEntry {
  return WorkspaceAppHealthUtil.getCurrentMicrosoftTeamsEntry(
    WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(null),
    TEAMS_FINGERPRINT,
  );
}

function allSet(app: WorkspaceApp): Array<WorkspaceAppSetting> {
  return WORKSPACE_APP_SETTING_NAMES[app].map(
    (name: string): WorkspaceAppSetting => {
      return { name: name, isSet: true };
    },
  );
}

function noneSet(app: WorkspaceApp): Array<WorkspaceAppSetting> {
  return WORKSPACE_APP_SETTING_NAMES[app].map(
    (name: string): WorkspaceAppSetting => {
      return { name: name, isSet: false };
    },
  );
}

// Slack's requests as the server records them: each one that is news.
function slackAfter(
  requests: Array<{ offset: number; isAccepted: boolean }>,
  from: SlackAppHealthEntry = emptySlack(),
): SlackAppHealthEntry {
  let entry: SlackAppHealthEntry = from;

  for (const request of requests) {
    const now: Date = at(request.offset);

    if (
      WorkspaceAppHealthUtil.isSlackRequestNews(entry, request.isAccepted, now)
    ) {
      entry = WorkspaceAppHealthUtil.withSlackRequest(
        entry,
        request.isAccepted,
        now,
      );
    }
  }

  return entry;
}

// A refusal every minute, from `from` minutes to `to` minutes.
function refusedEveryMinute(
  from: number,
  to: number,
): Array<{ offset: number; isAccepted: boolean }> {
  const requests: Array<{ offset: number; isAccepted: boolean }> = [];

  for (let minute: number = from; minute <= to; minute++) {
    requests.push({ offset: minute * MINUTE, isAccepted: false });
  }

  return requests;
}

function slackStatus(entry: SlackAppHealthEntry): WorkspaceAppStatus {
  return WorkspaceAppHealthUtil.getSlackStatus({
    settings: allSet(WorkspaceApp.Slack),
    entry: entry,
  });
}

function teamsStatus(entry: MicrosoftTeamsAppHealthEntry): WorkspaceAppStatus {
  return WorkspaceAppHealthUtil.getMicrosoftTeamsStatus({
    settings: allSet(WorkspaceApp.MicrosoftTeams),
    entry: entry,
  });
}

// What MSAL throws when Entra refuses: a ServerError's fields, as msal-node sets them.
function entraRefusal(code: number, description: string): Error {
  const error: Error = new Error(
    `invalid_client: Error(s): ${code} - Timestamp: 2026-12-04 08:12:00Z - Description: ${description} Trace ID: 0c7f5c0e-8a1b-4a3e-9d2b-5f6e7a8b9c00 Correlation ID: 5d2c8b1a-3e4f-4a5b-8c6d-7e8f9a0b1c2d Timestamp: 2026-12-04 08:12:00Z - Correlation ID: 5d2c8b1a-3e4f-4a5b-8c6d-7e8f9a0b1c2d - Trace ID: 0c7f5c0e-8a1b-4a3e-9d2b-5f6e7a8b9c00`,
  );

  Object.assign(error, {
    errorCode: "invalid_client",
    errorMessage: `Error(s): ${code} - Timestamp: 2026-12-04 08:12:00Z - Description: ${description} Trace ID: 0c7f5c0e-8a1b-4a3e-9d2b-5f6e7a8b9c00 Correlation ID: 5d2c8b1a-3e4f-4a5b-8c6d-7e8f9a0b1c2d Timestamp: 2026-12-04 08:12:00Z - Correlation ID: 5d2c8b1a-3e4f-4a5b-8c6d-7e8f9a0b1c2d - Trace ID: 0c7f5c0e-8a1b-4a3e-9d2b-5f6e7a8b9c00`,
    errorNo: String(code),
    status: 401,
  });

  return error;
}

const EXPIRED: Error = entraRefusal(
  7000222,
  "AADSTS7000222: The provided client secret keys for app '3f1a8c52-7d0e-4b9a-9d61-2c4b5e6f7a80' are expired. Visit the Azure portal to create new keys for your app: https://aka.ms/NewClientSecret, or consider using certificate credentials for added security: https://aka.ms/certCreds.",
);

function refused(error: unknown): {
  isSignedIn: false;
  error: EntraErrorReading;
} {
  return {
    isSignedIn: false,
    error: WorkspaceAppHealthUtil.readEntraError(error),
  };
}

describe("Slack's requests and the signing secret", () => {
  test("refused for 10 minutes, at least three times, with none accepted: the signing secret is wrong", () => {
    const entry: SlackAppHealthEntry = slackAfter(refusedEveryMinute(0, 10));

    expect(WorkspaceAppHealthUtil.isSigningSecretRefused(entry)).toBe(true);
    expect(entry.refusedSince).toBe(iso(0));
    expect(slackStatus(entry)).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.SigningSecretRefused,
          since: iso(0),
          code: null,
          error: null,
          setting: null,
        },
      ],
    });
  });

  test("refused for 9 minutes is not yet", () => {
    expect(
      WorkspaceAppHealthUtil.isSigningSecretRefused(
        slackAfter(refusedEveryMinute(0, 9)),
      ),
    ).toBe(false);
  });

  test("two stray refusals far apart are no pattern", () => {
    const entry: SlackAppHealthEntry = slackAfter([
      { offset: 0, isAccepted: false },
      { offset: 30 * MINUTE, isAccepted: false },
    ]);

    expect(WorkspaceAppHealthUtil.isSigningSecretRefused(entry)).toBe(false);
    expect(slackStatus(entry).state).toBe(WorkspaceAppState.Untested);
  });

  test("a request accepted in between starts the count again", () => {
    const entry: SlackAppHealthEntry = slackAfter([
      ...refusedEveryMinute(0, 6),
      { offset: 7 * MINUTE, isAccepted: true },
      ...refusedEveryMinute(8, 15),
    ]);

    expect(entry.refusedSince).toBe(iso(8 * MINUTE));
    expect(WorkspaceAppHealthUtil.isSigningSecretRefused(entry)).toBe(false);
  });

  test("refusals more than an hour apart, before they say anything, are not one run", () => {
    const entry: SlackAppHealthEntry = slackAfter([
      { offset: 0, isAccepted: false },
      { offset: 5 * MINUTE, isAccepted: false },
      { offset: 2 * HOUR, isAccepted: false },
    ]);

    expect(entry.refusedSince).toBe(iso(2 * HOUR));
    expect(entry.refusedCount).toBe(1);
  });

  test("once failing, it stays failing however far apart the refusals are, until one is accepted", () => {
    const failing: SlackAppHealthEntry = slackAfter([
      ...refusedEveryMinute(0, 10),
      { offset: 5 * HOUR, isAccepted: false },
    ]);

    expect(failing.refusedSince).toBe(iso(0));
    expect(WorkspaceAppHealthUtil.isSigningSecretRefused(failing)).toBe(true);

    const fixed: SlackAppHealthEntry = slackAfter(
      [{ offset: 6 * HOUR, isAccepted: true }],
      failing,
    );

    expect(WorkspaceAppHealthUtil.isSigningSecretRefused(fixed)).toBe(false);
    expect(slackStatus(fixed)).toMatchObject({
      state: WorkspaceAppState.Working,
      failures: [],
      lastWorkedAt: iso(6 * HOUR),
    });
  });

  test("news: the first refusal, one every five minutes before it fails, the one that makes it fail, then hourly", () => {
    const first: SlackAppHealthEntry = emptySlack();

    expect(WorkspaceAppHealthUtil.isSlackRequestNews(first, false, at(0))).toBe(
      true,
    );

    const one: SlackAppHealthEntry = WorkspaceAppHealthUtil.withSlackRequest(
      first,
      false,
      at(0),
    );

    expect(
      WorkspaceAppHealthUtil.isSlackRequestNews(one, false, at(4 * MINUTE)),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isSlackRequestNews(one, false, at(5 * MINUTE)),
    ).toBe(true);

    const two: SlackAppHealthEntry = WorkspaceAppHealthUtil.withSlackRequest(
      one,
      false,
      at(5 * MINUTE),
    );

    // The third, 10 minutes after the first, makes it fail: news at once.
    expect(
      WorkspaceAppHealthUtil.isSlackRequestNews(
        two,
        false,
        at(SLACK_REFUSALS_FAILING_AFTER_MS),
      ),
    ).toBe(true);

    const failing: SlackAppHealthEntry =
      WorkspaceAppHealthUtil.withSlackRequest(
        two,
        false,
        at(SLACK_REFUSALS_FAILING_AFTER_MS),
      );

    expect(
      WorkspaceAppHealthUtil.isSlackRequestNews(
        failing,
        false,
        at(SLACK_REFUSALS_FAILING_AFTER_MS + 30 * MINUTE),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isSlackRequestNews(
        failing,
        false,
        at(SLACK_REFUSALS_FAILING_AFTER_MS + HOUR),
      ),
    ).toBe(true);

    // An accepted request after refusals is news at once; another, an hour later.
    expect(
      WorkspaceAppHealthUtil.isSlackRequestNews(failing, true, at(HOUR)),
    ).toBe(true);

    const working: SlackAppHealthEntry =
      WorkspaceAppHealthUtil.withSlackRequest(failing, true, at(HOUR));

    expect(
      WorkspaceAppHealthUtil.isSlackRequestNews(
        working,
        true,
        at(HOUR + 59 * MINUTE),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isSlackRequestNews(working, true, at(2 * HOUR)),
    ).toBe(true);
  });

  test("a new signing secret reads as nothing known yet, and keeps what Slack's exchanges said", () => {
    const failing: SlackAppHealthEntry =
      WorkspaceAppHealthUtil.withSlackExchange(
        slackAfter(refusedEveryMinute(0, 10)),
        { isExchanged: true },
        at(0),
      );

    const rotated: SlackAppHealthEntry =
      WorkspaceAppHealthUtil.getCurrentSlackEntry(failing, {
        signingSecret: "signing-2",
        client: SLACK_FINGERPRINTS.client,
      });

    expect(rotated).toMatchObject({
      signingSecretFingerprint: "signing-2",
      refusedSince: null,
      lastRefusedAt: null,
      refusedCount: 0,
      lastAcceptedAt: null,
      clientFingerprint: SLACK_FINGERPRINTS.client,
      lastExchangedAt: iso(0),
    });
    expect(slackStatus(rotated).state).toBe(WorkspaceAppState.Working);
  });
});

describe("which refused requests count (#13058)", () => {
  const CONNECTED: ReadonlySet<string> = new Set<string>([
    "T0CONNECTED",
    "E0ORGANIZATION",
  ]);

  test("a request's Slack ids are read as Slack writes them, each once, a few at most", () => {
    expect(
      WorkspaceAppHealthUtil.readSlackWorkspaceIds([
        "T0123ABCD",
        "E0123ABCD",
        "T0123ABCD",
        "  T999  ",
        "",
        42,
        null,
        "t0lowercase",
        "<T0123ABCD>",
        "T" + "1".repeat(40),
      ]),
    ).toEqual(["T0123ABCD", "E0123ABCD", "T999"]);
    expect(
      WorkspaceAppHealthUtil.readSlackWorkspaceIds([
        "T1",
        "T2",
        "T3",
        "T4",
        "T5",
      ]),
    ).toEqual(["T1", "T2", "T3", "T4"]);
    expect(WorkspaceAppHealthUtil.readSlackWorkspaceIds("T0123ABCD")).toEqual(
      [],
    );
    expect(WorkspaceAppHealthUtil.readSlackWorkspaceIds(undefined)).toEqual([]);
  });

  test.each([
    ["the connected workspace", ["T0CONNECTED"], true],
    [
      "a workspace of the connected organization",
      ["T0MEMBER", "E0ORGANIZATION"],
      true,
    ],
    ["a workspace no project here is connected to", ["T0STRANGER"], false],
    ["no workspace", [], false],
    ["nothing", undefined, false],
    [
      "the connected workspace, as no Slack id is written",
      ["t0connected"],
      false,
    ],
  ])(
    "a refusal of a request naming %s counts: %s",
    (_label: string, workspaceIds: unknown, isCounted: boolean) => {
      expect(
        WorkspaceAppHealthUtil.isRefusalCounted({
          workspaceIds: workspaceIds,
          connectedWorkspaceIds: CONNECTED,
        }),
      ).toBe(isCounted);
    },
  );

  test("no project connected to Slack: no refusal counts", () => {
    expect(
      WorkspaceAppHealthUtil.isRefusalCounted({
        workspaceIds: ["T0CONNECTED"],
        connectedWorkspaceIds: new Set<string>(),
      }),
    ).toBe(false);
  });

  test("a run of refusals is marked as one of counted requests, and read only when it is", () => {
    const failing: SlackAppHealthEntry = slackAfter(refusedEveryMinute(0, 10));

    expect(failing.refusalsOfConnectedWorkspaces).toBe(true);

    const kept: JSONObject = WorkspaceAppHealthUtil.toJSON(failing);

    expect(
      WorkspaceAppHealthUtil.isSigningSecretRefused(
        WorkspaceAppHealthUtil.readSlackEntry(kept),
      ),
    ).toBe(true);

    // The same run, as a server before #13058 kept it.
    const before: JSONObject = { ...kept };
    delete before["refusalsOfConnectedWorkspaces"];

    expect(WorkspaceAppHealthUtil.readSlackEntry(before)).toMatchObject({
      refusedSince: null,
      lastRefusedAt: null,
      refusedCount: 0,
      refusalsOfConnectedWorkspaces: false,
      lastAcceptedAt: failing.lastAcceptedAt,
      signingSecretFingerprint: failing.signingSecretFingerprint,
    });
    expect(
      slackStatus(WorkspaceAppHealthUtil.readSlackEntry(before)).state,
    ).toBe(WorkspaceAppState.Untested);

    // The next refusal that counts starts a run of its own.
    const again: SlackAppHealthEntry = slackAfter(
      [{ offset: HOUR, isAccepted: false }],
      WorkspaceAppHealthUtil.readSlackEntry(before),
    );

    expect(again).toMatchObject({
      refusedSince: iso(HOUR),
      refusedCount: 1,
      refusalsOfConnectedWorkspaces: true,
    });
  });

  test("a request accepted ends the run, and its mark", () => {
    const accepted: SlackAppHealthEntry = slackAfter([
      ...refusedEveryMinute(0, 3),
      { offset: 4 * MINUTE, isAccepted: true },
    ]);

    expect(accepted).toMatchObject({
      refusedSince: null,
      refusedCount: 0,
      refusalsOfConnectedWorkspaces: false,
    });
  });
});

describe("Slack's token exchanges and the client ID and secret", () => {
  test("only invalid_client_id and bad_client_secret are the app's", () => {
    expect(WorkspaceAppHealthUtil.isSlackClientError("invalid_client_id")).toBe(
      true,
    );
    expect(WorkspaceAppHealthUtil.isSlackClientError("bad_client_secret")).toBe(
      true,
    );

    for (const error of ["invalid_code", "bad_redirect_uri", "", null]) {
      expect(WorkspaceAppHealthUtil.isSlackClientError(error)).toBe(false);
    }
  });

  test("refused: failing since the first refusal, with Slack's error; an exchange that works clears it", () => {
    const once: SlackAppHealthEntry = WorkspaceAppHealthUtil.withSlackExchange(
      emptySlack(),
      { isExchanged: false, error: "bad_client_secret" },
      at(0),
    );
    const twice: SlackAppHealthEntry = WorkspaceAppHealthUtil.withSlackExchange(
      once,
      { isExchanged: false, error: "bad_client_secret" },
      at(2 * HOUR),
    );

    expect(slackStatus(twice)).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.ClientCredentialsRefused,
          since: iso(0),
          code: "bad_client_secret",
        },
      ],
    });

    const fixed: SlackAppHealthEntry = WorkspaceAppHealthUtil.withSlackExchange(
      twice,
      { isExchanged: true },
      at(3 * HOUR),
    );

    expect(slackStatus(fixed)).toMatchObject({
      state: WorkspaceAppState.Working,
      failures: [],
      lastWorkedAt: iso(3 * HOUR),
    });
  });

  test("news: a change at once, the same an hour later", () => {
    const failing: SlackAppHealthEntry =
      WorkspaceAppHealthUtil.withSlackExchange(
        emptySlack(),
        { isExchanged: false, error: "bad_client_secret" },
        at(0),
      );

    expect(
      WorkspaceAppHealthUtil.isSlackExchangeNews(
        failing,
        { isExchanged: false, error: "bad_client_secret" },
        at(30 * MINUTE),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isSlackExchangeNews(
        failing,
        { isExchanged: false, error: "invalid_client_id" },
        at(30 * MINUTE),
      ),
    ).toBe(true);
    expect(
      WorkspaceAppHealthUtil.isSlackExchangeNews(
        failing,
        { isExchanged: false, error: "bad_client_secret" },
        at(HOUR),
      ),
    ).toBe(true);
    expect(
      WorkspaceAppHealthUtil.isSlackExchangeNews(
        failing,
        { isExchanged: true },
        at(MINUTE),
      ),
    ).toBe(true);
  });

  test("a new client ID or secret reads as nothing known yet", () => {
    const failing: SlackAppHealthEntry =
      WorkspaceAppHealthUtil.withSlackExchange(
        emptySlack(),
        { isExchanged: false, error: "bad_client_secret" },
        at(0),
      );

    expect(
      slackStatus(
        WorkspaceAppHealthUtil.getCurrentSlackEntry(failing, {
          signingSecret: SLACK_FINGERPRINTS.signingSecret,
          client: "client-2",
        }),
      ).state,
    ).toBe(WorkspaceAppState.Untested);
  });
});

describe("Microsoft Entra ID's answer to the Teams bot's token request", () => {
  test("an expired client secret: AADSTS7000222, with Entra's first sentence and none of its IDs", () => {
    expect(WorkspaceAppHealthUtil.readEntraError(EXPIRED)).toEqual({
      isRefusal: true,
      problem: WorkspaceAppProblem.SecretExpired,
      code: "AADSTS7000222",
      description:
        "AADSTS7000222: The provided client secret keys for app '3f1a8c52-7d0e-4b9a-9d61-2c4b5e6f7a80' are expired.",
      detail: null,
    });
  });

  test.each([
    [7000215, WorkspaceAppProblem.SecretInvalid],
    [700016, WorkspaceAppProblem.AppNotFound],
    [90002, WorkspaceAppProblem.TenantNotFound],
    [900023, WorkspaceAppProblem.TenantNotFound],
    [7000112, WorkspaceAppProblem.AppDisabled],
    [50000, WorkspaceAppProblem.SignInRefused],
  ])("AADSTS%s is %s", (code: number, problem: WorkspaceAppProblem) => {
    const reading: EntraErrorReading = WorkspaceAppHealthUtil.readEntraError(
      entraRefusal(code, `AADSTS${code}: Something Entra says. More words.`),
    );

    expect(reading).toEqual({
      isRefusal: true,
      problem: problem,
      code: `AADSTS${code}`,
      description: `AADSTS${code}: Something Entra says.`,
      detail: null,
    });
  });

  test("a refusal with no AADSTS code is still a refusal, said in what Entra said", () => {
    const error: Error = new Error("invalid_client: The client is not valid.");

    Object.assign(error, {
      errorCode: "invalid_client",
      errorMessage: "The client is not valid.\nMore lines.",
    });

    expect(WorkspaceAppHealthUtil.readEntraError(error)).toEqual({
      isRefusal: true,
      problem: WorkspaceAppProblem.SignInRefused,
      code: null,
      description: "The client is not valid.",
      detail: null,
    });
  });

  test.each([
    [
      "MSAL's network error: no answer at all",
      Object.assign(new Error("network_error: Network request failed"), {
        errorCode: "network_error",
        errorMessage: "Network request failed",
      }),
      "Network request failed",
    ],
    [
      "Entra unavailable, even with a code",
      Object.assign(new Error("server_error"), {
        errorCode: "server_error",
        errorMessage: "AADSTS90033: A transient error has occurred.",
        status: 503,
      }),
      "AADSTS90033: A transient error has occurred.",
    ],
    [
      "the outbound proxy's refusal",
      new Error(
        "The outbound proxy did not open a connection to login.microsoftonline.com:443: it answered 403 Forbidden.",
      ),
      "The outbound proxy did not open a connection to login.microsoftonline.com:443: it answered 403 Forbidden.",
    ],
  ])(
    "%s says nothing about the app's credentials",
    (_label: string, error: unknown, detail: string) => {
      expect(WorkspaceAppHealthUtil.readEntraError(error)).toMatchObject({
        isRefusal: false,
        problem: null,
        description: null,
        detail: detail,
      });
    },
  );

  test("whatever was thrown is read, and nothing throws", () => {
    for (const thrown of [null, undefined, 42, "plain words", {}, []]) {
      expect(WorkspaceAppHealthUtil.readEntraError(thrown).isRefusal).toBe(
        false,
      );
    }
  });
});

describe("the Teams bot's sign-ins", () => {
  test("an expired secret fails it from the first refusal, at the first post that fails; a sign-in that works clears it", () => {
    const once: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
        emptyTeams(),
        refused(EXPIRED),
        at(0),
      );
    const again: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
        once,
        refused(EXPIRED),
        at(3 * HOUR),
      );

    expect(teamsStatus(again)).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.SecretExpired,
          since: iso(0),
          code: "AADSTS7000222",
        },
      ],
    });

    const fixed: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
        again,
        { isSignedIn: true },
        at(4 * HOUR),
      );

    expect(teamsStatus(fixed)).toMatchObject({
      state: WorkspaceAppState.Working,
      failures: [],
      lastWorkedAt: iso(4 * HOUR),
    });
  });

  test("a request with no answer from Entra changes nothing, and is never news", () => {
    const working: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
        emptyTeams(),
        { isSignedIn: true },
        at(0),
      );
    const unanswered: { isSignedIn: false; error: EntraErrorReading } = refused(
      new Error("Network request failed"),
    );

    expect(
      WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
        working,
        unanswered,
        at(HOUR),
      ),
    ).toEqual(working);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsSignInNews(
        working,
        unanswered,
        at(5 * HOUR),
      ),
    ).toBe(false);
  });

  test("news: a refusal at first or with another code, the same an hour later; a sign-in after refusals at once, else hourly", () => {
    const failing: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
        emptyTeams(),
        refused(EXPIRED),
        at(0),
      );

    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsSignInNews(
        emptyTeams(),
        refused(EXPIRED),
        at(0),
      ),
    ).toBe(true);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsSignInNews(
        failing,
        refused(EXPIRED),
        at(30 * MINUTE),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsSignInNews(
        failing,
        refused(
          entraRefusal(
            7000215,
            "AADSTS7000215: Invalid client secret provided.",
          ),
        ),
        at(MINUTE),
      ),
    ).toBe(true);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsSignInNews(
        failing,
        refused(EXPIRED),
        at(HOUR),
      ),
    ).toBe(true);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsSignInNews(
        failing,
        { isSignedIn: true },
        at(MINUTE),
      ),
    ).toBe(true);

    const working: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
        failing,
        { isSignedIn: true },
        at(MINUTE),
      );

    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsSignInNews(
        working,
        { isSignedIn: true },
        at(30 * MINUTE),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsSignInNews(
        working,
        { isSignedIn: true },
        at(MINUTE + HOUR),
      ),
    ).toBe(true);
  });

  test("new settings read as nothing known yet", () => {
    const failing: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
        emptyTeams(),
        refused(EXPIRED),
        at(0),
      );

    expect(
      WorkspaceAppHealthUtil.getCurrentMicrosoftTeamsEntry(failing, "teams-2"),
    ).toEqual({
      ...WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(null),
      fingerprint: "teams-2",
    });
  });
});

describe("the Bot Framework refusing the Teams bot (#13054)", () => {
  const BOT_REFUSED: MicrosoftTeamsPostOutcome = {
    isPosted: false,
    refusal: "401 Unauthorized",
  };

  function signedIn(): MicrosoftTeamsAppHealthEntry {
    return WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
      emptyTeams(),
      { isSignedIn: true },
      at(0),
    );
  }

  test("fails the Teams app from the first refusal, with the Bot Framework's answer; a post that goes out clears it", () => {
    const refusedOnce: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsPost(
        signedIn(),
        BOT_REFUSED,
        at(MINUTE),
      );
    const refusedAgain: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsPost(
        refusedOnce,
        BOT_REFUSED,
        at(2 * HOUR),
      );

    expect(teamsStatus(refusedAgain)).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.BotRefused,
          since: iso(MINUTE),
          code: "401 Unauthorized",
          error: null,
          setting: null,
        },
      ],
    });

    const posted: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsPost(
        refusedAgain,
        { isPosted: true },
        at(3 * HOUR),
      );

    expect(teamsStatus(posted)).toMatchObject({
      state: WorkspaceAppState.Working,
      failures: [],
    });
  });

  test("Entra signing the bot in says nothing of the Bot Framework taking it", () => {
    const refused: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsPost(
        signedIn(),
        BOT_REFUSED,
        at(MINUTE),
      );

    expect(
      teamsStatus(
        WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
          refused,
          { isSignedIn: true },
          at(HOUR),
        ),
      ).failures.map((failure: { problem: WorkspaceAppProblem }) => {
        return failure.problem;
      }),
    ).toEqual([WorkspaceAppProblem.BotRefused]);
  });

  test("news: the first refusal, another answer, the same an hour later; a post only while the bot is refused", () => {
    const fine: MicrosoftTeamsAppHealthEntry = signedIn();

    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsPostNews(
        fine,
        { isPosted: true },
        at(MINUTE),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsPostNews(
        fine,
        BOT_REFUSED,
        at(MINUTE),
      ),
    ).toBe(true);

    const refused: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsPost(
        fine,
        BOT_REFUSED,
        at(MINUTE),
      );

    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsPostNews(
        refused,
        BOT_REFUSED,
        at(30 * MINUTE),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsPostNews(
        refused,
        { isPosted: false, refusal: "403 BotNotRegistered" },
        at(30 * MINUTE),
      ),
    ).toBe(true);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsPostNews(
        refused,
        BOT_REFUSED,
        at(MINUTE + HOUR),
      ),
    ).toBe(true);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsPostNews(
        refused,
        { isPosted: true },
        at(30 * MINUTE),
      ),
    ).toBe(true);
  });

  test("OneUptime Health's finding: since when, the Bot Framework's answer, and a fix that names the Azure Bot's settings", () => {
    const findings: Array<WorkspaceAppFinding> =
      WorkspaceAppHealthUtil.getFindings([
        teamsStatus(
          WorkspaceAppHealthUtil.withMicrosoftTeamsPost(
            signedIn(),
            BOT_REFUSED,
            at(MINUTE),
          ),
        ),
      ]);

    expect(findings).toEqual([
      {
        app: WorkspaceApp.MicrosoftTeams,
        problem: WorkspaceAppProblem.BotRefused,
        title: "Microsoft Teams",
        words:
          WORKSPACE_APP_PROBLEM_WORDS[WorkspaceAppProblem.BotRefused].words,
        fix: WORKSPACE_APP_PROBLEM_WORDS[WorkspaceAppProblem.BotRefused].fix,
        values: {
          app: "Microsoft Teams",
          code: "401 Unauthorized",
          error: "401 Unauthorized",
        },
        times: { since: iso(MINUTE) },
        guidePath: WORKSPACE_APP_GUIDES[WorkspaceApp.MicrosoftTeams].fix,
      },
    ]);
    expect(findings[0]!.fix).toContain("MICROSOFT_TEAMS_APP_CLIENT_ID");
    expect(findings[0]!.fix).toContain("Azure Bot");
  });

  test("is kept, read back whole, and forgotten with the settings", () => {
    const refused: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsPost(
        signedIn(),
        BOT_REFUSED,
        at(MINUTE),
      );

    expect(
      WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(
        WorkspaceAppHealthUtil.toJSON(refused),
      ),
    ).toEqual(refused);
    expect(
      WorkspaceAppHealthUtil.getCurrentMicrosoftTeamsEntry(refused, "teams-2"),
    ).toMatchObject({
      botRefusedSince: null,
      lastBotRefusedAt: null,
      botRefusal: null,
    });
  });
});

describe("the tokens Teams sends the bot (#13057)", () => {
  const OTHER_APP_ID: string = "9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d";
  const SERVER_APP_ID: string = "3f1a8c52-7d0e-4b9a-9d61-2c4b5e6f7a80";
  const INCOMING_FINGERPRINT: string = "incoming-1";
  const FOR_ANOTHER_APP: MicrosoftTeamsIncomingOutcome = {
    isAccepted: false,
    problem: WorkspaceAppProblem.BotAppIdMismatch,
    refusal: OTHER_APP_ID,
  };
  const FROM_THE_OTHER_CLOUD: MicrosoftTeamsIncomingOutcome = {
    isAccepted: false,
    problem: WorkspaceAppProblem.BotCloudMismatch,
    refusal: "https://api.botframework.us",
  };

  function signedIn(): MicrosoftTeamsAppHealthEntry {
    return WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
      WorkspaceAppHealthUtil.getCurrentMicrosoftTeamsEntry(
        WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(null),
        TEAMS_FINGERPRINT,
        INCOMING_FINGERPRINT,
      ),
      { isSignedIn: true },
      at(0),
    );
  }

  // Tokens as the server records them: each one that is news.
  function after(
    tokens: Array<{ offset: number; outcome: MicrosoftTeamsIncomingOutcome }>,
    from: MicrosoftTeamsAppHealthEntry = signedIn(),
  ): MicrosoftTeamsAppHealthEntry {
    let entry: MicrosoftTeamsAppHealthEntry = from;

    for (const token of tokens) {
      const now: Date = at(token.offset);

      if (
        WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingNews(
          entry,
          token.outcome,
          now,
        )
      ) {
        entry = WorkspaceAppHealthUtil.withMicrosoftTeamsIncoming(
          entry,
          token.outcome,
          now,
        );
      }
    }

    return entry;
  }

  function statusWithClientId(
    entry: MicrosoftTeamsAppHealthEntry,
  ): WorkspaceAppStatus {
    return WorkspaceAppHealthUtil.getMicrosoftTeamsStatus({
      settings: allSet(WorkspaceApp.MicrosoftTeams),
      entry: entry,
      clientId: SERVER_APP_ID,
    });
  }

  test("three refused, however close together or far apart, with none accepted: the Teams app fails, since the first; one accepted clears it", () => {
    const twice: MicrosoftTeamsAppHealthEntry = after([
      { offset: MINUTE, outcome: FOR_ANOTHER_APP },
      { offset: MINUTE + 1000, outcome: FOR_ANOTHER_APP },
    ]);

    expect(twice.incomingRefusedCount).toBe(2);
    expect(WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingRefused(twice)).toBe(
      false,
    );
    expect(statusWithClientId(twice)).toMatchObject({
      state: WorkspaceAppState.Working,
      failures: [],
    });

    // A day later, the third: refusals of signed tokens are never strays.
    const thrice: MicrosoftTeamsAppHealthEntry = after(
      [{ offset: 24 * HOUR, outcome: FOR_ANOTHER_APP }],
      twice,
    );

    expect(statusWithClientId(thrice)).toEqual({
      app: WorkspaceApp.MicrosoftTeams,
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.BotAppIdMismatch,
          since: iso(MINUTE),
          code: OTHER_APP_ID,
          error: null,
          setting: null,
          appId: SERVER_APP_ID,
        },
      ],
      lastWorkedAt: iso(0),
      lastCheckedAt: null,
      checkProblem: null,
    });

    const accepted: MicrosoftTeamsAppHealthEntry = after(
      [{ offset: 25 * HOUR, outcome: { isAccepted: true } }],
      thrice,
    );

    expect(accepted).toMatchObject({
      incomingRefusedSince: null,
      lastIncomingRefusedAt: null,
      incomingRefusedCount: 0,
      incomingProblem: null,
      incomingRefusal: null,
    });
    expect(statusWithClientId(accepted).state).toBe(WorkspaceAppState.Working);
  });

  test("a token accepted in between starts the count again", () => {
    const entry: MicrosoftTeamsAppHealthEntry = after([
      { offset: MINUTE, outcome: FOR_ANOTHER_APP },
      { offset: 2 * MINUTE, outcome: FOR_ANOTHER_APP },
      { offset: 3 * MINUTE, outcome: { isAccepted: true } },
      { offset: 4 * MINUTE, outcome: FOR_ANOTHER_APP },
    ]);

    expect(entry.incomingRefusedSince).toBe(iso(4 * MINUTE));
    expect(entry.incomingRefusedCount).toBe(1);
    expect(statusWithClientId(entry).state).toBe(WorkspaceAppState.Working);
  });

  test("news: each refusal until they fail, then another reason or app ID every few minutes and the same hourly; an accepted token only while refusals are noted", () => {
    const fine: MicrosoftTeamsAppHealthEntry = signedIn();

    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingNews(
        fine,
        { isAccepted: true },
        at(MINUTE),
      ),
    ).toBe(false);

    const failing: MicrosoftTeamsAppHealthEntry = after([
      { offset: MINUTE, outcome: FOR_ANOTHER_APP },
      { offset: MINUTE + 1, outcome: FOR_ANOTHER_APP },
      { offset: MINUTE + 2, outcome: FOR_ANOTHER_APP },
    ]);

    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingRefused(failing),
    ).toBe(true);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingNews(
        failing,
        FOR_ANOTHER_APP,
        at(30 * MINUTE),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingNews(
        failing,
        FOR_ANOTHER_APP,
        at(2 * MINUTE + HOUR),
      ),
    ).toBe(true);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingNews(
        failing,
        FROM_THE_OTHER_CLOUD,
        at(3 * MINUTE),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingNews(
        failing,
        FROM_THE_OTHER_CLOUD,
        at(7 * MINUTE),
      ),
    ).toBe(true);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsIncomingNews(
        failing,
        { isAccepted: true },
        at(2 * MINUTE),
      ),
    ).toBe(true);

    // The last reason is the one said; the run is still one, since the first.
    const changed: MicrosoftTeamsAppHealthEntry = after(
      [{ offset: 7 * MINUTE, outcome: FROM_THE_OTHER_CLOUD }],
      failing,
    );

    expect(statusWithClientId(changed).failures).toEqual([
      {
        problem: WorkspaceAppProblem.BotCloudMismatch,
        since: iso(MINUTE),
        code: "https://api.botframework.us",
        error: null,
        setting: null,
      },
    ]);
  });

  test("OneUptime Health's findings: the app ID the tokens are for beside the server's, or the other cloud's Bot Framework", () => {
    const forAnotherApp: Array<WorkspaceAppFinding> =
      WorkspaceAppHealthUtil.getFindings([
        statusWithClientId(
          after([
            { offset: MINUTE, outcome: FOR_ANOTHER_APP },
            { offset: 2 * MINUTE, outcome: FOR_ANOTHER_APP },
            { offset: 3 * MINUTE, outcome: FOR_ANOTHER_APP },
          ]),
        ),
      ]);

    expect(forAnotherApp).toEqual([
      {
        app: WorkspaceApp.MicrosoftTeams,
        problem: WorkspaceAppProblem.BotAppIdMismatch,
        title: "Microsoft Teams",
        words:
          WORKSPACE_APP_PROBLEM_WORDS[WorkspaceAppProblem.BotAppIdMismatch]
            .words,
        fix: WORKSPACE_APP_PROBLEM_WORDS[WorkspaceAppProblem.BotAppIdMismatch]
          .fix,
        values: {
          app: "Microsoft Teams",
          code: OTHER_APP_ID,
          error: OTHER_APP_ID,
          appId: SERVER_APP_ID,
        },
        times: { since: iso(MINUTE) },
        guidePath: WORKSPACE_APP_GUIDES[WorkspaceApp.MicrosoftTeams].fix,
      },
    ]);
    expect(
      fillTemplate(forAnotherApp[0]!.words, {
        ...forAnotherApp[0]!.values,
        since: "then",
      }),
    ).toBe(
      `Microsoft Teams has sent this server messages for the app ID ${OTHER_APP_ID} since then, not for MICROSOFT_TEAMS_APP_CLIENT_ID (${SERVER_APP_ID}), so the bot refuses them: buttons, commands and install events from Teams do nothing in any project.`,
    );
    expect(forAnotherApp[0]!.fix).toContain("Azure Bot");
    expect(forAnotherApp[0]!.fix).toContain("MICROSOFT_TEAMS_APP_CLIENT_ID");

    const fromTheOtherCloud: Array<WorkspaceAppFinding> =
      WorkspaceAppHealthUtil.getFindings([
        statusWithClientId(
          after([
            { offset: MINUTE, outcome: FROM_THE_OTHER_CLOUD },
            { offset: 2 * MINUTE, outcome: FROM_THE_OTHER_CLOUD },
            { offset: 3 * MINUTE, outcome: FROM_THE_OTHER_CLOUD },
          ]),
        ),
      ]);

    expect(fromTheOtherCloud[0]).toMatchObject({
      problem: WorkspaceAppProblem.BotCloudMismatch,
      values: {
        app: "Microsoft Teams",
        code: "https://api.botframework.us",
        error: "https://api.botframework.us",
      },
    });
    expect(fromTheOtherCloud[0]!.values).not.toHaveProperty("appId");
    expect(fromTheOtherCloud[0]!.fix).toContain("MICROSOFT_TEAMS_CLOUD");
    expect(fromTheOtherCloud[0]!.fix).toContain("gcc-high");
  });

  test("a status made without the server's app ID still reads whole", () => {
    const failing: WorkspaceAppStatus = teamsStatus(
      after([
        { offset: MINUTE, outcome: FOR_ANOTHER_APP },
        { offset: 2 * MINUTE, outcome: FOR_ANOTHER_APP },
        { offset: 3 * MINUTE, outcome: FOR_ANOTHER_APP },
      ]),
    );
    const finding: WorkspaceAppFinding = WorkspaceAppHealthUtil.getFindings([
      failing,
    ])[0]!;

    expect(
      fillTemplate(finding.words, { ...finding.values, since: "then" }),
    ).not.toContain("{{");
  });

  test("kept with a mark of the settings tokens are checked with: a new client secret keeps them, a new app ID or cloud forgets them", () => {
    const failing: MicrosoftTeamsAppHealthEntry = after([
      { offset: MINUTE, outcome: FOR_ANOTHER_APP },
      { offset: 2 * MINUTE, outcome: FOR_ANOTHER_APP },
      { offset: 3 * MINUTE, outcome: FOR_ANOTHER_APP },
    ]);
    const stored: unknown = JSON.parse(
      JSON.stringify(WorkspaceAppHealthUtil.toJSON(failing)),
    );

    expect(WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(stored)).toEqual(
      failing,
    );

    // Only the client secret changed: the rest is forgotten, the tokens' refusals are not.
    const newSecret: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.getCurrentMicrosoftTeamsEntry(
        failing,
        "teams-2",
        INCOMING_FINGERPRINT,
      );

    expect(newSecret).toMatchObject({
      fingerprint: "teams-2",
      lastSignedInAt: null,
      incomingFingerprint: INCOMING_FINGERPRINT,
      incomingRefusedSince: iso(MINUTE),
      incomingRefusedCount: 3,
      incomingProblem: WorkspaceAppProblem.BotAppIdMismatch,
      incomingRefusal: OTHER_APP_ID,
    });

    const newAppId: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.getCurrentMicrosoftTeamsEntry(
        failing,
        "teams-2",
        "incoming-2",
      );

    expect(newAppId).toMatchObject({
      incomingFingerprint: "incoming-2",
      incomingRefusedSince: null,
      lastIncomingRefusedAt: null,
      incomingRefusedCount: 0,
      incomingProblem: null,
      incomingRefusal: null,
    });
  });

  test("an entry kept before #13057 loses nothing, and a run read back only whole", () => {
    const before: JSONObject = {
      fingerprint: TEAMS_FINGERPRINT,
      lastSignedInAt: iso(0),
      botRefusedSince: iso(MINUTE),
      lastBotRefusedAt: iso(MINUTE),
      botRefusal: "401 Unauthorized",
    };
    const upgraded: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.getCurrentMicrosoftTeamsEntry(
        WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(before),
        TEAMS_FINGERPRINT,
        INCOMING_FINGERPRINT,
      );

    expect(upgraded).toMatchObject({
      lastSignedInAt: iso(0),
      botRefusedSince: iso(MINUTE),
      botRefusal: "401 Unauthorized",
      incomingFingerprint: INCOMING_FINGERPRINT,
      incomingRefusedCount: 0,
    });

    for (const broken of [
      // No start.
      {
        lastIncomingRefusedAt: iso(MINUTE),
        incomingRefusedCount: 5,
        incomingProblem: WorkspaceAppProblem.BotAppIdMismatch,
      },
      // A reason the tokens cannot give.
      {
        incomingRefusedSince: iso(MINUTE),
        lastIncomingRefusedAt: iso(MINUTE),
        incomingRefusedCount: 5,
        incomingProblem: WorkspaceAppProblem.SecretExpired,
      },
    ]) {
      expect(
        WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(broken),
      ).toMatchObject({
        incomingRefusedSince: null,
        lastIncomingRefusedAt: null,
        incomingRefusedCount: 0,
        incomingProblem: null,
        incomingRefusal: null,
      });
    }
  });

  test("the server's app ID is read back in a browser beside the failure", () => {
    const status: WorkspaceAppStatus = statusWithClientId(
      after([
        { offset: MINUTE, outcome: FOR_ANOTHER_APP },
        { offset: 2 * MINUTE, outcome: FOR_ANOTHER_APP },
        { offset: 3 * MINUTE, outcome: FOR_ANOTHER_APP },
      ]),
    );

    expect(
      WorkspaceAppHealthUtil.parseStatuses(
        JSON.parse(JSON.stringify([status])),
      ),
    ).toEqual([status]);
  });
});

describe("the server's own check of its Teams app", () => {
  test("due at once with settings never checked; then daily while it works, hourly while it fails", () => {
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsCheckDue(emptyTeams(), at(0)),
    ).toBe(true);

    const working: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsCheck(
        emptyTeams(),
        { isSignedIn: true },
        at(0),
      );

    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsCheckDue(
        working,
        at(MICROSOFT_TEAMS_CHECK_INTERVAL_MS - MINUTE),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsCheckDue(
        working,
        at(MICROSOFT_TEAMS_CHECK_INTERVAL_MS),
      ),
    ).toBe(true);

    const failing: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsCheck(
        working,
        refused(EXPIRED),
        at(MICROSOFT_TEAMS_CHECK_INTERVAL_MS),
      );

    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsCheckDue(
        failing,
        at(MICROSOFT_TEAMS_CHECK_INTERVAL_MS + 59 * MINUTE),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsCheckDue(
        failing,
        at(
          MICROSOFT_TEAMS_CHECK_INTERVAL_MS +
            MICROSOFT_TEAMS_RECHECK_INTERVAL_MS,
        ),
      ),
    ).toBe(true);
  });

  test("a post's sign-in counts as a check: a server that posts is not asked again", () => {
    const checked: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsCheck(
        emptyTeams(),
        { isSignedIn: true },
        at(0),
      );
    const posted: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
        checked,
        { isSignedIn: true },
        at(20 * HOUR),
      );

    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsCheckDue(posted, at(30 * HOUR)),
    ).toBe(false);
  });

  test("a check that could not ask says why, never that the app works, and is made again within the hour", () => {
    const working: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsCheck(
        emptyTeams(),
        { isSignedIn: true },
        at(0),
      );
    const unanswered: MicrosoftTeamsAppHealthEntry =
      WorkspaceAppHealthUtil.withMicrosoftTeamsCheck(
        working,
        refused(new Error("Network request failed")),
        at(MICROSOFT_TEAMS_CHECK_INTERVAL_MS),
      );

    expect(unanswered).toMatchObject({
      lastSignedInAt: iso(0),
      lastCheckedAt: iso(MICROSOFT_TEAMS_CHECK_INTERVAL_MS),
      checkProblem: "Network request failed",
      failingSince: null,
    });
    expect(teamsStatus(unanswered)).toMatchObject({
      state: WorkspaceAppState.Untested,
      failures: [],
      checkProblem: "Network request failed",
      lastCheckedAt: iso(MICROSOFT_TEAMS_CHECK_INTERVAL_MS),
    });
    expect(
      WorkspaceAppHealthUtil.isMicrosoftTeamsCheckDue(
        unanswered,
        at(MICROSOFT_TEAMS_CHECK_INTERVAL_MS + HOUR),
      ),
    ).toBe(true);

    // A post's sign-in since says more than the check that could not ask.
    expect(
      teamsStatus(
        WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
          unanswered,
          { isSignedIn: true },
          at(MICROSOFT_TEAMS_CHECK_INTERVAL_MS + MINUTE),
        ),
      ).state,
    ).toBe(WorkspaceAppState.Working);
  });
});

describe("where an app stands, from its settings", () => {
  test.each([WorkspaceApp.Slack, WorkspaceApp.MicrosoftTeams])(
    "%s: none set is not set up, whatever was learned before",
    (app: WorkspaceApp) => {
      const status: WorkspaceAppStatus =
        app === WorkspaceApp.Slack
          ? WorkspaceAppHealthUtil.getSlackStatus({
              settings: noneSet(app),
              entry: slackAfter(refusedEveryMinute(0, 10)),
            })
          : WorkspaceAppHealthUtil.getMicrosoftTeamsStatus({
              settings: noneSet(app),
              entry: emptyTeams(),
            });

      expect(status).toEqual({
        app: app,
        state: WorkspaceAppState.NotSetUp,
        failures: [],
        lastWorkedAt: null,
        lastCheckedAt: null,
        checkProblem: null,
      });
    },
  );

  test("some set and some not: failing, naming every one that is not", () => {
    const status: WorkspaceAppStatus =
      WorkspaceAppHealthUtil.getMicrosoftTeamsStatus({
        settings: [
          { name: "MICROSOFT_TEAMS_APP_CLIENT_ID", isSet: true },
          { name: "MICROSOFT_TEAMS_APP_CLIENT_SECRET", isSet: false },
          { name: "MICROSOFT_TEAMS_APP_TENANT_ID", isSet: false },
        ],
        entry: emptyTeams(),
      });

    expect(status).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.SettingMissing,
          since: null,
          setting:
            "MICROSOFT_TEAMS_APP_CLIENT_SECRET, MICROSOFT_TEAMS_APP_TENANT_ID",
        },
      ],
    });
  });

  test("all set, and nothing learned yet: not checked yet", () => {
    expect(slackStatus(emptySlack()).state).toBe(WorkspaceAppState.Untested);
    expect(teamsStatus(emptyTeams()).state).toBe(WorkspaceAppState.Untested);
  });
});

describe("both apps, as the Server Setup check", () => {
  const notSetUp: WorkspaceAppStatus = WorkspaceAppHealthUtil.getSlackStatus({
    settings: noneSet(WorkspaceApp.Slack),
    entry: emptySlack(),
  });
  const working: WorkspaceAppStatus = teamsStatus(
    WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
      emptyTeams(),
      { isSignedIn: true },
      at(HOUR),
    ),
  );
  const failing: WorkspaceAppStatus = slackStatus(
    slackAfter(refusedEveryMinute(0, 10)),
  );
  const untested: WorkspaceAppStatus = slackStatus(emptySlack());

  test("neither set up: not set up", () => {
    expect(
      WorkspaceAppHealthUtil.summarize([
        notSetUp,
        { ...notSetUp, app: WorkspaceApp.MicrosoftTeams },
      ]),
    ).toEqual({ state: WorkspaceAppState.NotSetUp, time: null });
  });

  test("one failing: failing, since its first failure", () => {
    expect(WorkspaceAppHealthUtil.summarize([failing, working])).toEqual({
      state: WorkspaceAppState.Failing,
      time: iso(0),
    });
  });

  test("one not checked yet: not checked yet", () => {
    expect(WorkspaceAppHealthUtil.summarize([untested, working])).toEqual({
      state: WorkspaceAppState.Untested,
      time: null,
    });
  });

  test("each that is set up works: working, when one last did", () => {
    expect(WorkspaceAppHealthUtil.summarize([notSetUp, working])).toEqual({
      state: WorkspaceAppState.Working,
      time: iso(HOUR),
    });
  });

  test("the row's lines: each failure, when it last worked, or why it is not checked", () => {
    expect(WorkspaceAppHealthUtil.getSetupLines(failing)).toEqual([
      {
        template:
          WORKSPACE_APP_PROBLEM_WORDS[WorkspaceAppProblem.SigningSecretRefused]
            .words,
        values: { app: "Slack" },
        times: { since: iso(0) },
      },
    ]);
    expect(WorkspaceAppHealthUtil.getSetupLines(working)).toEqual([
      {
        template: WORKSPACE_APP_SETUP_WORDS.lastWorked,
        values: { app: "Microsoft Teams" },
        times: { time: iso(HOUR) },
      },
    ]);
    expect(WorkspaceAppHealthUtil.getSetupLines(untested)).toEqual([
      {
        template: WORKSPACE_APP_SETUP_WORDS.slackNotChecked,
        values: {},
        times: {},
      },
    ]);
    expect(
      WorkspaceAppHealthUtil.getSetupLines(teamsStatus(emptyTeams())),
    ).toEqual([
      {
        template: WORKSPACE_APP_SETUP_WORDS.microsoftTeamsNotChecked,
        values: {},
        times: {},
      },
    ]);
    expect(WorkspaceAppHealthUtil.getSetupLines(notSetUp)).toEqual([]);
  });

  test("its guides: how to set an app up, or how to fix it", () => {
    expect(WorkspaceAppHealthUtil.getSetupGuide(notSetUp)).toBe(
      WORKSPACE_APP_GUIDES[WorkspaceApp.Slack].setUp,
    );
    expect(WorkspaceAppHealthUtil.getSetupGuide(failing)).toBe(
      WORKSPACE_APP_GUIDES[WorkspaceApp.Slack].fix,
    );
  });

  test("read back in a browser as the server sent them; what is not an app is left out", () => {
    const sent: Array<WorkspaceAppStatus> = [failing, working];

    expect(
      WorkspaceAppHealthUtil.parseStatuses(JSON.parse(JSON.stringify(sent))),
    ).toEqual(sent);
    expect(
      WorkspaceAppHealthUtil.parseStatuses([
        null,
        { app: "mattermost", state: "working" },
        { app: "slack", state: "on fire" },
        { ...failing, failures: [{ problem: "who knows" }] },
      ]),
    ).toEqual([{ ...failing, failures: [] }]);
    expect(WorkspaceAppHealthUtil.parseStatuses("nothing")).toEqual([]);
  });
});

describe("OneUptime Health's findings", () => {
  test("an expired Teams secret: Entra's code and since when, the fix that names the secret, and the guide", () => {
    const status: WorkspaceAppStatus = teamsStatus(
      WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
        emptyTeams(),
        refused(EXPIRED),
        at(0),
      ),
    );
    const findings: Array<WorkspaceAppFinding> =
      WorkspaceAppHealthUtil.getFindings([status]);

    expect(findings).toEqual([
      {
        app: WorkspaceApp.MicrosoftTeams,
        problem: WorkspaceAppProblem.SecretExpired,
        title: "Microsoft Teams",
        words:
          WORKSPACE_APP_PROBLEM_WORDS[WorkspaceAppProblem.SecretExpired].words,
        fix: WORKSPACE_APP_PROBLEM_WORDS[WorkspaceAppProblem.SecretExpired].fix,
        values: {
          app: "Microsoft Teams",
          code: "AADSTS7000222",
          error:
            "AADSTS7000222: The provided client secret keys for app '3f1a8c52-7d0e-4b9a-9d61-2c4b5e6f7a80' are expired.",
        },
        times: { since: iso(0) },
        guidePath: WORKSPACE_APP_GUIDES[WorkspaceApp.MicrosoftTeams].fix,
      },
    ]);
    expect(findings[0]!.fix).toContain("MICROSOFT_TEAMS_APP_CLIENT_SECRET");
    expect(findings[0]!.fix.toLowerCase()).toContain("new client secret");
  });

  test("none while every app works, is not set up or is not checked yet", () => {
    expect(
      WorkspaceAppHealthUtil.getFindings([
        slackStatus(emptySlack()),
        teamsStatus(
          WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
            emptyTeams(),
            { isSignedIn: true },
            at(0),
          ),
        ),
      ]),
    ).toEqual([]);
    expect(WorkspaceAppHealthUtil.getFindings(undefined)).toEqual([]);
  });

  test("a refusal kept with no reason still reads whole", () => {
    const findings: Array<WorkspaceAppFinding> =
      WorkspaceAppHealthUtil.getFindings([
        {
          app: WorkspaceApp.MicrosoftTeams,
          state: WorkspaceAppState.Failing,
          failures: [
            {
              problem: WorkspaceAppProblem.SignInRefused,
              since: iso(0),
              code: null,
              error: null,
              setting: null,
            },
          ],
          lastWorkedAt: null,
          lastCheckedAt: null,
          checkProblem: null,
        },
      ]);

    expect(
      fillTemplate(findings[0]!.words, {
        ...findings[0]!.values,
        since: "then",
      }),
    ).not.toContain("{{");
  });

  test("every problem's words name the app's trouble, and its fix uses no value its words do not", () => {
    for (const problem of Object.values(WorkspaceAppProblem)) {
      const words: { words: string; fix: string } =
        WORKSPACE_APP_PROBLEM_WORDS[problem];
      const placeholders: Array<string> = getTemplatePlaceholders(words.words);

      for (const placeholder of getTemplatePlaceholders(words.fix)) {
        expect({
          problem,
          placeholder,
          inWords: placeholders.includes(placeholder),
        }).toEqual({
          problem,
          placeholder,
          inWords: true,
        });
      }

      expect(words.words.endsWith(".")).toBe(true);
      expect(words.fix.endsWith(".")).toBe(true);
    }

    expect(Object.values(WORKSPACE_APP_TITLES)).toEqual([
      "Slack",
      "Microsoft Teams",
    ]);
  });
});

describe("the guides", () => {
  const HEADING_LINE: RegExp = /^#{1,6} /;
  const DOCS: string = path.join(
    __dirname,
    "../../../../App/FeatureSet/Docs/Content/en",
  );

  test("each is a docs page this server serves, at a heading it has", () => {
    for (const guides of Object.values(WORKSPACE_APP_GUIDES)) {
      for (const guide of [guides.setUp, guides.fix]) {
        expect(guide.startsWith("/docs/")).toBe(true);

        const [page, anchor] = guide.replace("/docs/", "").split("#");
        const markdown: string = fs.readFileSync(
          path.join(DOCS, `${page}.md`),
          "utf8",
        );

        if (!anchor) {
          continue;
        }

        const headings: Array<string> = markdown
          .split("\n")
          .filter((line: string): boolean => {
            return HEADING_LINE.test(line);
          })
          .map((line: string): string => {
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

  test("the Bot Framework refusing the bot is in the Teams guide, with its fix (#13054)", () => {
    const markdown: string = fs.readFileSync(
      path.join(DOCS, "self-hosted/microsoft-teams-integration.md"),
      "utf8",
    );

    for (const words of ["`BotNotRegistered`", "**App Tenant ID**"]) {
      expect(markdown).toContain(words);
    }
  });

  test("each Entra code OneUptime has words for is in the Teams guide, with its fix", () => {
    const markdown: string = fs.readFileSync(
      path.join(DOCS, "self-hosted/microsoft-teams-integration.md"),
      "utf8",
    );

    for (const code of [
      "AADSTS7000222",
      "AADSTS7000215",
      "AADSTS700016",
      "AADSTS90002",
      "AADSTS900023",
      "AADSTS7000112",
    ]) {
      expect(markdown).toContain(`\`${code}\``);
    }
  });
});

describe("what is kept", () => {
  test("an entry is read whole from whatever was stored, and never keeps a secret", () => {
    expect(
      WorkspaceAppHealthUtil.readSlackEntry({
        signingSecretFingerprint: 42,
        lastAcceptedAt: "not a date",
        refusedCount: -3,
        exchangeError: "  bad_client_secret  ",
      }),
    ).toEqual({
      ...WorkspaceAppHealthUtil.readSlackEntry(null),
      exchangeError: "bad_client_secret",
    });
    expect(
      WorkspaceAppHealthUtil.readMicrosoftTeamsEntry({
        problem: "on fire",
        lastSignedInAt: iso(0),
      }),
    ).toEqual({
      ...WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(null),
      lastSignedInAt: iso(0),
    });

    const stored: string = JSON.stringify(
      WorkspaceAppHealthUtil.toJSON(
        WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
          emptyTeams(),
          refused(EXPIRED),
          at(0),
        ),
      ),
    );

    expect(stored).not.toContain("Trace ID");
    expect(stored).not.toContain("0c7f5c0e-8a1b-4a3e-9d2b-5f6e7a8b9c00");
  });

  test("the setup lines and the titles are all English with their own placeholders", () => {
    const lines: Array<WorkspaceAppSetupLine> = [
      {
        template: WORKSPACE_APP_SETUP_WORDS.microsoftTeamsCouldNotCheck,
        values: { problem: "no answer" },
        times: { time: iso(0) },
      },
    ];

    for (const line of lines) {
      expect(getTemplatePlaceholders(line.template).sort()).toEqual(
        [...Object.keys(line.values), ...Object.keys(line.times)].sort(),
      );
    }
  });
});
