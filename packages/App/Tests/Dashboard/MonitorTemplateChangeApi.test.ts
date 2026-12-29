import { beforeEach, describe, expect, test } from "@jest/globals";
import Dictionary from "Common/Types/Dictionary";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import {
  MonitorTemplateChangeKind,
  MonitorTemplateChangeOutcome,
  MonitorTemplateChangeStatus,
  MonitorTemplateChangeView,
} from "Common/Types/Monitor/MonitorTemplateChange";

/*
 * The calls the dialogs that change monitors' template make (issues #11260,
 * #11266): the routes and bodies, with the project's headers, and what is
 * made of the answers - a refusal thrown so the dialog shows its words, and
 * a 2xx answer that does not describe a change never read as "no change".
 * The browser-bound modules it imports are mocked: Common/UI/Config reads
 * `window` at import time.
 */
jest.mock("Common/UI/Config", () => {
  const { default: MockURL } = jest.requireActual("Common/Types/API/URL") as {
    default: { fromString: (value: string) => unknown };
  };
  return {
    __esModule: true,
    APP_API_URL: MockURL.fromString("http://localhost/api"),
  };
});

jest.mock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: jest.fn(),
    },
  };
});

jest.mock("Common/UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: jest.fn(),
      post: jest.fn(),
    },
  };
});

import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import {
  AutoImportRuleMonitorsToMove,
  MONITOR_TEMPLATE_CHANGE_ROUTES,
  getActiveMonitorTemplateChanges,
  getAutoImportRuleMonitorsToMove,
  getMonitorDifferences,
  getMonitorTemplateChange,
  getMonitorTemplateDifferences,
  getProjectMonitorTemplateChanges,
  retryMonitorTemplateChange,
  startMonitorTemplateChange,
  stopMonitorTemplateChange,
  syncOneMonitor,
  unlinkOneMonitor,
} from "../../FeatureSet/Dashboard/src/Components/Monitor/TemplateChange/MonitorTemplateChangeApi";

const getMock: jest.Mock = API.get as unknown as jest.Mock;
const postMock: jest.Mock = API.post as unknown as jest.Mock;
const getCommonHeadersMock: jest.Mock =
  ModelAPI.getCommonHeaders as unknown as jest.Mock;

const TENANT_HEADERS: Dictionary<string> = {
  tenantid: "3f1b6b0e-0000-4000-8000-0000000000aa",
};

const TEMPLATE_ID: string = "50000000-0000-4000-8000-000000000001";
const MONITOR_ID: string = "60000000-0000-4000-8000-000000000001";
const CHANGE_ID: string = "70000000-0000-4000-8000-000000000001";
const OTHER_CHANGE_ID: string = "70000000-0000-4000-8000-000000000002";
const POLICY_ID: string = "80000000-0000-4000-8000-000000000001";
const RULE_ID: string = "90000000-0000-4000-8000-000000000001";

interface CallOptions {
  url: URL;
  data?: JSONObject;
  headers: Dictionary<string>;
}

function lastCall(mock: jest.Mock): CallOptions {
  const calls: Array<Array<unknown>> = mock.mock.calls as Array<Array<unknown>>;
  return calls[calls.length - 1]![0] as CallOptions;
}

const CHANGE: JSONObject = {
  id: CHANGE_ID,
  status: MonitorTemplateChangeStatus.Queued,
  settings: {
    kind: MonitorTemplateChangeKind.Link,
    applyTemplateSettings: true,
    clearTemplateSettings: false,
    deleteTemplateWhenDone: false,
  },
  monitorTemplateId: TEMPLATE_ID,
  progress: { total: 2 },
  lines: [],
};

function ok(body: JSONObject): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(200, body, {});
}

beforeEach(() => {
  getMock.mockReset();
  postMock.mockReset();
  getCommonHeadersMock.mockReset();
  getCommonHeadersMock.mockReturnValue(TENANT_HEADERS);
});

