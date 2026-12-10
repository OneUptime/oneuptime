import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeLabelRule from "../../../Models/DatabaseModels/AlertEpisodeLabelRule";
import AlertEpisodeOnCallRule from "../../../Models/DatabaseModels/AlertEpisodeOnCallRule";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeLabelRule from "../../../Models/DatabaseModels/IncidentEpisodeLabelRule";
import IncidentEpisodeOnCallRule from "../../../Models/DatabaseModels/IncidentEpisodeOnCallRule";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeLabelRuleEngineService from "../../../Server/Services/AlertEpisodeLabelRuleEngineService";
import AlertEpisodeLabelRuleService from "../../../Server/Services/AlertEpisodeLabelRuleService";
import AlertEpisodeOnCallRuleEngineService from "../../../Server/Services/AlertEpisodeOnCallRuleEngineService";
import AlertEpisodeOnCallRuleService from "../../../Server/Services/AlertEpisodeOnCallRuleService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertGroupingEngineService from "../../../Server/Services/AlertGroupingEngineService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeLabelRuleEngineService from "../../../Server/Services/IncidentEpisodeLabelRuleEngineService";
import IncidentEpisodeLabelRuleService from "../../../Server/Services/IncidentEpisodeLabelRuleService";
import IncidentEpisodeOnCallRuleEngineService from "../../../Server/Services/IncidentEpisodeOnCallRuleEngineService";
import IncidentEpisodeOnCallRuleService from "../../../Server/Services/IncidentEpisodeOnCallRuleService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import LabelService from "../../../Server/Services/LabelService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import ObjectID from "../../../Types/ObjectID";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * THE EPISODE A GROUPING RULE OPENS PAGES, AND "WHEN THIS GOES DOWN" SAYS
 * WHOM (#12124).
 *
 * An alert no on-call rule of its own pages is still paged through the
 * episode a grouping rule opens for it: the episode runs the rule's own
 * on-call policies and those of the episode on-call rules that match it.
 * The monitor's card and Setup health (WhoIsToldService) work out whom it
 * pages without opening one, from what the engines expose read only:
 *
 *   - planNewEpisode: the episode the grouping rule opens, as it is
 *     created - its title and description from the rule's templates, the
 *     record's severity. createNewEpisode starts from it, so the two can't
 *     drift apart.
 *   - planLabels: the labels the episode's label rules add, which its
 *     on-call rules can ask for.
 *   - getMatchingRules: the episode on-call rules that match it and page a
 *     policy, by the very matching applyRulesToEpisode runs.
 *
 * And on create, the labels the episode's label rules add are on the
 * episode its on-call rules are matched on next, in its create's chain, so
 * an episode on-call rule for a label a label rule adds pages - as an
 * alert's on-call rules see the labels its label rules add.
 *
 * The services' reads and writes are stand-ins.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12124000-0000-4000-8000-000000000001",
);
const RECORD_ID: ObjectID = new ObjectID(
  "12124000-0000-4000-8000-000000000002",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "12124000-0000-4000-8000-000000000003",
);
const GROUPING_RULE_ID: ObjectID = new ObjectID(
  "12124000-0000-4000-8000-000000000004",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "12124000-0000-4000-8000-000000000005",
);
const SEVERITY: string = "12124000-0000-4000-8000-0000000000c1";
const OTHER_SEVERITY: string = "12124000-0000-4000-8000-0000000000c2";
const POLICY_A: string = "12124000-0000-4000-8000-0000000000a1";
const POLICY_B: string = "12124000-0000-4000-8000-0000000000a2";
const LABEL_ADDED: string = "12124000-0000-4000-8000-0000000000d1";
const LABEL_EXISTING: string = "12124000-0000-4000-8000-0000000000d2";
const LABEL_OTHER: string = "12124000-0000-4000-8000-0000000000d3";

type AnyFunction = (...args: Array<unknown>) => unknown;

// A service of a case, as its stand-ins see it: methods by name, answering what the real ones do.
type ServiceMethods = Record<string, (...args: Array<unknown>) => unknown>;

