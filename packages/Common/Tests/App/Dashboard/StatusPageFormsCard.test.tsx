import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * Status Page > Settings > Forms (StatusPageFormsCard, #13478): the forms a
 * status page attaches, with a notice when one of them is turned off and
 * when one asks its visitors to sign in on a page anyone can open.
 *
 * It read the attached forms through the status page with whether each takes
 * submissions and asks visitors to sign in. Neither is a column a relation
 * reads (canReadOnRelationQuery): they are the form's own, and a status page
 * role may not read forms. The server refuses such a read whole, so the
 * card showed nobody anything but "Column isEnabled on Form does not support
 * read on relation query." What is pinned: the status page is asked only
 * which forms it attaches, by id and name; the notices read the forms list,
 * read on the Form itself; and a reader the forms list is refused to still
 * sees the attached forms. The card, the picker and the notices are the
 * real ones; only the network and the permission gate are stubbed.
 *
 * Who can open the page - for the notice on a form that asks visitors to
 * sign in - came from a second read of the same status page, through
 * useStatusPageAccess. The card asks for those columns in its one read now.
 *
 * Below Growth (#13480) the card locked its whole picker, so a project that
 * left Growth could not take off the forms a trial attached: they stayed
 * listed, doing nothing (the status page shows no forms below the plan),
 * and only the API could remove them. The server takes one write there,
 * the empty list (PlanGatedColumnDefault); anything that leaves a form
 * attached still needs Growth. What is pinned: below Growth the picker
 * stays locked, with the plan's pill, and while forms are attached the
 * card says what they do (nothing) and offers Remove Forms, which writes
 * the empty list; nothing can be attached there; and on Growth, or with
 * billing off, the picker attaches forms itself, with no plan named.
 */

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
    },
  };
});

