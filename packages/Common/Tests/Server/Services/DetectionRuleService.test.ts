import DetectionRuleService from "../../../Server/Services/DetectionRuleService";
import DetectionRule from "../../../Models/DatabaseModels/DetectionRule";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import { OnCreate, OnUpdate } from "../../../Server/Types/Database/Hooks";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import { DETECTION_RULE_NAME_MAX_LENGTH } from "../../../Types/SecurityEvent/DetectionRuleName";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * DetectionRuleService parses AND compiles the Sigma rule at save time, so
 * a rule that stores is a rule the detection engine can evaluate — a YAML
 * typo must surface to the person editing the rule, not as a cron-side
 * lastError hours later. These tests drive the create/update hooks
 * directly: invalid or aggregation-based Sigma is rejected, the rule name
 * defaults from the Sigma title, the evaluation interval is clamped to
 * whole minutes between 1 and 1440, and the match count threshold must be
 * a whole number between 1 and 1000000 (or omitted — the column defaults
 * to 1, so old API clients that never send it keep working).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

const VALID_SIGMA_YAML: string = `
title: Failed Logins
description: Multiple failed logins detected
level: high
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
`;

/*
 * The hooks are protected; the tests call them through a structural cast
 * (same instance, so \`this\` still binds to the service).
 */
type HookCaller = {
  onBeforeCreate: (
    createBy: CreateBy<DetectionRule>,
  ) => Promise<OnCreate<DetectionRule>>;
  onBeforeUpdate: (
    updateBy: UpdateBy<DetectionRule>,
  ) => Promise<OnUpdate<DetectionRule>>;
};

const service: HookCaller = DetectionRuleService as unknown as HookCaller;

/*
 * An update that names Run in Real Time or Enabled - as every save of the
 * Edit form does - or carries YAML that could stop a real-time rule from
 * running so, reads the rows it writes to see whether they run in real time
 * (DetectionRuleServiceRealTime): here, a scheduled one. A threshold or a
 * distinct count field alone reads none, since a real-time rule may count.
 */
function givenScheduledRows(): void {
  const row: DetectionRule = new DetectionRule();
  row._id = "22222222-2222-4222-8222-222222222222";
  row.projectId = PROJECT_ID;
  row.isRealTime = false;

  jest
    .spyOn(DetectionRuleService, "findRowsAndHoldUpdateToThem")
    .mockResolvedValue([row] as never);
}

afterEach(() => {
  jest.restoreAllMocks();
});

function buildRule(
  options: {
    name?: string;
    sigmaRuleYaml?: string;
    evaluationIntervalInMinutes?: number;
    matchCountThreshold?: number;
  } = {},
): DetectionRule {
  const rule: DetectionRule = new DetectionRule();
  rule.projectId = PROJECT_ID;
  rule.sigmaRuleYaml = options.sigmaRuleYaml ?? VALID_SIGMA_YAML;

  if (options.name !== undefined) {
    rule.name = options.name;
  }

  if (options.evaluationIntervalInMinutes !== undefined) {
    rule.evaluationIntervalInMinutes = options.evaluationIntervalInMinutes;
  }

  if (options.matchCountThreshold !== undefined) {
    rule.matchCountThreshold = options.matchCountThreshold;
  }

  return rule;
}

function buildCreateBy(rule: DetectionRule): CreateBy<DetectionRule> {
  return {
    data: rule,
    props: {
      isRoot: true,
    },
  };
}

function buildUpdateBy(
  data: UpdateBy<DetectionRule>["data"],
): UpdateBy<DetectionRule> {
  return {
    query: {},
    data,
    props: {
      isRoot: true,
    },
    limit: 1,
    skip: 0,
  };
}

