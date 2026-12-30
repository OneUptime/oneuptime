/*
 * WHICH LISTS SAY WHO CREATED THEIR RECORDS (#22020), and what they are
 * given to say it: the rules, without a table around them. How a table reads
 * and draws them is BaseModelTableRecordCreator.test.tsx's.
 */
import Log from "../../../../Models/AnalyticsModels/Log";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import KubernetesResource from "../../../../Models/DatabaseModels/KubernetesResource";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import User from "../../../../Models/DatabaseModels/User";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import RecordActorType from "../../../../Types/Database/RecordActor";
import Email from "../../../../Types/Email";
import Name from "../../../../Types/Name";
import ObjectID from "../../../../Types/ObjectID";
import FilterOperator from "../../../../UI/Components/Filters/Types/FilterOperator";
import Filter from "../../../../UI/Components/ModelFilter/Filter";
import ModelTableColumn from "../../../../UI/Components/ModelTable/Column";
import Columns from "../../../../UI/Components/ModelTable/Columns";
import { CREATED_BY_KIND_OPTIONS } from "../../../../UI/Components/ModelTable/CreatedByFilter";
import {
  getCreatedByFilter,
  getRecordCreatorColumns,
  isCreatorKept,
  readRecordCreator,
  withCreatorKindSort,
} from "../../../../UI/Components/ModelTable/RecordCreatorColumns";
import FieldType from "../../../../UI/Components/Types/FieldType";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import {
  getGlobalTranslator,
  Translator,
} from "../../../../UI/Utils/TranslateTemplate";
import { describe, expect, test } from "@jest/globals";

const ADA: string = "11111111-1111-4111-8111-111111111111";
const TERRAFORM: string = "44444444-4444-4444-8444-444444444444";

const NAME: ModelTableColumn<Monitor> = {
  field: { name: true },
  title: "Name",
  type: FieldType.Text,
};

const columnsOf: (
  data?: Partial<Parameters<typeof getRecordCreatorColumns<Monitor>>[0]>,
) => Columns<Monitor> = (
  data?: Partial<Parameters<typeof getRecordCreatorColumns<Monitor>>[0]>,
): Columns<Monitor> => {
  return getRecordCreatorColumns<Monitor>({
    model: new Monitor(),
    columns: [NAME],
    isMasterAdmin: false,
    getActorName: (): undefined => {
      return undefined;
    },
    getTranslator: getGlobalTranslator,
    ...data,
  });
};

const titlesOf: (columns: Columns<Monitor>) => Array<string> = (
  columns: Columns<Monitor>,
): Array<string> => {
  return columns.map((column: ModelTableColumn<Monitor>): string => {
    return column.title;
  });
};

const monitorBy: (creator: {
  type: RecordActorType | null;
  person?: User | undefined;
  actorId?: string | undefined;
}) => Monitor = (creator: {
  type: RecordActorType | null;
  person?: User | undefined;
  actorId?: string | undefined;
}): Monitor => {
  const monitor: Monitor = new Monitor();
  monitor.createdAt = new Date("2026-09-30T13:25:13.000Z");

  Object.assign(monitor, {
    createdByActorType: creator.type,
    createdByUser: creator.person,
    createdByActorId: creator.actorId
      ? new ObjectID(creator.actorId)
      : undefined,
  });

  return monitor;
};

const ada: () => User = (): User => {
  const user: User = new User();
  user._id = ADA;
  user.name = new Name("Ada Lovelace");
  user.email = new Email("ada@example.com");
  return user;
};

describe("whether a list's records say who created them", () => {
  test("yes, where they keep the person and somebody may create one", () => {
    expect(isCreatorKept(new Monitor(), false)).toBe(true);
  });

  test("not where nobody may create one: OneUptime found or wrote them all", () => {
    expect(new KubernetesResource().getCreatePermissions() || []).toHaveLength(
      0,
    );
    expect(isCreatorKept(new KubernetesResource(), false)).toBe(false);
  });

  test("a server admin may create what no member may, and is told", () => {
    expect(isCreatorKept(new KubernetesResource(), true)).toBe(true);
  });

  test("not where the table keeps no person, nor for telemetry", () => {
    expect(isCreatorKept(new GlobalConfig() as BaseModel, true)).toBe(false);
    expect(isCreatorKept(new Log(), true)).toBe(false);
  });
});

