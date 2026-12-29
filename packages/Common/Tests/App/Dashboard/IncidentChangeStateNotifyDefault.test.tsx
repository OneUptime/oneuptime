import "@testing-library/jest-dom";
import { allowStateChanges } from "./StateChangePermission";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

const getListMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();
const modelFormModalMock: MockFunction = getJestMockFunction();
const fetchNoteTemplateVariablesMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the compiled
 * requires, so the mock consts above are still unassigned when the factory
 * runs. Dereferencing them lazily, at call time, is what makes this work.
 */
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      create: (...args: Array<unknown>) => {
        return createMock(...args);
      },
    },
  };
});

// The values a note template's placeholders are filled with.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentNoteTemplateVariables",
  () => {
    return {
      __esModule: true,
      fetchIncidentNoteTemplateVariables: (...args: Array<unknown>) => {
        return fetchNoteTemplateVariablesMock(...args);
      },
    };
  },
);

/*
 * The state-change modal is a full model form with its own API traffic. These
 * tests are about what the header hands it, so the stub records its props and
 * renders the title.
 */
jest.mock("../../../UI/Components/ModelFormModal/ModelFormModal", () => {
  return {
    __esModule: true,
    default: (props: {
      title: string;
      submitButtonText: string;
    }): ReactElement => {
      modelFormModalMock(props);
      return React.createElement(
        "div",
        { "data-testid": "state-change-modal" },
        `${props.title} / ${props.submitButtonText}`,
      );
    },
  };
});

import ChangeIncidentState from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/ChangeState";
import IncidentNoteTemplate from "../../../Models/DatabaseModels/IncidentNoteTemplate";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import Project from "../../../Models/DatabaseModels/Project";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import PublicNoteSubscriberNotificationDefault from "../../../Types/StatusPage/PublicNoteSubscriberNotificationDefault";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * An incident declared without notifying status page subscribers (the box
 * unticked, or a private incident) should not have a later state change be
 * what tells them. The header's state change form now starts with "Notify
 * Status Page Subscribers" off for such an incident. The flag is seeded
 * through initialValues as well as the field's defaultValue, because the
 * form drops a false defaultValue and an unsent flag falls back to the
 * database default of notifying. These tests drive the real header against
 * a fake API and pin both, for every way the form opens.
 */

const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";
const INCIDENT_ID: string = "11111111-1111-4111-8111-111111111111";
const CREATED_STATE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
const ACKNOWLEDGED_STATE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";
const INVESTIGATING_STATE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3";
const RESOLVED_STATE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa4";
const TEMPLATE_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1";
const TEMPLATE_NOTE: string = "We are looking into elevated checkout latency.";

const START: Date = new Date("2026-09-14T18:00:00.000Z");

const NOTIFY_FIELD_KEY: string = "shouldStatusPageSubscribersBeNotified";
const ORIGINAL_DESCRIPTION: string = "Notify subscribers of this state change.";

interface StateSpec {
  id: string;
  name: string;
  color: string;
  flag?: "isCreatedState" | "isAcknowledgedState" | "isResolvedState";
}

const STATE_SPECS: Array<StateSpec> = [
  {
    id: CREATED_STATE_ID,
    name: "Created",
    color: "#ef4444",
    flag: "isCreatedState",
  },
  {
    id: ACKNOWLEDGED_STATE_ID,
    name: "Acknowledged",
    color: "#f59e0b",
    flag: "isAcknowledgedState",
  },
  {
    id: INVESTIGATING_STATE_ID,
    name: "Investigating",
    color: "#6366f1",
  },
  {
    id: RESOLVED_STATE_ID,
    name: "Resolved",
    color: "#10b981",
    flag: "isResolvedState",
  },
];

