import AnalyticsTableManagement from "../../../FeatureSet/Workers/Utils/AnalyticsDatabase/TableManegement";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsDatabaseService from "Common/Server/Services/AnalyticsDatabaseService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsTableColumn, {
  SkipIndex,
  SkipIndexExpression,
  SkipIndexType,
} from "Common/Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * Boot adds each skip index a table lacks, the second index of a column
 * included (#12623): a map column indexed by its values and by its keys
 * gains whichever of the two the table does not have yet.
 */

const VALUES_INDEX: SkipIndex = {
  name: "idx_attribute_values",
  type: SkipIndexType.BloomFilter,
  params: [0.01],
  granularity: 1,
  expression: SkipIndexExpression.MapValues,
};

const KEYS_INDEX: SkipIndex = {
  name: "idx_attribute_map_keys",
  type: SkipIndexType.BloomFilter,
  params: [0.01],
  granularity: 1,
  expression: SkipIndexExpression.MapKeys,
};

const TRACE_INDEX: SkipIndex = {
  name: "idx_trace_id",
  type: SkipIndexType.BloomFilter,
  params: [0.01],
  granularity: 1,
};

function column(
  key: string,
  type: TableColumnType,
  indexes: { skipIndex?: SkipIndex; additionalSkipIndexes?: Array<SkipIndex> },
): AnalyticsTableColumn {
  return new AnalyticsTableColumn({
    key,
    title: key,
    description: key,
    required: true,
    type,
    ...indexes,
  });
}

// A service whose table has `existing` indexes; records the indexes it adds.
function serviceWith(existing: Array<string>): {
  service: AnalyticsDatabaseService<AnalyticsBaseModel>;
  added: Array<string>;
} {
  const added: Array<string> = [];

  jest
    .spyOn(
      AnalyticsTableManagement as unknown as {
        getExistingSkipIndexNames: () => Promise<Set<string>>;
      },
      "getExistingSkipIndexNames",
    )
    .mockResolvedValue(new Set<string>(existing));

  const service: unknown = {
    model: {
      tableName: "LogItemV3",
      tableColumns: [
        column("attributes", TableColumnType.MapStringString, {
          skipIndex: VALUES_INDEX,
          additionalSkipIndexes: [KEYS_INDEX],
        }),
        column("traceId", TableColumnType.Text, { skipIndex: TRACE_INDEX }),
        column("body", TableColumnType.Text, {}),
      ],
    },
    statementGenerator: {
      toAddSkipIndexStatement: (
        _column: AnalyticsTableColumn,
        index: SkipIndex,
      ): Statement => {
        const statement: Statement = new Statement();
        statement.append(`ADD INDEX ${index.name}`);
        return statement;
      },
    },
    execute: async (statement: Statement): Promise<void> => {
      added.push(statement.query);
    },
  };

  return {
    service: service as AnalyticsDatabaseService<AnalyticsBaseModel>,
    added,
  };
}

async function reconcile(
  service: AnalyticsDatabaseService<AnalyticsBaseModel>,
): Promise<void> {
  await (
    AnalyticsTableManagement as unknown as {
      reconcileSkipIndexes: (
        s: AnalyticsDatabaseService<AnalyticsBaseModel>,
      ) => Promise<void>;
    }
  ).reconcileSkipIndexes(service);
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("reconcileSkipIndexes with more than one index on a column (#12623)", () => {
  test("a table with the first index of a column gains the second", async () => {
    const { service, added } = serviceWith([
      "idx_attribute_values",
      "idx_trace_id",
    ]);

    await reconcile(service);

    expect(added).toEqual(["ADD INDEX idx_attribute_map_keys"]);
  });

  test("a table with none of them gains every one, each column's in order", async () => {
    const { service, added } = serviceWith([]);

    await reconcile(service);

    expect(added).toEqual([
      "ADD INDEX idx_attribute_values",
      "ADD INDEX idx_attribute_map_keys",
      "ADD INDEX idx_trace_id",
    ]);
  });

  test("a table with every index gets no DDL", async () => {
    const { service, added } = serviceWith([
      "idx_attribute_values",
      "idx_attribute_map_keys",
      "idx_trace_id",
    ]);

    await reconcile(service);

    expect(added).toEqual([]);
  });
});