describe("the columns a list is given", () => {
  test("Created By and Created: off, and read only while they are shown", () => {
    const columns: Columns<Monitor> = columnsOf();

    expect(titlesOf(columns)).toEqual(["Created By", "Created"]);

    for (const column of columns) {
      expect(column.isHiddenByDefault).toBe(true);
      expect(column.isReadOnDemand).toBe(true);
    }
  });

  test("both make room before the list's own columns look any different: they fold under the name, and before a name in the header is broken for them", () => {
    for (const column of columnsOf()) {
      expect(column.hideBelowLargeScreen).toBe(true);
      expect(column.foldInto).toBeTruthy();
      expect(column.foldsBeforeNamesBreak).toBe(true);
    }
  });

  test("a list with its own column for either keeps that one alone", () => {
    expect(
      titlesOf(
        columnsOf({
          columns: [
            NAME,
            {
              field: { createdAt: true },
              title: "Declared At",
              type: FieldType.DateTime,
            },
          ],
        }),
      ),
    ).toEqual(["Created By"]);

    for (const field of [
      { createdByUser: { name: true } },
      { createdByUserId: true },
    ]) {
      expect(
        titlesOf(
          columnsOf({
            columns: [
              NAME,
              { field: field, title: "Added By", type: FieldType.Element },
            ],
          }),
        ),
      ).toEqual(["Created"]);
    }
  });

  test("a list that reads the creator for a cell of its own says it there already", () => {
    expect(
      titlesOf(
        columnsOf({ selectMoreFields: { createdByUser: { name: true } } }),
      ),
    ).toEqual(["Created"]);
    expect(titlesOf(columnsOf({ selectMoreFields: { name: true } }))).toEqual([
      "Created By",
      "Created",
    ]);
  });

  test("none for a list without columns, which would show them alone", () => {
    expect(columnsOf({ columns: [] })).toEqual([]);
  });

  test("none for a list of telemetry", () => {
    expect(
      getRecordCreatorColumns<Log>({
        model: new Log(),
        columns: [
          { field: { body: true }, title: "Log", type: FieldType.Text },
        ],
        isMasterAdmin: true,
        getActorName: (): undefined => {
          return undefined;
        },
        getTranslator: getGlobalTranslator,
      }),
    ).toEqual([]);
  });

  test("a list of what nobody creates says when, and not who", () => {
    expect(
      getRecordCreatorColumns<KubernetesResource>({
        model: new KubernetesResource(),
        columns: [
          { field: { name: true }, title: "Name", type: FieldType.Text },
        ],
        isMasterAdmin: false,
        getActorName: (): undefined => {
          return undefined;
        },
        getTranslator: getGlobalTranslator,
      }).map((column: ModelTableColumn<KubernetesResource>): string => {
        return column.title;
      }),
    ).toEqual(["Created"]);
  });

  test("an export says it in the cell's words, and leaves out what nobody recorded", () => {
    const createdBy: ModelTableColumn<Monitor> = columnsOf({
      getActorName: (actorId: string): string | undefined => {
        return actorId === TERRAFORM ? "Terraform" : undefined;
      },
    })[0]!;

    const said: Array<string | null | undefined> = [
      monitorBy({ type: RecordActorType.User, person: ada() }),
      monitorBy({ type: RecordActorType.McpClient, person: ada() }),
      monitorBy({ type: RecordActorType.ApiKey, actorId: TERRAFORM }),
      monitorBy({ type: RecordActorType.System }),
      monitorBy({ type: null }),
    ].map((monitor: Monitor): string | null | undefined => {
      return createdBy.getExportValue?.(monitor) as string | null | undefined;
    });

    expect(said).toEqual([
      "Ada Lovelace",
      "Ada Lovelace via an MCP client",
      "Terraform (API key)",
      "OneUptime",
      "",
    ]);
  });

  test("the export's words are the reader's own language's", () => {
    const translator: Translator = {
      language: "de",
      translateText: (text: string | undefined): string | undefined => {
        return text === "OneUptime" ? "OneUptime (de)" : text;
      },
      translateTemplate: (template: string): string => {
        return template;
      },
    } as unknown as Translator;

    const createdBy: ModelTableColumn<Monitor> = columnsOf({
      getTranslator: (): Translator => {
        return translator;
      },
    })[0]!;

    expect(
      createdBy.getExportValue?.(monitorBy({ type: RecordActorType.System })),
    ).toBe("OneUptime (de)");
  });
});