interface StateChangeField {
  field: Record<string, boolean>;
  fieldType: FormFieldSchemaType;
  title: string;
  description?: string | undefined;
  defaultValue?: unknown;
  required?: boolean | undefined;
  overrideFieldKey?: string | undefined;
  dropdownOptions?: Array<{ value: string; label: string }> | undefined;
  showIf?: (() => boolean) | undefined;
  onChange?:
    | ((
        value: string,
        currentValues: Record<string, unknown>,
        setNewFormValues: (values: Record<string, unknown>) => void,
      ) => void)
    | undefined;
}

interface StateChangeModalProps {
  name: string;
  title: string;
  submitButtonText: string;
  modelType: unknown;
  initialValues?: Record<string, unknown> | undefined;
  onBeforeCreate: (model: IncidentStateTimeline) => Promise<unknown>;
  formProps: {
    fields: Array<StateChangeField>;
  };
}

interface ListResultShape {
  data: Array<unknown>;
  count: number;
  skip: number;
  limit: number;
}

const listResult: (data: Array<unknown>) => ListResultShape = (
  data: Array<unknown>,
): ListResultShape => {
  return { data: data, count: data.length, skip: 0, limit: 99 };
};

interface FakeApiOptions {
  withTemplate?: boolean | undefined;
  templateNote?: string | undefined;
}

const buildStates: () => Array<IncidentState> = (): Array<IncidentState> => {
  return STATE_SPECS.map((spec: StateSpec): IncidentState => {
    const state: IncidentState = new IncidentState();
    state.id = new ObjectID(spec.id);
    state.name = spec.name;
    state.color = new Color(spec.color);

    if (spec.flag) {
      state[spec.flag] = true;
    }

    return state;
  });
};

const respondWith: (options?: FakeApiOptions) => void = (
  options?: FakeApiOptions,
): void => {
  getListMock.mockImplementation((...args: Array<unknown>) => {
    const request: { modelType: unknown } = args[0] as { modelType: unknown };

    if (request.modelType === IncidentState) {
      return Promise.resolve(listResult(buildStates()));
    }

    if (request.modelType === IncidentStateTimeline) {
      const timeline: IncidentStateTimeline = new IncidentStateTimeline();
      timeline.incidentStateId = new ObjectID(CREATED_STATE_ID);
      timeline.startsAt = START;
      return Promise.resolve(listResult([timeline]));
    }

    if (request.modelType === IncidentNoteTemplate) {
      if (!options?.withTemplate) {
        return Promise.resolve(listResult([]));
      }

      const template: IncidentNoteTemplate = new IncidentNoteTemplate();
      template.id = new ObjectID(TEMPLATE_ID);
      template.templateName = "Investigating update";
      template.note = options.templateNote || TEMPLATE_NOTE;
      return Promise.resolve(listResult([template]));
    }

    return Promise.reject(new Error("Unexpected list request"));
  });
};

const renderHeader: (
  notifyStatusPageSubscribersByDefault?: boolean | undefined,
) => RenderResult = (
  notifyStatusPageSubscribersByDefault?: boolean | undefined,
): RenderResult => {
  return render(
    <ChangeIncidentState
      incidentId={new ObjectID(INCIDENT_ID)}
      eventNumber="INC-42"
      title="Checkout latency above 2s"
      eventStartsAt={START}
      onActionComplete={jest.fn<() => void>()}
      notifyStatusPageSubscribersByDefault={
        notifyStatusPageSubscribersByDefault
      }
    />,
  );
};

const waitForHeader: () => Promise<HTMLElement> =
  async (): Promise<HTMLElement> => {
    return screen.findByRole("heading", {
      level: 2,
      name: "Checkout latency above 2s",
    });
  };

const lastModalProps: () => StateChangeModalProps =
  (): StateChangeModalProps => {
    const calls: Array<Array<StateChangeModalProps>> = modelFormModalMock.mock
      .calls as Array<Array<StateChangeModalProps>>;

    return calls[calls.length - 1]![0]!;
  };

