import Form from "../../../Models/DatabaseModels/Form";
import IncidentCustomField from "../../../Models/DatabaseModels/IncidentCustomField";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import FormService from "../../../Server/Services/FormService";
import IncidentCustomFieldService from "../../../Server/Services/IncidentCustomFieldService";
import IncidentSeverityService from "../../../Server/Services/IncidentSeverityService";
import MonitorService from "../../../Server/Services/MonitorService";
import ScheduledMaintenanceCustomFieldService from "../../../Server/Services/ScheduledMaintenanceCustomFieldService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { OnCreate, OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import ProjectScopedReferenceValidator from "../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import CustomFieldType from "../../../Types/CustomField/CustomFieldType";
import BadDataException from "../../../Types/Exception/BadDataException";
import {
  FormField,
  FormFieldSource,
  getDefaultFormFields,
} from "../../../Types/Form/FormField";
import FormTargetType from "../../../Types/Form/FormTargetType";
import { FORM_MAX_TEMPLATES } from "../../../Types/Form/FormTemplate";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { stubRowsCallerMayWriteLikeFindBy } from "../TestingUtils/RowsCallerMayWrite";

/*
 * What FormService lets into a form's templates (Form.templates), whoever
 * writes them - the dashboard's Templates page, the API, Terraform:
 *
 *   - their shape: ids, names unique within the form, one default, answers
 *     keyed by question (validateFormTemplates);
 *   - every answer of every template, against the question it answers, as
 *     the form will ask it once the write is applied - an option it offers,
 *     a record of the form's own project it offers, text that fits, hidden
 *     questions too (validateFormTemplateAnswers);
 *   - and only when templates are written: a change to the questions alone
 *     never re-judges the templates, whose stale answers are simply not
 *     offered.
 *
 * The database is stubbed; the checks run for real.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "5d7f3c0a-4c55-4d3e-9a3e-2d4a7d1c9f01",
);
const FORM_ID: string = "a1b2c3d4-0000-4000-8000-0000000000f1";
const SEVERITY_ID: string = "b0000000-0000-4000-8000-0000000000f1";
const MONITOR_ID: string = "c1000000-0000-4000-8000-0000000000f1";
const FOREIGN_MONITOR_ID: string = "c1000000-0000-4000-8000-0000000000f9";
const TYPE_FIELD_ID: string = "d0000000-0000-4000-8000-0000000000f1";
const IMPACT_FIELD_ID: string = "d0000000-0000-4000-8000-0000000000f2";

const ADMIN_PROPS: DatabaseCommonInteractionProps = {
  userId: new ObjectID("5d7f3c0a-4c55-4d3e-9a3e-2d4a7d1c9f03"),
  tenantId: PROJECT_ID,
  ...ON_HIGHEST_PLAN,
  userTenantAccessPermission: {
    [PROJECT_ID.toString()]: {
      projectId: PROJECT_ID,
      permissions: [
        {
          permission: Permission.ProjectAdmin,
          labelIds: [],
          isBlockPermission: false,
          _type: "UserPermission",
        },
      ],
      _type: "UserTenantAccessPermission",
    },
  },
} as DatabaseCommonInteractionProps;

type OnBeforeCreate = (createBy: CreateBy<Form>) => Promise<OnCreate<Form>>;
type OnBeforeUpdate = (updateBy: UpdateBy<Form>) => Promise<OnUpdate<Form>>;
type MockedFn = ReturnType<typeof jest.fn>;

// A department's incident form: the description is hidden, set by templates.
const FIELDS: Array<FormField> = [
  {
    id: "title",
    source: FormFieldSource.TargetField,
    targetField: "title",
    label: "Title",
    isRequired: true,
  },
  {
    id: "description",
    source: FormFieldSource.TargetField,
    targetField: "description",
    label: "Description",
    isRequired: false,
    isHidden: true,
  },
  {
    id: "severity",
    source: FormFieldSource.TargetField,
    targetField: "incidentSeverityId",
    label: "Severity",
    isRequired: false,
  },
  {
    id: "monitors",
    source: FormFieldSource.TargetField,
    targetField: "monitors",
    label: "Affected Monitors",
    isRequired: false,
    allowedOptionIds: [MONITOR_ID],
  },
  {
    id: "type",
    source: FormFieldSource.TargetCustomField,
    customFieldId: TYPE_FIELD_ID,
    label: "Notification Type",
    isRequired: false,
    isHidden: true,
  },
  {
    id: "impact",
    source: FormFieldSource.TargetCustomField,
    customFieldId: IMPACT_FIELD_ID,
    label: "Users Affected",
    isRequired: false,
  },
  {
    id: "office",
    source: FormFieldSource.Question,
    type: CustomFieldType.Dropdown,
    dropdownOptions: "Berlin\nLondon",
    label: "Office",
    isRequired: false,
  },
];

const OUTAGE: JSONObject = {
  id: "outage",
  name: "Application Outage",
  answers: {
    title: "The application is down",
    description: "We are aware of an outage.",
    severity: SEVERITY_ID,
    monitors: [MONITOR_ID],
    type: "Outage",
    impact: 1200,
    office: "Berlin",
  },
};

const RESTORED: JSONObject = {
  id: "restored",
  name: "Service Restored",
  isDefault: true,
  answers: { title: "Service restored", type: "Restored" },
};

let storedForms: Array<Form>;
let customFieldFindBy: MockedFn;
let monitorFindBy: MockedFn;
let buildPublicFormFor: MockedFn;

function create(
  data: Form,
  props: DatabaseCommonInteractionProps = ADMIN_PROPS,
): Promise<OnCreate<Form>> {
  return (
    FormService as unknown as { onBeforeCreate: OnBeforeCreate }
  ).onBeforeCreate({ data, props });
}

function update(
  data: JSONObject,
  props: DatabaseCommonInteractionProps = ADMIN_PROPS,
): Promise<OnUpdate<Form>> {
  return (
    FormService as unknown as { onBeforeUpdate: OnBeforeUpdate }
  ).onBeforeUpdate({
    query: { _id: FORM_ID },
    data: data as never,
    props,
  } as never);
}

function newForm(data: Partial<Form> = {}): Form {
  const form: Form = new Form();
  form.projectId = PROJECT_ID;
  form.name = "Department A";
  form.fields = FIELDS as unknown as JSONArray;
  Object.assign(form, data);
  return form;
}

function storedForm(data: Partial<Form> = {}): Form {
  const form: Form = newForm(data);
  form._id = FORM_ID;
  form.targetType = data.targetType || FormTargetType.Incident;
  return form;
}

async function refusal(promise: Promise<unknown>): Promise<Error | undefined> {
  try {
    await promise;
  } catch (err) {
    return err as Error;
  }

  return undefined;
}

beforeEach(() => {
  storedForms = [storedForm()];

  jest
    .spyOn(ProjectScopedReferenceValidator, "validateReferencesBelongToProject")
    .mockResolvedValue(undefined as never);

  jest.spyOn(FormService, "findBy").mockImplementation((async (): Promise<
    Array<Form>
  > => {
    return storedForms;
  }) as never);
  // The forms a teammate's update may write: the stored ones.
  stubRowsCallerMayWriteLikeFindBy(
    FormService,
    jest.spyOn(FormService, "findBy"),
  );

  buildPublicFormFor = jest.spyOn(
    FormService,
    "buildPublicFormFor",
  ) as unknown as MockedFn;

  customFieldFindBy = jest
    .spyOn(IncidentCustomFieldService, "findBy")
    .mockResolvedValue([
      Object.assign(new IncidentCustomField(), {
        _id: TYPE_FIELD_ID,
        name: "Notification Type",
        customFieldType: CustomFieldType.Dropdown,
        dropdownOptions: "Outage\nDegradation\nRestored",
      }),
      Object.assign(new IncidentCustomField(), {
        _id: IMPACT_FIELD_ID,
        name: "Users Affected",
        customFieldType: CustomFieldType.Number,
      }),
    ] as never) as unknown as MockedFn;

  jest.spyOn(IncidentSeverityService, "findBy").mockResolvedValue([
    Object.assign(new IncidentSeverity(), {
      _id: SEVERITY_ID,
      name: "Critical",
    }),
  ] as never);

  monitorFindBy = jest
    .spyOn(MonitorService, "findBy")
    .mockImplementation((async (findBy: {
      query: { _id?: unknown; projectId?: unknown };
    }): Promise<Array<Monitor>> => {
      // Only the form's own project has this monitor.
      return String(findBy.query.projectId) === PROJECT_ID.toString() &&
        JSON.stringify(findBy.query._id).includes(MONITOR_ID)
        ? [Object.assign(new Monitor(), { _id: MONITOR_ID, name: "API" })]
        : [];
    }) as never) as unknown as MockedFn;

  jest
    .spyOn(ScheduledMaintenanceCustomFieldService, "findBy")
    .mockResolvedValue([] as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("creating a form with templates", () => {
  test("accepts templates whose every answer suits its question, and stores them exactly as sent", async () => {
    const templates: JSONArray = [OUTAGE, RESTORED] as unknown as JSONArray;

    const created: Form = (await create(newForm({ templates }))).createBy.data;

    expect(created.templates).toBe(templates);
    expect(created.templates).toEqual([OUTAGE, RESTORED]);
  });

  test("a form created without templates is not built just to check none", async () => {
    await create(newForm());
    await create(newForm({ templates: [] as unknown as JSONArray }));

    expect(buildPublicFormFor).not.toHaveBeenCalled();
  });

  test("refuses templates of the wrong shape before anything is read", async () => {
    const error: Error | undefined = await refusal(
      create(
        newForm({
          templates: [
            OUTAGE,
            { ...RESTORED, name: "application outage" },
          ] as unknown as JSONArray,
        }),
      ),
    );

    expect(error).toBeInstanceOf(BadDataException);
    expect(error?.message).toBe(
      'Template 2 ("application outage") has the same name as another template.',
    );
    expect(buildPublicFormFor).not.toHaveBeenCalled();
  });

  test("refuses more than one default", async () => {
    const error: Error | undefined = await refusal(
      create(
        newForm({
          templates: [
            { ...OUTAGE, isDefault: true },
            RESTORED,
          ] as unknown as JSONArray,
        }),
      ),
    );

    expect(error?.message).toBe("Only one template can be the default.");
  });

  test("refuses more templates than a form may have", async () => {
    const error: Error | undefined = await refusal(
      create(
        newForm({
          templates: Array.from(
            { length: FORM_MAX_TEMPLATES + 1 },
            (_value: unknown, index: number): JSONObject => {
              return { id: `t${index}`, name: `T${index}`, answers: {} };
            },
          ) as unknown as JSONArray,
        }),
      ),
    );

    expect(error?.message).toBe(
      `A form cannot have more than ${FORM_MAX_TEMPLATES} templates.`,
    );
  });

  test.each([
    [
      "an answer to a question the form does not ask",
      { removed: "x" },
      'Template 1 ("Application Outage") answers a question the form does not ask (removed).',
    ],
    [
      "an option the question does not offer",
      { office: "Paris" },
      'Template 1 ("Application Outage"): Office must be one of the options the form lists.',
    ],
    [
      "a hidden custom field's option it does not have",
      { type: "Panic" },
      'Template 1 ("Application Outage"): Notification Type must be one of the options the form lists.',
    ],
    [
      "a severity the project does not have",
      { severity: "b0000000-0000-4000-8000-0000000000ff" },
      'Template 1 ("Application Outage"): Severity must be one of the options the form lists.',
    ],
  ])(
    "refuses %s",
    async (_label: string, answers: JSONObject, message: string) => {
      const error: Error | undefined = await refusal(
        create(
          newForm({
            templates: [
              { id: "outage", name: "Application Outage", answers },
            ] as unknown as JSONArray,
          }),
        ),
      );

      expect(error).toBeInstanceOf(BadDataException);
      expect(error?.message).toBe(message);
    },
  );

  test("refuses a number custom field answered with text", async () => {
    const error: Error | undefined = await refusal(
      create(
        newForm({
          templates: [
            { id: "a", name: "A", answers: { impact: "many" } },
          ] as unknown as JSONArray,
        }),
      ),
    );

    expect(error).toBeInstanceOf(BadDataException);
    expect(error?.message).toContain('Template 1 ("A"):');
  });

  test("refuses a monitor of another project: a template can only name the form's own", async () => {
    const error: Error | undefined = await refusal(
      create(
        newForm({
          templates: [
            {
              id: "a",
              name: "A",
              answers: { monitors: [FOREIGN_MONITOR_ID] },
            },
          ] as unknown as JSONArray,
        }),
      ),
    );

    expect(error?.message).toBe(
      'Template 1 ("A"): Affected Monitors must be chosen from the options the form lists.',
    );

    // Every monitor read was a read of the form's own project.
    for (const call of monitorFindBy.mock.calls) {
      expect(
        String((call[0] as { query: { projectId: unknown } }).query.projectId),
      ).toBe(PROJECT_ID.toString());
    }
  });

  test("checks the templates against the questions being created with them", async () => {
    const error: Error | undefined = await refusal(
      create(
        newForm({
          fields: getDefaultFormFields(
            FormTargetType.Incident,
          ) as unknown as JSONArray,
          templates: [OUTAGE] as unknown as JSONArray,
        }),
      ),
    );

    // The default questions have other ids: OUTAGE answers none of them.
    expect(error).toBeInstanceOf(BadDataException);
    expect(error?.message).toContain(
      "answers a question the form does not ask",
    );
  });

  test("checks the project of the request, whatever the body says", async () => {
    await create(
      newForm({
        projectId: new ObjectID("5d7f3c0a-4c55-4d3e-9a3e-2d4a7d1c9f99"),
        templates: [OUTAGE] as unknown as JSONArray,
      }),
    );

    const built: Form = buildPublicFormFor.mock.calls[0]![0] as Form;

    expect(built.projectId?.toString()).toBe(PROJECT_ID.toString());
  });
});

describe("changing a form's templates", () => {
  test("accepts templates that suit the questions the form has", async () => {
    await expect(
      update({ templates: [OUTAGE, RESTORED] as unknown as JSONArray }),
    ).resolves.toBeDefined();
  });

  test("refuses one that does not, naming the template and the answer", async () => {
    const error: Error | undefined = await refusal(
      update({
        templates: [
          OUTAGE,
          { id: "b", name: "Maintenance", answers: { office: "Paris" } },
        ] as unknown as JSONArray,
      }),
    );

    expect(error?.message).toBe(
      'Template 2 ("Maintenance"): Office must be one of the options the form lists.',
    );
  });

  test("refuses templates of the wrong shape", async () => {
    const error: Error | undefined = await refusal(
      update({ templates: "outage" as unknown as JSONArray }),
    );

    expect(error?.message).toBe("Templates must be a list.");
  });

  test("clearing the templates is always allowed", async () => {
    await expect(
      update({ templates: null as unknown as JSONArray }),
    ).resolves.toBeDefined();
    await expect(update({ templates: [] })).resolves.toBeDefined();
    expect(buildPublicFormFor).not.toHaveBeenCalled();
  });

  test("checks them against the questions the same write sets", async () => {
    const fields: Array<FormField> = FIELDS.filter(
      (field: FormField): boolean => {
        return field.id !== "office";
      },
    );

    const error: Error | undefined = await refusal(
      update({
        fields: fields as unknown as JSONArray,
        templates: [OUTAGE] as unknown as JSONArray,
      }),
    );

    expect(error?.message).toBe(
      'Template 1 ("Application Outage") answers a question the form does not ask (office).',
    );
  });

  test("a change to the questions alone never re-judges the templates", async () => {
    storedForms = [
      storedForm({
        templates: [
          { id: "old", name: "Old", answers: { office: "Paris", gone: "x" } },
        ] as unknown as JSONArray,
      }),
    ];

    await expect(
      update({
        fields: FIELDS.filter((field: FormField): boolean => {
          return field.id !== "office";
        }) as unknown as JSONArray,
      }),
    ).resolves.toBeDefined();

    expect(buildPublicFormFor).not.toHaveBeenCalled();
  });

  test("an update that touches none of the questions, settings or templates reads nothing", async () => {
    await update({ name: "Department B" });

    expect(FormService.findBy).not.toHaveBeenCalled();
    expect(customFieldFindBy).not.toHaveBeenCalled();
  });

  test("checks them against the target the form will have", async () => {
    storedForms = [
      storedForm({
        targetType: FormTargetType.ScheduledMaintenance,
        fields: getDefaultFormFields(
          FormTargetType.ScheduledMaintenance,
        ) as unknown as JSONArray,
      }),
    ];

    const fields: Array<FormField> = storedForms[0]!
      .fields as unknown as Array<FormField>;
    const title: FormField = fields.find((field: FormField): boolean => {
      return field.targetField === "title";
    })!;

    // A maintenance title is at most 100 characters.
    const error: Error | undefined = await refusal(
      update({
        templates: [
          { id: "a", name: "A", answers: { [title.id]: "x".repeat(101) } },
        ] as unknown as JSONArray,
      }),
    );

    expect(error?.message).toBe(
      `Template 1 ("A"): ${title.label} cannot be more than 100 characters.`,
    );
  });
});

/*
 * #10692: a template's Affected Monitors answer that held a monitor deleted
 * since. The monitor is gone from what the question offers, so judging the
 * changed answer whole refused it - an admin could not add a monitor to the
 * template without first taking out the one nobody could see. What the
 * template held is not judged again; what the write adds still is.
 */