interface EpisodeCase {
  noun: string;
  // The record that opens the episode: "Checkout API is down", on Checkout API.
  newRecord: () => BaseModel;
  // A grouping rule titling its episodes "{{monitorName}} outage".
  newGroupingRule: () => BaseModel;
  plan: (record: BaseModel, rule: BaseModel) => BaseModel;
  open: (record: BaseModel, rule: BaseModel) => Promise<unknown>;
  // An episode as its create hands it to the rule engines.
  newEpisode: () => BaseModel;
  severityField: string;
  ruleSeverityField: string;
  episodeService: unknown;
  feedService: unknown;
  feedMethod: string;
  newOnCallRule: () => BaseModel;
  onCallRuleService: unknown;
  getMatchingRules: (
    episode: BaseModel,
    rules: Array<BaseModel>,
  ) => Array<BaseModel>;
  applyOnCallRules: (episode: BaseModel) => Promise<unknown>;
  newLabelRule: () => BaseModel;
  labelRuleService: unknown;
  planLabels: (
    episode: BaseModel,
    rules: Array<BaseModel>,
  ) => { matchedRules: Array<BaseModel>; labelIds: Array<string> };
  applyLabelRules: (episode: BaseModel) => Promise<void>;
}

function newMonitor(): Monitor {
  const monitor: Monitor = new Monitor();
  monitor.id = MONITOR_ID;
  monitor.name = "Checkout API";
  return monitor;
}