const fieldByKey: (
  props: StateChangeModalProps,
  key: string,
) => StateChangeField = (
  props: StateChangeModalProps,
  key: string,
): StateChangeField => {
  const field: StateChangeField | undefined = props.formProps.fields.find(
    (candidate: StateChangeField): boolean => {
      return (
        Boolean(candidate.field[key]) || candidate.overrideFieldKey === key
      );
    },
  );

  if (!field) {
    throw new Error(`The state change form has no ${key} field`);
  }

  return field;
};

type OpenModalFunction = () => void;

const clickAcknowledge: OpenModalFunction = (): void => {
  fireEvent.click(document.getElementById("incident-acknowledge-btn")!);
};

const clickResolve: OpenModalFunction = (): void => {
  fireEvent.click(document.getElementById("incident-resolve-btn")!);
};

const chooseInvestigatingFromStateMenu: OpenModalFunction = (): void => {
  fireEvent.click(screen.getByRole("button", { name: "Change State" }));

  const choice: HTMLElement | undefined = Array.from(
    screen.getByRole("menu").querySelectorAll<HTMLElement>('[role="menuitem"]'),
  )
    .filter((element: HTMLElement): boolean => {
      return !element.querySelector('[role="menuitem"]');
    })
    .find((element: HTMLElement): boolean => {
      return element.textContent?.trim() === "Investigating";
    });

  if (!choice) {
    throw new Error("Investigating is not in the main button's menu");
  }

  fireEvent.click(choice);
};

interface OpenCase {
  label: string;
  open: OpenModalFunction;
  expectedTitle: string;
  expectedStateId: string;
  // A resolve also folds the root cause, after the note (#7765).
  resolves: boolean;
}

const OPEN_CASES: Array<OpenCase> = [
  {
    label: "Resolve",
    open: clickResolve,
    expectedTitle: "Resolve Incident",
    expectedStateId: RESOLVED_STATE_ID,
    resolves: true,
  },
  {
    label: "a state from the main button's menu",
    open: chooseInvestigatingFromStateMenu,
    expectedTitle: "Mark Incident as Investigating",
    expectedStateId: INVESTIGATING_STATE_ID,
    resolves: false,
  },
];

const openModal: (
  openCase: OpenCase,
  notifyStatusPageSubscribersByDefault?: boolean | undefined,
  options?: FakeApiOptions,
) => Promise<StateChangeModalProps> = async (
  openCase: OpenCase,
  notifyStatusPageSubscribersByDefault?: boolean | undefined,
  options?: FakeApiOptions,
): Promise<StateChangeModalProps> => {
  respondWith(options);
  renderHeader(notifyStatusPageSubscribersByDefault);
  await waitForHeader();

  openCase.open();

  expect(screen.getByTestId("state-change-modal")).toBeInTheDocument();

  const props: StateChangeModalProps = lastModalProps();

  expect(props.title).toBe(openCase.expectedTitle);

  return props;
};

beforeEach(() => {
  const project: Project = new Project();
  project.id = new ObjectID(PROJECT_ID);

  jest.spyOn(ProjectUtil, "getCurrentProject").mockReturnValue(project);
  // These drive the buttons, not who may press them.
  allowStateChanges();

  fetchNoteTemplateVariablesMock.mockResolvedValue({} as never);
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  createMock.mockReset();
  modelFormModalMock.mockReset();
  fetchNoteTemplateVariablesMock.mockReset();
  jest.restoreAllMocks();
});

