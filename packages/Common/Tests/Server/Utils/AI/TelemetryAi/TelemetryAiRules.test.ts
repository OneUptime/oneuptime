import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AutoRemediationRuleService from "../../../../../Server/Services/AutoRemediationRuleService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import TelemetryAiRules, {
  TELEMETRY_AI_PROJECT_SELECT,
  TelemetryAiRuleService,
} from "../../../../../Server/Utils/AI/TelemetryAi/TelemetryAiRules";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import AutoRemediationRule from "../../../../../Models/DatabaseModels/AutoRemediationRule";
import Label from "../../../../../Models/DatabaseModels/Label";
import Project from "../../../../../Models/DatabaseModels/Project";
import Service from "../../../../../Models/DatabaseModels/Service";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import { AiRuleFix } from "../../../../../Types/AI/AiRule";
import {
  TelemetryAiLane,
  TelemetryAiSkip,
  TelemetryAiWork,
} from "../../../../../Types/AI/TelemetryAi";
import AutoRemediationExecutionMode from "../../../../../Types/AutoRemediation/AutoRemediationExecutionMode";
import AutoRemediationTriggerEntity from "../../../../../Types/AutoRemediation/AutoRemediationTriggerEntity";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import FilterCondition from "../../../../../Types/Filter/FilterCondition";
import RuleCriteria, {
  RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN,
  RULE_CRITERIA_SCHEMA_VERSION,
  RuleCriteriaOperator,
} from "../../../../../Types/Rules/RuleCriteria";