describe("starting a change of many monitors", () => {
  test("posts the template, the settings and the monitors picked, with the project's headers", async () => {
    postMock.mockResolvedValue(ok({ change: CHANGE }));

    const started: { id: string } = await startMonitorTemplateChange({
      monitorTemplateId: TEMPLATE_ID,
      settings: {
        kind: MonitorTemplateChangeKind.Link,
        applyTemplateSettings: true,
        clearTemplateSettings: false,
        deleteTemplateWhenDone: false,
      },
      monitorIds: [MONITOR_ID],
    });

    const call: CallOptions = lastCall(postMock);

    expect(started.id).toBe(CHANGE_ID);
    expect(call.url.toString()).toBe(
      "http://localhost/api/monitor-template-change/start",
    );
    expect(call.headers).toEqual(TENANT_HEADERS);
    expect(call.data).toEqual({
      monitorTemplateId: TEMPLATE_ID,
      settings: {
        kind: MonitorTemplateChangeKind.Link,
        applyTemplateSettings: true,
        clearTemplateSettings: false,
        deleteTemplateWhenDone: false,
      },
      monitorIds: [MONITOR_ID],
    });
  });

  test("a delete that clears its monitors first asks for every monitor linked to the template, none named", async () => {
    postMock.mockResolvedValue(ok({ change: CHANGE }));

    await startMonitorTemplateChange({
      monitorTemplateId: TEMPLATE_ID,
      settings: {
        kind: MonitorTemplateChangeKind.Unlink,
        applyTemplateSettings: false,
        clearTemplateSettings: true,
        deleteTemplateWhenDone: true,
      },
      allLinkedToTemplate: true,
    });

    expect(lastCall(postMock).data).toEqual({
      monitorTemplateId: TEMPLATE_ID,
      settings: {
        kind: MonitorTemplateChangeKind.Unlink,
        applyTemplateSettings: false,
        clearTemplateSettings: true,
        deleteTemplateWhenDone: true,
      },
      allLinkedToTemplate: true,
    });
  });

  test("a sync asks for every monitor linked to the template, with the fields it writes and what it leaves (#16490)", async () => {
    const settings: JSONObject = {
      kind: MonitorTemplateChangeKind.Link,
      applyTemplateSettings: true,
      clearTemplateSettings: false,
      deleteTemplateWhenDone: false,
      sync: { fields: ["monitorSteps"], keepOwnTargets: true },
    };
    postMock.mockResolvedValue(
      ok({ change: { ...CHANGE, settings: settings } }),
    );

    const started: MonitorTemplateChangeView = await startMonitorTemplateChange(
      {
        monitorTemplateId: TEMPLATE_ID,
        settings: {
          kind: MonitorTemplateChangeKind.Link,
          applyTemplateSettings: true,
          clearTemplateSettings: false,
          deleteTemplateWhenDone: false,
          sync: { fields: ["monitorSteps"], keepOwnTargets: true },
        },
        allLinkedToTemplate: true,
      },
    );

    expect(lastCall(postMock).url.toString()).toBe(
      "http://localhost/api/monitor-template-change/start",
    );
    expect(lastCall(postMock).data).toEqual({
      monitorTemplateId: TEMPLATE_ID,
      settings: settings,
      allLinkedToTemplate: true,
    });
    // The dialog that follows it knows it for a sync by the answer.
    expect(started.settings.sync).toEqual({
      fields: ["monitorSteps"],
      keepOwnTargets: true,
    });
  });

  test("an unlink from the Monitors list names no template: each monitor is unlinked from its own", async () => {
    postMock.mockResolvedValue(ok({ change: CHANGE }));

    await startMonitorTemplateChange({
      settings: {
        kind: MonitorTemplateChangeKind.Unlink,
        applyTemplateSettings: false,
        clearTemplateSettings: false,
        deleteTemplateWhenDone: false,
      },
      monitorIds: [MONITOR_ID],
    });

    expect(lastCall(postMock).data).not.toHaveProperty("monitorTemplateId");
  });

  test("a refusal is thrown as it came, for the dialog to say it", async () => {
    const refusal: HTTPErrorResponse = new HTTPErrorResponse(
      400,
      { message: "Pick at most 10,000 monitors." },
      {},
    );
    postMock.mockResolvedValue(refusal);

    await expect(
      startMonitorTemplateChange({
        monitorTemplateId: TEMPLATE_ID,
        settings: {
          kind: MonitorTemplateChangeKind.Link,
          applyTemplateSettings: true,
          clearTemplateSettings: false,
          deleteTemplateWhenDone: false,
        },
        monitorIds: [MONITOR_ID],
      }),
    ).rejects.toBe(refusal);
  });

  test("a 2xx answer that describes no change is not read as one", async () => {
    postMock.mockResolvedValue(ok({}));

    await expect(
      startMonitorTemplateChange({
        monitorTemplateId: TEMPLATE_ID,
        settings: {
          kind: MonitorTemplateChangeKind.Link,
          applyTemplateSettings: true,
          clearTemplateSettings: false,
          deleteTemplateWhenDone: false,
        },
        monitorIds: [MONITOR_ID],
      }),
    ).rejects.toThrow(
      "The answer from the server could not be read. Reload the page, then try again.",
    );
  });
});