describe("ChangeIncidentState 1-click Acknowledge", () => {
  test("executes immediately without a modal and preserves quiet notify default", async () => {
    createMock.mockResolvedValue({ data: {} } as never);
    respondWith();
    renderHeader(false);
    await waitForHeader();

    clickAcknowledge();

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByTestId("state-change-modal")).toBeNull();

    const request: { model: IncidentStateTimeline } = createMock.mock
      .calls[0]![0] as { model: IncidentStateTimeline };

    expect(request.model.incidentId?.toString()).toBe(INCIDENT_ID);
    expect(request.model.incidentStateId?.toString()).toBe(
      ACKNOWLEDGED_STATE_ID,
    );
    expect(request.model.shouldStatusPageSubscribersBeNotified).toBe(false);
  });

  test("executes immediately without a modal and notifies when default is true", async () => {
    createMock.mockResolvedValue({ data: {} } as never);
    respondWith();
    renderHeader(true);
    await waitForHeader();

    clickAcknowledge();

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByTestId("state-change-modal")).toBeNull();

    const request: { model: IncidentStateTimeline } = createMock.mock
      .calls[0]![0] as { model: IncidentStateTimeline };

    expect(request.model.shouldStatusPageSubscribersBeNotified).toBe(true);
  });
});

describe.each(OPEN_CASES)(
  "ChangeIncidentState via $label",
  (openCase: OpenCase) => {
    describe("incident declared without notifying subscribers", () => {
      test("seeds the form value with notify off, so a false flag is actually sent", async () => {
        const props: StateChangeModalProps = await openModal(openCase, false);

        expect(props.modelType).toBe(IncidentStateTimeline);
        expect(props.initialValues).toEqual({
          [NOTIFY_FIELD_KEY]: false,
        });
        expect(props.initialValues![NOTIFY_FIELD_KEY]).toBe(false);
      });

      test("starts the notify checkbox unticked and says why", async () => {
        const field: StateChangeField = fieldByKey(
          await openModal(openCase, false),
          NOTIFY_FIELD_KEY,
        );

        expect(field.fieldType).toBe(FormFieldSchemaType.Checkbox);
        expect(field.title).toBe("Notify Status Page Subscribers");
        expect(field.required).toBe(false);
        expect(field.defaultValue).toBe(false);
        expect(field.description).toBe(
          PublicNoteSubscriberNotificationDefault.quietIncidentDescription,
        );
        expect(field.description).not.toBe(ORIGINAL_DESCRIPTION);
      });

      test("still records the change on this incident, in the chosen state", async () => {
        const props: StateChangeModalProps = await openModal(openCase, false);
        const timeline: IncidentStateTimeline = new IncidentStateTimeline();

        const created: IncidentStateTimeline = (await props.onBeforeCreate(
          timeline,
        )) as IncidentStateTimeline;

        expect(created).toBe(timeline);
        expect(created.projectId?.toString()).toBe(PROJECT_ID);
        expect(created.incidentId?.toString()).toBe(INCIDENT_ID);
        expect(created.incidentStateId?.toString()).toBe(
          openCase.expectedStateId,
        );
        // The form's own choice is not overridden on the way out.
        expect(created.shouldStatusPageSubscribersBeNotified).toBe(undefined);
      });

      test("onBeforeCreate never rewrites a flag the user set", async () => {
        const props: StateChangeModalProps = await openModal(openCase, false);
        const timeline: IncidentStateTimeline = new IncidentStateTimeline();
        timeline.shouldStatusPageSubscribersBeNotified = true;

        const created: IncidentStateTimeline = (await props.onBeforeCreate(
          timeline,
        )) as IncidentStateTimeline;

        expect(created.shouldStatusPageSubscribersBeNotified).toBe(true);
      });
    });

    describe("incident declared with subscribers notified", () => {
      test("seeds the form value with notify on", async () => {
        const props: StateChangeModalProps = await openModal(openCase, true);

        expect(props.initialValues).toEqual({
          [NOTIFY_FIELD_KEY]: true,
        });
      });

      test("starts the checkbox ticked with the original description", async () => {
        const field: StateChangeField = fieldByKey(
          await openModal(openCase, true),
          NOTIFY_FIELD_KEY,
        );

        expect(field.defaultValue).toBe(true);
        expect(field.description).toBe(ORIGINAL_DESCRIPTION);
      });

      test("records the change on this incident, in the chosen state", async () => {
        const props: StateChangeModalProps = await openModal(openCase, true);

        const created: IncidentStateTimeline = (await props.onBeforeCreate(
          new IncidentStateTimeline(),
        )) as IncidentStateTimeline;

        expect(created.projectId?.toString()).toBe(PROJECT_ID);
        expect(created.incidentId?.toString()).toBe(INCIDENT_ID);
        expect(created.incidentStateId?.toString()).toBe(
          openCase.expectedStateId,
        );
      });
    });

    describe("no default passed (backwards compatible)", () => {
      test("seeds the form value with notify on", async () => {
        const props: StateChangeModalProps = await openModal(
          openCase,
          undefined,
        );

        expect(props.initialValues).toEqual({
          [NOTIFY_FIELD_KEY]: true,
        });
      });

      test("starts the checkbox ticked with the original description", async () => {
        const field: StateChangeField = fieldByKey(
          await openModal(openCase, undefined),
          NOTIFY_FIELD_KEY,
        );

        expect(field.defaultValue).toBe(true);
        expect(field.description).toBe(ORIGINAL_DESCRIPTION);
      });
    });
  },
);