import StatusPageFormsCard from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageFormsCard";
import StatusPageFormsCopy, {
  STATUS_PAGE_FORMS_CARD_TEST_ID,
  STATUS_PAGE_FORMS_PICKER_TEST_ID,
  STATUS_PAGE_FORMS_PLAN_LEFTOVER_TEST_ID,
  STATUS_PAGE_FORMS_REMOVE_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageFormsCopy";
import { STATUS_PAGE_ACCESS_SELECT } from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/useStatusPageAccess";
import Form from "../../../Models/DatabaseModels/Form";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import SubscriptionPlan, {
  PlanType,
} from "../../../Types/Billing/SubscriptionPlan";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";

const STATUS_PAGE_ID: string = "5b5b5b5b-0000-4000-8000-0000000000dd";
const TURNED_OFF_FORM_ID: string = "6c6c6c6c-0000-4000-8000-000000000001";
const SIGN_IN_FORM_ID: string = "6c6c6c6c-0000-4000-8000-000000000002";

const DISABLED_NOTICE_TEST_ID: string = "status-page-forms-disabled-notice";
const SIGN_IN_NOTICE_TEST_ID: string = "status-page-forms-public-signin-notice";

interface FormFacts {
  id: string;
  name: string;
  isEnabled: boolean;
  requireSignIn: boolean;
}

const TURNED_OFF_FORM: FormFacts = {
  id: TURNED_OFF_FORM_ID,
  name: "Report a Problem",
  isEnabled: false,
  requireSignIn: false,
};

const SIGN_IN_FORM: FormFacts = {
  id: SIGN_IN_FORM_ID,
  name: "Request Access",
  isEnabled: true,
  requireSignIn: true,
};

// The forms the status page attaches.
let attachedForms: Array<FormFacts> = [];
// The project's forms, as the forms list reads them.
let projectForms: Array<FormFacts> = [];
// Whether the forms list is refused (no Form read, or a plan below Growth).
let isFormsListRefused: boolean = false;
// Whether anyone may open the status page, without signing in.
let isPublicStatusPage: boolean = true;
/*
 * The project's plan, as the dashboard reads it: none with billing off, as
 * on every self-hosted install.
 */
let currentPlan: PlanType | null = null;

// The plans in the order each includes the ones before it.
const PLANS_IN_ORDER: Array<PlanType> = [
  PlanType.Free,
  PlanType.Growth,
  PlanType.Scale,
  PlanType.Enterprise,
];

const GROWTH_PLAN_PILL: string = "Growth Plan";

const PLAN_LEFTOVER_NOTICE: string =
  "Your plan does not include status page forms, so visitors do not see these forms. You can remove them, but attaching forms again needs the Growth plan.";

/*
 * What a relation hands back of a form: the columns the read asked for,
 * as the server returns no more than it is asked.
 */
const formAsRead: (facts: FormFacts, select: JSONObject) => Form = (
  facts: FormFacts,
  select: JSONObject,
): Form => {
  const form: Form = new Form();
  form._id = facts.id;

  if (select["name"]) {
    form.name = facts.name;
  }

  if (select["isEnabled"]) {
    form.isEnabled = facts.isEnabled;
  }

  if (select["requireSignIn"]) {
    form.requireSignIn = facts.requireSignIn;
  }

  return form;
};

beforeEach(() => {
  attachedForms = [TURNED_OFF_FORM, SIGN_IN_FORM];
  projectForms = [TURNED_OFF_FORM, SIGN_IN_FORM];
  isFormsListRefused = false;
  isPublicStatusPage = true;

  getItemMock.mockReset();
  getItemMock.mockImplementation(async (request: unknown): Promise<unknown> => {
    const select: JSONObject = (request as { select: JSONObject }).select;
    const page: StatusPage = new StatusPage();
    page._id = STATUS_PAGE_ID;

    if (select["forms"]) {
      page.forms = attachedForms.map((facts: FormFacts): Form => {
        return formAsRead(facts, select["forms"] as JSONObject);
      });
    }

    if (select["isPublicStatusPage"]) {
      page.isPublicStatusPage = isPublicStatusPage;
      page.enableMasterPassword = false;
    }

    return page;
  });

  getListMock.mockReset();
  getListMock.mockImplementation(async (request: unknown): Promise<unknown> => {
    if (isFormsListRefused) {
      throw new Error("You do not have permission to read Forms.");
    }

    const select: JSONObject = (request as { select: JSONObject }).select;
    const data: Array<Form> = projectForms.map((facts: FormFacts): Form => {
      return formAsRead(facts, select);
    });

    return { data: data, count: data.length, skip: 0, limit: data.length };
  });

  getJestSpyOn(PermissionGate, "checkColumnUpdate").mockImplementation(
    (): PermissionGateResult => {
      return { isAllowed: true };
    },
  );

  currentPlan = null;

  updateByIdMock.mockReset();
  updateByIdMock.mockImplementation(async (): Promise<unknown> => {
    return {};
  });

  getJestSpyOn(ProjectUtil, "getCurrentPlan").mockImplementation(
    (): PlanType | null => {
      return currentPlan;
    },
  );

  getJestSpyOn(
    SubscriptionPlan,
    "isFeatureAccessibleOnCurrentPlan",
  ).mockImplementation((needed: unknown, plan: unknown): boolean => {
    return (
      PLANS_IN_ORDER.indexOf(needed as PlanType) <=
      PLANS_IN_ORDER.indexOf(plan as PlanType)
    );
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 6; i++) {
      await Promise.resolve();
    }
  });
}

async function renderCard(): Promise<void> {
  await act(async () => {
    render(<StatusPageFormsCard statusPageId={new ObjectID(STATUS_PAGE_ID)} />);
  });
  await flush();
}

// The select of the status page read that names the attached forms.
function formsSelect(): JSONObject {
  const request: { modelType: unknown; select: JSONObject } | undefined =
    getItemMock.mock.calls
      .map(
        (call: Array<unknown>): { modelType: unknown; select: JSONObject } => {
          return call[0] as { modelType: unknown; select: JSONObject };
        },
      )
      .find(
        (candidate: { modelType: unknown; select: JSONObject }): boolean => {
          return Boolean(candidate.select["forms"]);
        },
      );

  expect(request).toBeDefined();
  expect(request!.modelType).toBe(StatusPage);

  return request!.select["forms"] as JSONObject;
}

function picker(): HTMLElement {
  return screen.getByTestId(STATUS_PAGE_FORMS_PICKER_TEST_ID);
}

// The picker's row: its label, the plan's pill, "Saved", the picker and its notes.
function pickerRow(): HTMLElement {
  return screen.getByTestId(`${STATUS_PAGE_FORMS_PICKER_TEST_ID}-row`);
}

// The picker's search box: react-select hides it while the picker is locked.
function pickerInput(): HTMLElement {
  return within(picker()).getByRole("combobox", { hidden: true });
}

// Opens the picker's list from the keyboard, as a person would.
async function openPicker(): Promise<void> {
  await act(async () => {
    fireEvent.keyDown(pickerInput(), { key: "ArrowDown", code: "ArrowDown" });
  });
}

async function pickForm(name: string): Promise<void> {
  const option: HTMLElement | undefined = screen
    .getAllByRole("option")
    .find((candidate: HTMLElement): boolean => {
      return withoutIsolateMarks(candidate.textContent || "").includes(name);
    });

  expect(option).toBeDefined();

  await act(async () => {
    fireEvent.mouseDown(option as HTMLElement);
    fireEvent.click(option as HTMLElement);
  });
  await flush();
}

// Every write of the page's forms, in order: the list each one sent.
function formsWritten(): Array<unknown> {
  return updateByIdMock.mock.calls.map((call: Array<unknown>): unknown => {
    const request: { modelType: unknown; id: ObjectID; data: JSONObject } =
      call[0] as { modelType: unknown; id: ObjectID; data: JSONObject };

    expect(request.modelType).toBe(StatusPage);
    expect(request.id.toString()).toBe(STATUS_PAGE_ID);

    return request.data;
  });
}

describe("a status page's Forms card", () => {
  test("asks the status page only which forms it attaches: by id and name, which every reader of the page reads through the relation", async () => {
    await renderCard();

    const select: JSONObject = formsSelect();

    expect(select).toEqual({ _id: true, name: true });

    // Each one a column the server reads through a relation.
    for (const column of Object.keys(select)) {
      expect({
        column: column,
        isReadThroughRelations:
          column === "_id" ||
          Boolean(
            new Form().getTableColumnMetadata(column)?.canReadOnRelationQuery,
          ),
      }).toEqual({ column: column, isReadThroughRelations: true });
    }

    // Whether each form takes submissions and asks visitors to sign in: on the Form itself.
    const listRequest: { modelType: unknown; select: JSONObject } = getListMock
      .mock.calls[0]![0] as { modelType: unknown; select: JSONObject };

    expect(listRequest.modelType).toBe(Form);
    expect(listRequest.select).toEqual(
      expect.objectContaining({ isEnabled: true, requireSignIn: true }),
    );

    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PICKER_TEST_ID),
    ).toHaveTextContent("Report a Problem");
    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PICKER_TEST_ID),
    ).toHaveTextContent("Request Access");
  });

  test("reads the status page once: the forms it attaches, and who can open it, together", async () => {
    await renderCard();

    expect(getItemMock).toHaveBeenCalledTimes(1);

    const request: { modelType: unknown; id: ObjectID; select: JSONObject } =
      getItemMock.mock.calls[0]![0] as {
        modelType: unknown;
        id: ObjectID;
        select: JSONObject;
      };

    expect(request.modelType).toBe(StatusPage);
    expect(request.id.toString()).toBe(STATUS_PAGE_ID);
    expect(request.select).toEqual({
      ...(STATUS_PAGE_ACCESS_SELECT as JSONObject),
      forms: { _id: true, name: true },
    });
  });

  test("warns of an attached form that is turned off, and of one that asks visitors to sign in on a page anyone can open", async () => {
    await renderCard();

    expect(screen.getByTestId(DISABLED_NOTICE_TEST_ID)).toHaveTextContent(
      StatusPageFormsCopy.disabledFormNotice,
    );
    expect(screen.getByTestId(SIGN_IN_NOTICE_TEST_ID)).toHaveTextContent(
      StatusPageFormsCopy.publicPageSignInFormNotice,
    );
  });

  test("says nothing of forms that take submissions, nor of a sign-in form on a page its visitors sign in to", async () => {
    projectForms = [
      { ...TURNED_OFF_FORM, isEnabled: true },
      { ...SIGN_IN_FORM },
    ];
    isPublicStatusPage = false;

    await renderCard();

    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PICKER_TEST_ID),
    ).toHaveTextContent("Request Access");
    expect(screen.queryByTestId(DISABLED_NOTICE_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(SIGN_IN_NOTICE_TEST_ID)).toBeNull();
  });

  test("still shows the attached forms, by name and without a notice, to a reader the forms list is refused to", async () => {
    isFormsListRefused = true;

    await renderCard();

    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_CARD_TEST_ID),
    ).toHaveTextContent(StatusPageFormsCopy.pickerLabel);
    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PICKER_TEST_ID),
    ).toHaveTextContent("Report a Problem");
    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PICKER_TEST_ID),
    ).toHaveTextContent("Request Access");
    expect(screen.queryByTestId(DISABLED_NOTICE_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(SIGN_IN_NOTICE_TEST_ID)).toBeNull();
  });
});

