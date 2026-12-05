import { ApiRequestOptions } from "../Core/ApiClient";

const mockExecuteApiRequest: jest.Mock = jest.fn();
jest.mock("../Core/ApiClient", () => {
  return {
    ...jest.requireActual("../Core/ApiClient"),
    executeApiRequest: (...args: unknown[]): unknown => {
      return mockExecuteApiRequest(...args);
    },
  };
});

import {
  discoverResources,
  parseGroupByFlag,
  toCountByGroupRows,
} from "../Commands/ResourceCommands";
import { ResourceInfo } from "../Types/CLITypes";
import {
  clearTestCredentials,
  CliRun,
  OTHER_STATE_ID,
  printedJson,
  runCli,
  STATE_ID,
  useTestCredentials,
} from "./Helpers/RunCli";
import Incident from "Common/Models/DatabaseModels/Incident";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import {
  COUNT_BY_GROUP_MAX_COLUMNS,
  COUNT_BY_GROUP_MAX_GROUPS,
} from "Common/Types/Database/CountByGroup";
import { JSONObject } from "Common/Types/JSON";
import { CliOperation } from "Common/Utils/DeveloperDocs/CliCommands";
import { getCountByGroupColumns } from "Common/Utils/DeveloperDocs/CountByGroupFacts";

/*
 * `oneuptime <resource> count-by-group` (#12709): how many records have
 * each value of one to three fields, in the one request the API documents
 * for it (POST <path>/count-by-group) - an incident count by state, a
 * monitor count by status and type. A table of the groups for people,
 * the API's answer whole for a script.
 */

const INCIDENT_FIELDS: Array<string> = getCountByGroupColumns(new Incident());

const ANSWER: JSONObject = {
  groups: [
    { values: { currentIncidentStateId: STATE_ID }, count: 12 },
    { values: { currentIncidentStateId: OTHER_STATE_ID }, count: 3 },
  ],
  hasMore: false,
};

function resource(name: string): ResourceInfo | undefined {
  return discoverResources().find((candidate: ResourceInfo): boolean => {
    return candidate.name === name;
  });
}

function requestsSent(): Array<ApiRequestOptions> {
  return mockExecuteApiRequest.mock.calls.map(
    (call: Array<unknown>): ApiRequestOptions => {
      return call[0] as ApiRequestOptions;
    },
  );
}