describe("ChangeIncidentState note template", () => {
  test("offers the project's templates in the form", async () => {
    const props: StateChangeModalProps = await openModal(
      OPEN_CASES[0]!,
      false,
      { withTemplate: true },
    );
    const templateField: StateChangeField = fieldByKey(
      props,
      "publicNoteTemplate",
    );

    expect(templateField.showIf!()).toBe(true);
    // A template's name is the project's, drawn as written (DropdownUtil).
    expect(templateField.dropdownOptions).toEqual([
      {
        value: TEMPLATE_ID,
        label: "Investigating update",
        isUserContent: true,
      },
    ]);
  });

  test("picking a template fills the public note and keeps notify off", async () => {
    const props: StateChangeModalProps = await openModal(
      OPEN_CASES[0]!,
      false,
      { withTemplate: true },
    );
    const templateField: StateChangeField = fieldByKey(
      props,
      "publicNoteTemplate",
    );
    const setNewFormValues: MockFunction = getJestMockFunction();

    templateField.onChange!(
      TEMPLATE_ID,
      {
        [NOTIFY_FIELD_KEY]: props.initialValues![NOTIFY_FIELD_KEY],
        publicNote: "",
      },
      setNewFormValues,
    );

    expect(setNewFormValues).toHaveBeenCalledTimes(1);
    expect(setNewFormValues).toHaveBeenCalledWith({
      [NOTIFY_FIELD_KEY]: false,
      publicNote: TEMPLATE_NOTE,
    });
  });

  test("picking a template keeps a ticked box ticked", async () => {
    const props: StateChangeModalProps = await openModal(OPEN_CASES[1]!, true, {
      withTemplate: true,
    });
    const setNewFormValues: MockFunction = getJestMockFunction();

    fieldByKey(props, "publicNoteTemplate").onChange!(
      TEMPLATE_ID,
      { [NOTIFY_FIELD_KEY]: true },
      setNewFormValues,
    );

    expect(setNewFormValues).toHaveBeenCalledWith({
      [NOTIFY_FIELD_KEY]: true,
      publicNote: TEMPLATE_NOTE,
    });
  });

  test("picking a template keeps a box the user ticked by hand", async () => {
    const props: StateChangeModalProps = await openModal(
      OPEN_CASES[0]!,
      false,
      { withTemplate: true },
    );
    const setNewFormValues: MockFunction = getJestMockFunction();

    // Notify was ticked by hand before the template was picked.
    fieldByKey(props, "publicNoteTemplate").onChange!(
      TEMPLATE_ID,
      { [NOTIFY_FIELD_KEY]: true, publicNote: "draft" },
      setNewFormValues,
    );

    expect(setNewFormValues).toHaveBeenCalledWith({
      [NOTIFY_FIELD_KEY]: true,
      publicNote: TEMPLATE_NOTE,
    });
  });

  test("an unknown template changes nothing", async () => {
    const props: StateChangeModalProps = await openModal(
      OPEN_CASES[0]!,
      false,
      { withTemplate: true },
    );
    const setNewFormValues: MockFunction = getJestMockFunction();

    fieldByKey(props, "publicNoteTemplate").onChange!(
      "cccccccc-cccc-4ccc-8ccc-ccccccccccc1",
      { [NOTIFY_FIELD_KEY]: false },
      setNewFormValues,
    );

    expect(setNewFormValues).not.toHaveBeenCalled();
  });

  test("with no templates the picker stays hidden and notify still starts off", async () => {
    const props: StateChangeModalProps = await openModal(OPEN_CASES[0]!, false);

    expect(fieldByKey(props, "publicNoteTemplate").showIf!()).toBe(false);
    expect(props.initialValues).toEqual({ [NOTIFY_FIELD_KEY]: false });
  });

  test("a picked template's placeholders are filled with this incident's values", async () => {
    fetchNoteTemplateVariablesMock.mockResolvedValue({
      "incident.title": "Checkout latency above 2s",
      "incident.severity": "Critical",
    } as never);

    await openModal(OPEN_CASES[0]!, false, {
      withTemplate: true,
      templateNote:
        "Looking into {{incident.title}} ({{incident.severity}}). Owner: {{incident.owner}}",
    });

    // Read for this incident as the form opens.
    await waitFor(() => {
      expect(fetchNoteTemplateVariablesMock).toHaveBeenCalledTimes(1);
    });
    expect(
      String(fetchNoteTemplateVariablesMock.mock.calls[0]![0] as ObjectID),
    ).toBe(INCIDENT_ID);

    const setNewFormValues: MockFunction = getJestMockFunction();

    await waitFor(() => {
      setNewFormValues.mockClear();
      fieldByKey(lastModalProps(), "publicNoteTemplate").onChange!(
        TEMPLATE_ID,
        { [NOTIFY_FIELD_KEY]: false },
        setNewFormValues,
      );

      expect(setNewFormValues).toHaveBeenCalledWith({
        [NOTIFY_FIELD_KEY]: false,
        publicNote:
          "Looking into Checkout latency above 2s (Critical). Owner: {{incident.owner}}",
      });
    });
  });

  test("when the values cannot be read, the template goes in as written", async () => {
    fetchNoteTemplateVariablesMock.mockRejectedValue(
      new Error("No access.") as never,
    );

    await openModal(OPEN_CASES[0]!, false, {
      withTemplate: true,
      templateNote: "Looking into {{incident.title}}.",
    });

    await waitFor(() => {
      expect(fetchNoteTemplateVariablesMock).toHaveBeenCalledTimes(1);
    });

    const setNewFormValues: MockFunction = getJestMockFunction();

    fieldByKey(lastModalProps(), "publicNoteTemplate").onChange!(
      TEMPLATE_ID,
      { [NOTIFY_FIELD_KEY]: false },
      setNewFormValues,
    );

    expect(setNewFormValues).toHaveBeenCalledWith({
      [NOTIFY_FIELD_KEY]: false,
      publicNote: "Looking into {{incident.title}}.",
    });
  });

  test("with no templates to pick, nothing is read for them", async () => {
    await openModal(OPEN_CASES[0]!, false);

    expect(fetchNoteTemplateVariablesMock).not.toHaveBeenCalled();
  });
});