describe("a status page's Forms card below Growth (#13480)", () => {
  beforeEach(() => {
    currentPlan = PlanType.Free;
    // A form is Growth's to read: below it, the project's forms are refused.
    isFormsListRefused = true;
  });

  test("a Free project takes the forms a trial left attached off from the card: Remove Forms writes the empty list", async () => {
    await renderCard();

    // The plan's pill, as on every setting a plan sells, over a locked picker.
    expect(pickerRow()).toHaveTextContent(GROWTH_PLAN_PILL);
    expect(pickerInput()).toBeDisabled();

    // What the forms do now, and the one way they can go.
    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PLAN_LEFTOVER_TEST_ID),
    ).toHaveTextContent(PLAN_LEFTOVER_NOTICE);
    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_REMOVE_TEST_ID),
    ).toHaveTextContent(StatusPageFormsCopy.removeFormsButton);

    await act(async () => {
      fireEvent.click(screen.getByTestId(STATUS_PAGE_FORMS_REMOVE_TEST_ID));
    });
    await flush();

    // The one write the server takes below Growth: none attached.
    expect(formsWritten()).toEqual([{ forms: [] }]);

    expect(
      screen.getByTestId(`${STATUS_PAGE_FORMS_PICKER_TEST_ID}-status`),
    ).toHaveTextContent("Saved");
    expect(picker()).not.toHaveTextContent("Report a Problem");
    expect(picker()).not.toHaveTextContent("Request Access");
    expect(
      screen.queryByTestId(STATUS_PAGE_FORMS_PLAN_LEFTOVER_TEST_ID),
    ).toBeNull();
    expect(screen.queryByTestId(STATUS_PAGE_FORMS_REMOVE_TEST_ID)).toBeNull();

    // Still locked, still Growth's, and never "no forms yet": it cannot list them.
    expect(pickerInput()).toBeDisabled();
    expect(pickerRow()).toHaveTextContent(GROWTH_PLAN_PILL);
    expect(pickerRow()).not.toHaveTextContent(StatusPageFormsCopy.noFormsYet);
  });

  test("a Free project cannot attach a form: the locked picker opens no list, and nothing is written", async () => {
    // Even with the project's other forms at hand.
    isFormsListRefused = false;
    attachedForms = [TURNED_OFF_FORM];

    await renderCard();

    expect(pickerInput()).toBeDisabled();

    await openPicker();

    expect(screen.queryAllByRole("option")).toEqual([]);
    expect(formsWritten()).toEqual([]);

    // Taking off what is attached is all the card offers.
    expect(
      screen.getByTestId(STATUS_PAGE_FORMS_PLAN_LEFTOVER_TEST_ID),
    ).toHaveTextContent(PLAN_LEFTOVER_NOTICE);
  });

  test("with none attached, names the plan over the locked picker and asks nothing: no notice, no Remove Forms, no 'no forms yet'", async () => {
    attachedForms = [];

    await renderCard();

    expect(pickerRow()).toHaveTextContent(GROWTH_PLAN_PILL);
    expect(pickerInput()).toBeDisabled();
    expect(
      screen.queryByTestId(STATUS_PAGE_FORMS_PLAN_LEFTOVER_TEST_ID),
    ).toBeNull();
    expect(screen.queryByTestId(STATUS_PAGE_FORMS_REMOVE_TEST_ID)).toBeNull();
    expect(pickerRow()).not.toHaveTextContent(StatusPageFormsCopy.noFormsYet);
  });

  test("offers nothing to remove to a reader who may not change the page's forms", async () => {
    getJestSpyOn(PermissionGate, "checkColumnUpdate").mockImplementation(
      (): PermissionGateResult => {
        return {
          isAllowed: false,
          disabledReason: "You need permission to edit this status page.",
        };
      },
    );

    await renderCard();

    expect(pickerInput()).toBeDisabled();
    expect(picker()).toHaveTextContent("Report a Problem");
    expect(
      screen.queryByTestId(STATUS_PAGE_FORMS_PLAN_LEFTOVER_TEST_ID),
    ).toBeNull();
    expect(screen.queryByTestId(STATUS_PAGE_FORMS_REMOVE_TEST_ID)).toBeNull();
  });
});

