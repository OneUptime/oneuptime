import { CustomFieldDefinition } from "../../../Types/CustomField/CustomFieldDefinition";
import CustomFieldType from "../../../Types/CustomField/CustomFieldType";
import { keepValidCustomFieldValues } from "../../../Types/CustomField/CustomFieldValueValidator";
import { describe, expect, test } from "@jest/globals";

/*
 * When the dashboard starts an incident Create page from an incident template,
 * keepValidCustomFieldValues drops stale options and mismatched types first.
 */

describe("keepValidCustomFieldValues", () => {
  const DEFINITIONS: Array<CustomFieldDefinition> = [
    {
      name: "Impact",
      customFieldType: CustomFieldType.Dropdown,
      dropdownOptions: "Low\nMedium\nHigh",
    },
    { name: "Estimated Duration", customFieldType: CustomFieldType.Number },
    { name: "Acknowledgement", customFieldType: CustomFieldType.Boolean },
    {
      name: "Regions",
      customFieldType: CustomFieldType.MultiSelectDropdown,
      dropdownOptions: "East\nWest",
    },
  ];

  test("keeps every value that still fits its field", () => {
    expect(
      keepValidCustomFieldValues({
        definitions: DEFINITIONS,
        customFields: {
          Impact: "High",
          "Estimated Duration": "0",
          Acknowledgement: false,
          Regions: ["East"],
        },
      }),
    ).toEqual({
      Impact: "High",
      "Estimated Duration": "0",
      Acknowledgement: false,
      Regions: ["East"],
    });
  });

  test("drops an option removed from a dropdown since the template was saved", () => {
    expect(
      keepValidCustomFieldValues({
        definitions: DEFINITIONS,
        customFields: { Impact: "Critical", Regions: ["East", "North"] },
      }),
    ).toEqual({});
  });

  test("drops a value of the wrong kind", () => {
    expect(
      keepValidCustomFieldValues({
        definitions: DEFINITIONS,
        customFields: {
          "Estimated Duration": "about an hour",
          Acknowledgement: "maybe",
          Impact: "Low",
        },
      }),
    ).toEqual({ Impact: "Low" });
  });

  test("keeps keys with no definition, and empty values", () => {
    expect(
      keepValidCustomFieldValues({
        definitions: DEFINITIONS,
        customFields: { "Deleted Field": "x", Impact: "" },
      }),
    ).toEqual({ "Deleted Field": "x", Impact: "" });
  });

  test("anything but a bag gives an empty bag", () => {
    for (const customFields of [undefined, null, "x", [1]]) {
      expect(
        keepValidCustomFieldValues({
          definitions: DEFINITIONS,
          customFields: customFields,
        }),
      ).toEqual({});
    }
  });
});