describe("following a change", () => {
  test("reads it, its first lines or all of them", async () => {
    getMock.mockResolvedValue(ok({ change: CHANGE }));

    await getMonitorTemplateChange(CHANGE_ID);
    expect(lastCall(getMock).url.toString()).toBe(
      `http://localhost/api/monitor-template-change/change/${CHANGE_ID}`,
    );

    await getMonitorTemplateChange(CHANGE_ID, { allLines: true });
    expect(lastCall(getMock).url.toString()).toBe(
      `http://localhost/api/monitor-template-change/change/${CHANGE_ID}?lines=all`,
    );
    expect(lastCall(getMock).headers).toEqual(TENANT_HEADERS);
  });

  test("stops and retries it", async () => {
    postMock.mockResolvedValue(ok({ change: CHANGE }));

    await stopMonitorTemplateChange(CHANGE_ID);
    expect(lastCall(postMock).url.toString()).toBe(
      `http://localhost/api/monitor-template-change/change/${CHANGE_ID}/stop`,
    );

    await retryMonitorTemplateChange(CHANGE_ID);
    expect(lastCall(postMock).url.toString()).toBe(
      `http://localhost/api/monitor-template-change/change/${CHANGE_ID}/retry`,
    );
  });

  test("lists the template's changes still running, leaving out what it cannot read", async () => {
    getMock.mockResolvedValue(ok({ changes: [CHANGE, { id: 7 }] }));

    const changes: Array<{ id: string }> =
      await getActiveMonitorTemplateChanges(TEMPLATE_ID);

    expect(lastCall(getMock).url.toString()).toBe(
      `http://localhost/api/monitor-template-change/template/${TEMPLATE_ID}/active`,
    );
    expect(
      changes.map((change: { id: string }): string => {
        return change.id;
      }),
    ).toEqual([CHANGE_ID]);
  });
});

describe("one monitor's Unlink from Template, at once", () => {
  test("posts to the template's unlink-monitor route, with whether its criteria are cleared", async () => {
    postMock.mockResolvedValue(
      ok({
        outcome: MonitorTemplateChangeOutcome.Changed,
        resolvedIncidentCount: 2,
        resolvedAlertCount: 1,
      }),
    );

    const result: {
      outcome: MonitorTemplateChangeOutcome;
      resolvedIncidentCount: number;
      resolvedAlertCount: number;
    } = await unlinkOneMonitor({
      monitorTemplateId: TEMPLATE_ID,
      monitorId: MONITOR_ID,
      clearTemplateSettings: true,
    });

    const call: CallOptions = lastCall(postMock);

    expect(call.url.toString()).toBe(
      `http://localhost/api/monitor-template/${TEMPLATE_ID}/unlink-monitor/${MONITOR_ID}`,
    );
    expect(call.data).toEqual({ clearTemplateSettings: true });
    expect(call.headers).toEqual(TENANT_HEADERS);
    expect(result).toEqual({
      outcome: MonitorTemplateChangeOutcome.Changed,
      resolvedIncidentCount: 2,
      resolvedAlertCount: 1,
    });
  });

  test("an answer without counts reads as none resolved, never as a negative or a fraction", async () => {
    postMock.mockResolvedValue(
      ok({
        outcome: MonitorTemplateChangeOutcome.Unchanged,
        resolvedIncidentCount: -3,
        resolvedAlertCount: "x",
      }),
    );

    expect(
      await unlinkOneMonitor({
        monitorTemplateId: TEMPLATE_ID,
        monitorId: MONITOR_ID,
        clearTemplateSettings: false,
      }),
    ).toEqual({
      outcome: MonitorTemplateChangeOutcome.Unchanged,
      resolvedIncidentCount: 0,
      resolvedAlertCount: 0,
    });
  });
});