/*
 * The AI rules of a telemetry lane, read and matched by the service a
 * problem was found in (TelemetryAiRules): the picked services, the named
 * labels and a pattern on the name - or the conditions the dashboard
 * writes, read through the one criteria matcher every rule uses.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "5092bbbb-0000-4000-8000-000000000001",
);
const CHECKOUT: string = "5092bbbb-0000-4000-8000-000000000002";
const BILLING: string = "5092bbbb-0000-4000-8000-000000000003";
const PROD_LABEL: string = "5092bbbb-0000-4000-8000-000000000004";
const STAGING_LABEL: string = "5092bbbb-0000-4000-8000-000000000005";

const SERVICES: Map<string, TelemetryAiRuleService> = new Map<
  string,
  TelemetryAiRuleService
>([
  [CHECKOUT, { id: CHECKOUT, name: "checkout-api", labelIds: [PROD_LABEL] }],
  [BILLING, { id: BILLING, name: "billing-worker", labelIds: [STAGING_LABEL] }],
]);

function rule(
  overrides: Partial<AutoRemediationRule> = {},
): AutoRemediationRule {
  const value: AutoRemediationRule = new AutoRemediationRule();
  value.id = ObjectID.generate();
  value.name = "A rule";
  value.investigates = true;
  value.fixes = true;
  value.executionMode = AutoRemediationExecutionMode.FullAuto;
  Object.assign(value, overrides);
  return value;
}

function relation<T extends { id?: ObjectID | null }>(
  type: new () => T,
  id: string,
): T {
  const row: T = new type();
  row.id = new ObjectID(id);
  return row;
}

function criteria(
  filters: RuleCriteria["filters"],
  filterCondition: FilterCondition = FilterCondition.All,
): RuleCriteria {
  return {
    schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
    filterCondition,
    filters,
  };
}

function decide(
  rules: Array<AutoRemediationRule> | null,
  serviceIds: Array<string> = [CHECKOUT, BILLING],
  isFixOn: boolean = true,
): Map<string, TelemetryAiWork> {
  return TelemetryAiRules.decideForServices({
    isAiEnabled: true,
    isInsightsOn: true,
    isFixOn,
    rules,
    serviceIds,
    services: SERVICES,
  });
}

function matchesBoth(rules: Array<AutoRemediationRule>): Array<boolean> {
  const work: Map<string, TelemetryAiWork> = decide(rules);

  return [CHECKOUT, BILLING].map((id: string): boolean => {
    return work.get(id)!.skip === null;
  });
}

describe("decideForServices - the rule columns", () => {
  test("no rule: every service's slow code is investigated and fixed", () => {
    const work: Map<string, TelemetryAiWork> = decide([]);

    for (const id of [CHECKOUT, BILLING]) {
      expect(work.get(id)!.skip).toBeNull();
      expect(work.get(id)!.fix).toBe(AiRuleFix.WithoutAsking);
    }
  });

  test("a rule with no condition matches every service", () => {
    expect(matchesBoth([rule()])).toEqual([true, true]);
  });

  test("picked services: only those", () => {
    expect(
      matchesBoth([rule({ services: [relation(Service, CHECKOUT)] })]),
    ).toEqual([true, false]);
  });

  test("named labels: a service that carries one of them", () => {
    expect(
      matchesBoth([rule({ serviceLabels: [relation(Label, STAGING_LABEL)] })]),
    ).toEqual([false, true]);
  });

  test("a name pattern: a service whose name it matches, case-insensitive", () => {
    expect(matchesBoth([rule({ serviceNamePattern: "CHECKOUT" })])).toEqual([
      true,
      false,
    ]);
    expect(matchesBoth([rule({ serviceNamePattern: "^billing-" })])).toEqual([
      false,
      true,
    ]);
  });

  test("columns together must all hold", () => {
    expect(
      matchesBoth([
        rule({
          services: [relation(Service, CHECKOUT), relation(Service, BILLING)],
          serviceLabels: [relation(Label, PROD_LABEL)],
        }),
      ]),
    ).toEqual([true, false]);
  });

  test("the never-match pattern an old API pod would read matches nothing", () => {
    expect(
      matchesBoth([
        rule({ serviceNamePattern: RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN }),
      ]),
    ).toEqual([false, false]);
  });

  test("an unreadable pattern matches nothing, and says so", () => {
    jest.spyOn(console, "warn").mockImplementation(() => {});

    expect(matchesBoth([rule({ serviceNamePattern: "(" })])).toEqual([
      false,
      false,
    ]);
  });
});

describe("decideForServices - the conditions the dashboard writes", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("Services has any of", () => {
    expect(
      matchesBoth([
        rule({
          criteria: criteria([
            {
              field: "services",
              operator: RuleCriteriaOperator.HasAnyOf,
              value: [BILLING],
            },
          ]),
          // Beside conditions, the dashboard writes this: it is ignored.
          serviceNamePattern: RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN,
        }),
      ]),
    ).toEqual([false, true]);
  });

  test("Services has none of", () => {
    expect(
      matchesBoth([
        rule({
          criteria: criteria([
            {
              field: "services",
              operator: RuleCriteriaOperator.HasNoneOf,
              value: [BILLING],
            },
          ]),
        }),
      ]),
    ).toEqual([true, false]);
  });

  test("Service labels has any of, or the name starts with - any of them", () => {
    expect(
      matchesBoth([
        rule({
          criteria: criteria(
            [
              {
                field: "serviceLabels",
                operator: RuleCriteriaOperator.HasAnyOf,
                value: [PROD_LABEL],
              },
              {
                field: "serviceNamePattern",
                operator: RuleCriteriaOperator.StartsWith,
                value: "billing",
              },
            ],
            FilterCondition.Any,
          ),
        }),
      ]),
    ).toEqual([true, true]);
  });

  test('"All services": conditions with none match every service', () => {
    expect(matchesBoth([rule({ criteria: criteria([]) })])).toEqual([
      true,
      true,
    ]);
  });

  test("a condition on an incident's field never matches a service", () => {
    expect(
      matchesBoth([
        rule({
          criteria: criteria([
            {
              field: "monitors",
              operator: RuleCriteriaOperator.HasAnyOf,
              value: [CHECKOUT],
            },
          ]),
        }),
      ]),
    ).toEqual([false, false]);
  });
});

describe("decideForServices - the decision", () => {
  test("rules that could not be read: nothing is done", () => {
    expect(decide(null).get(CHECKOUT)!.skip).toBe(
      TelemetryAiSkip.RulesUnreadable,
    );
  });

  test("each service gets its own rules' work", () => {
    const work: Map<string, TelemetryAiWork> = decide([
      rule({
        name: "Checkout asks first",
        services: [relation(Service, CHECKOUT)],
        executionMode: AutoRemediationExecutionMode.Suggest,
      }),
      rule({
        name: "Billing only looks",
        services: [relation(Service, BILLING)],
        fixes: false,
      }),
    ]);

    expect(work.get(CHECKOUT)!.fix).toBe(AiRuleFix.AskFirst);
    expect(work.get(BILLING)!.fix).toBe(AiRuleFix.DoNotFix);
    expect(work.get(BILLING)!.investigate).toBe(true);
  });

  test("a service that is gone matches only a rule with no condition", () => {
    const gone: string = "5092bbbb-0000-4000-8000-0000000000ff";

    expect(
      decide([rule({ services: [relation(Service, CHECKOUT)] })], [gone]).get(
        gone,
      )!.skip,
    ).toBe(TelemetryAiSkip.NoMatchingRule);
    expect(decide([rule()], [gone]).get(gone)!.skip).toBeNull();
  });

  test("service ids are read case-insensitively, each once", () => {
    const work: Map<string, TelemetryAiWork> = decide(
      [rule({ services: [relation(Service, CHECKOUT)] })],
      [CHECKOUT.toUpperCase(), ` ${CHECKOUT} `],
    );

    expect(Array.from(work.keys())).toEqual([CHECKOUT]);
    expect(work.get(CHECKOUT)!.skip).toBeNull();
  });

  test("Enable AI and the lane's insights switch come before any rule", () => {
    expect(
      TelemetryAiRules.decideForServices({
        isAiEnabled: false,
        isInsightsOn: true,
        isFixOn: true,
        rules: [rule()],
        serviceIds: [CHECKOUT],
        services: SERVICES,
      }).get(CHECKOUT)!.skip,
    ).toBe(TelemetryAiSkip.AiOff);
    expect(
      TelemetryAiRules.decideForServices({
        isAiEnabled: true,
        isInsightsOn: false,
        isFixOn: true,
        rules: [rule()],
        serviceIds: [CHECKOUT],
        services: SERVICES,
      }).get(CHECKOUT)!.skip,
    ).toBe(TelemetryAiSkip.LaneOff);
  });
});

describe("the lane's two switches", () => {
  test("insights and fix switches are the project's columns, read strictly, and fixing requires both", () => {
    const insightsOnly: Project = new Project();
    insightsOnly.enableProfileInsights = true;
    insightsOnly.enableAutomaticProfileRemediation = false;

    const both: Project = new Project();
    both.enableProfileInsights = true;
    both.enableAutomaticProfileRemediation = true;

    const fixWithoutInsights: Project = new Project();
    fixWithoutInsights.enableProfileInsights = false;
    fixWithoutInsights.enableAutomaticProfileRemediation = true;

    const unread: Project = new Project();

    expect(
      TelemetryAiRules.isInsightsOn(insightsOnly, TelemetryAiLane.Profile),
    ).toBe(true);
    expect(
      TelemetryAiRules.isFixSwitchOn(insightsOnly, TelemetryAiLane.Profile),
    ).toBe(false);
    expect(
      TelemetryAiRules.isFixOn(insightsOnly, TelemetryAiLane.Profile),
    ).toBe(false);

    expect(TelemetryAiRules.isInsightsOn(both, TelemetryAiLane.Profile)).toBe(
      true,
    );
    expect(TelemetryAiRules.isFixOn(both, TelemetryAiLane.Profile)).toBe(true);

    expect(
      TelemetryAiRules.isInsightsOn(
        fixWithoutInsights,
        TelemetryAiLane.Profile,
      ),
    ).toBe(false);
    expect(
      TelemetryAiRules.isFixSwitchOn(
        fixWithoutInsights,
        TelemetryAiLane.Profile,
      ),
    ).toBe(true);
    expect(
      TelemetryAiRules.isFixOn(fixWithoutInsights, TelemetryAiLane.Profile),
    ).toBe(false);

    expect(TelemetryAiRules.isInsightsOn(unread, TelemetryAiLane.Profile)).toBe(
      false,
    );
    expect(TelemetryAiRules.getLanesWithInsightsOn(insightsOnly)).toEqual([
      TelemetryAiLane.Profile,
    ]);
    expect(TelemetryAiRules.getLanesWithInsightsOn(fixWithoutInsights)).toEqual(
      [],
    );
  });

  test("each lane has its own: Traces' insights switch is not the Profiler's", () => {
    const traces: Project = new Project();
    traces.enableTraceInsights = true;
    const both: Project = new Project();
    both.enableTraceInsights = true;
    both.enableProfileInsights = true;

    expect(TelemetryAiRules.isInsightsOn(traces, TelemetryAiLane.Trace)).toBe(
      true,
    );
    expect(TelemetryAiRules.isInsightsOn(traces, TelemetryAiLane.Profile)).toBe(
      false,
    );
    expect(TelemetryAiRules.getLanesWithInsightsOn(traces)).toEqual([
      TelemetryAiLane.Trace,
    ]);
    expect(TelemetryAiRules.getLanesWithInsightsOn(both)).toEqual([
      TelemetryAiLane.Profile,
      TelemetryAiLane.Trace,
    ]);
  });

  test("Logs' insights switch is its own too", () => {
    const logs: Project = new Project();
    logs.enableLogInsights = true;
    const all: Project = new Project();
    all.enableProfileInsights = true;
    all.enableTraceInsights = true;
    all.enableLogInsights = true;

    expect(TelemetryAiRules.isInsightsOn(logs, TelemetryAiLane.Log)).toBe(true);
    expect(TelemetryAiRules.isInsightsOn(logs, TelemetryAiLane.Trace)).toBe(
      false,
    );
    expect(TelemetryAiRules.getLanesWithInsightsOn(logs)).toEqual([
      TelemetryAiLane.Log,
    ]);
    expect(TelemetryAiRules.getLanesWithInsightsOn(all)).toEqual([
      TelemetryAiLane.Profile,
      TelemetryAiLane.Trace,
      TelemetryAiLane.Log,
    ]);
  });

  test("the project select reads Enable AI and every lane's insights and fix switches", () => {
    expect(TELEMETRY_AI_PROJECT_SELECT).toEqual({
      _id: true,
      enableAi: true,
      enableProfileInsights: true,
      enableTraceInsights: true,
      enableExceptionInsights: true,
      enableLogInsights: true,
      enableMetricInsights: true,
      enableAutomaticProfileRemediation: true,
      enableAutomaticTraceRemediation: true,
      enableAutomaticExceptionRemediation: true,
      enableAutomaticLogRemediation: true,
      enableAutomaticMetricRemediation: true,
    });
  });
});

describe("getServiceId", () => {
  test("the insight's service, else its evidence's", () => {
    const withColumn: AIInsight = new AIInsight();
    withColumn.telemetryServiceId = new ObjectID(CHECKOUT.toUpperCase());

    const withEvidence: AIInsight = new AIInsight();
    withEvidence.evidence = {
      profile: {
        serviceId: BILLING,
      } as unknown as NonNullable<AIInsight["evidence"]>["profile"],
    };

    expect(TelemetryAiRules.getServiceId(withColumn)).toBe(CHECKOUT);
    expect(TelemetryAiRules.getServiceId(withEvidence)).toBe(BILLING);
    expect(TelemetryAiRules.getServiceId(new AIInsight())).toBe("");
  });

  test("a trace finding's service, from its evidence when the column is unset", () => {
    const traceFinding: AIInsight = new AIInsight();
    traceFinding.evidence = {
      trace: {
        serviceId: BILLING.toUpperCase(),
      } as unknown as NonNullable<AIInsight["evidence"]>["trace"],
    };

    expect(TelemetryAiRules.getServiceId(traceFinding)).toBe(BILLING);
  });

  test("a log finding's service, from its evidence when the column is unset", () => {
    const logFinding: AIInsight = new AIInsight();
    logFinding.evidence = {
      log: {
        serviceId: CHECKOUT.toUpperCase(),
      } as unknown as NonNullable<AIInsight["evidence"]>["log"],
    };

    expect(TelemetryAiRules.getServiceId(logFinding)).toBe(CHECKOUT);
  });

  test("a metric finding's service, from its evidence when the column is unset", () => {
    const metricFinding: AIInsight = new AIInsight();
    metricFinding.evidence = {
      metric: {
        serviceId: ` ${BILLING.toUpperCase()} `,
      } as unknown as NonNullable<AIInsight["evidence"]>["metric"],
    };

    expect(TelemetryAiRules.getServiceId(metricFinding)).toBe(BILLING);

    // The column wins over the evidence, as for every lane.
    metricFinding.telemetryServiceId = new ObjectID(CHECKOUT);
    expect(TelemetryAiRules.getServiceId(metricFinding)).toBe(CHECKOUT);
  });
});

describe("readRules and readServices", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("reads the lane's enabled rules as root, with what they match and decide", async () => {
    const findBy: SpyInstance<typeof AutoRemediationRuleService.findBy> = jest
      .spyOn(AutoRemediationRuleService, "findBy")
      .mockResolvedValue([rule()]);

    await expect(
      TelemetryAiRules.readRules({
        projectId: PROJECT_ID,
        lane: TelemetryAiLane.Profile,
      }),
    ).resolves.toHaveLength(1);

    const call: JSONObject = findBy.mock.calls[0]![0] as unknown as JSONObject;
    expect(call["query"]).toEqual({
      projectId: PROJECT_ID,
      isEnabled: true,
      triggerEntityType: AutoRemediationTriggerEntity.Profile,
    });
    expect(call["select"]).toMatchObject({
      criteria: true,
      services: { _id: true },
      serviceLabels: { _id: true },
      serviceNamePattern: true,
      investigates: true,
      fixes: true,
      executionMode: true,
      onlyIfOpenAfterMinutes: true,
      codeRepositories: { _id: true },
      externalMcpServers: { _id: true },
      llmProviderId: true,
    });
    expect(call["props"]).toEqual({ isRoot: true });
  });

  test("a failed read is null: nothing a rule may have kept out is done", async () => {
    jest.spyOn(console, "error").mockImplementation(() => {});
    jest
      .spyOn(AutoRemediationRuleService, "findBy")
      .mockRejectedValue(new Error("db down"));

    await expect(
      TelemetryAiRules.readRules({
        projectId: PROJECT_ID,
        lane: TelemetryAiLane.Profile,
      }),
    ).resolves.toBeNull();
  });

  test("reads the services' names and labels, by lower-cased id", async () => {
    const findBy: SpyInstance<typeof ServiceService.findBy> = jest
      .spyOn(ServiceService, "findBy")
      .mockImplementation(async () => {
        const service: Service = new Service();
        service.id = new ObjectID(CHECKOUT);
        service.name = "checkout-api";
        service.labels = [relation(Label, PROD_LABEL)];
        return [service];
      });

    const services: Map<string, TelemetryAiRuleService> =
      await TelemetryAiRules.readServices({
        projectId: PROJECT_ID,
        serviceIds: [CHECKOUT.toUpperCase(), "", CHECKOUT],
      });

    expect(services.get(CHECKOUT)).toEqual({
      id: CHECKOUT,
      name: "checkout-api",
      labelIds: [PROD_LABEL],
    });
    expect(findBy).toHaveBeenCalledTimes(1);
    expect((findBy.mock.calls[0]![0] as unknown as JSONObject)["limit"]).toBe(
      1,
    );
  });

  test("no service ids: nothing is read", async () => {
    const findBy: SpyInstance<typeof ServiceService.findBy> = jest.spyOn(
      ServiceService,
      "findBy",
    );

    await expect(
      TelemetryAiRules.readServices({ projectId: PROJECT_ID, serviceIds: [] }),
    ).resolves.toEqual(new Map());
    expect(findBy).not.toHaveBeenCalled();
  });

  test("decideForInsight: the insight's service, the lane's rules and the project's switches", async () => {
    jest.spyOn(AutoRemediationRuleService, "findBy").mockResolvedValue([
      rule({
        services: [relation(Service, CHECKOUT)],
        executionMode: AutoRemediationExecutionMode.Suggest,
      }),
    ]);
    jest.spyOn(ServiceService, "findBy").mockResolvedValue([]);

    const insight: AIInsight = new AIInsight();
    insight.projectId = PROJECT_ID;
    insight.insightType = AIInsightType.ProfileHotspot;
    insight.telemetryServiceId = new ObjectID(CHECKOUT);

    const project: Project = new Project();
    project.enableAi = true;
    project.enableProfileInsights = true;
    project.enableAutomaticProfileRemediation = true;

    const work: TelemetryAiWork | null =
      await TelemetryAiRules.decideForInsight({ insight, project });

    expect(work?.fix).toBe(AiRuleFix.AskFirst);
  });

  test("decideForInsight: an insight no lane works on is null", async () => {
    const insight: AIInsight = new AIInsight();
    insight.projectId = PROJECT_ID;
    insight.insightType = AIInsightType.NewException;

    await expect(
      TelemetryAiRules.decideForInsight({ insight, project: new Project() }),
    ).resolves.toBeNull();
  });
});

/*
 * Exceptions' AI section shares new and rising exceptions with AI Insights:
 * the section works on them while its switch is on, and AI Insights while
 * it is off - as it always did. A service's missing stack traces are the
 * section's alone, switch or not, as every other lane's kinds are.
 */
