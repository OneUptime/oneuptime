import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock } from "jest-mock";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertIncidentRule from "../../../Models/DatabaseModels/AlertIncidentRule";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import URL from "../../../Types/API/URL";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertIncidentRuleEngineService, {
  AlertIncidentRuleResult,
  AlertIncidentRuleOutcome,
  doesAlertIncidentRuleOutcomeEndCheck,
  getAlertIncidentRuleLinkedSentence,
} from "../../../Server/Services/AlertIncidentRuleEngineService";
import IncidentAlert from "../../../Models/DatabaseModels/IncidentAlert";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import FindOneByID from "../../../Server/Types/Database/FindOneByID";
import AlertIncidentRuleService from "../../../Server/Services/AlertIncidentRuleService";
import AlertService from "../../../Server/Services/AlertService";
import IncidentAlertService from "../../../Server/Services/IncidentAlertService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentSeverityService from "../../../Server/Services/IncidentSeverityService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import MonitorService from "../../../Server/Services/MonitorService";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import AffectedResourceGroupingKey from "../../../Server/Utils/Rules/AffectedResourceGroupingKey";
import EpisodeGroupingKey, {
  FITTED_KEY_PREFIX,
} from "../../../Server/Utils/Rules/EpisodeGroupingKey";
import RuleSetCache from "../../../Server/Utils/Rules/RuleSetCache";
import { getMaxLengthFromTableColumnType } from "../../../Types/Database/ColumnLength";

function makeIncidentState(data: {
  name: string;
  order: number;
  isCreatedState?: boolean;
  isResolvedState?: boolean;
}): IncidentState {
  const state: IncidentState = new IncidentState();
  state._id = ObjectID.generate().toString();
  state.name = data.name;
  state.order = data.order;
  state.isCreatedState = Boolean(data.isCreatedState);
  state.isResolvedState = Boolean(data.isResolvedState);
  return state;
}