// One linked monitor given what its template says, at once (#16490).
describe("one monitor's Sync from Template, at once", () => {
  test("posts to the template's sync-to-monitor route whether the monitor keeps what it watches, and answers how many incidents and alerts that resolved", async () => {
    postMock.mockResolvedValue(
      ok({ resolvedIncidentCount: 2, resolvedAlertCount: 1 }),
    );

    const resolvedCount: number = await syncOneMonitor({
      monitorTemplateId: TEMPLATE_ID,
      monitorId: MONITOR_ID,
      keepOwnTargets: true,
    });

    const call: CallOptions = lastCall(postMock);

    expect(call.url.toString()).toBe(
      `http://localhost/api/monitor-template/${TEMPLATE_ID}/sync-to-monitor/${MONITOR_ID}`,
    );
    // No fields named: every field a sync writes unless it is told which.
    expect(call.data).toEqual({ keepOwnTargets: true });
    expect(call.headers).toEqual(TENANT_HEADERS);
    expect(resolvedCount).toBe(3);
  });

  test("names the fields when only some of them are asked for", async () => {
    postMock.mockResolvedValue(ok({}));

    const resolvedCount: number = await syncOneMonitor({
      monitorTemplateId: TEMPLATE_ID,
      monitorId: MONITOR_ID,
      fields: ["monitoringInterval", "minimumProbeAgreement"],
      keepOwnTargets: false,
    });

    expect(lastCall(postMock).data).toEqual({
      fields: ["monitoringInterval", "minimumProbeAgreement"],
      keepOwnTargets: false,
    });
    expect(resolvedCount).toBe(0);
  });

  test("a refusal is thrown as it came, for the dialog to say it", async () => {
    const refusal: HTTPErrorResponse = new HTTPErrorResponse(
      400,
      { message: "This monitor is not linked to the template." },
      {},
    );
    postMock.mockResolvedValue(refusal);

    await expect(
      syncOneMonitor({
        monitorTemplateId: TEMPLATE_ID,
        monitorId: MONITOR_ID,
        keepOwnTargets: true,
      }),
    ).rejects.toBe(refusal);
  });
});

// Which linked monitors do not do what their template says (#16490).
describe("how linked monitors differ from their template", () => {
  test("reads how many differ, and the first of them by name", async () => {
    getMock.mockResolvedValue(
      ok({
        linkedMonitors: 1200,
        criteria: {
          count: 2,
          monitors: [
            { id: MONITOR_ID, name: "core-sw-01" },
            { id: OTHER_CHANGE_ID, name: "core-sw-02" },
          ],
        },
        interval: { count: 0, monitors: [] },
      }),
    );

    expect(await getMonitorTemplateDifferences(TEMPLATE_ID)).toEqual({
      linkedMonitors: 1200,
      criteria: {
        count: 2,
        monitors: [
          { id: MONITOR_ID, name: "core-sw-01" },
          { id: OTHER_CHANGE_ID, name: "core-sw-02" },
        ],
      },
      interval: { count: 0, monitors: [] },
    });
    expect(lastCall(getMock).url.toString()).toBe(
      `http://localhost/api/monitor-template/${TEMPLATE_ID}/differences`,
    );
    expect(lastCall(getMock).headers).toEqual(TENANT_HEADERS);
  });

  test("an answer that says nothing is no monitor that differs", async () => {
    getMock.mockResolvedValue(ok({}));

    expect(await getMonitorTemplateDifferences(TEMPLATE_ID)).toEqual({
      linkedMonitors: 0,
      criteria: { count: 0, monitors: [] },
      interval: { count: 0, monitors: [] },
    });
  });

  test("of one monitor, reads whether its criteria and its interval differ, anything but true as no", async () => {
    getMock.mockResolvedValue(ok({ criteria: true, interval: "yes" }));

    expect(
      await getMonitorDifferences({
        monitorTemplateId: TEMPLATE_ID,
        monitorId: MONITOR_ID,
      }),
    ).toEqual({ criteria: true, interval: false });
    expect(lastCall(getMock).url.toString()).toBe(
      `http://localhost/api/monitor-template/${TEMPLATE_ID}/differences/${MONITOR_ID}`,
    );
    expect(lastCall(getMock).headers).toEqual(TENANT_HEADERS);
  });

  test("a refusal is thrown as it came: the page then says nothing of what it could not compare", async () => {
    const refusal: HTTPErrorResponse = new HTTPErrorResponse(
      403,
      { message: "You do not have permission to read monitors." },
      {},
    );
    getMock.mockResolvedValue(refusal);

    await expect(getMonitorTemplateDifferences(TEMPLATE_ID)).rejects.toBe(
      refusal,
    );
    await expect(
      getMonitorDifferences({
        monitorTemplateId: TEMPLATE_ID,
        monitorId: MONITOR_ID,
      }),
    ).rejects.toBe(refusal);
  });
});