describe("DetectionRuleService.onBeforeCreate", () => {
  test("a valid Sigma rule passes", async () => {
    const rule: DetectionRule = buildRule({ name: "My Rule" });

    const result: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(rule),
    );

    expect(result.createBy.data.name).toBe("My Rule");
    expect(result.carryForward).toBeNull();
  });

  test("missing YAML is rejected", async () => {
    const rule: DetectionRule = new DetectionRule();
    rule.projectId = PROJECT_ID;
    rule.name = "No YAML";

    await expect(service.onBeforeCreate(buildCreateBy(rule))).rejects.toThrow(
      BadDataException,
    );
  });

  test("syntactically invalid YAML is rejected with BadDataException", async () => {
    const rule: DetectionRule = buildRule({
      name: "Broken",
      sigmaRuleYaml: "title: [unclosed",
    });

    await expect(service.onBeforeCreate(buildCreateBy(rule))).rejects.toThrow(
      BadDataException,
    );
  });

  test("YAML without a detection mapping is rejected", async () => {
    const rule: DetectionRule = buildRule({
      name: "No Detection",
      sigmaRuleYaml: "title: Just a title",
    });

    await expect(service.onBeforeCreate(buildCreateBy(rule))).rejects.toThrow(
      BadDataException,
    );
  });

  test("an aggregation condition is rejected", async () => {
    const rule: DetectionRule = buildRule({
      name: "Aggregation",
      sigmaRuleYaml: `
title: Aggregating
detection:
  selection:
    className: Authentication
  condition: selection | count() > 5
`,
    });

    await expect(service.onBeforeCreate(buildCreateBy(rule))).rejects.toThrow(
      "aggregation",
    );
  });

  test("the rule name defaults from the Sigma title when absent", async () => {
    const rule: DetectionRule = buildRule();

    const result: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(rule),
    );

    expect(result.createBy.data.name).toBe("Failed Logins");
  });

  test("a title longer than a name may be is cut to fit, so a name nobody typed never fails the save", async () => {
    // SigmaHQ's longest title (103 characters); Sigma allows 256.
    const title: string =
      "CVE-2023-1389 Potential Exploitation Attempt - Unauthenticated Command Injection In TP-Link Archer AX21";
    const rule: DetectionRule = buildRule({
      sigmaRuleYaml: VALID_SIGMA_YAML.replace(
        "title: Failed Logins",
        `title: ${title}`,
      ),
    });

    const result: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(rule),
    );

    expect(title.length).toBeGreaterThan(DETECTION_RULE_NAME_MAX_LENGTH);
    expect(result.createBy.data.name).toBe(
      "CVE-2023-1389 Potential Exploitation Attempt - Unauthenticated Command Injection In TP-Link Archer\u2026",
    );
    expect(result.createBy.data.name!.length).toBeLessThanOrEqual(
      DETECTION_RULE_NAME_MAX_LENGTH,
    );
  });

  test("a title that fits is the name whole, 53 characters and all", async () => {
    const title: string =
      "Failed sign-ins, then a success from the same address";
    const rule: DetectionRule = buildRule({
      sigmaRuleYaml: VALID_SIGMA_YAML.replace(
        "title: Failed Logins",
        `title: ${title}`,
      ),
    });

    const result: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(rule),
    );

    expect(result.createBy.data.name).toBe(title);
  });

  test("a name somebody gave is kept as given, however long the title", async () => {
    const rule: DetectionRule = buildRule({
      name: "Our name",
      sigmaRuleYaml: VALID_SIGMA_YAML.replace(
        "title: Failed Logins",
        `title: ${"Long ".repeat(40)}`,
      ),
    });

    const result: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(rule),
    );

    expect(result.createBy.data.name).toBe("Our name");
  });

  describe("evaluation interval validation", () => {
    test("0 is rejected", async () => {
      const rule: DetectionRule = buildRule({
        name: "Zero",
        evaluationIntervalInMinutes: 0,
      });

      await expect(service.onBeforeCreate(buildCreateBy(rule))).rejects.toThrow(
        BadDataException,
      );
    });

    test("1441 is rejected", async () => {
      const rule: DetectionRule = buildRule({
        name: "Too Long",
        evaluationIntervalInMinutes: 1441,
      });

      await expect(service.onBeforeCreate(buildCreateBy(rule))).rejects.toThrow(
        BadDataException,
      );
    });

    test("a fractional interval is rejected", async () => {
      const rule: DetectionRule = buildRule({
        name: "Fraction",
        evaluationIntervalInMinutes: 2.5,
      });

      await expect(service.onBeforeCreate(buildCreateBy(rule))).rejects.toThrow(
        BadDataException,
      );
    });

    test("1 is accepted", async () => {
      const rule: DetectionRule = buildRule({
        name: "Every Minute",
        evaluationIntervalInMinutes: 1,
      });

      await expect(
        service.onBeforeCreate(buildCreateBy(rule)),
      ).resolves.toBeDefined();
    });

    test("1440 is accepted", async () => {
      const rule: DetectionRule = buildRule({
        name: "Daily",
        evaluationIntervalInMinutes: 1440,
      });

      await expect(
        service.onBeforeCreate(buildCreateBy(rule)),
      ).resolves.toBeDefined();
    });
  });

  describe("match count threshold validation", () => {
    const THRESHOLD_ERROR: string =
      "Match count threshold must be a whole number between 1 and 1000000.";

    test.each([1, 5, 1000000])("%d is accepted", async (threshold: number) => {
      const rule: DetectionRule = buildRule({
        name: "Thresholded",
        matchCountThreshold: threshold,
      });

      await expect(
        service.onBeforeCreate(buildCreateBy(rule)),
      ).resolves.toBeDefined();
    });

    test.each([0, -1, 1.5, 1000001])(
      "%d is rejected with the exact message",
      async (threshold: number) => {
        const rule: DetectionRule = buildRule({
          name: "Bad Threshold",
          matchCountThreshold: threshold,
        });

        await expect(
          service.onBeforeCreate(buildCreateBy(rule)),
        ).rejects.toThrow(THRESHOLD_ERROR);
      },
    );

    test("an omitted threshold passes — the column defaults to 1, so old API clients that never send it still create rules", async () => {
      const rule: DetectionRule = buildRule({ name: "No Threshold" });

      expect(rule.matchCountThreshold).toBeUndefined();

      await expect(
        service.onBeforeCreate(buildCreateBy(rule)),
      ).resolves.toBeDefined();
    });

    test("a valid threshold does not bypass the Sigma validation that runs before it", async () => {
      const rule: DetectionRule = buildRule({
        name: "Still Broken YAML",
        sigmaRuleYaml: "title: [unclosed",
        matchCountThreshold: 5,
      });

      await expect(service.onBeforeCreate(buildCreateBy(rule))).rejects.toThrow(
        BadDataException,
      );
    });
  });
});

