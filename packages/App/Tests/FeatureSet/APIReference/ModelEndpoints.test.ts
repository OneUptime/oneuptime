import ModelServiceHandler from "../../../FeatureSet/APIReference/Service/Model";
import { makeT } from "../../../FeatureSet/APIReference/Utils/I18n";
import {
  DrawnModelEndpoint,
  ModelEndpoint,
  getDescribedModelEndpoints,
  getModelEndpoints,
} from "../../../FeatureSet/APIReference/Utils/ModelEndpoints";
import {
  PAGE_FIXTURES,
  countOccurrences,
  renderPage,
} from "./ReferenceFixtures";
import AllModelTypes from "Common/Models/DatabaseModels/Index";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import NetworkSiteAssignmentRule from "Common/Models/DatabaseModels/NetworkSiteAssignmentRule";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyUserOverride from "Common/Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import StatusPageGroup from "Common/Models/DatabaseModels/StatusPageGroup";
import MoveInListUtil, {
  MOVE_IN_LIST_ROUTE,
  MoveInListResult,
  NUMBERED_LIST_TABLES,
} from "Common/Types/Database/MoveInList";
import { getStateListOfTable } from "Common/Utils/StateOrder";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import ScheduleLayersSaveUtil, {
  SCHEDULE_LAYERS_READ_ROUTE,
  SCHEDULE_LAYERS_SAVE_ROUTE,
  ScheduleLayersSaveRequest,
  ScheduleLayersSaveResult,
} from "Common/Types/OnCallDutyPolicy/ScheduleLayersSave";
import { USER_OVERRIDE_END_NOW_ROUTE } from "Common/Types/OnCallDutyPolicy/UserOverrideEdit";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "Common/Types/Docs/DocsLanguage";
import { describe, expect, it, jest } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The routes a resource answers beside its own operations, on its API
 * Reference page (issue #9038): an on-call schedule's layers read and saved
 * in one call, a user override ended now (issue #7899), and the move of a
 * record of an ordered list to another record's place (issue #9613) - every
 * list put in order, the five numbered ones and the drag-ordered ones. Each
 * is drawn from Utils/ModelEndpoints, so these hold that list to the server
 * - the routes it registers, the requests it reads - and the page to the
 * list.
 */

jest.mock("../../../FeatureSet/APIReference/Utils/Config", () => {
  const nodePath: typeof path = jest.requireActual("path") as typeof path;
  const root: string = nodePath.resolve(
    __dirname,
    "../../../FeatureSet/APIReference",
  );
  return {
    ViewsPath: nodePath.join(root, "views"),
    StaticPath: nodePath.join(root, "Static"),
    CodeExamplesPath: nodePath.join(root, "CodeExamples"),
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    Host: "",
    HttpProtocol: "https://",
  };
});

const SCHEDULE_PATH: string =
  new OnCallDutyPolicySchedule().crudApiPath!.toString();
const OVERRIDE_PATH: string =
  new OnCallDutyPolicyUserOverride().crudApiPath!.toString();

const COMMON_ROOT: string = path.resolve(__dirname, "../../../../Common");
const LOCALES_ROOT: string = path.resolve(
  __dirname,
  "../../../FeatureSet/APIReference/Locales",
);

function readCommon(relative: string): string {
  return fs.readFileSync(path.join(COMMON_ROOT, relative), "utf8");
}

function endpointsOf(crudApiPath: string): Array<DrawnModelEndpoint> {
  return getModelEndpoints({
    crudApiPath: crudApiPath,
    apiPath: `/api${crudApiPath}`,
    exampleObjectID: "9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d",
  });
}

function byId(
  endpoints: Array<DrawnModelEndpoint>,
  id: string,
): DrawnModelEndpoint {
  const found: DrawnModelEndpoint | undefined = endpoints.find(
    (endpoint: DrawnModelEndpoint) => {
      return endpoint.id === id;
    },
  );

  if (!found) {
    throw new Error(`No endpoint ${id}`);
  }

  return found;
}

// Every locale key an endpoint's section draws, as the page asks for it.
function keysOf(endpoint: ModelEndpoint): Array<string> {
  return [
    endpoint.headingKey,
    endpoint.introKey,
    endpoint.requestTitleKey,
    endpoint.idDescriptionKey,
    ...endpoint.bodyFields.map((field: { descriptionKey: string }) => {
      return field.descriptionKey;
    }),
    ...endpoint.refusalKeys,
  ].map((key: string) => {
    return `pages.modelEndpoints.${key}`;
  });
}

const DESCRIBED: Array<ModelEndpoint> = Object.values(
  getDescribedModelEndpoints(),
).flat();

type ModelType = { new (): BaseModel; name: string };

// Every resource whose records make up ordered lists, and its list's column.
const LIST_RESOURCES: Array<{
  model: BaseModel;
  path: string;
  column: string;
}> = (AllModelTypes as unknown as Array<ModelType>)
  .map((modelType: ModelType) => {
    const model: BaseModel = new modelType();

    return {
      model: model,
      path: model.crudApiPath?.toString() || "",
      column: MoveInListUtil.getListColumn(model) || "",
    };
  })
  .filter((resource: { path: string; column: string }): boolean => {
    return Boolean(resource.path && resource.column);
  });

describe("the endpoints a resource has beside its own", () => {
  it("are the schedule's layers read and saved, an override ended now, and every ordered list's move", () => {
    expect(Object.keys(getDescribedModelEndpoints()).sort()).toEqual(
      [
        SCHEDULE_PATH,
        OVERRIDE_PATH,
        ...LIST_RESOURCES.map((resource: { path: string }): string => {
          return resource.path;
        }),
      ].sort(),
    );

    const schedule: Array<DrawnModelEndpoint> = endpointsOf(SCHEDULE_PATH);
    expect(
      schedule.map((endpoint: DrawnModelEndpoint) => {
        return `${endpoint.method} ${endpoint.path}`;
      }),
    ).toEqual([
      "GET /api/on-call-duty-policy-schedule/:id/layers",
      "POST /api/on-call-duty-policy-schedule/:id/save-layers",
    ]);

    expect(
      endpointsOf(OVERRIDE_PATH).map((endpoint: DrawnModelEndpoint) => {
        return `${endpoint.method} ${endpoint.path}`;
      }),
    ).toEqual(["POST /api/on-call-duty-policy-user-override/:id/end-now"]);
  });

  it("are none for a resource with nothing beside its own operations", () => {
    expect(endpointsOf("/monitor")).toEqual([]);
    expect(endpointsOf("")).toEqual([]);
  });

  it("are the routes the server registers, under the resource's own path", () => {
    expect(byId(endpointsOf(SCHEDULE_PATH), "read-layers").route).toBe(
      SCHEDULE_LAYERS_READ_ROUTE,
    );
    expect(byId(endpointsOf(SCHEDULE_PATH), "save-layers").route).toBe(
      SCHEDULE_LAYERS_SAVE_ROUTE,
    );
    expect(byId(endpointsOf(OVERRIDE_PATH), "end-now").route).toBe(
      USER_OVERRIDE_END_NOW_ROUTE,
    );

    const scheduleAPI: string = readCommon(
      "Server/API/OnCallDutyPolicyScheduleAPI.ts",
    );
    expect(scheduleAPI).toContain(
      "this.router.get(\n      `${new this.entityType().getCrudApiPath()?.toString()}${SCHEDULE_LAYERS_READ_ROUTE}`",
    );
    expect(scheduleAPI).toContain(
      "this.router.post(\n      `${new this.entityType().getCrudApiPath()?.toString()}${SCHEDULE_LAYERS_SAVE_ROUTE}`",
    );
    expect(
      readCommon("Server/API/OnCallDutyPolicyUserOverrideAPI.ts"),
    ).toContain("USER_OVERRIDE_END_NOW_ROUTE");
  });

  it("give a save the server reads, and the answers it gives", () => {
    const save: DrawnModelEndpoint = byId(
      endpointsOf(SCHEDULE_PATH),
      "save-layers",
    );
    const read: DrawnModelEndpoint = byId(
      endpointsOf(SCHEDULE_PATH),
      "read-layers",
    );

    // The example save is one the server parses as it is written.
    const parsed: ScheduleLayersSaveRequest =
      ScheduleLayersSaveUtil.parseRequest(save.requestBody);
    expect(ScheduleLayersSaveUtil.requestToJSON(parsed)).toEqual(
      save.requestBody,
    );

    // The read answers a save that changes nothing, as the server writes it.
    const answered: ScheduleLayersSaveRequest =
      ScheduleLayersSaveUtil.parseRequest(read.response);
    expect(ScheduleLayersSaveUtil.requestToJSON(answered)).toEqual(
      read.response,
    );
    // Of two layers and two people: the counts a version starts with.
    expect(answered.basedOnVersion.startsWith("1-2-2-")).toBe(true);

    // The save's answer, as the server writes it.
    const result: ScheduleLayersSaveResult =
      ScheduleLayersSaveUtil.resultFromJSON(save.response);
    expect(ScheduleLayersSaveUtil.resultToJSON(result)).toEqual(save.response);
    // The changed layers: one layer of three people.
    expect(result.version.startsWith("1-1-3-")).toBe(true);

    // What save names: the request's own fields.
    expect(
      save.bodyFields.map((field: { name: string }) => {
        return field.name;
      }),
    ).toEqual(Object.keys(save.requestBody || {}));
    expect(read.bodyFields).toEqual([]);
    expect(read.requestBody).toBeUndefined();
  });

  it("give End Now the answer the route sends", () => {
    const endNow: DrawnModelEndpoint = byId(
      endpointsOf(OVERRIDE_PATH),
      "end-now",
    );
    const api: string = readCommon(
      "Server/API/OnCallDutyPolicyUserOverrideAPI.ts",
    );

    expect(Object.keys(endNow.response).sort()).toEqual(["_id", "endsAt"]);
    expect(api).toContain("endsAt: endsAt.toISOString()");
    expect(endNow.requestBody).toBeUndefined();
  });

  it("give request examples for the record, in every language the page offers", () => {
    const save: DrawnModelEndpoint = byId(
      endpointsOf(SCHEDULE_PATH),
      "save-layers",
    );
    const read: DrawnModelEndpoint = byId(
      endpointsOf(SCHEDULE_PATH),
      "read-layers",
    );

    expect(save.codeExamples.curl).toContain(
      '-X POST "https://oneuptime.com/api/on-call-duty-policy-schedule/9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d/save-layers"',
    );
    expect(save.codeExamples.curl).toContain('"basedOnVersion"');
    expect(read.codeExamples.curl).toContain(
      '-X GET "https://oneuptime.com/api/on-call-duty-policy-schedule/9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d/layers"',
    );
    expect(read.codeExamples.requestPreview.body).toBe("");

    for (const language of [
      "javascript",
      "typescript",
      "python",
      "go",
      "java",
      "csharp",
      "php",
      "ruby",
      "rust",
      "powershell",
    ] as const) {
      expect([language, save.codeExamples[language]]).toEqual([
        language,
        expect.stringContaining("/save-layers"),
      ]);
    }
  });
});

describe("the move of an ordered list's record", () => {
  it("is described for the five numbered lists and every drag-ordered list", () => {
    for (const table of NUMBERED_LIST_TABLES) {
      expect(
        LIST_RESOURCES.some((resource: { model: BaseModel }): boolean => {
          return resource.model.tableName === table;
        }),
      ).toBe(true);
    }

    // The drag-ordered lists: 40 since a cost view's groups (CloudCostGroup) joined them.
    expect(LIST_RESOURCES.length).toBe(NUMBERED_LIST_TABLES.length + 40);
    expect(
      LIST_RESOURCES.some((resource: { model: BaseModel }): boolean => {
        return resource.model.tableName === "CloudCostGroup";
      }),
    ).toBe(true);
  });

  it.each(
    LIST_RESOURCES.map(
      (resource: { model: BaseModel; path: string; column: string }) => {
        return [resource.path, resource] as [
          string,
          { model: BaseModel; path: string; column: string },
        ];
      },
    ),
  )(
    "%s: POST /:id/move, its request read and its answer written as the server does",
    (
      _path: string,
      resource: { model: BaseModel; path: string; column: string },
    ) => {
      const endpoints: Array<DrawnModelEndpoint> = endpointsOf(resource.path);

      expect(endpoints).toHaveLength(1);

      const move: DrawnModelEndpoint = endpoints[0]!;

      expect(`${move.method} ${move.path}`).toBe(
        `POST /api${resource.path}/:id/move`,
      );
      expect(move.route).toBe(MOVE_IN_LIST_ROUTE);

      // The example request is one the server reads as it is written.
      expect(
        MoveInListUtil.requestToJSON(
          MoveInListUtil.parseRequest(move.requestBody),
        ),
      ).toEqual(move.requestBody);
      expect(
        move.bodyFields.map((field: { name: string }) => {
          return field.name;
        }),
      ).toEqual(Object.keys(move.requestBody || {}));

      // The answer, as the server writes it: numbers under the list's column.
      const result: MoveInListResult = MoveInListUtil.resultFromJSON(
        move.response,
        resource.column,
      );

      expect(result.changedRows).toHaveLength(2);
      expect(MoveInListUtil.resultToJSON(result, resource.column)).toEqual(
        move.response,
      );
      // The record moved is the one the examples name.
      expect(result.changedRows[0]!.id).toBe(
        "9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d",
      );
      expect(move.codeExamples.curl).toContain(
        `-X POST "https://oneuptime.com/api${resource.path}/9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d/move"`,
      );
      expect(move.codeExamples.curl).toContain('"placeOfId"');

      // Its refusals: the place, the record, the permission - and a path's order.
      expect(move.refusalKeys).toEqual([
        "moveInListPlaceRefused",
        "moveInListRecordNotFound",
        "moveInListNotAllowed",
        ...(getStateListOfTable(resource.model.tableName)?.keepsBuiltInOrder
          ? ["moveInListBuiltInOrder"]
          : []),
      ]);
    },
  );

  it("numbers the example from the top: 1 first, or the highest for a list that counts down", () => {
    const status: DrawnModelEndpoint = endpointsOf(
      new MonitorStatus().crudApiPath!.toString(),
    )[0]!;
    const rule: DrawnModelEndpoint = endpointsOf(
      new NetworkSiteAssignmentRule().crudApiPath!.toString(),
    )[0]!;
    const group: DrawnModelEndpoint = endpointsOf(
      new StatusPageGroup().crudApiPath!.toString(),
    )[0]!;

    expect(status.response).toEqual({
      changedRows: [
        { _id: "9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d", priority: 1 },
        { _id: expect.any(String), priority: 2 },
      ],
    });
    expect(rule.response).toEqual({
      changedRows: [
        { _id: "9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d", priority: 2 },
        { _id: expect.any(String), priority: 1 },
      ],
    });
    expect(group.response).toEqual({
      changedRows: [
        { _id: "9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d", order: 1 },
        { _id: expect.any(String), order: 2 },
      ],
    });
  });

  it("says a path's built-in states keep their order on a move, and no other list's page does", () => {
    expect(
      endpointsOf(new IncidentState().crudApiPath!.toString())[0]!.refusalKeys,
    ).toContain("moveInListBuiltInOrder");
    expect(
      endpointsOf(new MonitorStatus().crudApiPath!.toString())[0]!.refusalKeys,
    ).not.toContain("moveInListBuiltInOrder");
  });

  it("is the route every ordered list's API registers", () => {
    const baseAPI: string = readCommon("Server/API/BaseAPI.ts");

    expect(baseAPI).toContain(
      "if (MoveInListUtil.getListColumn(new this.entityType())) {",
    );
    expect(baseAPI).toContain(
      "`${new this.entityType().getCrudApiPath()?.toString()}${MOVE_IN_LIST_ROUTE}`",
    );
  });
});

describe("their words", () => {
  const keys: Array<string> = Array.from(
    new Set(
      DESCRIBED.flatMap(keysOf).concat([
        "pages.modelEndpoints.refusalsHeading",
      ]),
    ),
  );

  it("are keys of their own strings, which the page writes the prefix of", () => {
    for (const endpoint of DESCRIBED) {
      expect(endpoint.headingKey).not.toContain(".");
    }

    const template: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../FeatureSet/APIReference/views/main/model.ejs",
      ),
      "utf8",
    );
    expect(template).toContain(
      "t('pages.modelEndpoints.' + endpoint.headingKey)",
    );
    expect(template).toContain(
      "t('pages.modelEndpoints.' + field.descriptionKey)",
    );
  });

  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "are written in %s, not left to fall back to English",
    (language: string) => {
      const locale: {
        pages: { modelEndpoints: Record<string, string> };
      } = JSON.parse(
        fs.readFileSync(path.join(LOCALES_ROOT, `${language}.json`), "utf8"),
      );
      const t: (key: string) => string = makeT(language);

      for (const key of keys) {
        const name: string = key.replace("pages.modelEndpoints.", "");
        const written: string | undefined = locale.pages.modelEndpoints[name];

        expect({ language, key, written: typeof written }).toEqual({
          language,
          key,
          written: "string",
        });
        expect(t(key)).not.toBe(key);
      }
    },
  );

  it("name the fields and routes as the API writes them, in every language", () => {
    for (const language of SUPPORTED_DOCS_LANGUAGE_CODES) {
      const t: (key: string) => string = makeT(language);

      expect([
        language,
        t("pages.modelEndpoints.scheduleLayersReadIntro"),
      ]).toEqual([language, expect.stringContaining("basedOnVersion")]);
      expect([language, t("pages.modelEndpoints.layersDescription")]).toEqual([
        language,
        expect.stringContaining("{ layerUserId, userId }"),
      ]);
      expect([
        language,
        t("pages.modelEndpoints.scheduleLayersConflict"),
      ]).toEqual([language, expect.stringMatching(/^409 Conflict/)]);
      expect([
        language,
        t("pages.modelEndpoints.userOverrideEndNowIntro"),
      ]).toEqual([language, expect.stringContaining("endsAt")]);

      // The move: its body field, its answer, and Terraform's write beside it.
      for (const word of ["placeOfId", "changedRows", "_id", "Terraform"]) {
        expect([language, t("pages.modelEndpoints.moveInListIntro")]).toEqual([
          language,
          expect.stringContaining(word),
        ]);
      }

      for (const [key, status] of [
        ["moveInListPlaceRefused", /^400 Bad Request/],
        ["moveInListRecordNotFound", /^404 Not Found/],
        ["moveInListNotAllowed", /^422 Unprocessable Entity/],
        ["moveInListBuiltInOrder", /^400 Bad Request/],
      ] as Array<[string, RegExp]>) {
        expect([language, t(`pages.modelEndpoints.${key}`)]).toEqual([
          language,
          expect.stringMatching(status),
        ]);
      }

      expect([
        language,
        t("pages.modelEndpoints.moveInListPlaceRefused"),
      ]).toEqual([language, expect.stringContaining("placeOfId")]);
    }
  });
});

