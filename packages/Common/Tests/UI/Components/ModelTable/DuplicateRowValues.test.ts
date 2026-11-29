import { describe, expect, jest, test } from "@jest/globals";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import Label from "../../../../Models/DatabaseModels/Label";
import Select from "../../../../Types/BaseDatabase/Select";
import ObjectID from "../../../../Types/ObjectID";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "../../../../UI/Components/Forms/Types/FormValues";
import {
  DUPLICATE_NAME_SUFFIX,
  buildDuplicateInitialValues,
  getDuplicateSelect,
} from "../../../../UI/Components/ModelTable/DuplicateRowValues";

jest.mock("../../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return true;
      },
    },
  };
});

describe("DuplicateRowValues", () => {
  test("buildDuplicateInitialValues strips system keys, normalizes relations to IDs, and appends (Copy)", () => {
    const model: Monitor = new Monitor();
    const labelA: Label = new Label();
    labelA._id = "11111111-1111-4111-8111-111111111111";
    labelA.name = "prod";

    const labelB: Label = new Label();
    labelB._id = "22222222-2222-4222-8222-222222222222";
    labelB.name = "critical";

    const item: Monitor = new Monitor();
    item._id = "33333333-3333-4333-8333-333333333333";
    item.slug = "checkout-api";
    item.name = "Checkout API";
    item.description = "Checks /health every minute";
    item.labels = [labelA, labelB];
    item.projectId = new ObjectID("44444444-4444-4444-8444-444444444444");

    const cloned: FormValues<Monitor> = buildDuplicateInitialValues({
      model,
      item,
      formFields: [
        {
          field: { name: true },
          title: "Name",
          fieldType: FormFieldSchemaType.Text,
        },
        {
          field: { description: true },
          title: "Description",
          fieldType: FormFieldSchemaType.LongText,
        },
        {
          field: { labels: true },
          title: "Labels",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
        },
      ],
    });

    expect(cloned).toEqual({
      name: `Checkout API${DUPLICATE_NAME_SUFFIX}`,
      description: "Checks /health every minute",
      labels: [
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
      ],
    });
    expect((cloned as Record<string, unknown>)["_id"]).toBeUndefined();
    expect((cloned as Record<string, unknown>)["slug"]).toBeUndefined();
  });

  test("does not double-append (Copy) if name already ends with (Copy)", () => {
    const model: Monitor = new Monitor();
    const item: Monitor = new Monitor();
    item.name = "Checkout API (Copy)";

    const cloned: FormValues<Monitor> = buildDuplicateInitialValues({
      model,
      item,
    });

    expect(cloned.name).toBe("Checkout API (Copy)");
  });

  test("getDuplicateSelect builds select from creatable form fields and selects _id on entity relations", () => {
    const model: Monitor = new Monitor();

    const select: Select<Monitor> = getDuplicateSelect({
      model,
      formFields: [
        {
          field: { name: true },
          title: "Name",
          fieldType: FormFieldSchemaType.Text,
        },
        {
          field: { description: true },
          title: "Description",
          fieldType: FormFieldSchemaType.LongText,
        },
        {
          field: { labels: true },
          title: "Labels",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
        },
        {
          field: { slug: true },
          title: "Slug",
          fieldType: FormFieldSchemaType.Text,
          doNotShowWhenCreating: true,
        },
      ],
    });

    expect(select).toEqual({
      name: true,
      description: true,
      labels: { _id: true },
    });
  });

  test("getDuplicateSelect returns explicitSelect verbatim when provided", () => {
    const model: Monitor = new Monitor();
    const explicitSelect: Select<Monitor> = { name: true, description: true };

    expect(
      getDuplicateSelect({
        model,
        explicitSelect,
      }),
    ).toBe(explicitSelect);
  });
});
