import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";

/*
 * WHAT A CHIP SAYS OF THE RECORDS A FILTER PICKED: in the words of a column
 * that holds one of them ("Created By is not Ada Lovelace") or several
 * ("Labels has none of: Payments"). Both read "has none of" before #22020,
 * which no record that has one creator can have.
 */

let mockWords: Record<string, string> = {};

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (
          key: string,
          options?: { defaultValue?: string } & Record<string, string>,
        ): string => {
          const text: string = mockWords[key] || options?.defaultValue || key;

          return text.replace(
            /\{\{(\w+)\}\}/g,
            (whole: string, name: string): string => {
              return options?.[name] ?? whole;
            },
          );
        },
        i18n: { language: "de", resolvedLanguage: "de" },
      };
    },
  };
});

import Includes from "../../../../Types/BaseDatabase/Includes";
import IncludesAll from "../../../../Types/BaseDatabase/IncludesAll";
import IncludesNone from "../../../../Types/BaseDatabase/IncludesNone";
import IncludesNoneOrNull from "../../../../Types/BaseDatabase/IncludesNoneOrNull";
import GenericObject from "../../../../Types/GenericObject";
import FilterViewer from "../../../../UI/Components/Filters/FilterViewer";
import Filter from "../../../../UI/Components/Filters/Types/Filter";
import FilterData from "../../../../UI/Components/Filters/Types/FilterData";
import { CREATED_BY_KIND_OPTIONS } from "../../../../UI/Components/ModelTable/CreatedByFilter";
import FieldType from "../../../../UI/Components/Types/FieldType";
import { withoutIsolateMarks } from "../../../Helpers/IsolateMarks";

type Row = GenericObject & { createdBy?: string; labels?: string };

const FILTERS: Array<Filter<Row>> = [
  {
    key: "createdBy",
    title: "Created By",
    type: FieldType.Entity,
    isMultiSelect: true,
    filterDropdownOptions: [
      ...CREATED_BY_KIND_OPTIONS,
      { value: "ada", label: "Ada Lovelace", isUserContent: true },
      // A person of that name, who is nobody's API key.
      { value: "key", label: "API key", isUserContent: true },
    ],
  },
  {
    key: "labels",
    title: "Labels",
    type: FieldType.EntityArray,
    filterDropdownOptions: [
      { value: "payments", label: "Payments", isUserContent: true },
      { value: "core", label: "Core", isUserContent: true },
    ],
  },
] as unknown as Array<Filter<Row>>;

const chipOf: (filterData: Record<string, unknown>) => string = (
  filterData: Record<string, unknown>,
): string => {
  render(
    <FilterViewer<Row>
      id="viewer"
      filters={FILTERS}
      filterData={filterData as unknown as FilterData<Row>}
      showFilterModal={false}
      onFilterModalClose={() => {}}
      onFilterModalOpen={() => {}}
    />,
  );

  return withoutIsolateMarks(
    screen.getByTestId("applied-filter-chip").textContent || "",
  ).trim();
};

afterEach(() => {
  cleanup();
  mockWords = {};
});

describe("a column that holds one record", () => {
  test.each<[string, unknown, string]>([
    ["one", ["ada"], "Created By is Ada Lovelace"],
    [
      "any of several",
      ["ada", "ApiKey"],
      "Created By is any of: Ada Lovelace, API key",
    ],
    [
      "any of several, as an address holds them",
      new Includes(["ada", "ApiKey"]),
      "Created By is any of: Ada Lovelace, API key",
    ],
    [
      "not one",
      new IncludesNoneOrNull(["ada"]),
      "Created By is not Ada Lovelace",
    ],
    [
      "not one, in a link from before empty columns were kept",
      new IncludesNone(["ada"]),
      "Created By is not Ada Lovelace",
    ],
    [
      "none of several",
      new IncludesNoneOrNull(["ada", "Workflow"]),
      "Created By is none of: Ada Lovelace, Workflow",
    ],
  ])("%s", (_name: string, held: unknown, words: string) => {
    expect(chipOf({ createdBy: held })).toBe(words);
  });
});

describe("a column that holds several", () => {
  test.each<[string, unknown, string]>([
    ["any of", ["payments", "core"], "Labels is any of: Payments, Core"],
    [
      "all of",
      new IncludesAll(["payments", "core"]),
      "Labels has all of: Payments, Core",
    ],
    ["none of", new IncludesNone(["payments"]), "Labels has none of: Payments"],
  ])("%s", (_name: string, held: unknown, words: string) => {
    expect(chipOf({ labels: held })).toBe(words);
  });
});

test("what OneUptime calls a kind is in the reader's language, and a name is as it was written", () => {
  mockWords = {
    "API key": "API-Schlüssel",
    "{{field}} is any of: {{value}}": "{{field}} ist eines von: {{value}}",
  };

  expect(chipOf({ createdBy: ["ApiKey", "key"] })).toBe(
    "Created By ist eines von: API-Schlüssel, API key",
  );
});