describe("ChangeIncidentState: the default follows the page", () => {
  /*
   * The page passes the flag once the incident has loaded. A form opened
   * after that must use the current value, without the header reloading.
   */
  test("a form opened after the default turns off starts unticked", async () => {
    respondWith();

    const view: RenderResult = renderHeader(true);
    await waitForHeader();

    const listCallsBefore: number = getListMock.mock.calls.length;

    view.rerender(
      <ChangeIncidentState
        incidentId={new ObjectID(INCIDENT_ID)}
        eventNumber="INC-42"
        title="Checkout latency above 2s"
        eventStartsAt={START}
        onActionComplete={jest.fn<() => void>()}
        notifyStatusPageSubscribersByDefault={false}
      />,
    );

    clickResolve();

    await waitFor(() => {
      expect(lastModalProps().initialValues).toEqual({
        [NOTIFY_FIELD_KEY]: false,
      });
    });

    const field: StateChangeField = fieldByKey(
      lastModalProps(),
      NOTIFY_FIELD_KEY,
    );

    expect(field.defaultValue).toBe(false);
    expect(field.description).toBe(
      PublicNoteSubscriberNotificationDefault.quietIncidentDescription,
    );
    expect(getListMock.mock.calls.length).toBe(listCallsBefore);
  });
});