describe("the model page", () => {
  it("draws a section for each, with its route, fields, refusals and answer", async () => {
    const endpoints: Array<DrawnModelEndpoint> = endpointsOf(SCHEDULE_PATH);
    const html: string = await renderPage({
      ...PAGE_FIXTURES["model"]!,
      pageData: {
        ...PAGE_FIXTURES["model"]!.pageData,
        apiPath: "/api/on-call-duty-policy-schedule",
        moreEndpoints: endpoints,
      },
    });

    expect(html).toContain('id="read-layers"');
    expect(html).toContain('id="save-layers"');
    expect(html).toContain(">Read Layers</h2>");
    expect(html).toContain(">Save Layers</h2>");
    expect(html).toContain("/api/on-call-duty-policy-schedule/:id/layers");
    expect(html).toContain("/api/on-call-duty-policy-schedule/:id/save-layers");

    for (const field of ["basedOnVersion", "layers", "deletedLayerIds"]) {
      expect(html).toContain(`<code class="inline-code">${field}</code>`);
    }

    expect(html).toContain(">Refusals</h4>");
    expect(html).toContain("409 Conflict: the layers changed");
    expect(html).toContain("Save Layers Request");
    expect(html).toContain("&#34;deletedLayers&#34;: 1");

    // After the resource's own operations, before its permissions.
    expect(html.indexOf('id="save-layers"')).toBeGreaterThan(
      html.indexOf('id="delete"'),
    );
    expect(html.indexOf('id="save-layers"')).toBeLessThan(
      html.indexOf(">Permissions</h2>"),
    );
  });

  it("draws them in the reader's language", async () => {
    const html: string = await renderPage(
      {
        ...PAGE_FIXTURES["model"]!,
        pageData: {
          ...PAGE_FIXTURES["model"]!.pageData,
          moreEndpoints: endpointsOf(OVERRIDE_PATH),
        },
      },
      { lang: "de" },
    );

    expect(html).toContain(">Jetzt beenden</h2>");
    expect(html).toContain("ID der Benutzerüberschreibung");
    expect(countOccurrences(html, 'id="end-now"')).toBe(1);
  });

  it("draws none for a resource without them", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(html).not.toContain('id="save-layers"');
    expect(html).not.toContain(">Refusals</h4>");
  });

  it("is handed them by the page's service, for the pages that have them", async () => {
    const pageDataOf: (
      page: string,
    ) => Promise<Record<string, unknown>> = async (
      page: string,
    ): Promise<Record<string, unknown>> => {
      let locals: Record<string, unknown> = {};

      const req: ExpressRequest = {
        params: { lang: "en", page: page },
        originalUrl: `/reference/en/${page}`,
        headers: {},
      } as unknown as ExpressRequest;

      const res: unknown = {
        status: (): unknown => {
          return res;
        },
        render: (
          _view: string,
          renderLocals: Record<string, unknown>,
        ): void => {
          locals = renderLocals;
        },
      };

      await ModelServiceHandler.executeResponse(req, res as ExpressResponse);

      return (locals["pageData"] || {}) as Record<string, unknown>;
    };

    const schedule: Record<string, unknown> = await pageDataOf(
      new OnCallDutyPolicySchedule().getAPIDocumentationPath(),
    );
    const endpoints: Array<DrawnModelEndpoint> = schedule[
      "moreEndpoints"
    ] as Array<DrawnModelEndpoint>;

    expect(
      endpoints.map((endpoint: DrawnModelEndpoint) => {
        return endpoint.path;
      }),
    ).toEqual([
      `${String(schedule["apiPath"])}/:id/layers`,
      `${String(schedule["apiPath"])}/:id/save-layers`,
    ]);
    // The examples name the page's own example record.
    expect(endpoints[1]!.codeExamples.curl).toContain(
      `/${String(schedule["exampleObjectID"])}/save-layers`,
    );

    const override: Record<string, unknown> = await pageDataOf(
      new OnCallDutyPolicyUserOverride().getAPIDocumentationPath(),
    );
    expect(
      (override["moreEndpoints"] as Array<DrawnModelEndpoint>).map(
        (endpoint: DrawnModelEndpoint) => {
          return endpoint.id;
        },
      ),
    ).toEqual(["end-now"]);

    // An ordered list's page: its move, under its own path.
    const status: Record<string, unknown> = await pageDataOf(
      new MonitorStatus().getAPIDocumentationPath(),
    );
    const statusEndpoints: Array<DrawnModelEndpoint> = status[
      "moreEndpoints"
    ] as Array<DrawnModelEndpoint>;

    expect(
      statusEndpoints.map((endpoint: DrawnModelEndpoint) => {
        return endpoint.path;
      }),
    ).toEqual([`${String(status["apiPath"])}/:id/move`]);
    expect(statusEndpoints[0]!.response).toEqual({
      changedRows: [
        { _id: String(status["exampleObjectID"]), priority: 1 },
        { _id: expect.any(String), priority: 2 },
      ],
    });
  }, 120000);
});
