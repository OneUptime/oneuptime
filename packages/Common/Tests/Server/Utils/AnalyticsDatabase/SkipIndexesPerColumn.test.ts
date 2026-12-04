import { ClickhouseAppInstance } from "../../../../Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import "../../TestingUtils/Init";
import AnalyticsBaseModel from "../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "../../../../Models/AnalyticsModels/Log";
import AnalyticsTableColumn, {
  SkipIndex,
  SkipIndexExpression,
  SkipIndexType,
} from "../../../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { describe, expect, test } from "@jest/globals";

/*
 * MORE THAN ONE SKIP INDEX ON A COLUMN (#12623).
 *
 * A column held one skip index. A map column can now be indexed by its
 * values (skipIndex) and by its keys (additionalSkipIndexes), each written
 * into CREATE TABLE and each added on its own by ADD INDEX, so boot
 * (reconcileSkipIndexes) adds whichever one a table lacks. A column with one
 * index is written exactly as before.
 */

const VALUES_INDEX: SkipIndex = {
  name: "idx_values",
  type: SkipIndexType.BloomFilter,
  params: [0.01],
  granularity: 1,
  expression: SkipIndexExpression.MapValues,
};

const KEYS_INDEX: SkipIndex = {
  name: "idx_keys",
  type: SkipIndexType.BloomFilter,
  params: [0.01],
  granularity: 1,
  expression: SkipIndexExpression.MapKeys,
};

function mapColumn(data: {
  skipIndex?: SkipIndex | undefined;
  additionalSkipIndexes?: Array<SkipIndex> | undefined;
  type?: TableColumnType | undefined;
}): AnalyticsTableColumn {
  return new AnalyticsTableColumn({
    key: "attributes",
    title: "Attributes",
    description: "Attributes",
    required: true,
    type: data.type || TableColumnType.MapStringString,
    skipIndex: data.skipIndex,
    additionalSkipIndexes: data.additionalSkipIndexes,
  });
}

function generator(): StatementGenerator<AnalyticsBaseModel> {
  return new StatementGenerator<AnalyticsBaseModel>({
    modelType: Log as unknown as { new (): AnalyticsBaseModel },
    database: ClickhouseAppInstance,
  });
}

describe("AnalyticsTableColumn.getSkipIndexes", () => {
  test("skipIndex first, then the additional ones, in order", () => {
    const second: SkipIndex = { ...KEYS_INDEX, name: "idx_second" };

    expect(
      mapColumn({
        skipIndex: VALUES_INDEX,
        additionalSkipIndexes: [KEYS_INDEX, second],
      }).getSkipIndexes(),
    ).toEqual([VALUES_INDEX, KEYS_INDEX, second]);
  });

  test("the additional ones alone, skipIndex alone, or none", () => {
    expect(
      mapColumn({ additionalSkipIndexes: [KEYS_INDEX] }).getSkipIndexes(),
    ).toEqual([KEYS_INDEX]);
    expect(mapColumn({ skipIndex: VALUES_INDEX }).getSkipIndexes()).toEqual([
      VALUES_INDEX,
    ]);
    expect(mapColumn({}).getSkipIndexes()).toEqual([]);
  });
});

describe("StatementGenerator with more than one skip index on a column", () => {
  test("mapKeys() is written over the map column", () => {
    const column: AnalyticsTableColumn = mapColumn({ skipIndex: KEYS_INDEX });

    expect(StatementGenerator.toSkipIndexExpression(column)).toBe(
      "mapKeys(attributes)",
    );
    expect(StatementGenerator.toSkipIndexDefinition(column)).toBe(
      "idx_keys mapKeys(attributes) TYPE bloom_filter(0.01) GRANULARITY 1",
    );
  });

  test("mapKeys() over a column that is no map is refused", () => {
    expect(() => {
      return StatementGenerator.toSkipIndexExpression(
        mapColumn({ skipIndex: KEYS_INDEX, type: TableColumnType.Text }),
      );
    }).toThrow(
      new BadDataException(
        "Skip index idx_keys is built over mapKeys(), but column attributes is not a Map(String, String).",
      ),
    );
  });

  test("each index is defined from itself, not from skipIndex", () => {
    const column: AnalyticsTableColumn = mapColumn({
      skipIndex: VALUES_INDEX,
      additionalSkipIndexes: [KEYS_INDEX],
    });

    expect(StatementGenerator.toSkipIndexDefinition(column)).toBe(
      "idx_values mapValues(attributes) TYPE bloom_filter(0.01) GRANULARITY 1",
    );
    expect(StatementGenerator.toSkipIndexDefinition(column, KEYS_INDEX)).toBe(
      "idx_keys mapKeys(attributes) TYPE bloom_filter(0.01) GRANULARITY 1",
    );
  });

  test("CREATE TABLE writes every index of the column, skipIndex first", () => {
    const columns: Statement = generator().toColumnsCreateStatement([
      mapColumn({
        skipIndex: VALUES_INDEX,
        additionalSkipIndexes: [KEYS_INDEX],
      }),
    ]);

    expect(columns.query).toContain(
      ", INDEX idx_values mapValues(attributes) TYPE bloom_filter(0.01) GRANULARITY 1, INDEX idx_keys mapKeys(attributes) TYPE bloom_filter(0.01) GRANULARITY 1",
    );
  });

  test("CREATE TABLE writes a column with one index as before, and one with none without any", () => {
    const one: Statement = generator().toColumnsCreateStatement([
      mapColumn({ skipIndex: VALUES_INDEX }),
    ]);
    const none: Statement = generator().toColumnsCreateStatement([
      mapColumn({}),
    ]);

    expect(one.query.match(/, INDEX /g)).toHaveLength(1);
    expect(none.query).not.toContain("INDEX");
  });

  test("ADD INDEX is written for the index asked for, and for skipIndex when none is", () => {
    const column: AnalyticsTableColumn = mapColumn({
      skipIndex: VALUES_INDEX,
      additionalSkipIndexes: [KEYS_INDEX],
    });

    expect(generator().toAddSkipIndexStatement(column)!.query).toMatch(
      / ADD INDEX IF NOT EXISTS idx_values mapValues\(attributes\) TYPE bloom_filter\(0\.01\) GRANULARITY 1$/,
    );
    expect(
      generator().toAddSkipIndexStatement(column, KEYS_INDEX)!.query,
    ).toMatch(
      / ADD INDEX IF NOT EXISTS idx_keys mapKeys\(attributes\) TYPE bloom_filter\(0\.01\) GRANULARITY 1$/,
    );
  });

  test("ADD INDEX for a column with only additional indexes needs the index named", () => {
    const column: AnalyticsTableColumn = mapColumn({
      additionalSkipIndexes: [KEYS_INDEX],
    });

    expect(generator().toAddSkipIndexStatement(column)).toBeNull();
    expect(
      generator().toAddSkipIndexStatement(column, KEYS_INDEX)!.query,
    ).toContain("ADD INDEX IF NOT EXISTS idx_keys mapKeys(attributes)");
  });
});