/*
 * The module's routes, each one a call of the module makes (#11574): a link
 * of one monitor is a change too, so the table has no route of its own for
 * one - Link Existing Monitors, Move to Another Template and a sync of every
 * linked monitor start a change, and only Unlink from Template and Sync from
 * Template post a template's own route.
 */
describe("the routes the module calls", () => {
  test("are the change's own routes, one monitor's unlink and sync, and what differs, and no link of one monitor", () => {
    expect(Object.keys(MONITOR_TEMPLATE_CHANGE_ROUTES).sort()).toEqual(
      [
        "activeOfTemplate",
        "autoImportRuleMonitors",
        "change",
        "differences",
        "differencesOfOne",
        "ofProject",
        "retry",
        "start",
        "stop",
        "syncOne",
        "unlinkOne",
      ].sort(),
    );
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES).not.toHaveProperty("linkOne");
  });

  test("build each path with its ids escaped", () => {
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES.start).toBe(
      "/monitor-template-change/start",
    );
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES.change("a/b")).toBe(
      "/monitor-template-change/change/a%2Fb",
    );
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES.activeOfTemplate(TEMPLATE_ID)).toBe(
      `/monitor-template-change/template/${TEMPLATE_ID}/active`,
    );
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES.stop(CHANGE_ID)).toBe(
      `/monitor-template-change/change/${CHANGE_ID}/stop`,
    );
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES.retry(CHANGE_ID)).toBe(
      `/monitor-template-change/change/${CHANGE_ID}/retry`,
    );
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES.unlinkOne("t/1", "m 1")).toBe(
      "/monitor-template/t%2F1/unlink-monitor/m%201",
    );
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES.syncOne("t/1", "m 1")).toBe(
      "/monitor-template/t%2F1/sync-to-monitor/m%201",
    );
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES.differences("t/1")).toBe(
      "/monitor-template/t%2F1/differences",
    );
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES.differencesOfOne("t/1", "m 1")).toBe(
      "/monitor-template/t%2F1/differences/m%201",
    );
  });

  test("no route of the table is a template's link-monitor route", () => {
    const built: Array<string> = [
      MONITOR_TEMPLATE_CHANGE_ROUTES.start,
      MONITOR_TEMPLATE_CHANGE_ROUTES.change(CHANGE_ID),
      MONITOR_TEMPLATE_CHANGE_ROUTES.activeOfTemplate(TEMPLATE_ID),
      MONITOR_TEMPLATE_CHANGE_ROUTES.ofProject,
      MONITOR_TEMPLATE_CHANGE_ROUTES.autoImportRuleMonitors(RULE_ID),
      MONITOR_TEMPLATE_CHANGE_ROUTES.stop(CHANGE_ID),
      MONITOR_TEMPLATE_CHANGE_ROUTES.retry(CHANGE_ID),
      MONITOR_TEMPLATE_CHANGE_ROUTES.unlinkOne(TEMPLATE_ID, MONITOR_ID),
      MONITOR_TEMPLATE_CHANGE_ROUTES.syncOne(TEMPLATE_ID, MONITOR_ID),
      MONITOR_TEMPLATE_CHANGE_ROUTES.differences(TEMPLATE_ID),
      MONITOR_TEMPLATE_CHANGE_ROUTES.differencesOfOne(TEMPLATE_ID, MONITOR_ID),
    ];

    for (const route of built) {
      expect({ route, isLinkOfOne: route.includes("/link-monitor/") }).toEqual({
        route,
        isLinkOfOne: false,
      });
    }
  });
});