describe("AlertIncidentRuleEngineService grouping into open incidents", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("LinkedToExistingIncident settles worker checks", () => {
    expect(
      doesAlertIncidentRuleOutcomeEndCheck(
        AlertIncidentRuleOutcome.LinkedToExistingIncident,
      ),
    ).toBe(true);
  });

  test("getAlertIncidentRuleLinkedSentence formats immediate and waited link messages", () => {
    expect(
      getAlertIncidentRuleLinkedSentence({
        incidentLabel: "Incident INC-42",
        incidentLink: "https://oneuptime.com/dashboard/p/incidents/i",
        declareAfterInMinutes: 0,
      }).toString(),
    ).toBe(
      "Linked this alert to open **[Incident INC-42](https://oneuptime.com/dashboard/p/incidents/i)** instead of declaring a new incident.",
    );

    expect(
      getAlertIncidentRuleLinkedSentence({
        incidentLabel: "Incident INC-42",
        incidentLink: "https://oneuptime.com/dashboard/p/incidents/i",
        declareAfterInMinutes: 15,
      }).toString(),
    ).toContain("it had stayed unresolved for 15 minutes.");
  });

  test("buildGroupingKey combines enabled dimensions and defaults to 'default' when none enabled", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const monitorId: ObjectID = ObjectID.generate();
    const severityId: ObjectID = ObjectID.generate();
    const labelA: Label = new Label();
    labelA._id = "00000000-0000-0000-0000-00000000000b";
    const labelB: Label = new Label();
    labelB._id = "00000000-0000-0000-0000-00000000000a";

    const alert: Alert = new Alert();
    alert._id = ObjectID.generate().toString();
    alert.projectId = projectId;
    alert.monitorId = monitorId;
    alert.alertSeverityId = severityId;
    alert.title = "Switch 01 interface eth4 down";
    alert.labels = [labelA, labelB];

    const emptyRule: AlertIncidentRule = new AlertIncidentRule();
    expect(
      await AlertIncidentRuleEngineService.buildGroupingKey(alert, emptyRule),
    ).toBe("default");

    jest
      .spyOn(AffectedResourceGroupingKey, "getKeyPartForAlert")
      .mockResolvedValue("resources:NetworkDevice:dev-1");

    const monitorWithLabels: Monitor = new Monitor();
    monitorWithLabels._id = monitorId.toString();
    monitorWithLabels.labels = [labelB];
    jest
      .spyOn(MonitorService, "findOneById")
      .mockResolvedValue(monitorWithLabels);

    const fullRule: AlertIncidentRule = new AlertIncidentRule();
    fullRule.groupByMonitor = true;
    fullRule.groupByAffectedResource = true;
    fullRule.groupBySeverity = true;
    fullRule.groupByAlertTitle = true;
    fullRule.groupByAlertLabels = true;
    fullRule.groupByMonitorLabels = true;

    const key: string = await AlertIncidentRuleEngineService.buildGroupingKey(
      alert,
      fullRule,
    );

    expect(key).toBe(
      [
        `monitor:${monitorId.toString()}`,
        "resources:NetworkDevice:dev-1",
        `severity:${severityId.toString()}`,
        "title:switch X interface ethX down",
        "alertLabels:00000000-0000-0000-0000-00000000000a,00000000-0000-0000-0000-00000000000b",
        "monitorLabels:00000000-0000-0000-0000-00000000000a",
      ].join("|"),
    );
  });

  test("coalesces subsequent related alerts into the first open incident instead of declaring duplicates", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const ruleId: ObjectID = ObjectID.generate();
    const severityId: ObjectID = ObjectID.generate();
    const openState: IncidentState = makeIncidentState({
      name: "Identified",
      order: 1,
      isCreatedState: true,
    });
    const resolvedState: IncidentState = makeIncidentState({
      name: "Resolved",
      order: 3,
      isResolvedState: true,
    });

    const rule: AlertIncidentRule = new AlertIncidentRule();
    rule._id = ruleId.toString();
    rule.projectId = projectId;
    rule.name = "Network Device Outage";
    rule.isEnabled = true;
    rule.declareAfterInMinutes = 0;
    rule.incidentSeverityId = severityId;
    rule.groupAlertsIntoExistingIncident = true;
    rule.groupByAffectedResource = true;
    rule.enableGroupingTimeWindow = true;
    rule.groupingTimeWindowMinutes = 60;

    const alert1: Alert = new Alert();
    alert1._id = ObjectID.generate().toString();
    alert1.projectId = projectId;
    alert1.title = "Switch-01 ping unreachable";
    alert1.createdAt = OneUptimeDate.getCurrentDate();
    alert1.isPrivate = false;

    const alert2: Alert = new Alert();
    alert2._id = ObjectID.generate().toString();
    alert2.projectId = projectId;
    alert2.title = "Switch-01 Gi0/1 down";
    alert2.createdAt = OneUptimeDate.getCurrentDate();
    alert2.isPrivate = false;

    const severity: IncidentSeverity = new IncidentSeverity();
    severity._id = severityId.toString();

    const storedIncidents: Array<Incident> = [];
    const linkedPairs: Array<{ incidentId: string; alertId: string }> = [];

    jest
      .spyOn(RuleSetCache, "findEnabledRules")
      .mockResolvedValue([rule] as never);
    jest
      .spyOn(AffectedResourceGroupingKey, "getKeyPartForAlert")
      .mockResolvedValue("resources:NetworkDevice:sw-01");
    jest
      .spyOn(Semaphore, "lock")
      .mockResolvedValue({} as unknown as SemaphoreMutex);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);
    jest
      .spyOn(AlertService, "findOneById")
      .mockImplementation(async ({ id }: FindOneByID<Alert>) => {
        if (id.toString() === alert1.id!.toString()) {
          return alert1;
        }
        return alert2;
      });
    jest
      .spyOn(IncidentAlertService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(IncidentStateService, "getAllIncidentStates")
      .mockResolvedValue([openState, resolvedState]);
    jest.spyOn(IncidentSeverityService, "findBy").mockResolvedValue([severity]);
    jest.spyOn(IncidentService, "findBy").mockImplementation(async () => {
      return [...storedIncidents];
    });
    const createIncidentSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(IncidentService, "create")
      .mockImplementation(async ({ data }: CreateBy<Incident>) => {
        const created: Incident = data;
        created._id = ObjectID.generate().toString();
        created.incidentNumber = 42;
        created.incidentNumberWithPrefix = "INC-42";
        created.currentIncidentStateId = openState.id!;
        created.createdAt = OneUptimeDate.getCurrentDate();
        storedIncidents.push(created);
        return created;
      });
    jest.spyOn(IncidentService, "findOneById").mockImplementation(async () => {
      return storedIncidents[0] || null;
    });
    jest
      .spyOn(IncidentService, "getIncidentLinkInDashboard")
      .mockResolvedValue(
        URL.fromString("https://oneuptime.com/dashboard/p/incidents/inc-42"),
      );
    const updateLastLinkedExecute: Mock<() => Promise<{ affected: number }>> =
      jest.fn(async () => {
        return { affected: 1 };
      });
    jest.spyOn(IncidentService, "getRepository").mockReturnValue({
      createQueryBuilder: () => {
        return {
          update: () => {
            return {
              set: () => {
                return {
                  where: () => {
                    return { execute: updateLastLinkedExecute };
                  },
                };
              },
            };
          },
        };
      },
    } as never);
    const linkCreateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(IncidentAlertService, "create")
      .mockImplementation(async ({ data }: CreateBy<IncidentAlert>) => {
        linkedPairs.push({
          incidentId: data.incidentId!.toString(),
          alertId: data.alertId!.toString(),
        });
        return data;
      });
    const feedSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue({} as never);

    // Alert 1 opens Incident INC-42.
    const result1: AlertIncidentRuleResult =
      await AlertIncidentRuleEngineService.applyRulesToAlert(alert1);
    expect(result1.outcome).toBe(AlertIncidentRuleOutcome.Declared);
    expect(createIncidentSpy).toHaveBeenCalledTimes(1);
    expect(storedIncidents[0]!.alertIncidentRuleId?.toString()).toBe(
      ruleId.toString(),
    );
    expect(storedIncidents[0]!.alertIncidentGroupingKey).toBe(
      "resources:NetworkDevice:sw-01",
    );

    // Alert 2 attaches to open Incident INC-42 instead of declaring a second incident.
    const result2: AlertIncidentRuleResult =
      await AlertIncidentRuleEngineService.applyRulesToAlert(alert2);
    expect(result2.outcome).toBe(
      AlertIncidentRuleOutcome.LinkedToExistingIncident,
    );
    expect(result2.incidentId?.toString()).toBe(
      storedIncidents[0]!.id!.toString(),
    );
    expect(createIncidentSpy).toHaveBeenCalledTimes(1);
    expect(linkCreateSpy).toHaveBeenCalledTimes(1);
    expect(linkedPairs).toEqual([
      {
        incidentId: storedIncidents[0]!.id!.toString(),
        alertId: alert2.id!.toString(),
      },
    ]);
    expect(updateLastLinkedExecute).toHaveBeenCalledTimes(1);
    expect(feedSpy).toHaveBeenCalledTimes(2);
    expect(
      (feedSpy.mock.calls[1]![0] as { feedInfoInMarkdown: string })
        .feedInfoInMarkdown,
    ).toContain("Linked this alert to open **[Incident INC-42]");
  });

  test("declares a new incident when matching incident is already resolved or outside grouping window", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const ruleId: ObjectID = ObjectID.generate();
    const severityId: ObjectID = ObjectID.generate();
    const openState: IncidentState = makeIncidentState({
      name: "Identified",
      order: 1,
      isCreatedState: true,
    });
    const resolvedState: IncidentState = makeIncidentState({
      name: "Resolved",
      order: 3,
      isResolvedState: true,
    });

    const rule: AlertIncidentRule = new AlertIncidentRule();
    rule._id = ruleId.toString();
    rule.projectId = projectId;
    rule.name = "Grouped rule";
    rule.isEnabled = true;
    rule.declareAfterInMinutes = 0;
    rule.incidentSeverityId = severityId;
    rule.groupAlertsIntoExistingIncident = true;
    rule.enableGroupingTimeWindow = true;
    rule.groupingTimeWindowMinutes = 30;

    const resolvedIncident: Incident = new Incident();
    resolvedIncident._id = ObjectID.generate().toString();
    resolvedIncident.currentIncidentStateId = resolvedState.id!;
    resolvedIncident.lastAlertLinkedAt = OneUptimeDate.getCurrentDate();
    resolvedIncident.createdAt = OneUptimeDate.getCurrentDate();

    const staleOpenIncident: Incident = new Incident();
    staleOpenIncident._id = ObjectID.generate().toString();
    staleOpenIncident.currentIncidentStateId = openState.id!;
    staleOpenIncident.lastAlertLinkedAt = OneUptimeDate.addRemoveMinutes(
      OneUptimeDate.getCurrentDate(),
      -120,
    );
    staleOpenIncident.createdAt = staleOpenIncident.lastAlertLinkedAt;

    const alert: Alert = new Alert();
    alert._id = ObjectID.generate().toString();
    alert.projectId = projectId;
    alert.title = "New failure";
    alert.isPrivate = false;

    const severity: IncidentSeverity = new IncidentSeverity();
    severity._id = severityId.toString();

    jest
      .spyOn(RuleSetCache, "findEnabledRules")
      .mockResolvedValue([rule] as never);
    jest.spyOn(Semaphore, "lock").mockResolvedValue({} as never);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);
    jest.spyOn(AlertService, "findOneById").mockResolvedValue(alert);
    jest
      .spyOn(IncidentAlertService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(IncidentStateService, "getAllIncidentStates")
      .mockResolvedValue([openState, resolvedState]);
    jest.spyOn(IncidentSeverityService, "findBy").mockResolvedValue([severity]);
    jest
      .spyOn(IncidentService, "findBy")
      .mockResolvedValue([resolvedIncident, staleOpenIncident]);

    const newIncidentId: ObjectID = ObjectID.generate();
    const createIncidentSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(IncidentService, "create")
      .mockImplementation(async ({ data }: CreateBy<Incident>) => {
        data._id = newIncidentId.toString();
        return data;
      });
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(null);
    jest
      .spyOn(IncidentService, "getIncidentLinkInDashboard")
      .mockResolvedValue(URL.fromString("https://oneuptime.com/dashboard/p/i"));
    jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue({} as never);

    const result: AlertIncidentRuleResult =
      await AlertIncidentRuleEngineService.applyRulesToAlert(alert);

    expect(result.outcome).toBe(AlertIncidentRuleOutcome.Declared);
    expect(result.incidentId?.toString()).toBe(newIncidentId.toString());
    expect(createIncidentSpy).toHaveBeenCalledTimes(1);
  });

  test("hashes private alert titles in stored alertIncidentGroupingKey", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const ruleId: ObjectID = ObjectID.generate();
    const severityId: ObjectID = ObjectID.generate();
    const openState: IncidentState = makeIncidentState({
      name: "Identified",
      order: 1,
      isCreatedState: true,
    });

    const rule: AlertIncidentRule = new AlertIncidentRule();
    rule._id = ruleId.toString();
    rule.projectId = projectId;
    rule.name = "Private Title Rule";
    rule.isEnabled = true;
    rule.declareAfterInMinutes = 0;
    rule.incidentSeverityId = severityId;
    rule.groupAlertsIntoExistingIncident = true;
    rule.groupByAlertTitle = true;

    const alert: Alert = new Alert();
    alert._id = ObjectID.generate().toString();
    alert.projectId = projectId;
    alert.title = "Secret customer DB 42 down";
    alert.isPrivate = true;

    const severity: IncidentSeverity = new IncidentSeverity();
    severity._id = severityId.toString();

    jest
      .spyOn(RuleSetCache, "findEnabledRules")
      .mockResolvedValue([rule] as never);
    jest.spyOn(Semaphore, "lock").mockResolvedValue({} as never);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);
    jest.spyOn(AlertService, "findOneById").mockResolvedValue(alert);
    jest
      .spyOn(IncidentAlertService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(IncidentStateService, "getAllIncidentStates")
      .mockResolvedValue([openState]);
    jest.spyOn(IncidentSeverityService, "findBy").mockResolvedValue([severity]);
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([]);

    let storedKey: string | undefined;
    jest
      .spyOn(IncidentService, "create")
      .mockImplementation(async ({ data }: CreateBy<Incident>) => {
        storedKey = data.alertIncidentGroupingKey;
        data._id = ObjectID.generate().toString();
        return data;
      });
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(null);
    jest
      .spyOn(IncidentService, "getIncidentLinkInDashboard")
      .mockResolvedValue(URL.fromString("https://oneuptime.com/dashboard/p/i"));
    jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue({} as never);

    await AlertIncidentRuleEngineService.applyRulesToAlert(alert);

    expect(storedKey).toBe(
      EpisodeGroupingKey.getHashedTitlePart({
        projectId: projectId,
        title: alert.title,
      }),
    );
    expect(storedKey).not.toContain("secret");
  });

  test("AlertIncidentRuleService validates groupingTimeWindowMinutes bounds", async () => {
    const checkCreate: (
      data: Record<string, unknown>,
    ) => Promise<void> = async (
      data: Record<string, unknown>,
    ): Promise<void> => {
      await (
        AlertIncidentRuleService as unknown as {
          checkCreateBeforeReferences: (createBy: {
            data: Record<string, unknown>;
          }) => Promise<void>;
        }
      ).checkCreateBeforeReferences({ data });
    };

    await expect(checkCreate({ groupingTimeWindowMinutes: 0 })).rejects.toThrow(
      BadDataException,
    );
    await expect(
      checkCreate({ groupingTimeWindowMinutes: -5 }),
    ).rejects.toThrow(BadDataException);
    await expect(
      checkCreate({ groupingTimeWindowMinutes: 1.5 }),
    ).rejects.toThrow(BadDataException);
    await expect(
      checkCreate({ groupingTimeWindowMinutes: 10081 }),
    ).rejects.toThrow(BadDataException);

    const validData: Record<string, unknown> = {
      groupingTimeWindowMinutes: "45",
    };
    await checkCreate(validData);
    expect(validData["groupingTimeWindowMinutes"]).toBe(45);
  });
});