const CASES: Array<EpisodeCase> = [
  {
    noun: "alert",
    newRecord: (): Alert => {
      const alert: Alert = new Alert();
      alert.id = RECORD_ID;
      alert.projectId = PROJECT_ID;
      alert.title = "Checkout API is down";
      alert.description = "Checkout API answers 503.";
      alert.monitor = newMonitor();
      alert.monitorId = MONITOR_ID;
      const severity: AlertSeverity = new AlertSeverity();
      severity.id = new ObjectID(SEVERITY);
      severity.name = "Warning";
      alert.alertSeverity = severity;
      alert.alertSeverityId = new ObjectID(SEVERITY);
      return alert;
    },
    newGroupingRule: (): AlertGroupingRule => {
      const rule: AlertGroupingRule = new AlertGroupingRule();
      rule.id = GROUPING_RULE_ID;
      rule.projectId = PROJECT_ID;
      rule.name = "Checkout outages";
      rule.episodeTitleTemplate = "{{monitorName}} outage";
      rule.episodeDescriptionTemplate = "{{alertTitle}} ({{alertCount}})";
      return rule;
    },
    plan: (record: BaseModel, rule: BaseModel): BaseModel => {
      return AlertGroupingEngineService.planNewEpisode({
        alert: record as Alert,
        rule: rule as AlertGroupingRule,
      });
    },
    open: (record: BaseModel, rule: BaseModel): Promise<unknown> => {
      return (
        AlertGroupingEngineService as unknown as Record<string, AnyFunction>
      )["createNewEpisode"]!.call(
        AlertGroupingEngineService,
        record,
        rule,
        "grouping-key",
      ) as Promise<unknown>;
    },
    newEpisode: (): AlertEpisode => {
      return new AlertEpisode();
    },
    severityField: "alertSeverityId",
    ruleSeverityField: "alertSeverities",
    episodeService: AlertEpisodeService,
    feedService: AlertEpisodeFeedService,
    feedMethod: "createAlertEpisodeFeedItem",
    newOnCallRule: (): AlertEpisodeOnCallRule => {
      return new AlertEpisodeOnCallRule();
    },
    onCallRuleService: AlertEpisodeOnCallRuleService,
    getMatchingRules: (
      episode: BaseModel,
      rules: Array<BaseModel>,
    ): Array<BaseModel> => {
      return AlertEpisodeOnCallRuleEngineService.getMatchingRules({
        episode: episode as AlertEpisode,
        rules: rules as Array<AlertEpisodeOnCallRule>,
      });
    },
    applyOnCallRules: (episode: BaseModel): Promise<unknown> => {
      return AlertEpisodeOnCallRuleEngineService.applyRulesToEpisode(
        episode as AlertEpisode,
      );
    },
    newLabelRule: (): AlertEpisodeLabelRule => {
      return new AlertEpisodeLabelRule();
    },
    labelRuleService: AlertEpisodeLabelRuleService,
    planLabels: (
      episode: BaseModel,
      rules: Array<BaseModel>,
    ): { matchedRules: Array<BaseModel>; labelIds: Array<string> } => {
      return AlertEpisodeLabelRuleEngineService.planLabels({
        episode: episode as AlertEpisode,
        rules: rules as Array<AlertEpisodeLabelRule>,
      });
    },
    applyLabelRules: (episode: BaseModel): Promise<void> => {
      return AlertEpisodeLabelRuleEngineService.applyRulesToEpisode(
        episode as AlertEpisode,
      );
    },
  },
  {
    noun: "incident",
    newRecord: (): Incident => {
      const incident: Incident = new Incident();
      incident.id = RECORD_ID;
      incident.projectId = PROJECT_ID;
      incident.title = "Checkout API is down";
      incident.description = "Checkout API answers 503.";
      incident.monitors = [newMonitor()];
      const severity: IncidentSeverity = new IncidentSeverity();
      severity.id = new ObjectID(SEVERITY);
      severity.name = "Critical";
      incident.incidentSeverity = severity;
      incident.incidentSeverityId = new ObjectID(SEVERITY);
      return incident;
    },
    newGroupingRule: (): IncidentGroupingRule => {
      const rule: IncidentGroupingRule = new IncidentGroupingRule();
      rule.id = GROUPING_RULE_ID;
      rule.projectId = PROJECT_ID;
      rule.name = "Checkout outages";
      rule.episodeTitleTemplate = "{{monitorName}} outage";
      rule.episodeDescriptionTemplate = "{{incidentTitle}} ({{incidentCount}})";
      return rule;
    },
    plan: (record: BaseModel, rule: BaseModel): BaseModel => {
      return IncidentGroupingEngineService.planNewEpisode({
        incident: record as Incident,
        rule: rule as IncidentGroupingRule,
      });
    },
    open: (record: BaseModel, rule: BaseModel): Promise<unknown> => {
      return (
        IncidentGroupingEngineService as unknown as Record<string, AnyFunction>
      )["createNewEpisode"]!.call(
        IncidentGroupingEngineService,
        record,
        rule,
        "grouping-key",
      ) as Promise<unknown>;
    },
    newEpisode: (): IncidentEpisode => {
      return new IncidentEpisode();
    },
    severityField: "incidentSeverityId",
    ruleSeverityField: "incidentSeverities",
    episodeService: IncidentEpisodeService,
    feedService: IncidentEpisodeFeedService,
    feedMethod: "createIncidentEpisodeFeedItem",
    newOnCallRule: (): IncidentEpisodeOnCallRule => {
      return new IncidentEpisodeOnCallRule();
    },
    onCallRuleService: IncidentEpisodeOnCallRuleService,
    getMatchingRules: (
      episode: BaseModel,
      rules: Array<BaseModel>,
    ): Array<BaseModel> => {
      return IncidentEpisodeOnCallRuleEngineService.getMatchingRules({
        episode: episode as IncidentEpisode,
        rules: rules as Array<IncidentEpisodeOnCallRule>,
      });
    },
    applyOnCallRules: (episode: BaseModel): Promise<unknown> => {
      return IncidentEpisodeOnCallRuleEngineService.applyRulesToEpisode(
        episode as IncidentEpisode,
      );
    },
    newLabelRule: (): IncidentEpisodeLabelRule => {
      return new IncidentEpisodeLabelRule();
    },
    labelRuleService: IncidentEpisodeLabelRuleService,
    planLabels: (
      episode: BaseModel,
      rules: Array<BaseModel>,
    ): { matchedRules: Array<BaseModel>; labelIds: Array<string> } => {
      return IncidentEpisodeLabelRuleEngineService.planLabels({
        episode: episode as IncidentEpisode,
        rules: rules as Array<IncidentEpisodeLabelRule>,
      });
    },
    applyLabelRules: (episode: BaseModel): Promise<void> => {
      return IncidentEpisodeLabelRuleEngineService.applyRulesToEpisode(
        episode as IncidentEpisode,
      );
    },
  },
];

function stub<T extends BaseModel>(model: T, id: string): T {
  model.id = new ObjectID(id);
  return model;
}

