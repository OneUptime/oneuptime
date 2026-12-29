import {
  FILTER_CHIP_NOT_FOUND_LABEL,
  FilterChipDropdownOption,
  getFilterChipOptionLabel,
  getPicksNotFound,
  markPicksNotFound,
} from "../../FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import { createTranslator } from "Common/UI/Utils/TranslateTemplate";
import { describe, expect, test } from "@jest/globals";

/*
 * THE PICKS OF A CHIP WHOSE RECORDS ARE GONE.
 *
 * A chip looks up what an address holds by its ids, and a record it does not
 * find was drawn as its id: "Severity · 5c91e073-bf84-...". It is marked as
 * gone, so the chip says "No longer available", and a list that opened with
 * the filters its reader left another day knows what to take out (#16266).
 */

const CRITICAL: string = "5c91e073-bf84-4d62-a0cc-71dab3e6f8b5";
const MINOR: string = "6da2f184-c095-4e73-b1dd-82ebc4f709c6";

const critical: FilterChipDropdownOption = {
  value: CRITICAL,
  label: "Critical",
};

describe("markPicksNotFound", () => {
  test("a record the read left out is marked as gone, after the ones it found", () => {
    const options: Array<FilterChipDropdownOption> = markPicksNotFound(
      [MINOR, CRITICAL],
      [critical],
    );

    expect(options).toEqual([
      critical,
      { value: MINOR, label: MINOR, isNotFound: true },
    ]);
    expect(
      getFilterChipOptionLabel(options[1]!, createTranslator(undefined, "en")),
    ).toBe(FILTER_CHIP_NOT_FOUND_LABEL);
    expect(getPicksNotFound(options)).toEqual([MINOR]);
  });

  test("all found, whatever the case of their ids: as they were read", () => {
    const options: Array<FilterChipDropdownOption> = markPicksNotFound(
      [CRITICAL.toUpperCase()],
      [critical],
    );

    expect(options).toEqual([critical]);
    expect(getPicksNotFound(options)).toEqual([]);
  });

  test("a pick that is no record's id says what it is by itself", () => {
    expect(markPicksNotFound(["VMware ESXi", "true"], [])).toEqual([]);
  });

  test("one the read itself called gone is among them", () => {
    expect(
      getPicksNotFound(
        markPicksNotFound(
          [CRITICAL],
          [critical, { value: "host:1", label: "host:1", isNotFound: true }],
        ),
      ),
    ).toEqual(["host:1"]);
  });
});