describe("the project's changes, for the Monitors list (#11454)", () => {
  test("reads the project's running and recently finished changes, with the project's headers, leaving out what it cannot read", async () => {
    getMock.mockResolvedValue(
      ok({
        changes: [
          CHANGE,
          { id: 7 },
          {
            ...CHANGE,
            id: OTHER_CHANGE_ID,
            status: MonitorTemplateChangeStatus.Completed,
          },
        ],
      }),
    );

    const changes: Array<MonitorTemplateChangeView> =
      await getProjectMonitorTemplateChanges();

    expect(lastCall(getMock).url.toString()).toBe(
      "http://localhost/api/monitor-template-change/project/active",
    );
    expect(lastCall(getMock).headers).toEqual(TENANT_HEADERS);
    expect(
      changes.map((change: MonitorTemplateChangeView): Array<string> => {
        return [change.id, change.status];
      }),
    ).toEqual([
      [CHANGE_ID, MonitorTemplateChangeStatus.Queued],
      [OTHER_CHANGE_ID, MonitorTemplateChangeStatus.Completed],
    ]);
  });

  test("a policy's and a rule's change come with the policy and the rule they move", async () => {
    getMock.mockResolvedValue(
      ok({
        changes: [
          {
            ...CHANGE,
            networkAlertPolicyId: POLICY_ID,
            networkAlertPolicyName: "Core switches",
          },
          {
            ...CHANGE,
            id: OTHER_CHANGE_ID,
            status: MonitorTemplateChangeStatus.Completed,
            autoImportRuleId: RULE_ID,
            autoImportRuleName: "Warehouse switches",
            autoImportRuleMonitorsLeftCount: 3,
          },
        ],
      }),
    );

    const changes: Array<MonitorTemplateChangeView> =
      await getProjectMonitorTemplateChanges();

    expect(
      changes.map((change: MonitorTemplateChangeView) => {
        return {
          policy: [change.networkAlertPolicyId, change.networkAlertPolicyName],
          rule: [change.autoImportRuleId, change.autoImportRuleName],
          isPointed: change.isAutoImportRulePointed,
          left: change.autoImportRuleMonitorsLeftCount,
        };
      }),
    ).toEqual([
      {
        policy: [POLICY_ID, "Core switches"],
        rule: [undefined, undefined],
        isPointed: false,
        left: undefined,
      },
      {
        policy: [undefined, undefined],
        rule: [RULE_ID, "Warehouse switches"],
        isPointed: false,
        left: 3,
      },
    ]);
  });

  test("an answer with no list is no change, never an error", async () => {
    getMock.mockResolvedValue(ok({}));
    expect(await getProjectMonitorTemplateChanges()).toEqual([]);

    getMock.mockResolvedValue(ok({ changes: "none" }));
    expect(await getProjectMonitorTemplateChanges()).toEqual([]);
  });

  test("a refusal is thrown as it came, for the page to leave the list as it was", async () => {
    const refusal: HTTPErrorResponse = new HTTPErrorResponse(
      403,
      { message: "You do not have permission to read monitors." },
      {},
    );
    getMock.mockResolvedValue(refusal);

    await expect(getProjectMonitorTemplateChanges()).rejects.toBe(refusal);
  });
});

