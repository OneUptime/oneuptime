import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import SecurityCaseApi, {
  SecurityApiError,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityCase/SecurityCaseApi";
import SecuritySetupApi from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityOverview/SecuritySetupApi";
import {
  SecuritySetupStatus,
  SecuritySetupTestResult,
  TurnOnRecommendedResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityOverview/SecuritySetupModel";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import {
  DetectionRuleLibraryEntry,
  getRecommendedDetectionRules,
} from "../../../Types/SecurityEvent/DetectionRuleLibrary";
import {
  TurnOnRecommendedAction,
  TurnOnRecommendedPart,
  TurnOnRecommendedReason,
} from "../../../Types/SecurityEvent/TurnOnRecommended";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";

/*
 * HOW SECURITY IS SET UP, AS THE DASHBOARD ASKS AND READS IT (#12636).
 *
 * The Security Overview's setup calls - the pipeline and Get started
 * (getSetupStatus), Turn on recommended (turnOnRecommended) and the
 * simulated attack (runSetupTest) - read their answers with the setup
 * model, which looks the recommended rules up in the detection rule
 * library. They were SecurityCaseApi's, so the model and the library came
 * with every page that reads a case, a record's findings or its events,
 * though none of them makes these calls. They are SecuritySetupApi's now,
 * beside the model (ResourceSecurityFirstLoadBuild.test.ts). What pins it
 * here is that the calls answer as they did: the same routes and bodies,
 * the answer read the same, and a refusal the same error.
 */

const RECOMMENDED: DetectionRuleLibraryEntry =
  getRecommendedDetectionRules()[0]!;

let post: ReturnType<typeof jest.spyOn>;

function answerWith(
  answer: HTTPResponse<JSONObject> | HTTPErrorResponse,
): void {
  post = jest.spyOn(API, "post").mockResolvedValue(answer as never);
}

function request(): { url: URL; data: JSONObject } {
  expect(post).toHaveBeenCalledTimes(1);

  return post.mock.calls[0]![0] as { url: URL; data: JSONObject };
}

beforeEach(() => {
  jest.spyOn(ModelAPI, "getCommonHeaders").mockReturnValue({});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("getSetupStatus", () => {
  test("asks for the setup's status, and reads the answer with the recommended rules not added looked up in the library", async () => {
    answerWith(
      new HTTPResponse<JSONObject>(
        200,
        {
          connections: 2,
          logsSourceEnabled: true,
          telemetrySourcesEnabled: 3,
          eventsLast24Hours: 41,
          lastEventAt: "2026-12-02T08:30:00.000Z",
          enabledRules: 12,
          recommendedRules: 9,
          recommendedRulesOn: 8,
          threatIntelFeeds: 1,
          openCases: 4,
          enabledPlaybooks: 2,
          destinations: 1,
          // One this Dashboard knows, and one only a newer server does.
          recommendedRulesNotAdded: [
            RECOMMENDED.id,
            "a-rule-a-newer-server-recommends",
          ],
        },
        {},
      ),
    );

    const status: SecuritySetupStatus = await SecuritySetupApi.getSetupStatus();

    expect(request().url.toString()).toContain("/security-case/setup/status");
    expect(request().data).toEqual({});
    expect(status).toEqual({
      connections: 2,
      logsSourceEnabled: true,
      telemetrySourcesEnabled: 3,
      eventsLast24Hours: 41,
      lastEventAt: new Date("2026-12-02T08:30:00.000Z"),
      enabledRules: 12,
      recommendedRules: 9,
      recommendedRulesOn: 8,
      threatIntelFeeds: 1,
      openCases: 4,
      enabledPlaybooks: 2,
      destinations: 1,
      recommendedRulesNotAdded: [RECOMMENDED],
    });
  });

  test("reads an answer that says nothing as nothing set up", async () => {
    answerWith(new HTTPResponse<JSONObject>(200, {}, {}));

    const status: SecuritySetupStatus = await SecuritySetupApi.getSetupStatus();

    expect(status.connections).toBe(0);
    expect(status.logsSourceEnabled).toBe(false);
    expect(status.lastEventAt).toBeNull();
    expect(status.recommendedRulesNotAdded).toBeUndefined();
  });
});

describe("turnOnRecommended", () => {
  test("sends which parts to turn on, every one unless told otherwise", async () => {
    answerWith(new HTTPResponse<JSONObject>(200, {}, {}));

    await SecuritySetupApi.turnOnRecommended();

    expect(request().url.toString()).toContain(
      "/security-case/setup/turn-on-recommended",
    );
    expect(request().data).toEqual({
      logs: true,
      detections: true,
      playbook: true,
    });
  });

  test("leaves out a part it is told to, and reads what was done and what could not be", async () => {
    answerWith(
      new HTTPResponse<JSONObject>(
        200,
        {
          rulesAdded: 3,
          rulesTurnedOn: 1,
          logsTurnedOn: false,
          telemetrySourcesTurnedOn: 0,
          playbookAdded: true,
          playbookTurnedOn: false,
          problems: [
            {
              part: TurnOnRecommendedPart.Rule,
              action: TurnOnRecommendedAction.TurnOn,
              name: RECOMMENDED.title,
              reason: TurnOnRecommendedReason.Plan,
              detail: "",
            },
            // A part this Dashboard does not know is left out.
            { part: "a-part-a-newer-server-names" },
          ],
        },
        {},
      ),
    );

    const result: TurnOnRecommendedResult =
      await SecuritySetupApi.turnOnRecommended({ logs: false });

    expect(request().data).toEqual({
      logs: false,
      detections: true,
      playbook: true,
    });
    expect(result).toEqual({
      rulesAdded: 3,
      rulesTurnedOn: 1,
      logsTurnedOn: false,
      telemetrySourcesTurnedOn: 0,
      playbookAdded: true,
      playbookTurnedOn: false,
      problems: [
        {
          part: TurnOnRecommendedPart.Rule,
          action: TurnOnRecommendedAction.TurnOn,
          name: RECOMMENDED.title,
          reason: TurnOnRecommendedReason.Plan,
          detail: "",
        },
      ],
    });
  });
});

describe("runSetupTest", () => {
  test("sends the simulated attack, and reads what it made", async () => {
    answerWith(
      new HTTPResponse<JSONObject>(
        200,
        {
          eventsSent: 12,
          caseId: "6f0d7a52-1c55-4b6a-9e0c-27c1f2a9d001",
          caseNumber: "42",
          ruleAdded: true,
        },
        {},
      ),
    );

    const result: SecuritySetupTestResult =
      await SecuritySetupApi.runSetupTest();

    expect(request().url.toString()).toContain("/security-case/setup/test");
    expect(request().data).toEqual({});
    expect(result).toEqual({
      eventsSent: 12,
      caseId: "6f0d7a52-1c55-4b6a-9e0c-27c1f2a9d001",
      caseNumber: "42",
      ruleAdded: true,
    });
  });
});

const SETUP_CALLS: ReadonlyArray<[string, () => Promise<unknown>]> = [
  [
    "getSetupStatus",
    (): Promise<unknown> => {
      return SecuritySetupApi.getSetupStatus();
    },
  ],
  [
    "turnOnRecommended",
    (): Promise<unknown> => {
      return SecuritySetupApi.turnOnRecommended();
    },
  ],
  [
    "runSetupTest",
    (): Promise<unknown> => {
      return SecuritySetupApi.runSetupTest();
    },
  ],
];

describe("every setup call", () => {
  // Every page that reads a case, a record's findings or its events imports SecurityCaseApi.
  test("is the setup API's, not what those pages read through", () => {
    for (const name of [
      "getSetupStatus",
      "turnOnRecommended",
      "runSetupTest",
    ]) {
      expect([name, name in SecurityCaseApi]).toEqual([name, false]);
      expect([
        name,
        typeof (SecuritySetupApi as unknown as Record<string, unknown>)[name],
      ]).toEqual([name, "function"]);
    }
  });

  test.each(SETUP_CALLS)(
    "%s turns a refusal into the API's sentence and its status, as the Overview words it",
    async (_name: string, call: () => Promise<unknown>) => {
      const refusal: HTTPErrorResponse = new HTTPErrorResponse(
        403,
        { message: "You do not have permission to set up Security Events." },
        {},
      );

      answerWith(refusal);

      const refused: unknown = await call().then(
        (): unknown => {
          return null;
        },
        (error: unknown): unknown => {
          return error;
        },
      );

      expect(refused).toBeInstanceOf(SecurityApiError);
      expect((refused as SecurityApiError).statusCode).toBe(403);
      expect((refused as SecurityApiError).message).toBe(
        API.getFriendlyMessage(refusal),
      );
      expect((refused as SecurityApiError).message).toContain(
        "You do not have permission to set up Security Events",
      );
    },
  );
});