describe("the Exceptions lane, and the kinds it shares with AI Insights", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  function exceptionsProject(
    isOn: boolean | undefined,
    isFixOn: boolean = false,
  ): Project {
    const project: Project = new Project();
    project.enableAi = true;
    if (isOn !== undefined) {
      project.enableExceptionInsights = isOn;
    }
    project.enableAutomaticExceptionRemediation = isFixOn;
    return project;
  }

  test("its insights and fix switches are the project's own columns, read strictly", () => {
    expect(
      TelemetryAiRules.isInsightsOn(
        exceptionsProject(true),
        TelemetryAiLane.Exception,
      ),
    ).toBe(true);
    expect(
      TelemetryAiRules.isInsightsOn(
        exceptionsProject(false),
        TelemetryAiLane.Exception,
      ),
    ).toBe(false);
    expect(
      TelemetryAiRules.isInsightsOn(
        exceptionsProject(undefined),
        TelemetryAiLane.Exception,
      ),
    ).toBe(false);
    expect(
      TelemetryAiRules.getLanesWithInsightsOn(exceptionsProject(true)),
    ).toEqual([TelemetryAiLane.Exception]);

    // Shared exception types yield to AI Insights' fix sweep while Exceptions PR fixing is off.
    expect(
      TelemetryAiRules.getInsightTypesFixedByLanes(
        exceptionsProject(true, false),
      ),
    ).not.toContain(AIInsightType.NewException);
    expect(
      TelemetryAiRules.getInsightTypesFixedByLanes(
        exceptionsProject(true, true),
      ),
    ).toContain(AIInsightType.NewException);
  });

  test("a new or rising exception is the lane's while its switch is on, and AI Insights' while it is off", () => {
    for (const insightType of [
      AIInsightType.NewException,
      AIInsightType.ExceptionSpike,
    ]) {
      expect(
        TelemetryAiRules.getLaneWorkingOn(insightType, exceptionsProject(true)),
      ).toBe(TelemetryAiLane.Exception);
      expect(
        TelemetryAiRules.getLaneWorkingOn(
          insightType,
          exceptionsProject(false),
        ),
      ).toBeNull();
      expect(
        TelemetryAiRules.getLaneWorkingOn(
          insightType,
          exceptionsProject(undefined),
        ),
      ).toBeNull();
    }
  });

  test("missing stack traces, and every other lane's kinds, are their lane's whatever the switch", () => {
    for (const isOn of [true, false]) {
      expect(
        TelemetryAiRules.getLaneWorkingOn(
          AIInsightType.ExceptionMissingStackTrace,
          exceptionsProject(isOn),
        ),
      ).toBe(TelemetryAiLane.Exception);
      expect(
        TelemetryAiRules.getLaneWorkingOn(
          AIInsightType.ProfileHotspot,
          exceptionsProject(isOn),
        ),
      ).toBe(TelemetryAiLane.Profile);
      expect(
        TelemetryAiRules.getLaneWorkingOn(
          AIInsightType.TraceFailingOperation,
          exceptionsProject(isOn),
        ),
      ).toBe(TelemetryAiLane.Trace);
      expect(
        TelemetryAiRules.getLaneWorkingOn(
          AIInsightType.ErrorLogSpike,
          exceptionsProject(isOn),
        ),
      ).toBeNull();
    }
  });

  test("the kinds the lanes work on - what AI Insights' own sweeps leave alone - follow the switch", () => {
    const on: Array<AIInsightType> = TelemetryAiRules.getInsightTypesWorkedOn(
      exceptionsProject(true),
    );
    const off: Array<AIInsightType> = TelemetryAiRules.getInsightTypesWorkedOn(
      exceptionsProject(false),
    );

    expect(on).toContain(AIInsightType.NewException);
    expect(on).toContain(AIInsightType.ExceptionSpike);
    expect(off).not.toContain(AIInsightType.NewException);
    expect(off).not.toContain(AIInsightType.ExceptionSpike);

    for (const types of [on, off]) {
      expect(types).toContain(AIInsightType.ExceptionMissingStackTrace);
      expect(types).toContain(AIInsightType.ProfileHotspot);
      expect(types).toContain(AIInsightType.TraceSlowOperation);
      expect(types).not.toContain(AIInsightType.ErrorLogSpike);
      expect(new Set(types).size).toBe(types.length);
    }
  });

  test("an exception finding's service, from its evidence when the column is unset", () => {
    const newException: AIInsight = new AIInsight();
    newException.evidence = {
      exception: {
        serviceId: CHECKOUT.toUpperCase(),
      } as unknown as NonNullable<AIInsight["evidence"]>["exception"],
    };
    const missingStackTraces: AIInsight = new AIInsight();
    missingStackTraces.evidence = {
      exceptionStackTrace: {
        serviceId: BILLING,
      } as unknown as NonNullable<AIInsight["evidence"]>["exceptionStackTrace"],
    };

    expect(TelemetryAiRules.getServiceId(newException)).toBe(CHECKOUT);
    expect(TelemetryAiRules.getServiceId(missingStackTraces)).toBe(BILLING);
  });

  test("reads the exception AI rules, as root", async () => {
    const findBy: SpyInstance<typeof AutoRemediationRuleService.findBy> = jest
      .spyOn(AutoRemediationRuleService, "findBy")
      .mockResolvedValue([]);

    await TelemetryAiRules.readRules({
      projectId: PROJECT_ID,
      lane: TelemetryAiLane.Exception,
    });

    expect(
      (findBy.mock.calls[0]![0] as unknown as JSONObject)["query"],
    ).toEqual({
      projectId: PROJECT_ID,
      isEnabled: true,
      triggerEntityType: AutoRemediationTriggerEntity.Exception,
    });
  });

  test("decideForInsight: a new exception's rules while the switch is on; nothing of the lane's while it is off", async () => {
    const readRules: SpyInstance<typeof AutoRemediationRuleService.findBy> =
      jest.spyOn(AutoRemediationRuleService, "findBy").mockResolvedValue([
        rule({
          services: [relation(Service, CHECKOUT)],
          executionMode: AutoRemediationExecutionMode.Suggest,
        }),
      ]);
    jest.spyOn(ServiceService, "findBy").mockResolvedValue([]);

    const insight: AIInsight = new AIInsight();
    insight.projectId = PROJECT_ID;
    insight.insightType = AIInsightType.NewException;
    insight.evidence = {
      exception: {
        serviceId: CHECKOUT,
      } as unknown as NonNullable<AIInsight["evidence"]>["exception"],
    };

    const work: TelemetryAiWork | null =
      await TelemetryAiRules.decideForInsight({
        insight,
        project: exceptionsProject(true, true),
      });

    expect(work?.skip).toBeNull();
    expect(work?.fix).toBe(AiRuleFix.AskFirst);

    const insightsOnlyWork: TelemetryAiWork | null =
      await TelemetryAiRules.decideForInsight({
        insight,
        project: exceptionsProject(true, false),
      });

    expect(insightsOnlyWork?.skip).toBeNull();
    expect(insightsOnlyWork?.investigate).toBe(true);
    expect(insightsOnlyWork?.fix).toBe(AiRuleFix.DoNotFix);
    expect(
      (
        (readRules.mock.calls[0]![0] as unknown as JSONObject)[
          "query"
        ] as JSONObject
      )["triggerEntityType"],
    ).toBe(AutoRemediationTriggerEntity.Exception);

    readRules.mockClear();

    await expect(
      TelemetryAiRules.decideForInsight({
        insight,
        project: exceptionsProject(false),
      }),
    ).resolves.toBeNull();
    expect(readRules).not.toHaveBeenCalled();
  });

  test("decideForInsight: missing stack traces with the switch off are the lane's, and off", async () => {
    jest.spyOn(AutoRemediationRuleService, "findBy").mockResolvedValue([]);
    jest.spyOn(ServiceService, "findBy").mockResolvedValue([]);

    const insight: AIInsight = new AIInsight();
    insight.projectId = PROJECT_ID;
    insight.insightType = AIInsightType.ExceptionMissingStackTrace;
    insight.telemetryServiceId = new ObjectID(CHECKOUT);

    const work: TelemetryAiWork | null =
      await TelemetryAiRules.decideForInsight({
        insight,
        project: exceptionsProject(false),
      });

    expect(work?.skip).toBe(TelemetryAiSkip.LaneOff);
  });
});