/*
 * A private incident takes no public notes and reaches no status page
 * subscriber (Common/Types/StatusPage/PrivateRecordPublicNotes; the server
 * refuses a state change that comes with a public note on one). Its state
 * change dialog asks nothing about subscribers, notifies nobody, and folds a
 * private note under "Add a private note" - as an alert's does - which the
 * incident's state timeline posts as a private note (`privateNote`).
 */
describe("ChangeIncidentState on a private incident", () => {
  const renderPrivateHeader: (
    isPrivate: boolean | undefined,
    notifyStatusPageSubscribersByDefault?: boolean | undefined,
  ) => RenderResult = (
    isPrivate: boolean | undefined,
    notifyStatusPageSubscribersByDefault?: boolean | undefined,
  ): RenderResult => {
    return render(
      <ChangeIncidentState
        incidentId={new ObjectID(INCIDENT_ID)}
        eventNumber="INC-42"
        title="Checkout latency above 2s"
        eventStartsAt={START}
        onActionComplete={jest.fn<() => void>()}
        isPrivate={isPrivate}
        notifyStatusPageSubscribersByDefault={
          notifyStatusPageSubscribersByDefault
        }
      />,
    );
  };

  const openPrivateModal: (
    openCase: OpenCase,
    options?: FakeApiOptions,
  ) => Promise<StateChangeModalProps> = async (
    openCase: OpenCase,
    options?: FakeApiOptions,
  ): Promise<StateChangeModalProps> => {
    respondWith(options);
    // Even an incident declared notifying: once private, nobody hears.
    renderPrivateHeader(true, true);
    await waitForHeader();

    openCase.open();

    const props: StateChangeModalProps = lastModalProps();

    expect(props.title).toBe(openCase.expectedTitle);

    return props;
  };

  const fieldKeys: (props: StateChangeModalProps) => Array<string> = (
    props: StateChangeModalProps,
  ): Array<string> => {
    return props.formProps.fields.map((field: StateChangeField): string => {
      return field.overrideFieldKey || Object.keys(field.field)[0] || "";
    });
  };

  describe.each(OPEN_CASES)("$label", (openCase: OpenCase) => {
    test("asks nothing about status page subscribers, and notifies nobody", async () => {
      const props: StateChangeModalProps = await openPrivateModal(openCase);

      expect(fieldKeys(props)).not.toContain(NOTIFY_FIELD_KEY);
      expect(
        props.formProps.fields.some((field: StateChangeField): boolean => {
          return field.title === "Notify Status Page Subscribers";
        }),
      ).toBe(false);
      expect(props.initialValues).toEqual({ [NOTIFY_FIELD_KEY]: false });
    });

    test("folds a private note, never a public one", async () => {
      const props: StateChangeModalProps = await openPrivateModal(openCase, {
        withTemplate: true,
      });

      expect(fieldKeys(props)).toEqual(
        openCase.resolves
          ? ["privateNoteTemplate", "privateNote", "writtenRootCause"]
          : ["privateNoteTemplate", "privateNote"],
      );

      const note: StateChangeField = fieldByKey(props, "privateNote");

      expect(note.title).toBe("Private Note");
      expect(note.description).toBe(
        "Post a private note about this state change.",
      );
      expect(note.fieldType).toBe(FormFieldSchemaType.Markdown);
      expect(
        (note as unknown as { collapsibleSection: { title: string } })
          .collapsibleSection.title,
      ).toBe("Add a private note");
      expect(() => {
        return fieldByKey(props, "publicNote");
      }).toThrow();
    });

    test("still records the change on this incident, in the chosen state", async () => {
      const props: StateChangeModalProps = await openPrivateModal(openCase);
      const model: IncidentStateTimeline = new IncidentStateTimeline();

      await props.onBeforeCreate(model);

      expect(model.incidentId?.toString()).toBe(INCIDENT_ID);
      expect(model.incidentStateId?.toString()).toBe(openCase.expectedStateId);
    });

    test("sends 'notify nobody' itself: the form sends no value for the box it does not show", async () => {
      const props: StateChangeModalProps = await openPrivateModal(openCase);
      const model: IncidentStateTimeline = new IncidentStateTimeline();

      // What the form hands over: no notify value at all.
      expect(model.shouldStatusPageSubscribersBeNotified).toBeUndefined();

      await props.onBeforeCreate(model);

      // Not left to the column's default, which notifies.
      expect(model.shouldStatusPageSubscribersBeNotified).toBe(false);
    });
  });

  test("an incident that is not private leaves the notify value to its box", async () => {
    respondWith();
    renderPrivateHeader(false, true);
    await waitForHeader();

    clickResolve();

    const model: IncidentStateTimeline = new IncidentStateTimeline();
    model.shouldStatusPageSubscribersBeNotified = true;

    await lastModalProps().onBeforeCreate(model);

    expect(model.shouldStatusPageSubscribersBeNotified).toBe(true);
  });

  test("a picked template goes into the private note, its placeholders filled", async () => {
    fetchNoteTemplateVariablesMock.mockResolvedValue({
      "incident.title": "Checkout latency above 2s",
    } as never);

    const props: StateChangeModalProps = await openPrivateModal(
      OPEN_CASES[0]!,
      {
        withTemplate: true,
        templateNote: "Looking into {{incident.title}}.",
      },
    );
    const setNewFormValues: MockFunction = getJestMockFunction();

    await waitFor(() => {
      lastModalProps().formProps.fields.find(
        (field: StateChangeField): boolean => {
          return field.overrideFieldKey === "privateNoteTemplate";
        },
      )!.onChange!(TEMPLATE_ID, { privateNote: "" }, setNewFormValues);

      expect(setNewFormValues).toHaveBeenLastCalledWith({
        privateNote: "Looking into Checkout latency above 2s.",
      });
    });

    expect(props.title).toBe("Resolve Incident");
  });

  test("an incident that is not private keeps its public note and the notify box", async () => {
    respondWith({ withTemplate: true });
    renderPrivateHeader(false, true);
    await waitForHeader();

    chooseInvestigatingFromStateMenu();

    const props: StateChangeModalProps = lastModalProps();

    expect(fieldKeys(props)).toEqual([
      NOTIFY_FIELD_KEY,
      "publicNoteTemplate",
      "publicNote",
    ]);
    expect(props.initialValues).toEqual({ [NOTIFY_FIELD_KEY]: true });
  });

  test("a form opened after the incident is made private offers the private note", async () => {
    respondWith();

    const view: RenderResult = renderPrivateHeader(false, true);
    await waitForHeader();

    view.rerender(
      <ChangeIncidentState
        incidentId={new ObjectID(INCIDENT_ID)}
        eventNumber="INC-42"
        title="Checkout latency above 2s"
        eventStartsAt={START}
        onActionComplete={jest.fn<() => void>()}
        isPrivate={true}
        notifyStatusPageSubscribersByDefault={true}
      />,
    );

    clickResolve();

    await waitFor(() => {
      expect(fieldKeys(lastModalProps())).toContain("privateNote");
    });
    expect(fieldKeys(lastModalProps())).not.toContain(NOTIFY_FIELD_KEY);
  });
});
