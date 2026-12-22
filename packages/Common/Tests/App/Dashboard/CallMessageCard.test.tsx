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
  waitFor,
  within,
} from "@testing-library/react";
import fs from "fs";
import path from "path";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * WHAT A PROJECT'S ON-CALL CALLS SAY ABOUT THEIR INCIDENT OR ALERT (#12547),
 * in Project Settings > Notification Channels' More settings.
 *
 * The card shows the project's call message as written - or that calls
 * say the title - and under it the call it makes for an example incident:
 * who calls, the headline, the keys, then the message, marked. Edit Call
 * Message opens one box with the values a call can say a click away, and
 * the same call under it, following the typing; a variable no call can
 * say, or a message too long to keep, is refused there, in the reader's
 * language, before anything is sent. Only a Project Owner or Project
 * Admin may change it. The real card, detail and form are drawn; only the
 * network, the permission snapshot and the reader's words are stood in for.
 */

jest.setTimeout(60000);

const mockReader: { language: string; words: Record<string, unknown> } = {
  language: "en",
  words: {},
};

jest.mock("../../../UI/Utils/Translation", () => {
  const lookup: (text: string | undefined) => string | undefined = (
    text: string | undefined,
  ): string | undefined => {
    if (typeof text !== "string" || !text) {
      return text;
    }

    const value: unknown = mockReader.words[text];

    return typeof value === "string" && value ? value : text;
  };

  return {
    __esModule: true,
    default: () => {
      return {
        language: mockReader.language,
        translateString: lookup,
        translateValue: (value: unknown): unknown => {
          return typeof value === "string" ? lookup(value) : value;
        },
      };
    },
  };
});

const getItemMock: MockFunction = getJestMockFunction();
const saveMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return saveMock(...args);
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return saveMock(...args);
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

import CallMessageCard from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/CallMessageCard";
import CallMessagePreview from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/CallMessagePreview";
import {
  CALL_MESSAGE_COPY,
  CALL_MESSAGE_PLACE,
  CALL_MESSAGE_PREVIEW_TEST_ID,
  CALL_MESSAGE_SAMPLE_PROJECT_NAME,
  CALL_MESSAGE_SAMPLE_RECORD,
  CALL_MESSAGE_TEST_ID,
  CALL_MESSAGE_TITLE,
  CallMessagePreview as CallMessagePreviewWords,
  getCallMessageFoldedItem,
  getCallMessagePreview,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/CallMessageWords";
import Project from "../../../Models/DatabaseModels/Project";
import URL from "../../../Types/API/URL";
import { Say } from "../../../Types/Call/CallRequest";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { FoldedSectionItem } from "../../../UI/Components/FoldedSection/FoldedSectionItem";
import PermissionUtil from "../../../UI/Utils/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import UserUtil from "../../../UI/Utils/User";
import { buildOnCallPageCallData } from "../../../Utils/Call/OnCallPageCall";
import {
  CALL_MESSAGE_MAX_LENGTH,
  CALL_MESSAGE_SAMPLE_VALUES,
  CALL_MESSAGE_TEMPLATE_MAX_LENGTH,
  CALL_MESSAGE_TEMPLATE_VARIABLES,
  CallMessageVariable,
} from "../../../Utils/Call/OnCallPageCallMessage";

const PROJECT_ID: string = "12547000-0000-4000-8000-0000000000d1";
const PROJECT_NAME: string = "Northwind Payments";

const MESSAGE: string = "{{severity}} on {{resourcesAffected}}. {{title}}.";
const SAID: string =
  "Critical Incident on Checkout API, payments-db. Checkout API is offline.";
const LEAD: string = `This is a call from ${PROJECT_NAME}. A new Critical Incident has been created: INC-42. Press 1 to acknowledge, or 2 to escalate.`;

const LOCALES: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

function readWords(language: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES, `${language}.json`), "utf8"),
  ) as Record<string, unknown>;
}

let stored: Record<string, unknown> = {};

interface ItemCall {
  modelType: unknown;
  id: ObjectID;
  select: Record<string, unknown>;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 12; i++) {
      await Promise.resolve();
    }
  });
}

