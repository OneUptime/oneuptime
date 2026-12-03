import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import {
  ENCRYPTED_VALUE_PREFIX,
  getNotEncryptedSql,
} from "../../../../Types/Database/EncryptedValue";
import ObjectID from "../../../../Types/ObjectID";
import { rowMatchesWhere } from "../../TestingUtils/InMemoryRepository";
import { describe, expect, test } from "@jest/globals";

/*
 * QueryHelper.equalsStoredAsWritten: A PRESENTED KEY STORED AS WRITTEN
 * (#12210).
 *
 * DatabaseService.findOneByPresentedKey looks a key up by its value while a
 * key may still be stored as written, before its column was kept encrypted.
 * The index such keys are found by holds only them (getNotEncryptedSql: no
 * ciphertext, no empty key), and Postgres reads a partial index only for a
 * query whose WHERE says the index's own - the equality alone does not show
 * it the key is no ciphertext. So the condition is the value, bound, and the
 * index's WHERE, written out. A key as written is never a ciphertext, so it
 * finds what the equality finds.
 */

interface RawOperator {
  type: string;
  objectLiteralParameters: Record<string, unknown>;
  getSql: (aliasPath: string) => string;
}

function asRaw(operator: unknown): RawOperator {
  return operator as unknown as RawOperator;
}

const ALIAS: string = '"Monitor"."incomingRequestSecretKey"';
const KEY: string = "8e1a3a52-6d64-4f1f-9a2e-5f0f9c1d2b34";

describe("QueryHelper.equalsStoredAsWritten", () => {
  test("is the value, bound, and the partial index's WHERE, written out", () => {
    const operator: RawOperator = asRaw(QueryHelper.equalsStoredAsWritten(KEY));
    const [parameter] = Object.keys(operator.objectLiteralParameters);

    expect(operator.type).toBe("raw");
    expect(operator.getSql(ALIAS)).toBe(
      `(${ALIAS} = :${parameter} AND ${getNotEncryptedSql(ALIAS)})`,
    );
    expect(operator.objectLiteralParameters).toEqual({ [parameter!]: KEY });
  });

  test("binds an ObjectID as its text", () => {
    const operator: RawOperator = asRaw(
      QueryHelper.equalsStoredAsWritten(new ObjectID(KEY)),
    );

    expect(Object.values(operator.objectLiteralParameters)).toEqual([KEY]);
  });

  test("never writes the value into its SQL: a value with a quote is bound like any other", () => {
    const value: string = "x' OR '1'='1";
    const operator: RawOperator = asRaw(
      QueryHelper.equalsStoredAsWritten(value),
    );

    expect(operator.getSql(ALIAS)).not.toContain(value);
    expect(Object.values(operator.objectLiteralParameters)).toEqual([value]);
  });

  test("binds a parameter of its own each time: two in one query never share one", () => {
    const first: RawOperator = asRaw(QueryHelper.equalsStoredAsWritten(KEY));
    const second: RawOperator = asRaw(QueryHelper.equalsStoredAsWritten(KEY));

    expect(Object.keys(first.objectLiteralParameters)).not.toEqual(
      Object.keys(second.objectLiteralParameters),
    );
  });

  test("its WHERE is a ciphertext's prefix, which holds no LIKE wildcard and no quote, so it is written out as it is", () => {
    expect(getNotEncryptedSql('"secretKey"')).toBe(
      `"secretKey" NOT LIKE '${ENCRYPTED_VALUE_PREFIX}%'`,
    );
    expect(ENCRYPTED_VALUE_PREFIX).toMatch(/^[A-Za-z0-9]+$/);
  });

  test("finds a key stored as written, and not a ciphertext stored there, even one asked for by itself", () => {
    const ciphertext: string = `${ENCRYPTED_VALUE_PREFIX}+abc/def==`;

    expect(
      rowMatchesWhere(
        { secretKey: KEY },
        { secretKey: QueryHelper.equalsStoredAsWritten(KEY) },
      ),
    ).toBe(true);
    expect(
      rowMatchesWhere(
        { secretKey: ciphertext },
        { secretKey: QueryHelper.equalsStoredAsWritten(ciphertext) },
      ),
    ).toBe(false);
    expect(
      rowMatchesWhere(
        { secretKey: null },
        { secretKey: QueryHelper.equalsStoredAsWritten(KEY) },
      ),
    ).toBe(false);
    expect(
      rowMatchesWhere(
        { secretKey: "1c9d7f40-2b83-4a55-8e70-6d4b9a0c3e12" },
        { secretKey: QueryHelper.equalsStoredAsWritten(KEY) },
      ),
    ).toBe(false);
  });
});