describe("a template's monitors, one of them deleted since (#10692)", () => {
  const WEBSITE_MONITOR_ID: string = "c1000000-0000-4000-8000-0000000000f2";
  const DELETED_MONITOR_ID: string = "c1000000-0000-4000-8000-0000000000fd";

  const MONITORS_FIELDS: Array<FormField> = FIELDS.map(
    (field: FormField): FormField => {
      return field.id === "monitors"
        ? {
            ...field,
            allowedOptionIds: [
              MONITOR_ID,
              WEBSITE_MONITOR_ID,
              DELETED_MONITOR_ID,
            ],
          }
        : field;
    },
  );

  const KIOSKS: JSONObject = {
    id: "kiosks",
    name: "Kiosks down",
    answers: { monitors: [MONITOR_ID, DELETED_MONITOR_ID] },
  };

  beforeEach(() => {
    // The project as it is now: the deleted monitor is no longer there.
    monitorFindBy.mockImplementation((async (findBy: {
      query: { _id?: unknown; projectId?: unknown };
    }): Promise<Array<Monitor>> => {
      const asked: string = JSON.stringify(findBy.query._id);

      if (String(findBy.query.projectId) !== PROJECT_ID.toString()) {
        return [];
      }

      return [
        { id: MONITOR_ID, name: "API" },
        { id: WEBSITE_MONITOR_ID, name: "Website" },
      ]
        .filter((monitor: { id: string }): boolean => {
          return asked.includes(monitor.id);
        })
        .map((monitor: { id: string; name: string }): Monitor => {
          return Object.assign(new Monitor(), {
            _id: monitor.id,
            name: monitor.name,
          });
        });
    }) as never);

    storedForms = [
      storedForm({
        fields: MONITORS_FIELDS as unknown as JSONArray,
        templates: [KIOSKS] as unknown as JSONArray,
      }),
    ];
  });

  test("adding a monitor beside the one held and deleted since is taken", async () => {
    await expect(
      update({
        templates: [
          {
            ...KIOSKS,
            answers: {
              monitors: [MONITOR_ID, DELETED_MONITOR_ID, WEBSITE_MONITOR_ID],
            },
          },
        ] as unknown as JSONArray,
      }),
    ).resolves.toBeDefined();
  });

  test("the monitor deleted since is still refused where the template did not hold it", async () => {
    const error: Error | undefined = await refusal(
      update({
        templates: [
          KIOSKS,
          {
            id: "copy",
            name: "Copy",
            answers: { monitors: [WEBSITE_MONITOR_ID, DELETED_MONITOR_ID] },
          },
        ] as unknown as JSONArray,
      }),
    );

    expect(error?.message).toBe(
      'Template 2 ("Copy"): Affected Monitors must be chosen from the options the form lists.',
    );
  });

  test("a monitor of another project added beside the held one is refused", async () => {
    const error: Error | undefined = await refusal(
      update({
        templates: [
          {
            ...KIOSKS,
            answers: { monitors: [DELETED_MONITOR_ID, FOREIGN_MONITOR_ID] },
          },
        ] as unknown as JSONArray,
      }),
    );

    expect(error?.message).toBe(
      'Template 1 ("Kiosks down"): Affected Monitors must be chosen from the options the form lists.',
    );
  });
});