function permit(permissions: Array<Permission>): void {
  getJestSpyOn(PermissionUtil, "getAllPermissions").mockReturnValue(
    permissions,
  );
  getJestSpyOn(PermissionGate, "hasPermissionSnapshot").mockReturnValue(true);
}

const changes: Array<string | null> = [];

async function renderCard(): Promise<HTMLElement> {
  render(
    <CallMessageCard
      projectId={new ObjectID(PROJECT_ID)}
      onChange={(message: string | null) => {
        changes.push(message);
      }}
    />,
  );
  await flush();

  await waitFor(() => {
    expect(screen.getByTestId(`${CALL_MESSAGE_TEST_ID}-summary`)).toBeVisible();
  });

  return screen.getByTestId(CALL_MESSAGE_TEST_ID);
}

async function openEditor(): Promise<HTMLElement> {
  fireEvent.click(
    screen.getByRole("button", {
      name:
        (mockReader.words[CALL_MESSAGE_COPY.button] as string) ||
        CALL_MESSAGE_COPY.button,
    }),
  );
  await flush();

  let dialog: HTMLElement | null = null;

  await waitFor(() => {
    dialog = screen.getByRole("dialog");
    expect(dialog).toBeVisible();
  });

  return dialog as unknown as HTMLElement;
}

// The message's box in the open editor.
function messageBox(dialog: HTMLElement): HTMLTextAreaElement {
  const box: HTMLTextAreaElement | null = dialog.querySelector("textarea");

  expect(box).not.toBeNull();

  return box!;
}

async function type(dialog: HTMLElement, value: string): Promise<void> {
  fireEvent.change(messageBox(dialog), { target: { value: value } });
  await flush();
}

function previewIn(container: HTMLElement): HTMLElement {
  return within(container).getByTestId(CALL_MESSAGE_PREVIEW_TEST_ID);
}

function saidIn(container: HTMLElement): HTMLElement {
  return within(previewIn(container)).getByTestId(
    `${CALL_MESSAGE_PREVIEW_TEST_ID}-said`,
  );
}

// What was sent to be saved, as the form hands it to the API.
function savedMessages(): Array<unknown> {
  return saveMock.mock.calls.map((call: Array<unknown>): unknown => {
    const request: { model?: Project; data?: Record<string, unknown> } =
      call[0] as { model?: Project; data?: Record<string, unknown> };

    return request.model
      ? request.model.callMessageTemplate
      : request.data?.["callMessageTemplate"];
  });
}