describe("AlertIncidentRuleEngineService: a grouping key longer than its column", () => {
  /*
   * Incident.alertIncidentGroupingKey holds 500 characters, and
   * DatabaseService refuses a write of more (checkMaxLengthOfFields). A key
   * built from a long alert title, or from many labels, comes to more: the
   * incident was refused, and the rule declared none. The key is fitted to
   * its column as the episode engines fit theirs
   * (EpisodeGroupingKey.fitToColumn, #12125): one that fits is stored as
   * built, so the incidents declared before still match their group, and a
   * longer one as its SHA-256 hash, the same for every alert of the group.
   *
   * IncidentService is stubbed: its create refuses a key longer than the
   * column, as DatabaseService does, and its find keeps to the keys asked
   * for, as the database does.
   */
  const KEY_COLUMN_LENGTH: number = getMaxLengthFromTableColumnType(
    new Incident().getTableColumnMetadata("alertIncidentGroupingKey").type,
  )!;

  // Two titles of one group: only their numbers differ (getTitlePart).
  const longTitle: (percent: string) => string = (percent: string): string => {
    return `Disk on /var/lib/postgresql/data of db-prod-01 is ${percent}% full. ${"The volume holds the write-ahead log and the tables of every service in the region. ".repeat(5)}`.trim();
  };

  interface LongKeyWorld {
    projectId: ObjectID;
    rule: AlertIncidentRule;
    storedIncidents: Array<Incident>;
    linkedPairs: Array<{ incidentId: string; alertId: string }>;
    createIncident: ReturnType<typeof jest.spyOn>;
  }

  function makeLabels(count: number): Array<Label> {
    return Array.from({ length: count }, (_value: unknown, index: number) => {
      const label: Label = new Label();
      label._id = `00000000-0000-4000-8000-${(index + 1).toString().padStart(12, "0")}`;
      return label;
    });
  }

  function makeAlert(data: {
    projectId: ObjectID;
    title: string;
    labels: Array<Label>;
    isPrivate?: boolean;
  }): Alert {
    const alert: Alert = new Alert();
    alert._id = ObjectID.generate().toString();
    alert.projectId = data.projectId;
    alert.title = data.title;
    alert.labels = data.labels;
    alert.isPrivate = Boolean(data.isPrivate);
    alert.createdAt = OneUptimeDate.getCurrentDate();
    return alert;
  }

  // The values a QueryHelper.any condition was given.
  function valuesOf(condition: unknown): Array<string> {
    const parameters: Record<string, unknown> =
      (condition as { objectLiteralParameters?: Record<string, unknown> })
        .objectLiteralParameters || {};

    return (Object.values(parameters) as Array<Array<unknown>>)
      .flat()
      .map((value: unknown): string => {
        return String(value);
      });
  }

  function setUpWorld(data: {
    projectId: ObjectID;
    rule: AlertIncidentRule;
    alerts: Array<Alert>;
    storedIncidents?: Array<Incident>;
  }): LongKeyWorld {
    const openState: IncidentState = makeIncidentState({
      name: "Identified",
      order: 1,
      isCreatedState: true,
    });
    const resolvedState: IncidentState = makeIncidentState({
      name: "Resolved",
      order: 3,
      isResolvedState: true,
    });
    const severity: IncidentSeverity = new IncidentSeverity();
    severity._id = data.rule.incidentSeverityId!.toString();

    const storedIncidents: Array<Incident> = data.storedIncidents || [];
    const linkedPairs: Array<{ incidentId: string; alertId: string }> = [];

    for (const incident of storedIncidents) {
      incident.currentIncidentStateId = openState.id!;
    }

    jest
      .spyOn(RuleSetCache, "findEnabledRules")
      .mockResolvedValue([data.rule] as never);
    jest
      .spyOn(Semaphore, "lock")
      .mockResolvedValue({} as unknown as SemaphoreMutex);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);
    jest
      .spyOn(AlertService, "findOneById")
      .mockImplementation(async ({ id }: FindOneByID<Alert>) => {
        return (
          data.alerts.find((alert: Alert): boolean => {
            return alert.id!.toString() === id.toString();
          }) || null
        );
      });
    jest
      .spyOn(IncidentAlertService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(IncidentStateService, "getAllIncidentStates")
      .mockResolvedValue([openState, resolvedState]);
    jest.spyOn(IncidentSeverityService, "findBy").mockResolvedValue([severity]);
    jest.spyOn(IncidentService, "findBy").mockImplementation((async (findBy: {
      query: Record<string, unknown>;
    }): Promise<Array<Incident>> => {
      const keys: Array<string> = valuesOf(
        findBy.query["alertIncidentGroupingKey"],
      );

      return storedIncidents.filter((incident: Incident): boolean => {
        return (
          incident.alertIncidentRuleId?.toString() ===
            String(findBy.query["alertIncidentRuleId"]) &&
          keys.includes(incident.alertIncidentGroupingKey || "") &&
          Boolean(incident.isPrivate) === findBy.query["isPrivate"]
        );
      });
    }) as never);
    const createIncident: ReturnType<typeof jest.spyOn> = jest
      .spyOn(IncidentService, "create")
      .mockImplementation(async ({ data: created }: CreateBy<Incident>) => {
        const key: string = created.alertIncidentGroupingKey || "";

        // As DatabaseService.checkMaxLengthOfFields refuses it.
        if (key.length > KEY_COLUMN_LENGTH) {
          throw new BadDataException(
            `alertIncidentGroupingKey length cannot be more than ${KEY_COLUMN_LENGTH} characters`,
          );
        }

        created._id = ObjectID.generate().toString();
        created.incidentNumber = 42 + storedIncidents.length;
        created.incidentNumberWithPrefix = `INC-${created.incidentNumber}`;
        created.currentIncidentStateId = openState.id!;
        created.createdAt = OneUptimeDate.getCurrentDate();
        storedIncidents.push(created);
        return created;
      });
    jest
      .spyOn(IncidentService, "findOneById")
      .mockImplementation(async ({ id }: FindOneByID<Incident>) => {
        return (
          storedIncidents.find((incident: Incident): boolean => {
            return incident.id!.toString() === id.toString();
          }) || null
        );
      });
    jest
      .spyOn(IncidentService, "getIncidentLinkInDashboard")
      .mockResolvedValue(
        URL.fromString("https://oneuptime.com/dashboard/p/incidents/inc"),
      );
    jest.spyOn(IncidentService, "getRepository").mockReturnValue({
      createQueryBuilder: () => {
        return {
          update: () => {
            return {
              set: () => {
                return {
                  where: () => {
                    return {
                      execute: async () => {
                        return { affected: 1 };
                      },
                    };
                  },
                };
              },
            };
          },
        };
      },
    } as never);
    jest
      .spyOn(IncidentAlertService, "create")
      .mockImplementation(async ({ data: link }: CreateBy<IncidentAlert>) => {
        linkedPairs.push({
          incidentId: link.incidentId!.toString(),
          alertId: link.alertId!.toString(),
        });
        return link;
      });
    jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue({} as never);

    return {
      projectId: data.projectId,
      rule: data.rule,
      storedIncidents: storedIncidents,
      linkedPairs: linkedPairs,
      createIncident: createIncident,
    };
  }

  function makeRule(data: {
    projectId: ObjectID;
    groupByAlertLabels: boolean;
  }): AlertIncidentRule {
    const rule: AlertIncidentRule = new AlertIncidentRule();
    rule._id = ObjectID.generate().toString();
    rule.projectId = data.projectId;
    rule.name = "Database disks";
    rule.isEnabled = true;
    rule.declareAfterInMinutes = 0;
    rule.incidentSeverityId = ObjectID.generate();
    rule.groupAlertsIntoExistingIncident = true;
    rule.groupByAlertTitle = true;
    rule.groupByAlertLabels = data.groupByAlertLabels;
    rule.enableGroupingTimeWindow = true;
    rule.groupingTimeWindowMinutes = 60;
    return rule;
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("an alert whose key is longer than the column declares its incident, stored with the key's hash", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const rule: AlertIncidentRule = makeRule({
      projectId: projectId,
      groupByAlertLabels: true,
    });
    const alert: Alert = makeAlert({
      projectId: projectId,
      title: longTitle("91"),
      labels: makeLabels(2),
    });
    const world: LongKeyWorld = setUpWorld({
      projectId: projectId,
      rule: rule,
      alerts: [alert],
    });

    const builtKey: string =
      await AlertIncidentRuleEngineService.buildGroupingKey(alert, rule);

    // An alert's title fits its own column; the key it makes does not fit its.
    expect(alert.title!.length).toBeLessThanOrEqual(KEY_COLUMN_LENGTH);
    expect(builtKey.length).toBeGreaterThan(KEY_COLUMN_LENGTH);

    const result: AlertIncidentRuleResult =
      await AlertIncidentRuleEngineService.applyRulesToAlert(alert);

    expect(result.outcome).toBe(AlertIncidentRuleOutcome.Declared);
    expect(world.createIncident).toHaveBeenCalledTimes(1);
    expect(world.storedIncidents).toHaveLength(1);

    const storedKey: string =
      world.storedIncidents[0]!.alertIncidentGroupingKey!;

    expect(storedKey).toBe(EpisodeGroupingKey.fitToColumn(builtKey));
    expect(storedKey.startsWith(FITTED_KEY_PREFIX)).toBe(true);
    expect(storedKey.length).toBeLessThanOrEqual(KEY_COLUMN_LENGTH);
    expect(result.incidentId?.toString()).toBe(
      world.storedIncidents[0]!.id!.toString(),
    );
  });

  test("two alerts of one group whose key is longer than the column are linked to the one incident", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const rule: AlertIncidentRule = makeRule({
      projectId: projectId,
      groupByAlertLabels: true,
    });
    const labels: Array<Label> = makeLabels(2);
    const first: Alert = makeAlert({
      projectId: projectId,
      title: longTitle("91"),
      labels: labels,
    });
    const second: Alert = makeAlert({
      projectId: projectId,
      title: longTitle("95"),
      labels: labels,
    });
    const world: LongKeyWorld = setUpWorld({
      projectId: projectId,
      rule: rule,
      alerts: [first, second],
    });

    const firstKey: string =
      await AlertIncidentRuleEngineService.buildGroupingKey(first, rule);

    // One group: the titles differ only in their numbers.
    expect(
      await AlertIncidentRuleEngineService.buildGroupingKey(second, rule),
    ).toBe(firstKey);
    expect(firstKey.length).toBeGreaterThan(KEY_COLUMN_LENGTH);

    const firstResult: AlertIncidentRuleResult =
      await AlertIncidentRuleEngineService.applyRulesToAlert(first);
    const secondResult: AlertIncidentRuleResult =
      await AlertIncidentRuleEngineService.applyRulesToAlert(second);

    expect(firstResult.outcome).toBe(AlertIncidentRuleOutcome.Declared);
    expect(secondResult.outcome).toBe(
      AlertIncidentRuleOutcome.LinkedToExistingIncident,
    );
    expect(world.createIncident).toHaveBeenCalledTimes(1);
    expect(secondResult.incidentId?.toString()).toBe(
      firstResult.incidentId?.toString(),
    );
    expect(world.linkedPairs).toEqual([
      {
        incidentId: world.storedIncidents[0]!.id!.toString(),
        alertId: second.id!.toString(),
      },
    ]);
  });

  test("a key that fits is stored as built, so an incident declared before still gets the alerts of its group", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const rule: AlertIncidentRule = makeRule({
      projectId: projectId,
      groupByAlertLabels: false,
    });
    const alert: Alert = makeAlert({
      projectId: projectId,
      title: "Checkout API 5xx rate above 2%",
      labels: [],
    });
    const builtKey: string =
      await AlertIncidentRuleEngineService.buildGroupingKey(alert, rule);

    expect(builtKey).toBe("title:checkout api Xxx rate above X%");
    expect(EpisodeGroupingKey.fitToColumn(builtKey)).toBe(builtKey);

    // Declared by the rule before keys were fitted: stored as built.
    const declaredBefore: Incident = new Incident();
    declaredBefore._id = ObjectID.generate().toString();
    declaredBefore.projectId = projectId;
    declaredBefore.alertIncidentRuleId = rule.id!;
    declaredBefore.alertIncidentGroupingKey = builtKey;
    declaredBefore.isPrivate = false;
    declaredBefore.createdAt = OneUptimeDate.getCurrentDate();
    declaredBefore.lastAlertLinkedAt = OneUptimeDate.getCurrentDate();

    const world: LongKeyWorld = setUpWorld({
      projectId: projectId,
      rule: rule,
      alerts: [alert],
      storedIncidents: [declaredBefore],
    });

    const result: AlertIncidentRuleResult =
      await AlertIncidentRuleEngineService.applyRulesToAlert(alert);

    expect(result.outcome).toBe(
      AlertIncidentRuleOutcome.LinkedToExistingIncident,
    );
    expect(result.incidentId?.toString()).toBe(declaredBefore.id!.toString());
    expect(world.createIncident).not.toHaveBeenCalled();
  });

  test("a private alert's key, longer than the column even with its title hashed, is stored fitted, and the next private alert of its group joins its incident", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const rule: AlertIncidentRule = makeRule({
      projectId: projectId,
      groupByAlertLabels: true,
    });
    // Enough labels that the key is long without the title in it.
    const labels: Array<Label> = makeLabels(14);
    const first: Alert = makeAlert({
      projectId: projectId,
      title: "Customer 1041 card vault unreachable",
      labels: labels,
      isPrivate: true,
    });
    const second: Alert = makeAlert({
      projectId: projectId,
      title: "Customer 2203 card vault unreachable",
      labels: labels,
      isPrivate: true,
    });
    const world: LongKeyWorld = setUpWorld({
      projectId: projectId,
      rule: rule,
      alerts: [first, second],
    });

    const builtKey: string =
      await AlertIncidentRuleEngineService.buildGroupingKey(first, rule);
    const keyWithTitleHashed: string = EpisodeGroupingKey.hashTitle({
      groupingKey: builtKey,
      projectId: projectId,
      title: first.title!,
    });

    expect(keyWithTitleHashed.length).toBeGreaterThan(KEY_COLUMN_LENGTH);

    const firstResult: AlertIncidentRuleResult =
      await AlertIncidentRuleEngineService.applyRulesToAlert(first);
    const secondResult: AlertIncidentRuleResult =
      await AlertIncidentRuleEngineService.applyRulesToAlert(second);

    expect(firstResult.outcome).toBe(AlertIncidentRuleOutcome.Declared);
    expect(world.storedIncidents[0]!.alertIncidentGroupingKey).toBe(
      EpisodeGroupingKey.fitToColumn(keyWithTitleHashed),
    );
    expect(secondResult.outcome).toBe(
      AlertIncidentRuleOutcome.LinkedToExistingIncident,
    );
    expect(secondResult.incidentId?.toString()).toBe(
      firstResult.incidentId?.toString(),
    );
    expect(world.createIncident).toHaveBeenCalledTimes(1);
  });
});
