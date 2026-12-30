import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import path from "path";
import RecommendationDismissalUtil, {
  DISMISSAL_NOT_REACHED_MESSAGE,
  DISMISSALS_RESOURCES_PER_READ,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationDismissalUtil";
import RecommendationResourceRegistry, {
  RecommendationResourceDefinition,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationResourceRegistry";
import { CHANGED_BY_THE_FIX } from "../../../../App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthDismissalGate";
import DataStore from "../../../Models/DatabaseModels/DataStore";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import RecommendationDismissal from "../../../Models/DatabaseModels/RecommendationDismissal";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import { MonitorRecommendationResourceType } from "../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "../../../Types/ObjectID";
import RecommendationType from "../../../Types/Recommendation/RecommendationType";
import { SetupHealthRecordKind } from "../../../Types/SetupHealth/SetupHealth";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { readRustModuleSource } from "../../Helpers/RustSource";

/*
 * WHAT WAS DISMISSED OF THE SUGGESTIONS ABOUT A RECORD, ASKED OF THE SERVER
 * (#22148): the Dashboard's side of POST /recommendation-dismissal/read,
 * /dismiss and /restore, and what both sides must know alike - the kinds of
 * suggestions there are, and whose permissions each asks for.
 *
 * Every other suite is answered without a request (Tests/jest.setup.ts);
 * this one tests the real client, and the requests it sends.
 */
jest.unmock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationDismissalUtil",
);

const CLUSTER: ObjectID = new ObjectID("22148000-0000-4000-8000-000000000001");
const DISMISSAL: string = "22148000-0000-4000-8000-0000000000d1";

interface Asked {
  url: string;
  data: JSONObject;
}

let postSpy: SpyInstance<typeof API.post>;
let answer: (asked: Asked) => HTTPErrorResponse | JSONObject;

function asked(): Array<Asked> {
  return postSpy.mock.calls.map((call: Array<unknown>): Asked => {
    const request: { url: unknown; data: JSONObject } = call[0] as {
      url: unknown;
      data: JSONObject;
    };

    return { url: String(request.url), data: request.data };
  });
}

beforeEach(() => {
  jest.spyOn(ModelAPI, "getCommonHeaders").mockReturnValue({});
  answer = (): JSONObject => {
    return {};
  };
  postSpy = jest.spyOn(API, "post").mockImplementation((async (request: {
    url: unknown;
    data: JSONObject;
  }): Promise<unknown> => {
    const body: HTTPErrorResponse | JSONObject = answer({
      url: String(request.url),
      data: request.data,
    });

    return body instanceof HTTPErrorResponse
      ? body
      : new HTTPResponse<JSONObject>(200, body, {});
  }) as never) as unknown as SpyInstance<typeof API.post>;
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("reading what was dismissed", () => {
  test("asks for one kind of suggestion about one record, and hands on what the server tells of it", async () => {
    answer = (): JSONObject => {
      return {
        dismissals: [
          {
            _id: DISMISSAL,
            recommendationId: "Kubernetes:node-not-ready",
            resourceId: CLUSTER.toString(),
            dismissalReason: "Staging",
          },
          {
            _id: "22148000-0000-4000-8000-0000000000d2",
            recommendationId: "Kubernetes:pod-pending",
            resourceId: CLUSTER.toString(),
            dismissalReason: null,
          },
        ],
      };
    };

    const read: Array<RecommendationDismissal> =
      await RecommendationDismissalUtil.getDismissals({
        resourceType: MonitorRecommendationResourceType.Kubernetes,
        resourceId: CLUSTER,
      });

    expect(asked()).toEqual([
      {
        url: expect.stringMatching(/\/recommendation-dismissal\/read$/),
        data: {
          recommendationType: RecommendationType.Monitor,
          resourceType: "Kubernetes",
          resourceIds: [CLUSTER.toString()],
        },
      },
    ]);
    expect(
      read.map((dismissal: RecommendationDismissal) => {
        return {
          id: dismissal.id?.toString(),
          type: dismissal.recommendationType,
          recommendationId: dismissal.recommendationId,
          resourceType: dismissal.resourceType,
          resourceId: dismissal.resourceId?.toString(),
          reason: dismissal.dismissalReason,
        };
      }),
    ).toEqual([
      {
        id: DISMISSAL,
        type: RecommendationType.Monitor,
        recommendationId: "Kubernetes:node-not-ready",
        resourceType: "Kubernetes",
        resourceId: CLUSTER.toString(),
        reason: "Staging",
      },
      {
        id: "22148000-0000-4000-8000-0000000000d2",
        type: RecommendationType.Monitor,
        recommendationId: "Kubernetes:pod-pending",
        resourceType: "Kubernetes",
        resourceId: CLUSTER.toString(),
        reason: undefined,
      },
    ]);
  });

  test("many records go in requests the server takes, one after another, and every answer is kept", async () => {
    answer = (request: Asked): JSONObject => {
      return {
        dismissals: (request.data["resourceIds"] as Array<string>).map(
          (id: string): JSONObject => {
            return {
              _id: ObjectID.generate().toString(),
              recommendationId: "CloudResource:cpu",
              resourceId: id,
              dismissalReason: null,
            };
          },
        ),
      };
    };

    const ids: Array<ObjectID> = Array.from({ length: 1_120 }, () => {
      return ObjectID.generate();
    });
    const read: Array<RecommendationDismissal> =
      await RecommendationDismissalUtil.getDismissalsOfResources({
        resourceType: MonitorRecommendationResourceType.CloudResource,
        resourceIds: ids,
      });

    expect(
      asked().map((request: Asked): number => {
        return (request.data["resourceIds"] as Array<string>).length;
      }),
    ).toEqual([
      DISMISSALS_RESOURCES_PER_READ,
      DISMISSALS_RESOURCES_PER_READ,
      1_120 - 2 * DISMISSALS_RESOURCES_PER_READ,
    ]);
    expect(
      read.map((dismissal: RecommendationDismissal): string => {
        return dismissal.resourceId!.toString();
      }),
    ).toEqual(
      ids.map((id: ObjectID): string => {
        return id.toString();
      }),
    );
  });

  test("no record, no request", async () => {
    expect(
      await RecommendationDismissalUtil.getDismissalsOfResources({
        resourceType: MonitorRecommendationResourceType.CloudResource,
        resourceIds: [],
      }),
    ).toEqual([]);
    expect(postSpy).not.toHaveBeenCalled();
  });

  test("a read that fails fails the answer: nothing dismissed is offered again", async () => {
    const refusal: HTTPErrorResponse = new HTTPErrorResponse(
      422,
      { message: "A team you are on blocks this." },
      {},
    );
    answer = (): HTTPErrorResponse => {
      return refusal;
    };

    await expect(
      RecommendationDismissalUtil.getDismissals({
        resourceType: MonitorRecommendationResourceType.Kubernetes,
        resourceId: CLUSTER,
      }),
    ).rejects.toBe(refusal);
  });
});

describe("dismissing, and bringing back", () => {
  test("names the suggestion and its record, and the reason only when one was typed", async () => {
    const suggestion: {
      recommendationId: string;
      recommendationType: RecommendationType;
      resourceType: string;
      resourceId: ObjectID;
    } = {
      recommendationId: "Kubernetes:node-not-ready",
      recommendationType: RecommendationType.Monitor,
      resourceType: MonitorRecommendationResourceType.Kubernetes,
      resourceId: CLUSTER,
    };

    await RecommendationDismissalUtil.dismiss({
      ...suggestion,
      dismissalReason: "  Staging \n",
    });
    await RecommendationDismissalUtil.dismiss({
      ...suggestion,
      dismissalReason: "   ",
    });
    await RecommendationDismissalUtil.dismiss(suggestion);

    const named: JSONObject = {
      recommendationId: "Kubernetes:node-not-ready",
      recommendationType: "Monitor",
      resourceType: "Kubernetes",
      resourceId: CLUSTER.toString(),
    };

    expect(
      asked().map((request: Asked): JSONObject => {
        expect(request.url).toMatch(/\/recommendation-dismissal\/dismiss$/);
        return request.data;
      }),
    ).toEqual([{ ...named, dismissalReason: "Staging" }, named, named]);
  });

  test("a dismissal somebody restored a moment before is no error", async () => {
    answer = (): JSONObject => {
      return { isRestored: false };
    };

    await RecommendationDismissalUtil.restore(new ObjectID(DISMISSAL));

    expect(asked()).toEqual([
      {
        url: expect.stringMatching(/\/recommendation-dismissal\/restore$/),
        data: { dismissalId: DISMISSAL },
      },
    ]);
  });

  test("what the server refuses is thrown, for the page to say", async () => {
    const refusal: HTTPErrorResponse = new HTTPErrorResponse(
      422,
      { message: DISMISSAL_NOT_REACHED_MESSAGE },
      {},
    );
    answer = (): HTTPErrorResponse => {
      return refusal;
    };

    await expect(
      RecommendationDismissalUtil.restore(new ObjectID(DISMISSAL)),
    ).rejects.toBe(refusal);
  });
});

describe("what the server and the Dashboard both know", () => {
  const SERVER: string = readRustModuleSource(
    path.resolve(
      __dirname,
      "../../../../../rust/crates/ou-domain-platform/src/recommendation_dismissals.rs",
    ),
  );

  test("every resource monitors are recommended for, and the table it is kept in", () => {
    const listed: string = SERVER.match(
      /const MONITORED: [^=]+ = \[([\s\S]*?)\n\];/,
    )![1]!;
    const tables: Record<string, string> = {};

    for (const entry of listed.matchAll(
      /\(\s*"(\w+)",\s*Subject::(?:Record\(\s*"(\w+)"\s*\)|Database),?\s*\)/g,
    )) {
      // A database is opened by the tables Data Observability reads of it.
      tables[entry[1]!] = entry[2] || new DataStore().tableName!;
    }

    expect(tables).toEqual(
      Object.fromEntries(
        RecommendationResourceRegistry.getDefinitions().map(
          (definition: RecommendationResourceDefinition) => {
            return [
              definition.resourceType,
              new definition.modelType().tableName,
            ];
          },
        ),
      ),
    );
    expect(Object.keys(tables).sort()).toEqual(
      Object.values(MonitorRecommendationResourceType).sort(),
    );
  });

  test("what the fix of each Setup Health finding changes", () => {
    // The kind is its table's name but for these two (Suggested::of_finding).
    expect(SERVER).toContain(
      'RecordKind::ProjectSmtpConfig => "ProjectSMTPConfig",',
    );
    expect(SERVER).toContain("RecordKind::User => Subject::Responder,");
    expect(SERVER).toContain("Subject::Responder => Takes::Policy,");
    expect(SERVER).toContain('Self::Policy => ("OnCallDutyPolicy", Update),');
    expect(SERVER).toContain("Self::Change(name) => (name, Update),");

    for (const kind of Object.values(SetupHealthRecordKind)) {
      const changed: string =
        kind === SetupHealthRecordKind.User
          ? new OnCallDutyPolicy().tableName!
          : kind === SetupHealthRecordKind.ProjectSmtpConfig
            ? "ProjectSMTPConfig"
            : kind;

      expect({
        kind,
        changed: new CHANGED_BY_THE_FIX[kind]().tableName,
      }).toEqual({ kind, changed });
    }
  });

  test("whose permissions the other suggestions ask for", () => {
    expect(SERVER).toContain('Self::Monitor => ("Monitor", Create),');
    expect(SERVER).toContain('Self::Check => ("DataCheck", Create),');
    expect(SERVER).toContain('Self::Connection => ("DataAsset", Create),');
  });

  test("how many records one request names, and what is said to somebody whose role stops short of the record", () => {
    expect(SERVER).toContain("const MAX_RECORDS: usize = 1_000;");
    expect(DISMISSALS_RESOURCES_PER_READ).toBeLessThanOrEqual(1_000);
    expect(SERVER).toContain(
      `const NOT_REACHED: &str = "${DISMISSAL_NOT_REACHED_MESSAGE}";`,
    );
  });
});