describe("who created a row", () => {
  test("a person, with their id and whether they have a picture", () => {
    const person: User = ada();

    expect(
      readRecordCreator(monitorBy({ type: RecordActorType.User, person })),
    ).toEqual({
      at: new Date("2026-09-30T13:25:13.000Z"),
      by: { type: RecordActorType.User, personName: "Ada Lovelace" },
      userId: ADA,
      hasProfilePicture: false,
    });

    person.profilePictureId = new ObjectID(TERRAFORM);
    expect(
      readRecordCreator(monitorBy({ type: RecordActorType.User, person }))
        .hasProfilePicture,
    ).toBe(true);
  });

  test("an API key by its name, once that is read, and without it until then", () => {
    const monitor: Monitor = monitorBy({
      type: RecordActorType.ApiKey,
      actorId: TERRAFORM,
    });

    expect(readRecordCreator(monitor).by).toEqual({
      type: RecordActorType.ApiKey,
      actorId: TERRAFORM,
      actorName: undefined,
    });
    expect(
      readRecordCreator(monitor, (): string => {
        return "Terraform";
      }).by?.actorName,
    ).toBe("Terraform");
  });

  test("a person on a record from before the kind was kept, and nobody on one from before either was", () => {
    expect(
      readRecordCreator(monitorBy({ type: null, person: ada() })).by,
    ).toEqual({ type: RecordActorType.User, personName: "Ada Lovelace" });
    expect(readRecordCreator(monitorBy({ type: null })).by).toBeNull();
  });
});

describe("the Created By filter a list is given", () => {
  const NAME_FILTER: Filter<Monitor> = {
    field: { name: true },
    title: "Name",
    type: FieldType.Text,
  };

  const filterOf: (
    data?: Partial<Parameters<typeof getCreatedByFilter<Monitor>>[0]>,
  ) => Filter<Monitor> | null = (
    data?: Partial<Parameters<typeof getCreatedByFilter<Monitor>>[0]>,
  ): Filter<Monitor> | null => {
    return getCreatedByFilter<Monitor>({
      model: new Monitor(),
      filters: [NAME_FILTER],
      isAboutACreator: false,
      hasProject: true,
      isMasterAdmin: false,
      peopleAPI: ModelAPI,
      ...data,
    });
  };

  test("asks who: people by name or email, beside what else creates records, and one or several", () => {
    const filter: Filter<Monitor> | null = filterOf();

    expect(filter).toMatchObject({
      title: "Created By",
      type: FieldType.Entity,
      field: { createdBy: true },
      filterEntityType: User,
      filterDropdownField: {
        label: "name",
        value: "_id",
        description: "email",
      },
      isMultiSelect: true,
      operators: [FilterOperator.Is, FilterOperator.IsNot],
    });
    expect(filter?.filterDropdownOptions).toEqual([...CREATED_BY_KIND_OPTIONS]);
  });

  test.each<
    [string, Partial<Parameters<typeof getCreatedByFilter<Monitor>>[0]>]
  >([
    ["a list with no Filter dialog to put it in", { filters: [] }],
    ["a list outside a project, which has no people", { hasProject: false }],
    ["a page about what someone created", { isAboutACreator: true }],
    [
      "a list with a filter of its own for it",
      {
        filters: [
          NAME_FILTER,
          {
            field: { createdByUserId: true },
            title: "Added By",
            type: FieldType.Entity,
          },
        ],
      },
    ],
  ])("is not offered on %s", (_name, data) => {
    expect(filterOf(data)).toBeNull();
  });

  test("is not offered on a list of what nobody creates", () => {
    expect(
      getCreatedByFilter<KubernetesResource>({
        model: new KubernetesResource(),
        filters: [
          { field: { name: true }, title: "Name", type: FieldType.Text },
        ],
        isAboutACreator: false,
        hasProject: true,
        isMasterAdmin: false,
        peopleAPI: ModelAPI,
      }),
    ).toBeNull();
  });
});

describe("a list sorted by who created its records", () => {
  test("asks for the people by name, then what is no person by kind", () => {
    const sort: Record<string, unknown> = withCreatorKindSort<
      Record<string, unknown>
    >({
      createdByUser: { name: SortOrder.Descending, _id: SortOrder.Descending },
    });

    // The server sorts by the keys in the order they are given.
    expect(Object.entries(sort)).toEqual([
      [
        "createdByUser",
        { name: SortOrder.Descending, _id: SortOrder.Descending },
      ],
      ["createdByActorType", SortOrder.Ascending],
    ]);
  });

  test("any other sort is as it was", () => {
    const sort: Record<string, unknown> = { name: SortOrder.Ascending };

    expect(withCreatorKindSort(sort)).toBe(sort);
    expect(withCreatorKindSort({})).toEqual({});
  });
});