function idsOf(items: unknown): Array<string> {
  return ((items as Array<BaseModel> | undefined) || []).map(
    (item: BaseModel): string => {
      return item.id?.toString() || "";
    },
  );
}

function namesOf(rules: Array<BaseModel>): Array<string> {
  return rules.map((rule: BaseModel): string => {
    return String(rule.getColumnValue("name"));
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(CASES)(
  "the episode an $noun grouping rule opens, planned as it is opened (#12124)",
  (c: EpisodeCase) => {
    // What the episode service writes: [relation, ids] per `.add`.
    let writes: Array<{ relation: string; ids: Array<string> }> = [];
    let created: Array<BaseModel> = [];

    // An episode on-call rule paging these policies, with these conditions.
    function onCallRule(data: {
      name: string;
      policyIds: Array<string>;
      severityIds?: Array<string> | undefined;
      labelIds?: Array<string> | undefined;
      titlePattern?: string | undefined;
    }): BaseModel {
      const rule: BaseModel = c.newOnCallRule();
      rule.id = ObjectID.generate();
      rule.setColumnValue("projectId", PROJECT_ID);
      rule.setColumnValue("name", data.name);
      rule.setColumnValue(
        "onCallDutyPolicies",
        data.policyIds.map((id: string): OnCallDutyPolicy => {
          return stub(new OnCallDutyPolicy(), id);
        }),
      );

      if (data.severityIds) {
        rule.setColumnValue(
          c.ruleSeverityField,
          data.severityIds.map((id: string): BaseModel => {
            return stub(
              c.noun === "alert" ? new AlertSeverity() : new IncidentSeverity(),
              id,
            );
          }),
        );
      }

      if (data.labelIds) {
        rule.setColumnValue(
          "episodeLabels",
          data.labelIds.map((id: string): Label => {
            return stub(new Label(), id);
          }),
        );
      }

      if (data.titlePattern) {
        rule.setColumnValue("episodeTitlePattern", data.titlePattern);
      }

      return rule;
    }

    // An episode label rule adding these labels, with these conditions.
    function labelRule(data: {
      name: string;
      labelIds: Array<string>;
      severityIds?: Array<string> | undefined;
      titlePattern?: string | undefined;
    }): BaseModel {
      const rule: BaseModel = c.newLabelRule();
      rule.id = ObjectID.generate();
      rule.setColumnValue("projectId", PROJECT_ID);
      rule.setColumnValue("name", data.name);
      rule.setColumnValue(
        "labelsToAdd",
        data.labelIds.map((id: string): Label => {
          return stub(new Label(), id);
        }),
      );

      if (data.severityIds) {
        rule.setColumnValue(
          c.ruleSeverityField,
          data.severityIds.map((id: string): BaseModel => {
            return stub(
              c.noun === "alert" ? new AlertSeverity() : new IncidentSeverity(),
              id,
            );
          }),
        );
      }

      if (data.titlePattern) {
        rule.setColumnValue("episodeTitlePattern", data.titlePattern);
      }

      return rule;
    }

    // The episode the grouping rule opens for the record, as its create hands it on.
    function plannedEpisode(): BaseModel {
      const episode: BaseModel = c.plan(c.newRecord(), c.newGroupingRule());
      episode.id = EPISODE_ID;
      episode.setColumnValue("onCallDutyPolicies", []);
      episode.setColumnValue("labels", []);
      return episode;
    }

    beforeEach(() => {
      writes = [];
      created = [];

      stubProjectDirectory({
        projectId: PROJECT_ID,
        records: {
          OnCallDutyPolicy: [POLICY_A, POLICY_B],
          Label: [LABEL_ADDED, LABEL_EXISTING, LABEL_OTHER],
        },
      });

      jest
        .spyOn(c.episodeService as ServiceMethods, "create")
        .mockImplementation((async (data: {
          data: BaseModel;
        }): Promise<BaseModel> => {
          data.data.id = EPISODE_ID;
          created.push(data.data);
          return data.data;
        }) as never);

      // The episode as the database has it: no labels yet.
      jest
        .spyOn(c.episodeService as ServiceMethods, "findOneById")
        .mockImplementation((async (): Promise<BaseModel> => {
          const row: BaseModel = c.newEpisode();
          row.id = EPISODE_ID;
          row.setColumnValue("projectId", PROJECT_ID);
          row.setColumnValue("labels", []);
          row.setColumnValue("onCallDutyPolicies", []);
          return row;
        }) as never);

      jest
        .spyOn(c.episodeService as ServiceMethods, "getRepository")
        .mockReturnValue({
          createQueryBuilder: () => {
            return {
              relation: (_entity: unknown, relation: string) => {
                return {
                  of: () => {
                    return {
                      add: async (ids: unknown): Promise<void> => {
                        writes.push({
                          relation: relation,
                          ids: (Array.isArray(ids) ? ids : [ids]).map(
                            (id: unknown): string => {
                              return String(id);
                            },
                          ),
                        });
                      },
                    };
                  },
                };
              },
            };
          },
        } as never);

      jest
        .spyOn(c.feedService as ServiceMethods, c.feedMethod)
        .mockResolvedValue(undefined as never);

      jest
        .spyOn(LabelService, "findBy")
        .mockResolvedValue([stub(new Label(), LABEL_ADDED)] as never);

      jest
        .spyOn(OnCallDutyPolicyService, "findBy")
        .mockResolvedValue([
          stub(new OnCallDutyPolicy(), POLICY_A),
          stub(new OnCallDutyPolicy(), POLICY_B),
        ] as never);
    });

    test("planNewEpisode is the episode the rule opens - title and description from its templates, the record's severity and project - and creates nothing", async () => {
      const record: BaseModel = c.newRecord();
      const rule: BaseModel = c.newGroupingRule();

      const planned: BaseModel = c.plan(record, rule);

      expect(created).toHaveLength(0);
      expect(writes).toEqual([]);
      expect(planned.getColumnValue("title")).toBe("Checkout API outage");
      expect(planned.getColumnValue("description")).toBe(
        "Checkout API is down (1)",
      );
      expect(String(planned.getColumnValue(c.severityField))).toBe(SEVERITY);
      expect(String(planned.getColumnValue("projectId"))).toBe(
        PROJECT_ID.toString(),
      );

      await c.open(c.newRecord(), c.newGroupingRule());

      expect(created).toHaveLength(1);

      const opened: BaseModel = created[0]!;

      expect(opened.getColumnValue("title")).toBe(
        planned.getColumnValue("title"),
      );
      expect(opened.getColumnValue("description")).toBe(
        planned.getColumnValue("description"),
      );
      expect(String(opened.getColumnValue(c.severityField))).toBe(SEVERITY);
      expect(String(opened.getColumnValue("projectId"))).toBe(
        PROJECT_ID.toString(),
      );
    });

    test("a rule with no title template names the episode after the monitor, planned as opened", async () => {
      const rule: BaseModel = c.newGroupingRule();
      rule.setColumnValue("episodeTitleTemplate", undefined);

      const planned: BaseModel = c.plan(c.newRecord(), rule);

      await c.open(c.newRecord(), rule);

      expect(planned.getColumnValue("title")).toBe("Checkout API");
      expect(created[0]!.getColumnValue("title")).toBe("Checkout API");
    });

    test("getMatchingRules names the rules applyRulesToEpisode pages the episode by, in order, and leaves out one that pages no policy", async () => {
      const rules: Array<BaseModel> = [
        onCallRule({
          name: "By severity",
          policyIds: [POLICY_A],
          severityIds: [SEVERITY],
        }),
        onCallRule({
          name: "Another severity",
          policyIds: [POLICY_B],
          severityIds: [OTHER_SEVERITY],
        }),
        onCallRule({
          name: "By title",
          policyIds: [POLICY_B],
          titlePattern: "^Checkout API outage$",
        }),
        onCallRule({
          name: "By another title",
          policyIds: [POLICY_A],
          titlePattern: "^Search API",
        }),
        onCallRule({ name: "Pages no policy", policyIds: [] }),
      ];
      const episode: BaseModel = plannedEpisode();

      const matching: Array<BaseModel> = c.getMatchingRules(episode, rules);

      expect(namesOf(matching)).toEqual(["By severity", "By title"]);
      // Read only: nothing is added to the episode.
      expect(writes).toEqual([]);

      // What the engine pages the same episode by, on its create.
      jest
        .spyOn(c.onCallRuleService as ServiceMethods, "findBy")
        .mockResolvedValue(rules as never);

      await c.applyOnCallRules(episode);

      const paged: Array<string> = writes
        .filter((write: { relation: string; ids: Array<string> }): boolean => {
          return write.relation === "onCallDutyPolicies";
        })
        .flatMap(
          (write: { relation: string; ids: Array<string> }): Array<string> => {
            return write.ids;
          },
        )
        .sort();

      expect(paged).toEqual([POLICY_A, POLICY_B].sort());
      expect(paged).toEqual(
        Array.from(
          new Set<string>(
            matching.flatMap((rule: BaseModel): Array<string> => {
              return idsOf(rule.getColumnValue("onCallDutyPolicies"));
            }),
          ),
        ).sort(),
      );
    });

    test("an episode with no rule that matches it pages nothing by its rules, as getMatchingRules says", () => {
      const episode: BaseModel = plannedEpisode();

      expect(
        c.getMatchingRules(episode, [
          onCallRule({
            name: "Another severity",
            policyIds: [POLICY_B],
            severityIds: [OTHER_SEVERITY],
          }),
          onCallRule({
            name: "For a label it hasn't",
            policyIds: [POLICY_A],
            labelIds: [LABEL_OTHER],
          }),
        ]),
      ).toEqual([]);
    });

    test("planLabels names the label rules the episode matches and the labels they add, each once, and writes nothing", () => {
      const episode: BaseModel = plannedEpisode();

      const planned: {
        matchedRules: Array<BaseModel>;
        labelIds: Array<string>;
      } = c.planLabels(episode, [
        labelRule({
          name: "Checkout episodes",
          labelIds: [LABEL_ADDED, LABEL_EXISTING],
          titlePattern: "^Checkout",
        }),
        labelRule({
          name: "Another severity",
          labelIds: [LABEL_OTHER],
          severityIds: [OTHER_SEVERITY],
        }),
        labelRule({
          name: "By severity",
          labelIds: [LABEL_ADDED],
          severityIds: [SEVERITY],
        }),
      ]);

      expect(namesOf(planned.matchedRules)).toEqual([
        "Checkout episodes",
        "By severity",
      ]);
      expect(planned.labelIds).toEqual([LABEL_ADDED, LABEL_EXISTING]);
      expect(writes).toEqual([]);
      expect(idsOf(episode.getColumnValue("labels"))).toEqual([]);
    });

    test("on create, an episode on-call rule for a label the episode's label rules add pages it: the labels are on the episode its on-call rules are matched on next", async () => {
      // The episode as its create hands it to the engines, one after another.
      const episode: BaseModel = c.newEpisode();
      episode.id = EPISODE_ID;
      episode.setColumnValue("projectId", PROJECT_ID);
      episode.setColumnValue("title", "Checkout API outage");
      episode.setColumnValue(c.severityField, new ObjectID(SEVERITY));
      episode.setColumnValue("labels", []);
      episode.setColumnValue("onCallDutyPolicies", []);

      jest
        .spyOn(c.labelRuleService as ServiceMethods, "findBy")
        .mockResolvedValue([
          labelRule({
            name: "Checkout episodes",
            labelIds: [LABEL_ADDED],
            titlePattern: "^Checkout",
          }),
        ] as never);
      jest
        .spyOn(c.onCallRuleService as ServiceMethods, "findBy")
        .mockResolvedValue([
          onCallRule({
            name: "Page for checkout episodes",
            policyIds: [POLICY_A],
            labelIds: [LABEL_ADDED],
          }),
        ] as never);

      await c.applyLabelRules(episode);

      expect(writes).toEqual([{ relation: "labels", ids: [LABEL_ADDED] }]);
      expect(idsOf(episode.getColumnValue("labels"))).toEqual([LABEL_ADDED]);

      await c.applyOnCallRules(episode);

      expect(writes).toContainEqual({
        relation: "onCallDutyPolicies",
        ids: [POLICY_A],
      });
    });
  },
);