describe("DetectionRuleService.onBeforeUpdate", () => {
  test("an update without sigmaRuleYaml skips YAML validation", async () => {
    const result: OnUpdate<DetectionRule> = await service.onBeforeUpdate(
      buildUpdateBy({ description: "Just renaming things" }),
    );

    expect(result.carryForward).toBeNull();
  });

  test("an update with invalid sigmaRuleYaml is rejected", async () => {
    await expect(
      service.onBeforeUpdate(buildUpdateBy({ sigmaRuleYaml: "title: [nope" })),
    ).rejects.toThrow(BadDataException);
  });

  test("an update with valid sigmaRuleYaml passes", async () => {
    await expect(
      service.onBeforeUpdate(
        buildUpdateBy({ sigmaRuleYaml: VALID_SIGMA_YAML }),
      ),
    ).resolves.toBeDefined();
  });

  test("an update with an out-of-range interval is rejected", async () => {
    await expect(
      service.onBeforeUpdate(
        buildUpdateBy({ evaluationIntervalInMinutes: 1441 }),
      ),
    ).rejects.toThrow(BadDataException);
  });

  test("an update with an invalid matchCountThreshold is rejected with the exact message", async () => {
    await expect(
      service.onBeforeUpdate(buildUpdateBy({ matchCountThreshold: 0 })),
    ).rejects.toThrow(
      "Match count threshold must be a whole number between 1 and 1000000.",
    );
  });

  test("an update with a valid matchCountThreshold passes", async () => {
    givenScheduledRows();

    await expect(
      service.onBeforeUpdate(buildUpdateBy({ matchCountThreshold: 42 })),
    ).resolves.toBeDefined();
  });

  test("an update that omits matchCountThreshold skips the threshold validation", async () => {
    await expect(
      service.onBeforeUpdate(buildUpdateBy({ description: "No threshold" })),
    ).resolves.toBeDefined();
  });
});