describe("what an auto import rule's move would move (#11451)", () => {
  test("asks the rule's route, and reads how many monitors, from which template, and whether a move runs", async () => {
    getMock.mockResolvedValue(
      ok({
        count: 120,
        monitorTemplateId: TEMPLATE_ID,
        monitorTemplateName: "Switches (old)",
        monitorType: "SNMP",
        isMoveRunning: false,
      }),
    );

    const toMove: AutoImportRuleMonitorsToMove =
      await getAutoImportRuleMonitorsToMove(RULE_ID);

    expect(lastCall(getMock).url.toString()).toBe(
      `http://localhost/api/monitor-template-change/auto-import-rule/${RULE_ID}/monitors`,
    );
    expect(lastCall(getMock).headers).toEqual(TENANT_HEADERS);
    expect(toMove).toEqual({
      count: 120,
      monitorTemplateId: TEMPLATE_ID,
      monitorTemplateName: "Switches (old)",
      monitorType: "SNMP",
      isMoveRunning: false,
    });
  });

  test("the rule's id goes into the path escaped", () => {
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES.autoImportRuleMonitors("a/b c")).toBe(
      "/monitor-template-change/auto-import-rule/a%2Fb%20c/monitors",
    );
    expect(MONITOR_TEMPLATE_CHANGE_ROUTES.ofProject).toBe(
      "/monitor-template-change/project/active",
    );
  });

  test("a move already running is said, so the form does not ask for a second", async () => {
    getMock.mockResolvedValue(ok({ count: 40, isMoveRunning: true }));

    expect(await getAutoImportRuleMonitorsToMove(RULE_ID)).toEqual({
      count: 40,
      monitorTemplateId: undefined,
      monitorTemplateName: undefined,
      monitorType: undefined,
      isMoveRunning: true,
    });
  });

  test("a count that is not a whole positive number reads as none, a fraction as the monitors it counts, and anything but true as no move running", async () => {
    const read: Array<number> = [];

    for (const count of [-3, "x", null, 4.7, Number.POSITIVE_INFINITY]) {
      getMock.mockResolvedValue(
        ok({
          count: count as unknown as number,
          monitorTemplateName: "",
          isMoveRunning: "yes",
        }),
      );

      const toMove: AutoImportRuleMonitorsToMove =
        await getAutoImportRuleMonitorsToMove(RULE_ID);

      read.push(toMove.count);
      expect(toMove.monitorTemplateName).toBeUndefined();
      expect(toMove.isMoveRunning).toBe(false);
    }

    expect(read).toEqual([0, 0, 0, 4, 0]);
  });

  test("a refusal is thrown as it came, for the form to save as it was asked", async () => {
    const refusal: HTTPErrorResponse = new HTTPErrorResponse(
      400,
      {
        message:
          "The auto import rule was not found. Reload the page, then try again.",
      },
      {},
    );
    getMock.mockResolvedValue(refusal);

    await expect(getAutoImportRuleMonitorsToMove(RULE_ID)).rejects.toBe(
      refusal,
    );
  });
});

describe("starting an auto import rule's move (#11451)", () => {
  test("posts the rule and the template it moves to, and no monitors: the server finds the rule's", async () => {
    postMock.mockResolvedValue(
      ok({ change: { ...CHANGE, autoImportRuleId: RULE_ID } }),
    );

    const started: MonitorTemplateChangeView = await startMonitorTemplateChange(
      {
        monitorTemplateId: TEMPLATE_ID,
        settings: {
          kind: MonitorTemplateChangeKind.Link,
          applyTemplateSettings: true,
          clearTemplateSettings: false,
          deleteTemplateWhenDone: false,
        },
        autoImportRuleId: RULE_ID,
      },
    );

    expect(started.autoImportRuleId).toBe(RULE_ID);
    expect(lastCall(postMock).url.toString()).toBe(
      "http://localhost/api/monitor-template-change/start",
    );
    expect(lastCall(postMock).data).toEqual({
      monitorTemplateId: TEMPLATE_ID,
      settings: {
        kind: MonitorTemplateChangeKind.Link,
        applyTemplateSettings: true,
        clearTemplateSettings: false,
        deleteTemplateWhenDone: false,
      },
      autoImportRuleId: RULE_ID,
    });
  });

  test("a change that is not a rule's names none", async () => {
    postMock.mockResolvedValue(ok({ change: CHANGE }));

    await startMonitorTemplateChange({
      monitorTemplateId: TEMPLATE_ID,
      settings: {
        kind: MonitorTemplateChangeKind.Link,
        applyTemplateSettings: true,
        clearTemplateSettings: false,
        deleteTemplateWhenDone: false,
      },
      monitorIds: [MONITOR_ID],
      autoImportRuleId: "",
    });

    expect(lastCall(postMock).data).not.toHaveProperty("autoImportRuleId");
  });
});