/*
 * How a template asks each question (fieldSettings, issue #4563), as
 * FormService lets it be written: a setting is Required, Optional or Hidden,
 * for a question the form asks - hidden ones too - and never one that makes
 * a question the target cannot be created without optional or hidden. On an
 * update, what a template already held is not judged again: every change on
 * the Templates page saves the whole list, and a question removed since
 * must not keep an admin from saving another template.
 */
describe("templates that ask the questions their own way", () => {
  const PLANNED: JSONObject = {
    id: "planned",
    name: "Planned Maintenance",
    answers: { title: "Planned maintenance" },
    // The description is hidden on the form: this template asks it.
    fieldSettings: {
      description: "Required",
      office: "Optional",
      impact: "Hidden",
      type: "Hidden",
    },
  };

  // What a question removed since left behind in a template.
  const STALE: JSONObject = {
    id: "stale",
    name: "Stale",
    answers: { removed: "x", office: "Paris" },
    fieldSettings: { removed: "Hidden" },
  };

  function findByReads(): Array<{ select: Record<string, unknown> }> {
    return (
      FormService.findBy as unknown as {
        mock: { calls: Array<Array<{ select: Record<string, unknown> }>> };
      }
    ).mock.calls.map(
      (
        call: Array<{ select: Record<string, unknown> }>,
      ): { select: Record<string, unknown> } => {
        return call[0]!;
      },
    );
  }

  test("accepts a setting for any of the form's questions, hidden ones too, and stores it exactly as sent", async () => {
    const templates: JSONArray = [OUTAGE, PLANNED] as unknown as JSONArray;

    const created: Form = (await create(newForm({ templates }))).createBy.data;

    expect(created.templates).toBe(templates);
    expect(created.templates).toEqual([OUTAGE, PLANNED]);
  });

  test("refuses a setting that is not one before anything is read", async () => {
    const error: Error | undefined = await refusal(
      create(
        newForm({
          templates: [
            { ...PLANNED, fieldSettings: { office: "Mandatory" } },
          ] as unknown as JSONArray,
        }),
      ),
    );

    expect(error).toBeInstanceOf(BadDataException);
    expect(error?.message).toBe(
      'Template 1 ("Planned Maintenance"): each field setting must be Required, Optional or Hidden.',
    );
    expect(buildPublicFormFor).not.toHaveBeenCalled();
  });

  test("refuses a setting for a question the form does not ask, naming the template and the question", async () => {
    const error: Error | undefined = await refusal(
      create(
        newForm({
          templates: [
            OUTAGE,
            { ...PLANNED, fieldSettings: { window: "Required" } },
          ] as unknown as JSONArray,
        }),
      ),
    );

    expect(error).toBeInstanceOf(BadDataException);
    expect(error?.message).toBe(
      'Template 2 ("Planned Maintenance") has a setting for a question the form does not ask (window).',
    );
  });

  test("a maintenance form: no template can hide when the work starts, or make it optional", async () => {
    const fields: Array<FormField> = getDefaultFormFields(
      FormTargetType.ScheduledMaintenance,
    );
    const starts: FormField = fields.find((field: FormField): boolean => {
      return field.targetField === "startsAt";
    })!;
    const ends: FormField = fields.find((field: FormField): boolean => {
      return field.targetField === "endsAt";
    })!;

    const error: Error | undefined = await refusal(
      create(
        newForm({
          targetType: FormTargetType.ScheduledMaintenance,
          fields: fields as unknown as JSONArray,
          templates: [
            {
              id: "night",
              name: "Night Work",
              answers: {},
              fieldSettings: {
                [starts.id]: "Hidden",
                [ends.id]: "Optional",
              },
            },
          ] as unknown as JSONArray,
        }),
      ),
    );

    expect(error).toBeInstanceOf(BadDataException);
    expect(error?.message).toBe(
      'Template 1 ("Night Work"): Starts At cannot be hidden: a maintenance event cannot be created without it. Template 1 ("Night Work"): Ends At cannot be optional: a maintenance event cannot be created without it.',
    );

    // Required is what they always are.
    await expect(
      create(
        newForm({
          targetType: FormTargetType.ScheduledMaintenance,
          fields: fields as unknown as JSONArray,
          templates: [
            {
              id: "night",
              name: "Night Work",
              answers: {},
              fieldSettings: { [starts.id]: "Required" },
            },
          ] as unknown as JSONArray,
        }),
      ),
    ).resolves.toBeDefined();
  });

  test("an update reads the templates the form holds - and only when it writes templates", async () => {
    await update({ templates: [OUTAGE] as unknown as JSONArray });

    expect(findByReads()[0]!.select["templates"]).toBe(true);

    jest.clearAllMocks();

    await update({ fields: FIELDS as unknown as JSONArray });

    expect(findByReads()[0]!.select).not.toHaveProperty("templates");
  });

  test("a template that went stale since it was saved keeps nobody from saving another", async () => {
    storedForms = [storedForm({ templates: [STALE] as unknown as JSONArray })];

    await expect(
      update({ templates: [STALE, PLANNED] as unknown as JSONArray }),
    ).resolves.toBeDefined();

    // Moving it, deleting another: the same list, saved again.
    await expect(
      update({ templates: [PLANNED, STALE] as unknown as JSONArray }),
    ).resolves.toBeDefined();
  });

  test("what went stale is refused in a template that did not hold it", async () => {
    storedForms = [storedForm({ templates: [STALE] as unknown as JSONArray })];

    const error: Error | undefined = await refusal(
      update({
        templates: [
          STALE,
          { ...STALE, id: "copy", name: "Copy" },
        ] as unknown as JSONArray,
      }),
    );

    expect(error?.message).toBe(
      'Template 2 ("Copy") answers a question the form does not ask (removed). Template 2 ("Copy"): Office must be one of the options the form lists. Template 2 ("Copy") has a setting for a question the form does not ask (removed).',
    );
  });

  test("a held answer or setting that changes is judged whole", async () => {
    storedForms = [storedForm({ templates: [STALE] as unknown as JSONArray })];

    const error: Error | undefined = await refusal(
      update({
        templates: [
          { ...STALE, fieldSettings: { removed: "Required" } },
        ] as unknown as JSONArray,
      }),
    );

    expect(error?.message).toBe(
      'Template 1 ("Stale") has a setting for a question the form does not ask (removed).',
    );
  });

  test("a create holds nothing: a copy of a form judges every template whole", async () => {
    const error: Error | undefined = await refusal(
      create(newForm({ templates: [STALE] as unknown as JSONArray })),
    );

    expect(error).toBeInstanceOf(BadDataException);
    expect(error?.message).toContain(
      "answers a question the form does not ask (removed)",
    );
  });
});