describe("DetectionRuleService field-name trimming", () => {
  /*
   * groupByField / distinctCountField are looked up verbatim by the
   * evaluator — an unknown name silently becomes an attributes[] lookup
   * yielding '' on every row, and for a distinct-count rule that is a
   * permanent zero-fire outage with no error anywhere. Trimming at save
   * time kills the whitespace-from-a-paste class of that failure.
   */
  test("create trims whitespace from groupByField and distinctCountField", async () => {
    const rule: DetectionRule = buildRule();
    rule.groupByField = " principalIp ";
    rule.distinctCountField = "principalUser\t";

    const result: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(rule),
    );

    expect(result.createBy.data.groupByField).toBe("principalIp");
    expect(result.createBy.data.distinctCountField).toBe("principalUser");
  });

  test("create leaves omitted field names undefined", async () => {
    const result: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(buildRule()),
    );

    expect(result.createBy.data.groupByField).toBeUndefined();
    expect(result.createBy.data.distinctCountField).toBeUndefined();
  });

  test("update trims field names and collapses whitespace-only to the cleared value", async () => {
    givenScheduledRows();

    const result: OnUpdate<DetectionRule> = await service.onBeforeUpdate(
      buildUpdateBy({
        groupByField: "  ",
        distinctCountField: " targetUser ",
      }),
    );

    // '' is the documented "feature off" value, so clearing still works.
    expect(result.updateBy.data.groupByField).toBe("");
    expect(result.updateBy.data.distinctCountField).toBe("targetUser");
  });

  test("an update that omits the field names does not add them", async () => {
    const result: OnUpdate<DetectionRule> = await service.onBeforeUpdate(
      buildUpdateBy({ description: "No field names" }),
    );

    expect("groupByField" in result.updateBy.data).toBe(false);
    expect("distinctCountField" in result.updateBy.data).toBe(false);
  });
});

/*
 * Issue #12539: a field name sent as null - the column's own empty - failed
 * the save with a server error, "Cannot read properties of null (reading
 * 'trim')". A rule that never set a Group By Field or a Distinct Count Field
 * holds null there (a Rule Library rule counts no distinct values), the API
 * answers it as null, and the Edit form sends a field nobody touched back as
 * it read it: so saving such a rule failed whatever was changed, and so did
 * an API client clearing a field with null. Null is the feature off, as ''
 * is, and is kept as it is; anything else that is not text is refused with
 * what to send.
 */