describe("count-by-group", () => {
  beforeEach(() => {
    mockExecuteApiRequest.mockReset();
    mockExecuteApiRequest.mockResolvedValue(ANSWER);
    useTestCredentials();
  });

  afterEach(() => {
    clearTestCredentials();
  });

  describe("the fields --group-by names", () => {
    const groupableFields: Array<string> = [
      "currentIncidentStateId",
      "incidentSeverityId",
      "isVisibleOnStatusPage",
    ];

    it("are one to three fields, separated by commas, with spaces around them left out", () => {
      expect(
        parseGroupByFlag({
          value: "currentIncidentStateId",
          resourceName: "incident",
          groupableFields,
        }),
      ).toEqual(["currentIncidentStateId"]);
      expect(
        parseGroupByFlag({
          value: " currentIncidentStateId , incidentSeverityId,",
          resourceName: "incident",
          groupableFields,
        }),
      ).toEqual(["currentIncidentStateId", "incidentSeverityId"]);
      expect(
        parseGroupByFlag({
          value: groupableFields.join(","),
          resourceName: "incident",
          groupableFields,
        }),
      ).toEqual(groupableFields);
    });

    it("are refused when there are none, or more than three, naming the fields that group", () => {
      expect(COUNT_BY_GROUP_MAX_COLUMNS).toBe(3);

      for (const value of ["", " , ", "a,b,c,d"]) {
        expect(() => {
          return parseGroupByFlag({
            value,
            resourceName: "incident",
            groupableFields: [...groupableFields, "a", "b", "c", "d"],
          });
        }).toThrow(
          "--group-by takes from 1 to 3 fields, separated by commas, of these: currentIncidentStateId, incidentSeverityId, isVisibleOnStatusPage, a, b, c, d.",
        );
      }
    });

    it("are refused when one does not group, naming the ones that do", () => {
      expect(() => {
        return parseGroupByFlag({
          value: "currentIncidentStateId,title",
          resourceName: "incident",
          groupableFields,
        });
      }).toThrow(
        'incident can\'t be counted by "title". Group by one of these: currentIncidentStateId, incidentSeverityId, isVisibleOnStatusPage.',
      );
    });

    it("are refused when one is named twice", () => {
      expect(() => {
        return parseGroupByFlag({
          value: "currentIncidentStateId,currentIncidentStateId",
          resourceName: "incident",
          groupableFields,
        });
      }).toThrow("--group-by names each field once.");
    });
  });

  it("puts each group's values under their fields' names, then its count", () => {
    expect(
      toCountByGroupRows({
        groups: [
          {
            values: { currentIncidentStateId: STATE_ID, isVisible: true },
            count: 12,
          },
          { values: { currentIncidentStateId: null }, count: 2 },
        ],
        groupBy: ["currentIncidentStateId", "isVisible"],
      }),
    ).toEqual([
      { currentIncidentStateId: STATE_ID, isVisible: true, count: 12 },
      // A record without the value is a group of its own, its value null.
      { currentIncidentStateId: null, isVisible: null, count: 2 },
    ]);
  });

  it("is a subcommand of the resources the API documents a grouped count for, and of no other", () => {
    expect(resource("incident")?.operations).toContain(
      CliOperation.CountByGroup,
    );
    expect(resource("monitor")?.operations).toContain(
      CliOperation.CountByGroup,
    );
    // Alerts' reads are narrowed in a way the grouped count can't follow (#12670).
    expect(resource("alert")?.operations).not.toContain(
      CliOperation.CountByGroup,
    );
    // Telemetry has no grouped count of records: its API has none.
    expect(resource("log")?.operations).not.toContain(
      CliOperation.CountByGroup,
    );
  });

  it("sends the fields and the query in one request to the resource's count-by-group", async () => {
    const run: CliRun = await runCli([
      "monitor",
      "count-by-group",
      "--group-by",
      "currentMonitorStatusId,monitorType",
      "--query",
      '{"isArchived":false}',
    ]);

    expect(run.errors).toEqual([]);
    expect(run.exitCode).toBeUndefined();
    expect(requestsSent()).toEqual([
      expect.objectContaining({
        apiPath: "/monitor",
        operation: "count-by-group",
        groupBy: ["currentMonitorStatusId", "monitorType"],
        query: { isArchived: false },
      }),
    ]);
  });

  it("sends no query when none is given, so every record the key may read is counted", async () => {
    await runCli([
      "incident",
      "count-by-group",
      "--group-by",
      "currentIncidentStateId",
    ]);

    expect(requestsSent()).toHaveLength(1);
    expect(requestsSent()[0]?.query).toBeUndefined();
    expect(requestsSent()[0]?.groupBy).toEqual(["currentIncidentStateId"]);
  });

  it("prints a table of the groups for people, a row for each, with its count", async () => {
    const run: CliRun = await runCli(
      ["incident", "count-by-group", "--group-by", "currentIncidentStateId"],
      { isTTY: true },
    );
    const table: string = run.printed.join("\n");
    const lines: Array<string> = table.split("\n");

    expect(run.errors).toEqual([]);
    expect(table).toContain("currentIncidentStateId");
    expect(table).toContain("count");
    // The largest first, as OneUptime answers them.
    expect(
      lines.findIndex((line: string): boolean => {
        return line.includes(STATE_ID) && line.includes("12");
      }),
    ).toBeLessThan(
      lines.findIndex((line: string): boolean => {
        return line.includes(OTHER_STATE_ID) && line.includes("3");
      }),
    );
  });

  it("says, on the standard error, when there are more groups than the answer holds", async () => {
    mockExecuteApiRequest.mockResolvedValue({ ...ANSWER, hasMore: true });

    const run: CliRun = await runCli(
      ["incident", "count-by-group", "--group-by", "currentIncidentStateId"],
      { isTTY: true },
    );

    expect(COUNT_BY_GROUP_MAX_GROUPS).toBe(1000);
    expect(run.printed.join("\n")).toContain(STATE_ID);
    expect(run.errors).toEqual([
      "More than 1000 groups: these are the largest 1000. Narrow --query, or group by fewer fields.",
    ]);
    expect(run.exitCode).toBeUndefined();
  });

  it("prints OneUptime's answer whole in JSON, asked for or piped, hasMore and all", async () => {
    const answer: JSONObject = { ...ANSWER, hasMore: true };

    mockExecuteApiRequest.mockResolvedValue(answer);

    for (const [args, isTTY] of [
      [["--json"], true],
      [["-o", "json"], true],
      [[], false],
    ] as Array<[Array<string>, boolean]>) {
      const run: CliRun = await runCli(
        [
          "incident",
          "count-by-group",
          "--group-by",
          "currentIncidentStateId",
          ...args,
        ],
        { isTTY },
      );

      expect({ args, printed: printedJson(run) }).toEqual({
        args,
        printed: answer,
      });
      // A script reads hasMore in the answer: no warning beside it.
      expect({ args, errors: run.errors }).toEqual({ args, errors: [] });
    }
  });

  it("refuses a field that does not group before anything is sent, naming the ones that do", async () => {
    const run: CliRun = await runCli([
      "incident",
      "count-by-group",
      "--group-by",
      "title",
    ]);

    expect(INCIDENT_FIELDS).not.toContain("title");
    expect(run.exitCode).toBe(1);
    expect(run.errors[0]).toBe(
      `Error: incident can't be counted by "title". Group by one of these: ${INCIDENT_FIELDS.join(", ")}.`,
    );
    expect(mockExecuteApiRequest).not.toHaveBeenCalled();
  });

  it("needs --group-by, and lists the fields that group in its help", async () => {
    const missing: CliRun = await runCli(["incident", "count-by-group"]);

    expect(missing.exitCode).toBe(1);
    expect(missing.errors.join("\n")).toContain(
      "required option '--group-by <fields>' not specified",
    );
    expect(mockExecuteApiRequest).not.toHaveBeenCalled();

    const help: CliRun = await runCli(["incident", "count-by-group", "--help"]);
    const text: string = help.printed.join("\n").replace(/\s+/g, " ");

    expect(help.exitCode).toBe(0);
    expect(text).toContain("--group-by <fields>");
    expect(text).toContain("currentIncidentStateId");
    expect(text).toContain("--query <json>");
    expect(INCIDENT_FIELDS).toEqual(
      expect.arrayContaining(["currentIncidentStateId", "incidentSeverityId"]),
    );
    expect(getCountByGroupColumns(new Monitor())).toEqual(
      expect.arrayContaining(["currentMonitorStatusId", "monitorType"]),
    );
  });

  it("says so when OneUptime's answer holds no groups, rather than print a guess", async () => {
    mockExecuteApiRequest.mockResolvedValue({ count: 3 });

    const run: CliRun = await runCli(
      ["incident", "count-by-group", "--group-by", "currentIncidentStateId"],
      { isTTY: true },
    );

    expect(run.exitCode).toBe(1);
    expect(run.errors[0]).toBe(
      "Error: OneUptime's answer to the grouped count held no groups.",
    );
  });

  it("is no subcommand of a resource the API counts by group for none of", async () => {
    const run: CliRun = await runCli([
      "alert",
      "count-by-group",
      "--group-by",
      "currentAlertStateId",
    ]);

    expect(run.exitCode).toBe(1);
    expect(mockExecuteApiRequest).not.toHaveBeenCalled();
  });
});
