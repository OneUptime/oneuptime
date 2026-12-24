import { describe, expect, test } from "@jest/globals";
import {
  CLOUD_REQUIRED_TAG_MAX_ALLOWED_VALUES,
  CLOUD_REQUIRED_TAG_TOO_MANY_VALUES_ERROR,
  CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH,
  CLOUD_REQUIRED_TAG_VALUE_TOO_LONG_ERROR,
  getCloudTagAllowedValuesProblem,
  getCloudTagCoveragePercent,
  normalizeCloudTagKey,
  parseCloudTagAllowedValues,
} from "../../../Types/Cloud/CloudRequiredTags";
import fs from "fs";
import path from "path";

/*
 * REQUIRED TAGS, AS THE DASHBOARD SHOWS AND EDITS THEM (#11012): a key as
 * it is compared, the allowed values a person types and which of them a
 * tag cannot have, and a share in percent. What a resource lacks and what
 * fits it is the server's to say, and tested there (cloud_tags/rules.rs).
 */

describe("a tag's key, as it is compared", () => {
  test("is trimmed and in lower case; anything but a string is no key", () => {
    expect(normalizeCloudTagKey("  Cost-Center ")).toBe("cost-center");
    expect(normalizeCloudTagKey(null)).toBe("");
    expect(normalizeCloudTagKey(7)).toBe("");
  });
});

describe("the allowed values a person types", () => {
  const numbered: (count: number) => Array<string> = (
    count: number,
  ): Array<string> => {
    return Array.from({ length: count }, (_value: unknown, index: number) => {
      return `cc-${index}`;
    });
  };

  test("commas or lines, trimmed, once each whatever the case, every one kept", () => {
    expect(
      parseCloudTagAllowedValues("payments, search,\nplatform-*\n\n, Payments"),
    ).toEqual(["payments", "search", "platform-*"]);
    expect(parseCloudTagAllowedValues("")).toEqual([]);
    expect(parseCloudTagAllowedValues(numbered(250).join(","))).toEqual(
      numbered(250),
    );
    expect(parseCloudTagAllowedValues("x".repeat(1000))).toEqual([
      "x".repeat(1000),
    ]);
  });

  test("more than a tag can have, or one too long, is a problem", () => {
    const most: Array<string> = numbered(CLOUD_REQUIRED_TAG_MAX_ALLOWED_VALUES);
    const longest: string = "x".repeat(CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH);

    expect(getCloudTagAllowedValuesProblem([])).toBeNull();
    expect(getCloudTagAllowedValuesProblem(most)).toBeNull();
    expect(getCloudTagAllowedValuesProblem([...most, "one-more"])).toBe(
      CLOUD_REQUIRED_TAG_TOO_MANY_VALUES_ERROR,
    );
    expect(getCloudTagAllowedValuesProblem([longest])).toBeNull();
    expect(getCloudTagAllowedValuesProblem([`${longest}x`])).toBe(
      CLOUD_REQUIRED_TAG_VALUE_TOO_LONG_ERROR,
    );
  });

  test("the problem is said as the server says it, with the limit it is of", () => {
    const server: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../rust/crates/ou-model-hooks/src/required_tags.rs",
      ),
      "utf8",
    );

    for (const [problem, limit] of [
      [
        CLOUD_REQUIRED_TAG_TOO_MANY_VALUES_ERROR,
        CLOUD_REQUIRED_TAG_MAX_ALLOWED_VALUES,
      ],
      [
        CLOUD_REQUIRED_TAG_VALUE_TOO_LONG_ERROR,
        CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH,
      ],
    ] as Array<[string, number]>) {
      expect(server).toContain(`"${problem}"`);
      expect(problem).toContain(` ${limit} `);
    }
  });
});

describe("a share of the spend or of the resources", () => {
  test("in percent to one decimal, never past 0 or 100, and nothing to measure is no share at all", () => {
    expect(getCloudTagCoveragePercent({ covered: 1, total: 3 })).toBe(33.3);
    expect(getCloudTagCoveragePercent({ covered: 2, total: 3 })).toBe(66.7);
    expect(getCloudTagCoveragePercent({ covered: 5, total: 5 })).toBe(100);
    expect(getCloudTagCoveragePercent({ covered: 0, total: 5 })).toBe(0);
    expect(getCloudTagCoveragePercent({ covered: 7, total: 5 })).toBe(100);
    expect(getCloudTagCoveragePercent({ covered: -1, total: 5 })).toBe(0);
    expect(getCloudTagCoveragePercent({ covered: 0, total: 0 })).toBeNull();
    expect(getCloudTagCoveragePercent(null)).toBeNull();
    expect(
      getCloudTagCoveragePercent({ covered: Number.NaN, total: 5 }),
    ).toBeNull();
  });
});
