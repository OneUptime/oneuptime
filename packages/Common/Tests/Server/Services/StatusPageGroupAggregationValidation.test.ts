import StatusPageGroup from "../../../Models/DatabaseModels/StatusPageGroup";
import StatusPageGroupService from "../../../Server/Services/StatusPageGroupService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import StatusPageGroupStatusAggregation, {
  STATUS_PAGE_GROUP_STATUS_AGGREGATION_VALUES,
} from "../../../Types/StatusPage/StatusPageGroupStatusAggregation";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";

const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const GROUP_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");

function buildCreateBy(
  overrides: Record<string, unknown>,
): CreateBy<StatusPageGroup> {
  const group: StatusPageGroup = new StatusPageGroup();
  group.name = "API";
  group.projectId = PROJECT_ID;
  group.statusPageId = STATUS_PAGE_ID;
  group.order = 1;

  for (const [key, value] of Object.entries(overrides)) {
    (group as unknown as Record<string, unknown>)[key] = value;
  }

  return {
    data: group,
    props: { isRoot: true },
  } as CreateBy<StatusPageGroup>;
}

function buildUpdateBy(
  data: Record<string, unknown>,
): UpdateBy<StatusPageGroup> {
  return {
    query: { _id: GROUP_ID.toString() },
    data: data,
    props: { isRoot: true },
  } as unknown as UpdateBy<StatusPageGroup>;
}

describe("StatusPageGroupService status aggregation validation", () => {
  beforeEach(() => {
    stubProjectDirectory({});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("on create", () => {
    it.each(STATUS_PAGE_GROUP_STATUS_AGGREGATION_VALUES)(
      "accepts statusAggregation %s",
      async (mode: StatusPageGroupStatusAggregation) => {
        await expect(
          (StatusPageGroupService as any).onBeforeCreate(
            buildCreateBy({ statusAggregation: mode }),
          ),
        ).resolves.toBeDefined();
      },
    );

    it.each([1, 50, 100])(
      "accepts whole-number offlineThresholdPercent %i",
      async (threshold: number) => {
        await expect(
          (StatusPageGroupService as any).onBeforeCreate(
            buildCreateBy({
              statusAggregation: StatusPageGroupStatusAggregation.Threshold,
              offlineThresholdPercent: threshold,
            }),
          ),
        ).resolves.toBeDefined();
      },
    );

    it("accepts omitted and null values", async () => {
      await expect(
        (StatusPageGroupService as any).onBeforeCreate(
          buildCreateBy({
            statusAggregation: null,
            offlineThresholdPercent: null,
          }),
        ),
      ).resolves.toBeDefined();
    });

    it.each(["Majority", "WorstStatus", "", 42])(
      "rejects invalid statusAggregation %p",
      async (badMode: unknown) => {
        await expect(
          (StatusPageGroupService as any).onBeforeCreate(
            buildCreateBy({ statusAggregation: badMode }),
          ),
        ).rejects.toThrow(BadDataException);
      },
    );

    it.each([0, 101, -5, 33.5, Number.NaN, "", "   ", "fifty", true])(
      "rejects invalid offlineThresholdPercent %p",
      async (badThreshold: unknown) => {
        await expect(
          (StatusPageGroupService as any).onBeforeCreate(
            buildCreateBy({
              statusAggregation: StatusPageGroupStatusAggregation.Threshold,
              offlineThresholdPercent: badThreshold,
            }),
          ),
        ).rejects.toThrow(
          new BadDataException(
            "Offline Threshold (%) must be a whole number between 1 and 100.",
          ),
        );
      },
    );
  });

  describe("on update", () => {
    it("accepts valid aggregation and threshold updates", async () => {
      await expect(
        (StatusPageGroupService as any).onBeforeUpdate(
          buildUpdateBy({
            statusAggregation: StatusPageGroupStatusAggregation.Threshold,
            offlineThresholdPercent: 75,
          }),
        ),
      ).resolves.toBeDefined();
    });

    it("rejects invalid statusAggregation on update", async () => {
      await expect(
        (StatusPageGroupService as any).onBeforeUpdate(
          buildUpdateBy({ statusAggregation: "Majority" }),
        ),
      ).rejects.toThrow(BadDataException);
    });

    it("rejects invalid offlineThresholdPercent on update", async () => {
      await expect(
        (StatusPageGroupService as any).onBeforeUpdate(
          buildUpdateBy({ offlineThresholdPercent: 101 }),
        ),
      ).rejects.toThrow(
        new BadDataException(
          "Offline Threshold (%) must be a whole number between 1 and 100.",
        ),
      );
    });
  });
});