describe("DetectionRuleService field names sent as null (#12539)", () => {
  const GROUP_BY_FIELD_ERROR: string =
    "Group By Field must be the name of a security event field, such as principalHost, or empty to group every match together.";
  const DISTINCT_COUNT_FIELD_ERROR: string =
    "Distinct Count Field must be the name of a security event field, such as principalUser, or empty to count matching events.";

  test("an update that clears groupByField with null saves it empty", async () => {
    const result: OnUpdate<DetectionRule> = await service.onBeforeUpdate(
      buildUpdateBy({ groupByField: null as never }),
    );

    expect(result.updateBy.data.groupByField).toBeNull();
  });

  test("an update that clears distinctCountField with null saves it empty", async () => {
    const result: OnUpdate<DetectionRule> = await service.onBeforeUpdate(
      buildUpdateBy({ distinctCountField: null as never }),
    );

    expect(result.updateBy.data.distinctCountField).toBeNull();
  });

  test("an update of a Rule Library rule as the Edit form sends it - the distinct count field it never had as null - saves the change", async () => {
    givenScheduledRows();

    const result: OnUpdate<DetectionRule> = await service.onBeforeUpdate(
      buildUpdateBy({
        name: "Brute force from one IP",
        sigmaRuleYaml: VALID_SIGMA_YAML,
        isEnabled: true,
        isRealTime: false,
        evaluationIntervalInMinutes: 5,
        matchCountThreshold: 20,
        groupByField: " principalIp ",
        distinctCountField: null as never,
        description: null as never,
        riskScore: null as never,
        responseSteps: null as never,
      }),
    );

    expect(result.updateBy.data.matchCountThreshold).toBe(20);
    expect(result.updateBy.data.groupByField).toBe("principalIp");
    expect(result.updateBy.data.distinctCountField).toBeNull();
  });

  test("a create that sends both as null saves them empty", async () => {
    const rule: DetectionRule = buildRule({ name: "No grouping" });
    rule.groupByField = null as never;
    rule.distinctCountField = null as never;

    const result: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(rule),
    );

    expect(result.createBy.data.groupByField).toBeNull();
    expect(result.createBy.data.distinctCountField).toBeNull();
  });

  test("a create with one null and one padded keeps the null and trims the other", async () => {
    const rule: DetectionRule = buildRule({ name: "Users per IP" });
    rule.groupByField = " principalIp\n";
    rule.distinctCountField = null as never;

    const result: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(rule),
    );

    expect(result.createBy.data.groupByField).toBe("principalIp");
    expect(result.createBy.data.distinctCountField).toBeNull();
  });

  const NOT_TEXT: Array<[string, unknown]> = [
    ["a number", 5],
    ["a switch", true],
    ["an object", { field: "principalIp" }],
    ["a list", ["principalIp"]],
  ];

  // What a save threw: a BadDataException is the API's 400, anything else its 500.
  async function refusalOf(save: Promise<unknown>): Promise<Error> {
    try {
      await save;
    } catch (error) {
      return error as Error;
    }

    throw new Error("The save was expected to be refused.");
  }

  test.each(NOT_TEXT)(
    "an update with %s for a field name is refused, saying what to send",
    async (_kind: string, value: unknown) => {
      const grouped: Error = await refusalOf(
        service.onBeforeUpdate(buildUpdateBy({ groupByField: value as never })),
      );

      expect(grouped).toBeInstanceOf(BadDataException);
      expect(grouped.message).toBe(GROUP_BY_FIELD_ERROR);

      const counted: Error = await refusalOf(
        service.onBeforeUpdate(
          buildUpdateBy({ distinctCountField: value as never }),
        ),
      );

      expect(counted).toBeInstanceOf(BadDataException);
      expect(counted.message).toBe(DISTINCT_COUNT_FIELD_ERROR);
    },
  );

  test.each(NOT_TEXT)(
    "a create with %s for a field name is refused, saying what to send",
    async (_kind: string, value: unknown) => {
      const groupedRule: DetectionRule = buildRule({ name: "Grouped" });
      groupedRule.groupByField = value as never;

      const grouped: Error = await refusalOf(
        service.onBeforeCreate(buildCreateBy(groupedRule)),
      );

      expect(grouped).toBeInstanceOf(BadDataException);
      expect(grouped.message).toBe(GROUP_BY_FIELD_ERROR);

      const countedRule: DetectionRule = buildRule({ name: "Counted" });
      countedRule.distinctCountField = value as never;

      const counted: Error = await refusalOf(
        service.onBeforeCreate(buildCreateBy(countedRule)),
      );

      expect(counted).toBeInstanceOf(BadDataException);
      expect(counted.message).toBe(DISTINCT_COUNT_FIELD_ERROR);
    },
  );
});

/*
 * A rule's own response steps (#9621) are saved as the plan reads them:
 * each with a part of the plan, an id of its own and words within their
 * bound, trimmed, one left without words left out - or refused with what to
 * change. A save that does not name them leaves them as they are.
 */