describe("a status page's Forms card on Growth, and with billing off", () => {
  test.each([
    ["on Growth", PlanType.Growth],
    ["with billing off", null],
  ])(
    "%s, names no plan and attaches a form from the picker itself",
    async (_label: string, plan: PlanType | null) => {
      currentPlan = plan;
      attachedForms = [TURNED_OFF_FORM];

      await renderCard();

      expect(pickerRow()).not.toHaveTextContent(GROWTH_PLAN_PILL);
      expect(
        screen.queryByTestId(STATUS_PAGE_FORMS_PLAN_LEFTOVER_TEST_ID),
      ).toBeNull();
      expect(pickerInput()).not.toBeDisabled();

      await openPicker();
      await pickForm("Request Access");

      expect(formsWritten()).toEqual([
        { forms: [TURNED_OFF_FORM_ID, SIGN_IN_FORM_ID] },
      ]);
    },
  );

  test("points a project with no forms yet to Forms, once it has read them", async () => {
    currentPlan = PlanType.Growth;
    attachedForms = [];
    projectForms = [];

    await renderCard();

    expect(pickerRow()).toHaveTextContent(StatusPageFormsCopy.noFormsYet);
    expect(pickerRow()).toHaveTextContent(StatusPageFormsCopy.openFormsLink);
  });
});
