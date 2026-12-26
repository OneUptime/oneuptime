import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import SecurityPlaybookStepsEditor from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityPlaybook/SecurityPlaybookStepsEditor";
import { emptyStepNameLookup } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityPlaybook/SecurityPlaybookStepSummary";
import {
  COPY_SIGNING_SECRET,
  COPY_SIGNING_SECRET_DESCRIPTION,
  ROTATE_SECRET,
  SECRET_ROTATED,
  SIGNING_SECRET,
  SIGNING_SECRET_NOT_OPENED,
  SIGNING_SECRET_NOT_READABLE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityPlaybook/SecurityPlaybookWebhookSecret";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { SecurityPlaybookActionType } from "../../../Types/SecurityPlaybook/SecurityPlaybookAction";
import { SecurityPlaybookStep } from "../../../Types/SecurityPlaybook/SecurityPlaybookStep";
import {
  SHOWN_ONCE_SECRET_TEST_ID,
  SHOWN_ONCE_SECRET_VALUE_TEST_ID,
} from "../../../UI/Components/ShownOnceSecret/ShownOnceSecretModal";
import API from "../../../UI/Utils/API/API";
import Clipboard from "../../../UI/Utils/Clipboard";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Toast from "../../../UI/Utils/Toast";
import {
  buildDefaultTestPriorities,
  buildDefaultTestStatuses,
} from "../../Helpers/SecurityCaseValues";

/*
 * What a Send a webhook step signs its webhooks with (#18751), from the
 * step's menu and right after a new step is saved: shown once, copied, and
 * from then on known by its last four characters, with a new one a press
 * away. The step's own dialog has suites of its own, so here a button saves
 * the step it would have filled in.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

let mockFilledIn: unknown = null;

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/SecurityPlaybook/SecurityPlaybookStepDialog",
  () => {
    return {
      __esModule: true,
      default: (props: { onSubmit: (step: unknown) => Promise<void> }) => {
        return React.createElement(
          "button",
          {
            type: "button",
            onClick: () => {
              void props.onSubmit(mockFilledIn);
            },
          },
          "Save the filled in step",
        );
      },
    };
  },
);

const PLAYBOOK_ID: string = "18751000-0000-4000-8000-000000000001";
const FIRST_SECRET: string = "1f".repeat(32);
const NEW_SECRET: string = "2e".repeat(32);

function step(
  id: string,
  action: SecurityPlaybookActionType,
  config: JSONObject,
): SecurityPlaybookStep {
  return {
    id,
    action,
    config,
    requiresApproval: false,
    continueOnFailure: false,
    onlyIfThreatIntelMatched: false,
  } as SecurityPlaybookStep;
}

const WEBHOOK: SecurityPlaybookStep = step(
  "hook",
  SecurityPlaybookActionType.SendWebhook,
  { url: "https://example.com/hooks/security" },
);

const SLACK: SecurityPlaybookStep = step(
  "slack",
  SecurityPlaybookActionType.PostToSlack,
  { channelName: "soc" },
);

// What the server was asked, by its path and the step named.
let asked: Array<{ path: string; stepId: unknown }>;
let answers: Array<JSONObject | HTTPErrorResponse>;
let copySpy: SpyInstance<typeof Clipboard.copyToClipboard>;
let toastSpy: SpyInstance<typeof Toast.success>;

beforeEach(() => {
  asked = [];
  answers = [];
  jest.spyOn(ModelAPI, "getCommonHeaders").mockReturnValue({});
  jest.spyOn(API, "post").mockImplementation((async (options: {
    url: { toString: () => string };
    data: JSONObject;
  }) => {
    asked.push({
      path: options.url.toString().replace(/^.*(?=\/security-playbook\/)/, ""),
      stepId: options.data["stepId"],
    });
    const answer: JSONObject | HTTPErrorResponse = answers.shift() || {};

    return answer instanceof HTTPErrorResponse
      ? answer
      : new HTTPResponse<JSONObject>(200, answer, {});
  }) as never);
  copySpy = jest.spyOn(Clipboard, "copyToClipboard").mockResolvedValue(true);
  toastSpy = jest.spyOn(Toast, "success").mockReturnValue("");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

// The editor of a playbook that keeps what is saved, as its page does.
const Playbook: React.FunctionComponent<{
  saved: Array<SecurityPlaybookStep>;
}> = (props: { saved: Array<SecurityPlaybookStep> }): React.ReactElement => {
  const [steps, setSteps] = React.useState<Array<SecurityPlaybookStep>>(
    props.saved,
  );

  return (
    <MemoryRouter>
      <SecurityPlaybookStepsEditor
        playbookId={new ObjectID(PLAYBOOK_ID)}
        steps={steps}
        lookup={emptyStepNameLookup()}
        connections={[]}
        caseValues={{
          priorities: buildDefaultTestPriorities(),
          statuses: buildDefaultTestStatuses(),
        }}
        canEdit={true}
        onSave={async (next: Array<SecurityPlaybookStep>): Promise<void> => {
          setSteps(next);
        }}
      />
    </MemoryRouter>
  );
};

async function press(button: HTMLElement): Promise<void> {
  await act(async () => {
    fireEvent.click(button);
  });
}

async function openMenu(stepNumber: number): Promise<HTMLElement> {
  await press(
    screen.getByRole("button", { name: `Step ${stepNumber} actions` }),
  );

  return await screen.findByRole("menu");
}

async function openSigningSecret(stepNumber: number): Promise<void> {
  const menu: HTMLElement = await openMenu(stepNumber);
  await press(within(menu).getByRole("menuitem", { name: SIGNING_SECRET }));
}

// Copies the secret the dialog shows and closes it, and says what it was.
async function takeShownSecret(): Promise<string | null> {
  const dialog: HTMLElement = await screen.findByRole("dialog", {
    name: COPY_SIGNING_SECRET,
  });
  expect(
    within(dialog).getByText(COPY_SIGNING_SECRET_DESCRIPTION),
  ).toBeVisible();
  const shown: string | null = within(dialog).getByTestId(
    SHOWN_ONCE_SECRET_VALUE_TEST_ID,
  ).textContent;
  await press(
    within(within(dialog).getByTestId(SHOWN_ONCE_SECRET_TEST_ID)).getByRole(
      "button",
      { name: "Copy" },
    ),
  );
  expect(copySpy).toHaveBeenLastCalledWith(shown);
  await press(within(dialog).getByRole("button", { name: "Done" }));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

  return shown;
}

describe("the signing secret of a playbook's webhook step", () => {
  test("opens from the step's menu, and from no other step's", async () => {
    render(<Playbook saved={[SLACK, WEBHOOK]} />);

    const menu: HTMLElement = await openMenu(1);
    expect(
      within(menu).queryByRole("menuitem", { name: SIGNING_SECRET }),
    ).not.toBeInTheDocument();
    await press(
      screen.getByRole("button", {
        name: "Step 1 actions",
      }),
    );

    answers = [{ secret: FIRST_SECRET, secretHint: "1f1f" }];
    await openSigningSecret(2);

    expect(await takeShownSecret()).toBe(FIRST_SECRET);
    expect(asked).toEqual([
      {
        path: `/security-playbook/${PLAYBOOK_ID}/webhook-secret`,
        stepId: "hook",
      },
    ]);
  });

  test("is known by its last four characters afterwards, and rotated when asked", async () => {
    render(<Playbook saved={[WEBHOOK]} />);
    answers = [
      { secretHint: "1f1f" },
      { secret: NEW_SECRET, secretHint: "2e2e" },
    ];
    await openSigningSecret(1);

    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: SIGNING_SECRET,
    });
    expect(dialog).toHaveTextContent("the secret that ends in 1f1f");
    // Opened to look: a stray Enter does not rotate it.
    expect(
      within(dialog)
        .getAllByRole("button", { name: "Close" })
        .includes(document.activeElement as HTMLElement),
    ).toBe(true);
    expect(asked).toHaveLength(1);

    await press(within(dialog).getByRole("button", { name: ROTATE_SECRET }));

    expect(toastSpy).toHaveBeenCalledWith(SECRET_ROTATED);
    expect(await takeShownSecret()).toBe(NEW_SECRET);
    expect(asked.slice(1)).toEqual([
      {
        path: `/security-playbook/${PLAYBOOK_ID}/renew-webhook-secret`,
        stepId: "hook",
      },
    ]);
  });

  test("that the server can't read any more is said so, and can be rotated", async () => {
    render(<Playbook saved={[WEBHOOK]} />);
    answers = [
      { secretHint: null },
      new HTTPErrorResponse(503, { message: "Try again in a minute." }, {}),
      { secret: NEW_SECRET, secretHint: "2e2e" },
    ];
    await openSigningSecret(1);

    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: SIGNING_SECRET,
    });
    expect(within(dialog).getByText(SIGNING_SECRET_NOT_READABLE)).toBeVisible();

    await press(within(dialog).getByRole("button", { name: ROTATE_SECRET }));
    expect(dialog).toHaveTextContent("Try again in a minute.");
    expect(toastSpy).not.toHaveBeenCalled();

    await press(within(dialog).getByRole("button", { name: ROTATE_SECRET }));
    expect(await takeShownSecret()).toBe(NEW_SECRET);
  });

  test("that could not be opened says why, and is asked for again", async () => {
    render(<Playbook saved={[WEBHOOK]} />);
    answers = [
      new HTTPErrorResponse(404, { message: "Save its steps first." }, {}),
      { secret: FIRST_SECRET, secretHint: "1f1f" },
    ];
    await openSigningSecret(1);

    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: SIGNING_SECRET_NOT_OPENED,
    });
    expect(dialog).toHaveTextContent("Save its steps first.");

    await press(within(dialog).getByRole("button", { name: "Try Again" }));
    expect(await takeShownSecret()).toBe(FIRST_SECRET);
    expect(asked).toHaveLength(2);
  });

  test("is shown once a new webhook step is saved, and not when a step is changed", async () => {
    render(<Playbook saved={[SLACK]} />);
    mockFilledIn = WEBHOOK;
    answers = [{ secret: FIRST_SECRET, secretHint: "1f1f" }];
    await press(screen.getByRole("button", { name: "Add Step" }));
    await press(
      screen.getByRole("button", { name: "Save the filled in step" }),
    );

    expect(await takeShownSecret()).toBe(FIRST_SECRET);
    expect(asked).toHaveLength(1);

    for (const stepNumber of [1, 2]) {
      mockFilledIn = stepNumber === 1 ? SLACK : WEBHOOK;
      const menu: HTMLElement = await openMenu(stepNumber);
      await press(within(menu).getByRole("menuitem", { name: "Edit Step" }));
      await press(
        screen.getByRole("button", { name: "Save the filled in step" }),
      );
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    }
    expect(asked).toHaveLength(1);
  });
});