describe("DetectionRuleService response steps", () => {
  const STEP: { id: string; phase: string; text: string } = {
    id: "page-payments",
    phase: "Contain",
    text: "  Page the payments on-call.  ",
  };

  test("a create saves its steps trimmed, leaving out one without words", async () => {
    const rule: DetectionRule = buildRule({ name: "My Rule" });
    rule.responseSteps = [
      STEP,
      { id: "empty", phase: "Fix", text: "   " },
    ] as never;

    const result: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(rule),
    );

    expect(result.createBy.data.responseSteps).toEqual([
      {
        id: "page-payments",
        phase: "Contain",
        text: "Page the payments on-call.",
      },
    ]);
  });

  test("a create that names none leaves a library rule to read its library's", async () => {
    const rule: DetectionRule = buildRule({ name: "My Rule" });

    const result: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(rule),
    );

    expect(result.createBy.data.responseSteps).toBeUndefined();
  });

  test("a create with a step under no part of the plan is refused, saying what to change", async () => {
    const rule: DetectionRule = buildRule({ name: "My Rule" });
    rule.responseSteps = [{ ...STEP, phase: "Later" }] as never;

    await expect(service.onBeforeCreate(buildCreateBy(rule))).rejects.toThrow(
      "Each response step goes under Confirm, Contain or Fix. Choose where it goes.",
    );
  });

  test("an update saves its steps as the plan reads them, and may take them all out", async () => {
    const result: OnUpdate<DetectionRule> = await service.onBeforeUpdate(
      buildUpdateBy({ responseSteps: [STEP] as never }),
    );

    expect(result.updateBy.data.responseSteps).toEqual([
      {
        id: "page-payments",
        phase: "Contain",
        text: "Page the payments on-call.",
      },
    ]);

    const cleared: OnUpdate<DetectionRule> = await service.onBeforeUpdate(
      buildUpdateBy({ responseSteps: [] as never }),
    );

    expect(cleared.updateBy.data.responseSteps).toEqual([]);
  });

  test("an update with too many steps, or two of one id, is refused", async () => {
    await expect(
      service.onBeforeUpdate(
        buildUpdateBy({
          responseSteps: Array.from(
            { length: 11 },
            (_: unknown, index: number) => {
              return { ...STEP, id: `s${index}` };
            },
          ) as never,
        }),
      ),
    ).rejects.toThrow(BadDataException);

    await expect(
      service.onBeforeUpdate(
        buildUpdateBy({ responseSteps: [STEP, STEP] as never }),
      ),
    ).rejects.toThrow(/id of its own/);
  });

  test("an update that does not name them leaves them as they are", async () => {
    const result: OnUpdate<DetectionRule> = await service.onBeforeUpdate(
      buildUpdateBy({ description: "Just renaming things" }),
    );

    expect("responseSteps" in result.updateBy.data).toBe(false);
  });

  /*
   * Reordered on the rule's form (#9796): the whole list is written in its
   * new order, in one write of the rule, each step's id as it was - so the
   * plan shows the new order and a case's ticks, kept by `rule:<id>`, stay.
   */
  test("an update of the steps in a new order saves that order, every id as it was", async () => {
    const reordered: Array<{ id: string; phase: string; text: string }> = [
      { id: "rotate-key", phase: "Contain", text: "Rotate the key in Vault." },
      { ...STEP, text: "Page the payments on-call." },
      { id: "check-audit-log", phase: "Confirm", text: "Check the audit log." },
    ];

    const result: OnUpdate<DetectionRule> = await service.onBeforeUpdate(
      buildUpdateBy({ responseSteps: reordered as never }),
    );

    expect(result.updateBy.data.responseSteps).toEqual(reordered);
  });

  /*
   * Regression: null - none written - was saved as an empty list, the
   * author's "no steps", so a library rule saved from a form that left the
   * field alone lost its library's steps.
   */
  test("none written (null) stays null, so a library rule keeps reading its library's", async () => {
    const updated: OnUpdate<DetectionRule> = await service.onBeforeUpdate(
      buildUpdateBy({ responseSteps: null as never }),
    );

    expect(updated.updateBy.data.responseSteps).toBeNull();

    const rule: DetectionRule = buildRule({ name: "My Rule" });
    rule.responseSteps = null as never;

    const created: OnCreate<DetectionRule> = await service.onBeforeCreate(
      buildCreateBy(rule),
    );

    expect(created.createBy.data.responseSteps).toBeNull();
  });
});