beforeEach(() => {
  stored = {};
  changes.length = 0;
  mockReader.language = "en";
  mockReader.words = {};

  getItemMock.mockReset();
  getItemMock.mockImplementation(async (): Promise<unknown> => {
    const project: Project = new Project();
    project._id = PROJECT_ID;
    Object.assign(project, stored);
    return project;
  });

  saveMock.mockReset();
  saveMock.mockImplementation(async (): Promise<unknown> => {
    return { data: {} };
  });

  getJestSpyOn(UserUtil, "isMasterAdmin").mockReturnValue(false);
  permit([Permission.ProjectOwner]);

  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockImplementation(
    (): ObjectID => {
      return new ObjectID(PROJECT_ID);
    },
  );
  getJestSpyOn(ProjectUtil, "getCurrentProject").mockImplementation(
    (): Project => {
      const project: Project = new Project();
      project._id = PROJECT_ID;
      project.name = PROJECT_NAME;
      return project;
    },
  );
  getJestSpyOn(ProjectUtil, "getCurrentPlan").mockReturnValue(null);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("what the sample call says (getCallMessagePreview)", () => {
  test("with no message: who calls, the headline, the keys, then the title", () => {
    for (const template of [null, undefined, "", "   \n "]) {
      const preview: CallMessagePreviewWords = getCallMessagePreview(
        template,
        PROJECT_NAME,
      );

      expect(preview).toEqual({
        lead: LEAD,
        said: CALL_MESSAGE_SAMPLE_VALUES[CallMessageVariable.Title],
        isMessage: false,
        isCut: false,
        isSkippingSaid: false,
      });
    }
  });

  test("with a message: the message, filled in from the example incident, where the title was", () => {
    const preview: CallMessagePreviewWords = getCallMessagePreview(
      MESSAGE,
      PROJECT_NAME,
    );

    expect(preview.lead).toBe(LEAD);
    expect(preview.said).toBe(SAID);
    expect(preview.isMessage).toBe(true);
    expect(preview.isCut).toBe(false);
    expect(preview.isSkippingSaid).toBe(true);
  });

  test("is what the call's own builder says after the keys for the same incident and message", () => {
    for (const template of [
      MESSAGE,
      "{{number}} is {{state}}: {{description}}",
      "Wake up: the shop is down.",
      "{{monitorName}} is down.",
      null,
    ]) {
      const afterKeys: Say | undefined = (
        buildOnCallPageCallData({
          record: { ...CALL_MESSAGE_SAMPLE_RECORD },
          projectName: PROJECT_NAME,
          messageTemplate: template,
          responseUrl: URL.fromString("https://oneuptime.example.com/a"),
        }) as Array<Say>
      ).find((item: Say): boolean => {
        return Boolean(item.afterPrompt);
      });

      expect(getCallMessagePreview(template, PROJECT_NAME).said).toBe(
        afterKeys?.sayMessage,
      );
    }
  });

  test("a sentence naming something a record does not have is skipped, and said to be", () => {
    const preview: CallMessagePreviewWords = getCallMessagePreview(
      "{{monitorName}} is down. {{title}}.",
    );

    expect(preview.said).toBe("Checkout API is offline.");
    expect(preview.isMessage).toBe(true);
    expect(preview.isSkippingSaid).toBe(true);
  });

  test("a message with nothing left to say says the title, and why", () => {
    for (const template of ["...", "{{monitorName}}", "{{ }} !"]) {
      const preview: CallMessagePreviewWords = getCallMessagePreview(template);

      expect(preview.said).toBe(
        CALL_MESSAGE_SAMPLE_VALUES[CallMessageVariable.Title],
      );
      expect(preview.isMessage).toBe(false);
      expect(preview.isSkippingSaid).toBe(true);
    }
  });

  test("a message naming no value has no sentence to skip, and says nothing of it", () => {
    const preview: CallMessagePreviewWords = getCallMessagePreview(
      "Wake up: the shop is down.",
    );

    expect(preview.said).toBe("Wake up: the shop is down.");
    expect(preview.isSkippingSaid).toBe(false);
  });

  test("a message longer than a call says is cut after a whole word, and said to be", () => {
    const long: string = `${"The checkout is failing for customers in Europe. ".repeat(4)}{{title}}.`;
    const preview: CallMessagePreviewWords = getCallMessagePreview(long);

    expect(preview.isCut).toBe(true);
    expect(preview.said.length).toBeLessThanOrEqual(CALL_MESSAGE_MAX_LENGTH);
    expect(preview.said.endsWith("…")).toBe(true);
    expect(getCallMessagePreview("The checkout is failing.").isCut).toBe(false);
  });

  test("from the example project, while the page knows none", () => {
    expect(getCallMessagePreview(MESSAGE).lead).toContain(
      `This is a call from ${CALL_MESSAGE_SAMPLE_PROJECT_NAME}.`,
    );
  });
});

describe("the sample call, drawn", () => {
  test("the call's words in English, the message marked and set apart in its own direction", () => {
    render(
      <CallMessagePreview template={MESSAGE} projectName={PROJECT_NAME} />,
    );

    const preview: HTMLElement = screen.getByTestId(
      CALL_MESSAGE_PREVIEW_TEST_ID,
    );
    const call: HTMLElement = within(preview).getByTestId(
      `${CALL_MESSAGE_PREVIEW_TEST_ID}-call`,
    );
    const said: HTMLElement = saidIn(document.body);

    expect(preview).toHaveTextContent(CALL_MESSAGE_COPY.previewLabel);
    expect(call).toHaveTextContent(`“${LEAD} ${SAID}”`);
    expect(call).toHaveAttribute("dir", "ltr");
    expect(said.tagName).toBe("MARK");
    expect(said).toHaveTextContent(SAID);
    expect(said).toHaveAttribute("dir", "auto");
    expect(said).toHaveAttribute("data-is-message", "true");
    expect(said).not.toHaveAttribute("lang");
    expect(said.closest("[lang='en']")).toBeNull();
    // OneUptime's words are English, as the sample call is.
    expect(call.querySelectorAll("[lang='en']")[0]!).toHaveTextContent(LEAD);
  });

  test("the incident's number is never broken across lines", () => {
    render(
      <CallMessagePreview
        template="{{number}}: {{title}}"
        projectName={PROJECT_NAME}
      />,
    );

    const call: HTMLElement = screen.getByTestId(
      `${CALL_MESSAGE_PREVIEW_TEST_ID}-call`,
    );
    const numbers: Array<Element> = Array.from(
      call.querySelectorAll(".whitespace-nowrap"),
    );

    // Once in the headline, once in the message.
    expect(
      numbers.map((element: Element): string | null => {
        return element.textContent;
      }),
    ).toEqual(["INC-42", "INC-42"]);
  });

  test("with no message: the title, marked as what a message takes the place of, and no notes", () => {
    render(<CallMessagePreview template={null} />);

    const said: HTMLElement = saidIn(document.body);

    expect(said).toHaveTextContent(
      CALL_MESSAGE_SAMPLE_VALUES[CallMessageVariable.Title],
    );
    expect(said).toHaveAttribute("data-is-message", "false");
    expect(
      screen.queryByTestId(`${CALL_MESSAGE_PREVIEW_TEST_ID}-skipped`),
    ).toBeNull();
    expect(
      screen.queryByTestId(`${CALL_MESSAGE_PREVIEW_TEST_ID}-cut`),
    ).toBeNull();
  });

  test("says that a sentence is skipped for a missing value, and where a long message is cut", () => {
    render(
      <CallMessagePreview
        template={`${"Payments are failing in every region we serve. ".repeat(4)}{{title}}`}
      />,
    );

    expect(
      screen.getByTestId(`${CALL_MESSAGE_PREVIEW_TEST_ID}-skipped`),
    ).toHaveTextContent(CALL_MESSAGE_COPY.skippedSentences);
    expect(
      screen.getByTestId(`${CALL_MESSAGE_PREVIEW_TEST_ID}-cut`),
    ).toHaveTextContent("Calls say up to 150 characters of the message.");
  });

  test("whatever the message holds is drawn as text", () => {
    render(
      <CallMessagePreview
        template={'<img src=x onerror="alert(1)"> {{title}}'}
      />,
    );

    expect(saidIn(document.body)).toHaveTextContent(
      '<img src=x onerror="alert(1)"> Checkout API is offline',
    );
    expect(
      screen.getByTestId(CALL_MESSAGE_PREVIEW_TEST_ID).querySelector("img"),
    ).toBeNull();
  });
});

describe("the card", () => {
  test("says what it is for, at its own place on the page", async () => {
    const card: HTMLElement = await renderCard();

    expect(within(card).getByText(CALL_MESSAGE_TITLE)).toBeVisible();
    expect(
      within(card).getByText(CALL_MESSAGE_COPY.cardDescription),
    ).toBeVisible();
    // A link to it opens More settings at it.
    expect(card.querySelector(`#${CALL_MESSAGE_PLACE}`)).not.toBeNull();
    expect(CALL_MESSAGE_PLACE).toBe("call-message");
  });

  test("reads the project's own column; with no message, says calls say the title, and shows that call", async () => {
    const card: HTMLElement = await renderCard();
    const call: ItemCall = getItemMock.mock.calls[0]![0] as ItemCall;

    expect(call.modelType).toBe(Project);
    expect(call.id.toString()).toBe(PROJECT_ID);
    expect(call.select).toEqual(
      expect.objectContaining({ callMessageTemplate: true }),
    );
    expect(
      within(card).getByTestId(`${CALL_MESSAGE_TEST_ID}-none`),
    ).toHaveTextContent(CALL_MESSAGE_COPY.noMessage);
    expect(saidIn(card)).toHaveTextContent(
      CALL_MESSAGE_SAMPLE_VALUES[CallMessageVariable.Title],
    );
    expect(previewIn(card)).toHaveTextContent(
      `This is a call from ${PROJECT_NAME}.`,
    );
    expect(changes).toEqual([null]);
  });

  test("a message: as written, lines and all, and the call it makes", async () => {
    stored = {
      callMessageTemplate: "{{severity}} on {{resourcesAffected}}.\n{{title}}",
    };

    const card: HTMLElement = await renderCard();
    const written: HTMLElement = within(card).getByTestId(
      `${CALL_MESSAGE_TEST_ID}-written`,
    );

    expect(written.textContent).toBe(
      "{{severity}} on {{resourcesAffected}}.\n{{title}}",
    );
    expect(written).toHaveClass("whitespace-pre-wrap");
    expect(written).toHaveAttribute("dir", "auto");
    expect(
      within(card).queryByTestId(`${CALL_MESSAGE_TEST_ID}-none`),
    ).toBeNull();
    // Each line a sentence; the last ends as the project wrote it.
    expect(saidIn(card).textContent).toBe(
      "Critical Incident on Checkout API, payments-db. Checkout API is offline",
    );
    expect(changes).toEqual([
      "{{severity}} on {{resourcesAffected}}.\n{{title}}",
    ]);
  });

  test("a blank message reads as none, as a call takes it", async () => {
    stored = { callMessageTemplate: "  \n " };

    const card: HTMLElement = await renderCard();

    expect(
      within(card).getByTestId(`${CALL_MESSAGE_TEST_ID}-none`),
    ).toBeVisible();
    expect(changes).toEqual([null]);
  });
});

describe("who may change it", () => {
  test.each([[Permission.ProjectOwner], [Permission.ProjectAdmin]])(
    "a %s: Edit Call Message",
    async (permission: Permission) => {
      permit([permission]);

      await renderCard();

      expect(
        screen.getByRole("button", { name: CALL_MESSAGE_COPY.button }),
      ).toBeEnabled();
    },
  );

  test("anybody else sees the button locked, as the server would refuse the save", async () => {
    permit([Permission.ProjectMember]);

    await renderCard();

    expect(
      screen.getByRole("button", { name: CALL_MESSAGE_COPY.button }),
    ).toBeDisabled();
  });
});

describe("the editor", () => {
  test("one box with an example, the values a call can say, and the call under it", async () => {
    await renderCard();

    const dialog: HTMLElement = await openEditor();
    const box: HTMLTextAreaElement = messageBox(dialog);

    expect(box).toHaveAttribute("placeholder", CALL_MESSAGE_COPY.placeholder);
    expect(dialog).toHaveTextContent(CALL_MESSAGE_COPY.fieldTitle);
    // Empty is an answer of its own: the title.
    expect(dialog).not.toHaveTextContent("Optional");

    const variables: HTMLElement =
      within(dialog).getByTestId("template-variables");

    expect(variables).toHaveTextContent(CALL_MESSAGE_COPY.variablesDescription);

    for (const variable of CALL_MESSAGE_TEMPLATE_VARIABLES) {
      expect(variables).toHaveTextContent(variable.description);
    }

    expect(saidIn(dialog)).toHaveAttribute("data-is-message", "false");
  });

  test("the call under the box follows what is typed", async () => {
    await renderCard();

    const dialog: HTMLElement = await openEditor();

    await type(dialog, MESSAGE);

    expect(saidIn(dialog)).toHaveTextContent(SAID);
    expect(saidIn(dialog)).toHaveAttribute("data-is-message", "true");

    await type(dialog, "{{number}} is {{state}}.");

    expect(saidIn(dialog)).toHaveTextContent("INC-42 is Created.");

    await type(dialog, "");

    expect(saidIn(dialog)).toHaveTextContent(
      CALL_MESSAGE_SAMPLE_VALUES[CallMessageVariable.Title],
    );
  });

  test("a message is saved as typed", async () => {
    await renderCard();

    const dialog: HTMLElement = await openEditor();

    await type(dialog, MESSAGE);

    fireEvent.click(
      within(dialog).getByRole("button", { name: "Save Changes" }),
    );

    await waitFor(() => {
      expect(saveMock).toHaveBeenCalledTimes(1);
    });

    expect(savedMessages()).toEqual([MESSAGE]);
  });

  test("a variable no call can say is refused, by its name, and nothing is sent", async () => {
    await renderCard();

    const dialog: HTMLElement = await openEditor();

    await type(dialog, "{{monitorName}} is down. {{title}}.");

    // The sample call skips the sentence, as a call would.
    expect(saidIn(dialog)).toHaveTextContent("Checkout API is offline.");

    fireEvent.click(
      within(dialog).getByRole("button", { name: "Save Changes" }),
    );
    await flush();

    expect(
      await within(dialog).findByText(
        "{{monitorName}} is not something a call can say. Pick a variable from Template variables, or take it out.",
      ),
    ).toBeVisible();
    expect(saveMock).not.toHaveBeenCalled();
  });

  test(`past ${CALL_MESSAGE_TEMPLATE_MAX_LENGTH} characters it is refused, saying how many it holds`, async () => {
    await renderCard();

    const dialog: HTMLElement = await openEditor();

    await type(dialog, "a ".repeat(251));

    fireEvent.click(
      within(dialog).getByRole("button", { name: "Save Changes" }),
    );
    await flush();

    expect(
      await within(dialog).findByText(
        "A call message holds up to 500 characters. Make it shorter.",
      ),
    ).toBeVisible();
    expect(saveMock).not.toHaveBeenCalled();
  });

  test("a message that can be kept but is longer than a call says is saved, and the call says where it stops", async () => {
    await renderCard();

    const dialog: HTMLElement = await openEditor();
    const long: string = `${"Payments are failing in every region we serve. ".repeat(4)}{{title}}`;

    await type(dialog, long);

    expect(
      within(dialog).getByTestId(`${CALL_MESSAGE_PREVIEW_TEST_ID}-cut`),
    ).toHaveTextContent("Calls say up to 150 characters of the message.");

    fireEvent.click(
      within(dialog).getByRole("button", { name: "Save Changes" }),
    );

    await waitFor(() => {
      expect(saveMock).toHaveBeenCalledTimes(1);
    });

    expect(savedMessages()).toEqual([long]);
  });
});

describe("in the reader's language", () => {
  beforeEach(() => {
    mockReader.language = "de";
    mockReader.words = readWords("de");
  });

  test("the card and the sample call's notes in German; the call itself, and the message, as said", async () => {
    stored = {
      callMessageTemplate: "{{monitorName}} ist ausgefallen. {{title}}.",
    };

    const card: HTMLElement = await renderCard();
    const german: Record<string, unknown> = mockReader.words;

    expect(card).toHaveTextContent(german[CALL_MESSAGE_TITLE] as string);
    expect(card).toHaveTextContent(
      german[CALL_MESSAGE_COPY.cardDescription] as string,
    );
    expect(previewIn(card)).toHaveTextContent(
      german[CALL_MESSAGE_COPY.previewLabel] as string,
    );
    expect(
      within(card).getByTestId(`${CALL_MESSAGE_PREVIEW_TEST_ID}-skipped`),
    ).toHaveTextContent(german[CALL_MESSAGE_COPY.skippedSentences] as string);
    // What the call says is the call's own: English here, as the sample says.
    expect(previewIn(card)).toHaveTextContent(LEAD);
    expect(saidIn(card)).toHaveTextContent("Checkout API is offline.");
  });

  test("the editor refuses a variable no call can say in German", async () => {
    await renderCard();

    const dialog: HTMLElement = await openEditor();

    await type(dialog, "{{monitorName}} ist ausgefallen.");

    fireEvent.click(
      within(dialog)
        .getAllByRole("button")
        .find((button: HTMLElement): boolean => {
          return button.getAttribute("type") === "submit";
        })!,
    );
    await flush();

    expect(
      await within(dialog).findByText(
        "{{monitorName}} kann ein Anruf nicht sagen. Wählen Sie eine Variable unter Vorlagenvariablen, oder entfernen Sie sie.",
      ),
    ).toBeVisible();
    expect(saveMock).not.toHaveBeenCalled();
  });
});

describe("as More settings' folded header names it", () => {
  test("unset while calls say the title", () => {
    for (const value of [null, undefined, "", "  \n ", 42, { text: "x" }]) {
      const item: FoldedSectionItem = getCallMessageFoldedItem(value);

      expect(item.title).toBe(CALL_MESSAGE_TITLE);
      expect(item.key).toBe(CALL_MESSAGE_PLACE);
      expect(item.isSet).toBe(false);
      expect(item.value).toBeUndefined();
    }
  });

  test("set once the project keeps a message - which is a paragraph, never shown there", () => {
    const item: FoldedSectionItem = getCallMessageFoldedItem(MESSAGE);

    expect(item.isSet).toBe(true);
    expect(item.value).toBeUndefined();
  });
});
