/** @timezone UTC */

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
  RenderResult,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement, useState } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * The parts a new note is written with, each on its own: the composer that
 * opens from one line (EventNoteComposer), the gate that decides whether a
 * note may be written (getNoteCreateGate), what a private incident offers
 * (useFeedNoteComposer), the form (NoteComposer), the switch between a
 * private and a public note (NoteAudienceSwitch) and the line (NotePrompt).
 * On the events' own pages they are in FeedNoteComposer.test.tsx, and on the
 * Notes pages in EventNotes.test.tsx.
 */

const getListMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();

let currentPermissions: Array<string> = [];
let isMasterAdmin: boolean = true;
let currentProjectId: string | null = "10000000-0000-4000-8000-000000000001";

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

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      create: (...args: Array<unknown>): unknown => {
        return createMock(...args);
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): unknown => {
        if (!currentProjectId) {
          return null;
        }
        const ObjectIDClass: any = jest.requireActual(
          "../../../Types/ObjectID",
        ) as any;
        return new ObjectIDClass.default(currentProjectId);
      },
      getCurrentProject: (): null => {
        return null;
      },
      getCurrentPlan: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return currentPermissions;
      },
      getGlobalPermissions: (): null => {
        return null;
      },
      getProjectPermissions: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return isMasterAdmin;
      },
      getUserId: (): unknown => {
        const ObjectIDClass: any = jest.requireActual(
          "../../../Types/ObjectID",
        ) as any;
        return new ObjectIDClass.default(
          "80000000-0000-4000-8000-000000000001",
        );
      },
      getProfilePictureRoute: (): string => {
        return "/picture";
      },
      getName: (): string => {
        return "Maya Chen";
      },
      getEmail: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

jest.mock("../../../UI/Components/Markdown.tsx/MarkdownEditor", () => {
  const ReactModule: typeof React = jest.requireActual("react") as typeof React;
  return {
    __esModule: true,
    default: (props: {
      initialValue?: string;
      onChange?: (value: string) => void;
    }): ReactElement => {
      const [value, setValue] = ReactModule.useState<string>(
        props.initialValue || "",
      );
      return (
        <textarea
          aria-label="Note text"
          value={value}
          onChange={(event: React.ChangeEvent<HTMLTextAreaElement>) => {
            setValue(event.target.value);
            props.onChange?.(event.target.value);
          }}
        />
      );
    },
  };
});

import EventNoteComposer, {
  getNoteCreateGate,
  NoteCreateGate,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteComposer";
import { resetEventNoteDraftsForTests } from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteDraftStorage";
import { EventNoteKind } from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteKind";
import { getNotesCopy } from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNotesUtil";
import NoteAudienceSwitch, {
  ComponentProps as NoteAudienceSwitchProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NoteAudienceSwitch";
import NoteComposer, {
  ComponentProps as NoteComposerProps,
  NoteComposerValues,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NoteComposer";
import NotePrompt from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NotePrompt";
import AlertInternalNote from "../../../Models/DatabaseModels/AlertInternalNote";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentInternalNote from "../../../Models/DatabaseModels/IncidentInternalNote";
import IncidentNoteTemplate from "../../../Models/DatabaseModels/IncidentNoteTemplate";
import IncidentPublicNote from "../../../Models/DatabaseModels/IncidentPublicNote";
import ScheduledMaintenancePublicNote from "../../../Models/DatabaseModels/ScheduledMaintenancePublicNote";
import OneUptimeDate from "../../../Types/Date";
import HeldPermissionsUtil from "../../../Types/HeldPermissions";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import { PublicNoteNothingSentReason } from "../../../Types/StatusPage/PublicNoteReach";
import {
  PrivateRecordScope,
  PrivateRecordScopeContext,
} from "../../../UI/Utils/PrivateRecordScope";
import { MARKDOWN_UPLOADING_URL_PREFIX } from "../../../Utils/Markdown/MarkdownVideo";
import {
  closeComposer,
  EventPage,
  FeedParts,
  flush,
  HEADER_ACTION_ID,
  noteEditor,
  noteLine,
  openComposer,
  openPrivateNote,
  postedPayload,
  postNote,
  renderAndSettle,
  writeNote,
} from "./FeedNoteComposerHelpers";
import {
  answerPublicNoteReach,
  PublicNoteReachAsk,
} from "./PublicNoteReachAnswers";

const NOW: Date = new Date("2026-09-14T18:20:00.000Z");
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const INCIDENT_ID: string = "20000000-0000-4000-8000-000000001042";

function publicKind(): EventNoteKind<IncidentPublicNote> {
  return {
    modelType: IncidentPublicNote,
    visibility: "public",
    eventNoun: "incident",
    parentIdField: "incidentId",
    parentId: new ObjectID(INCIDENT_ID),
    subscriberNotifications: {
      isNotifyingByDefault: true,
      quietDescription: "Quiet because the incident was declared quietly.",
    },
    templates: { modelType: IncidentNoteTemplate },
  };
}

function privateKind(): EventNoteKind<IncidentInternalNote> {
  return {
    modelType: IncidentInternalNote,
    visibility: "private",
    eventNoun: "incident",
    parentIdField: "incidentId",
    parentId: new ObjectID(INCIDENT_ID),
    templates: { modelType: IncidentNoteTemplate },
  };
}

interface WriterProps {
  kind: EventNoteKind<BaseModel>;
  projectId?: ObjectID | null;
  // On an event's own page: at the top of its feed.
  isInFeed?: boolean;
  isOpenAtFirst?: boolean;
  onPosted?: () => void;
}

// The page around the composer: it holds whether it is open.
const Writer: FunctionComponent<WriterProps> = (
  props: WriterProps,
): ReactElement => {
  const [isOpen, setIsOpen] = useState<boolean>(props.isOpenAtFirst !== false);

  return (
    <EventNoteComposer<BaseModel>
      kind={props.kind}
      projectId={
        props.projectId === undefined
          ? new ObjectID(PROJECT_ID)
          : props.projectId
      }
      isOpen={isOpen}
      onOpenChange={setIsOpen}
      onPosted={() => {
        props.onPosted?.();
      }}
      feed={props.isInFeed ? {} : undefined}
    />
  );
};

beforeEach(() => {
  window.localStorage.clear();
  resetEventNoteDraftsForTests();
  currentPermissions = [Permission.ProjectOwner];
  isMasterAdmin = true;
  currentProjectId = PROJECT_ID;
  getListMock.mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 50,
  } as never);
  createMock.mockImplementation(async (...args: Array<unknown>) => {
    return { data: (args[0] as { model: BaseModel }).model };
  });
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(NOW.getTime());
  });
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  createMock.mockReset();
  jest.restoreAllMocks();
});

describe("EventNoteComposer", () => {
  test("saves the note in the project given, then tells the page", async () => {
    const onPosted: MockFunction = getJestMockFunction();

    await renderAndSettle(
      <Writer
        kind={publicKind() as unknown as EventNoteKind<BaseModel>}
        onPosted={() => {
          onPosted();
        }}
      />,
    );

    writeNote(openComposer(), "Saved here.");
    await postNote(openComposer());

    expect(postedPayload(createMock)["projectId"]).toMatchObject({
      value: PROJECT_ID,
    });
    expect(postedPayload(createMock)["incidentId"]).toMatchObject({
      value: INCIDENT_ID,
    });
    expect(onPosted).toHaveBeenCalledTimes(1);
    // Whether it stays open for the next one is the page's to say.
    expect(noteEditor(openComposer())).toHaveValue("");
  });

  test("posts nothing, says why and keeps the note, with no project to post in", async () => {
    await renderAndSettle(
      <Writer
        kind={privateKind() as unknown as EventNoteKind<BaseModel>}
        projectId={null}
      />,
    );

    writeNote(openComposer(), "Nowhere to go.");
    await postNote(openComposer());

    expect(createMock).not.toHaveBeenCalled();
    expect(screen.getByTestId("note-composer-error")).toHaveTextContent(
      "Select a project before posting a note.",
    );
    expect(noteEditor(openComposer())).toHaveValue("Nowhere to go.");
  });

  test("someone who may not write notes is told why where the composer would be", async () => {
    isMasterAdmin = false;
    currentPermissions = [Permission.Viewer];

    await renderAndSettle(
      <Writer kind={publicKind() as unknown as EventNoteKind<BaseModel>} />,
    );

    expect(screen.getByTestId("note-composer-locked")).toHaveTextContent(
      "You do not have permission to create",
    );
    expect(screen.queryByTestId("note-composer")).toBeNull();
    expect(screen.queryByTestId("note-composer-prompt")).toBeNull();
  });

  test("while a note is posted it is sent once, and neither closed nor discarded", async () => {
    let finishPost: () => void = (): void => {};
    createMock.mockImplementation(() => {
      return new Promise((resolve: (value: unknown) => void) => {
        finishPost = (): void => {
          resolve({ data: {} });
        };
      });
    });

    await renderAndSettle(
      <Writer kind={privateKind() as unknown as EventNoteKind<BaseModel>} />,
    );

    writeNote(openComposer(), "Slow network.");
    await postNote(openComposer());

    expect(openComposer()).toHaveAttribute("aria-busy", "true");
    expect(screen.getByTestId("note-composer-close")).toBeDisabled();
    expect(screen.getByTestId("note-draft-discard-button")).toBeDisabled();

    fireEvent.click(screen.getByTestId("note-composer-close"));
    fireEvent.click(screen.getByTestId("note-draft-discard-button"));
    fireEvent.keyDown(noteEditor(openComposer()), {
      key: "Enter",
      ctrlKey: true,
    });
    await flush();

    expect(noteEditor(openComposer())).toHaveValue("Slow network.");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(createMock).toHaveBeenCalledTimes(1);

    await act(async () => {
      finishPost();
    });
    await flush();

    expect(createMock).toHaveBeenCalledTimes(1);
    expect(openComposer()).toHaveAttribute("aria-busy", "false");
  });

  test("a refusal is said on the note that was refused, not on the other kind", async () => {
    createMock.mockRejectedValue(new Error("Refused.") as never);
    const view: RenderResult = await renderAndSettle(
      <Writer kind={privateKind() as unknown as EventNoteKind<BaseModel>} />,
    );

    writeNote(openComposer(), "For the team.");
    await postNote(openComposer());
    expect(screen.getByTestId("note-composer-error")).toBeInTheDocument();

    view.rerender(
      <Writer kind={publicKind() as unknown as EventNoteKind<BaseModel>} />,
    );
    await flush();
    expect(screen.queryByTestId("note-composer-error")).toBeNull();

    view.rerender(
      <Writer kind={privateKind() as unknown as EventNoteKind<BaseModel>} />,
    );
    await flush();
    expect(screen.getByTestId("note-composer-error")).toHaveTextContent(
      "Refused.",
    );
  });

  test("the line on a Notes page says who reads the note, and has the templates", async () => {
    await renderAndSettle(
      <Writer
        kind={privateKind() as unknown as EventNoteKind<BaseModel>}
        isOpenAtFirst={false}
      />,
    );

    const line: HTMLElement = screen.getByTestId("note-composer-prompt");
    expect(within(line).getByTestId("note-audience-chip")).toHaveTextContent(
      "Private",
    );
    expect(
      within(line).getByTestId("note-template-menu-button"),
    ).toBeInTheDocument();
  });

  test("the line in a feed has neither: the kinds are said there by its own buttons", async () => {
    await renderAndSettle(
      <Writer
        kind={privateKind() as unknown as EventNoteKind<BaseModel>}
        isInFeed={true}
        isOpenAtFirst={false}
      />,
    );

    const line: HTMLElement = screen.getByTestId("note-composer-prompt");
    expect(within(line).queryByTestId("note-audience-chip")).toBeNull();
    expect(within(line).queryByTestId("note-template-menu-button")).toBeNull();
  });

  /*
   * One filled button on a page (Docs/ux/README.md): an event's page has its
   * own at the top, the next state.
   */
  test("its button is the filled one on a Notes page, and a plain one in a feed", async () => {
    for (const [isInFeed, isFilled] of [
      [false, true],
      [true, false],
    ] as Array<[boolean, boolean]>) {
      await renderAndSettle(
        <Writer
          kind={privateKind() as unknown as EventNoteKind<BaseModel>}
          isInFeed={isInFeed}
        />,
      );
      writeNote(openComposer(), "Ready.");

      expect(
        screen.getByTestId("note-submit").className.includes("bg-indigo-600"),
      ).toBe(isFilled);
      cleanup();
      window.localStorage.clear();
      resetEventNoteDraftsForTests();
    }
  });
});

/*
 * A feed has no Notes page around it to ask where the note is shown
 * (#9735): its composer asks for itself, through the event's own API, once
 * it is opened, and says what is true - a status page, or why none, and who
 * is told, or why nobody - as the Notes page's composer does.
 */
describe("EventNoteComposer: what it promises of a status page", () => {
  const MAINTENANCE_ID: string = "50000000-0000-4000-8000-000000000042";

  function maintenanceKind(): EventNoteKind<BaseModel> {
    const kind: EventNoteKind<ScheduledMaintenancePublicNote> = {
      modelType: ScheduledMaintenancePublicNote,
      visibility: "public",
      eventNoun: "maintenance event",
      parentIdField: "scheduledMaintenanceId",
      parentId: new ObjectID(MAINTENANCE_ID),
      subscriberNotifications: {
        isNotifyingByDefault: true,
        quietDescription:
          "Unticked by default because status page subscribers were not notified when this maintenance event was created.",
      },
      statusPageReach: { apiPath: "/scheduled-maintenance" },
    };

    return kind as unknown as EventNoteKind<BaseModel>;
  }

  function lines(): Array<string> {
    const description: HTMLElement | null = screen.queryByTestId(
      "note-notify-description",
    );

    return description
      ? Array.from(description.querySelectorAll("p")).map(
          (line: HTMLParagraphElement): string => {
            return line.textContent || "";
          },
        )
      : [];
  }

  test("asks once, when it is opened, for its event, through the event's API", async () => {
    const asks: Array<PublicNoteReachAsk> = answerPublicNoteReach();

    await renderAndSettle(
      <Writer kind={maintenanceKind()} isInFeed={true} isOpenAtFirst={false} />,
    );
    // A feed is read far more often than it is written to.
    expect(asks).toEqual([]);

    fireEvent.click(noteLine());

    await waitFor(() => {
      expect(screen.getByTestId("note-audience").textContent).toBe(
        "Public·Visible on your status page",
      );
    });

    expect(asks).toEqual([
      {
        route: "/scheduled-maintenance/public-note-reach",
        eventId: MAINTENANCE_ID,
        headers: {},
      },
    ]);
    expect(lines()).toEqual([
      "Subscribers will be notified about this update as soon as you post it.",
    ]);
  });

  test("no page picked: no status page shows it yet, ticked or not, and where the note shows later", async () => {
    answerPublicNoteReach({
      nothingSentReason: PublicNoteNothingSentReason.NoStatusPages,
    });

    await renderAndSettle(<Writer kind={maintenanceKind()} isInFeed={true} />);
    const expected: Array<string> = [
      "No status page shows this maintenance event yet.",
      "Any status page that starts showing this maintenance event shows this note too, without notifying its subscribers.",
    ];

    await waitFor(() => {
      expect(lines()).toEqual(expected);
    });
    expect(screen.getByTestId("note-audience").textContent).toBe(
      "Public·No status page shows this maintenance event yet",
    );

    fireEvent.click(screen.getByTestId("note-notify-checkbox"));

    expect(lines()).toEqual(expected);
  });

  test("not published yet: says so, and where the note shows once it is", async () => {
    answerPublicNoteReach({
      nothingSentReason: PublicNoteNothingSentReason.NotPublishedYet,
    });

    await renderAndSettle(<Writer kind={maintenanceKind()} isInFeed={true} />);

    await waitFor(() => {
      expect(lines()).toEqual([
        "This maintenance event is not published on status pages yet.",
        "Any status page that starts showing this maintenance event shows this note too, without notifying its subscribers.",
      ]);
    });
  });

  test("a private note asks nothing", async () => {
    const asks: Array<PublicNoteReachAsk> = answerPublicNoteReach();

    await renderAndSettle(
      <Writer
        kind={
          {
            ...privateKind(),
            statusPageReach: { apiPath: "/incident" },
          } as unknown as EventNoteKind<BaseModel>
        }
        isInFeed={true}
      />,
    );

    expect(asks).toEqual([]);
  });

  test("someone who may not write the note is asked nothing for", async () => {
    isMasterAdmin = false;
    currentPermissions = [Permission.Viewer];
    const asks: Array<PublicNoteReachAsk> = answerPublicNoteReach();

    await renderAndSettle(<Writer kind={maintenanceKind()} isInFeed={true} />);

    expect(asks).toEqual([]);
  });
});

describe("getNoteCreateGate", () => {
  test("offers the note to whoever may create it", () => {
    const gate: NoteCreateGate = getNoteCreateGate(IncidentPublicNote);

    expect(gate).toEqual({ isShown: true, isDisabled: false });
  });

  test("locks it, saying which permission is missing, for someone who may only read", () => {
    isMasterAdmin = false;
    currentPermissions = [Permission.Viewer];

    const gate: NoteCreateGate = getNoteCreateGate(AlertInternalNote);

    expect(gate.isShown).toBe(true);
    expect(gate.isDisabled).toBe(true);
    expect(gate.tooltip).toMatch(/You do not have permission to create/);
  });

  test("offers nothing, and accuses nobody, while the permissions have not arrived", () => {
    isMasterAdmin = false;
    currentPermissions = [];

    expect(getNoteCreateGate(IncidentInternalNote)).toEqual({
      isShown: false,
      isDisabled: true,
    });
  });

  test("a project member may write every kind of note", () => {
    isMasterAdmin = false;
    currentPermissions = [Permission.ProjectMember];

    for (const modelType of [
      IncidentPublicNote,
      IncidentInternalNote,
      AlertInternalNote,
    ]) {
      expect(getNoteCreateGate(modelType).isDisabled).toBe(false);
    }
  });
});

/*
 * A private incident takes no public notes, and the switch's locked "Public"
 * says to use a private note - unless the reader may not write one either: a
 * member whose owning team may only view the incident (block 33) found "Use
 * a private note." over a private note that was locked too. The page's
 * private record scope (PrivateRecordScope) decides both.
 */
describe("on a private incident", () => {
  const FULL_REFUSAL: string =
    "This incident is private, so public notes cannot be added to it. Use a private note.";
  const PRIVATE_REASON: string =
    "This incident is private, so it is changed only with the permissions of the teams that own it, and Checkout SRE, your team that owns it, may not do this.";

  function privateIncidentPage(scope: PrivateRecordScope | null): ReactElement {
    return (
      <PrivateRecordScopeContext.Provider value={scope}>
        <EventPage
          actionLabel="Post Update"
          publicNoteKind={
            {
              ...publicKind(),
              isPrivateEvent: true,
            } as unknown as EventNoteKind<BaseModel>
          }
          privateNoteKind={privateKind() as unknown as EventNoteKind<BaseModel>}
          renderFeed={(parts: FeedParts): ReactElement => {
            return <main>{parts.noteComposer}</main>;
          }}
        />
      </PrivateRecordScopeContext.Provider>
    );
  }

  function scopeHolding(permissions: Array<Permission>): PrivateRecordScope {
    return {
      tableName: "Incident",
      held: HeldPermissionsUtil.fromRows({
        rows: permissions.map((permission: Permission): UserPermission => {
          return {
            _type: "UserPermission",
            permission: permission,
            labelIds: [],
            isBlockPermission: false,
          };
        }),
        globalPermissions: [],
      }),
      reason: PRIVATE_REASON,
    };
  }

  beforeEach(() => {
    isMasterAdmin = false;
    // Another team of theirs may change every incident.
    currentPermissions = [Permission.ProjectMember];
  });

  test.each<[string, PrivateRecordScope | null]>([
    ["whose team that owns it may", scopeHolding([Permission.IncidentMember])],
    ["on a page that has no such scope", null],
  ])(
    "a reader %s writes a private note, and Public says to use one",
    async (_name: string, scope: PrivateRecordScope | null) => {
      await renderAndSettle(privateIncidentPage(scope));

      expect(screen.getByTestId(HEADER_ACTION_ID)).toBeEnabled();
      await openPrivateNote();

      expect(screen.getByTestId("note-audience-public")).toHaveAttribute(
        "aria-disabled",
        "true",
      );
      expect(
        screen.getByTestId("note-audience-public"),
      ).toHaveAccessibleDescription(FULL_REFUSAL);
    },
  );

  test("one whose owning team may only view it has no line, and the header's button says that why", async () => {
    await renderAndSettle(
      privateIncidentPage(scopeHolding([Permission.Viewer])),
    );

    expect(screen.queryByTestId("note-composer-prompt")).toBeNull();

    const button: HTMLElement = screen.getByTestId(HEADER_ACTION_ID);
    expect(button).toBeDisabled();
    // Not that a private note is the way: it is not theirs to write either.
    expect(button).toHaveAttribute(
      "data-tooltip",
      `You do not have permission to create this Incident Internal Note. ${PRIVATE_REASON}`,
    );
  });
});

function composerValues(note: string = ""): NoteComposerValues {
  return { note, attachments: [], shouldNotify: true, postedAt: null };
}

describe("NoteComposer", () => {
  function renderForm(overrides: Partial<NoteComposerProps> = {}): {
    onSubmit: MockFunction;
    onCancel: MockFunction;
  } {
    const onSubmit: MockFunction = getJestMockFunction();
    const onCancel: MockFunction = getJestMockFunction();

    render(
      <NoteComposer
        mode="create"
        visibility="public"
        copy={getNotesCopy("public", "incident")}
        values={composerValues("Written.")}
        onChange={() => {}}
        editorKey="test"
        isAttachmentsEnabled={true}
        isPostedAtEditable={true}
        isSubmitting={false}
        onSubmit={() => {
          onSubmit();
        }}
        onCancel={() => {
          onCancel();
        }}
        leadingActions={<button type="button">Templates</button>}
        dataTestId="note-composer"
        {...overrides}
      />,
    );

    return { onSubmit, onCancel };
  }

  test("says who reads the note, and has the tools and the posting time", () => {
    renderForm();

    expect(screen.getByTestId("note-audience")).toHaveTextContent(
      "Visible on your status page",
    );
    const tools: HTMLElement = screen.getByTestId("note-composer-tools");
    expect(within(tools).getByText("Templates")).toBeInTheDocument();
    expect(within(tools).getByTestId("note-attach-button")).toBeInTheDocument();
    expect(
      within(tools).getByTestId("note-posted-at-button"),
    ).toHaveTextContent("Posted now");
  });

  test("a new note is closed, which keeps it; an edit is cancelled, which drops it", () => {
    renderForm();
    expect(screen.getByTestId("note-composer-close")).toHaveTextContent(
      "Close",
    );
    cleanup();

    const { onCancel } = renderForm({
      mode: "edit",
      isDraftSaved: true,
      onDiscardDraft: () => {},
    });
    expect(screen.getByTestId("note-composer-close")).toHaveTextContent(
      "Cancel",
    );
    // An edit is no draft: nothing says it is kept.
    expect(screen.queryByTestId("note-draft-saved")).toBeNull();
    expect(screen.queryByTestId("note-draft-discard-button")).toBeNull();

    fireEvent.click(screen.getByTestId("note-composer-close"));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  test("Ctrl+Enter and Cmd+Enter post it, and Enter alone does not", () => {
    const { onSubmit } = renderForm();
    const editor: HTMLElement = screen.getByLabelText("Note text");

    fireEvent.keyDown(editor, { key: "Enter" });
    expect(onSubmit).not.toHaveBeenCalled();

    fireEvent.keyDown(editor, { key: "Enter", ctrlKey: true });
    fireEvent.keyDown(editor, { key: "Enter", metaKey: true });
    expect(onSubmit).toHaveBeenCalledTimes(2);
  });

  test("Escape puts away an empty note only", () => {
    let calls: { onCancel: MockFunction } = renderForm();
    fireEvent.keyDown(screen.getByLabelText("Note text"), { key: "Escape" });
    expect(calls.onCancel).not.toHaveBeenCalled();
    cleanup();

    calls = renderForm({ values: composerValues("  \n") });
    fireEvent.keyDown(screen.getByLabelText("Note text"), { key: "Escape" });
    expect(calls.onCancel).toHaveBeenCalledTimes(1);
  });

  test("a note with a picture still uploading waits for it", () => {
    const { onSubmit } = renderForm({
      values: composerValues(
        `Look: ![Uploading shot.png…](${MARKDOWN_UPLOADING_URL_PREFIX}1)`,
      ),
    });

    expect(screen.getByTestId("note-submit")).toBeDisabled();
    fireEvent.keyDown(screen.getByLabelText("Note text"), {
      key: "Enter",
      ctrlKey: true,
    });
    expect(onSubmit).not.toHaveBeenCalled();
  });

  test("says a draft is saved only when told so, in a place a screen reader follows", () => {
    renderForm({ onDiscardDraft: () => {} });
    expect(screen.queryByTestId("note-draft-saved")).toBeNull();
    // There from the start, so the words put in it later are read out.
    expect(within(openComposer()).getByRole("status")).toBeEmptyDOMElement();
    // Discarding is offered all the same: the page holds the words.
    expect(screen.getByRole("button", { name: "Discard draft" })).toBeEnabled();
    cleanup();

    renderForm({ isDraftSaved: true, onDiscardDraft: () => {} });
    expect(within(openComposer()).getByRole("status")).toHaveTextContent(
      "Draft saved",
    );
  });

  test("a public note is edged in its colour whatever holds the focus, a private one is not", () => {
    renderForm();
    expect(openComposer()).toHaveClass("border-sky-200");
    cleanup();

    renderForm({
      visibility: "private",
      copy: getNotesCopy("private", "incident"),
    });
    expect(openComposer().className).not.toContain("sky");
  });
});

describe("NoteAudienceSwitch", () => {
  function renderSwitch(
    overrides: Partial<NoteAudienceSwitchProps> = {},
  ): MockFunction {
    const onSwitch: MockFunction = getJestMockFunction();

    render(
      <NoteAudienceSwitch
        current="private"
        isOtherStarted={false}
        onSwitch={() => {
          onSwitch();
        }}
        {...overrides}
      />,
    );

    return onSwitch;
  }

  test("names itself, says which kind is picked, and picks the other", () => {
    const onSwitch: MockFunction = renderSwitch();
    const group: HTMLElement = screen.getByRole("group", { name: "Note type" });

    expect(
      within(group).getByRole("button", { name: "Private", pressed: true }),
    ).toBeInTheDocument();
    const other: HTMLElement = within(group).getByRole("button", {
      name: "Public",
      pressed: false,
    });

    fireEvent.click(screen.getByTestId("note-audience-private"));
    expect(onSwitch).not.toHaveBeenCalled();
    fireEvent.click(other);
    expect(onSwitch).toHaveBeenCalledTimes(1);
  });

  test("says that the other kind was started", () => {
    renderSwitch({ isOtherStarted: true });

    expect(screen.getByTestId("note-audience-public")).toHaveTextContent(
      "Draft",
    );
    expect(screen.getByTestId("note-audience-private")).not.toHaveTextContent(
      "Draft",
    );
  });

  test("a kind that cannot be written says why, and picks nothing", () => {
    const onSwitch: MockFunction = renderSwitch({
      otherLockedReason: "This incident is private.",
      isOtherStarted: true,
    });
    const locked: HTMLElement = screen.getByTestId("note-audience-public");

    // Reachable, so its reason can be read.
    expect(locked).toBeEnabled();
    expect(locked).toHaveAttribute("aria-disabled", "true");
    expect(locked).toHaveAccessibleDescription("This incident is private.");
    // A draft nobody can open here is not pointed at.
    expect(locked).not.toHaveTextContent("Draft");

    fireEvent.click(locked);
    expect(onSwitch).not.toHaveBeenCalled();
  });

  test("while the note is posted, the kind stays what it was sent as", () => {
    const onSwitch: MockFunction = renderSwitch({ isDisabled: true });

    fireEvent.click(screen.getByTestId("note-audience-public"));
    expect(onSwitch).not.toHaveBeenCalled();
  });
});

describe("NotePrompt", () => {
  function renderLine(startedNote: string | null): MockFunction {
    const onOpen: MockFunction = getJestMockFunction();

    render(
      <NotePrompt
        prompt="Write a private note…"
        isStarted={startedNote !== null}
        startedNote={startedNote || ""}
        openButtonRef={React.createRef<HTMLButtonElement>()}
        onOpen={() => {
          onOpen();
        }}
      />,
    );

    return onOpen;
  }

  test("asks for a note, and opens pressed anywhere", () => {
    const onOpen: MockFunction = renderLine(null);

    fireEvent.click(screen.getByText("Write a private note…"));
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("note-draft-pill")).toBeNull();
  });

  test("shows the first words of a note that was started, without its marks", () => {
    renderLine("## Rolled back\n\nThe deploy of 18:05 was the cause.");

    expect(noteLine()).toHaveTextContent("Draft");
    expect(noteLine()).toHaveTextContent("Rolled back");
    expect(noteLine()).not.toHaveTextContent("#");
    expect(noteLine()).not.toHaveTextContent("The deploy of 18:05");
    expect(noteLine()).not.toHaveTextContent("Write a private note");
  });

  test("a draft with no words of its own, a picture or a file, still says Draft", () => {
    renderLine("");

    expect(noteLine()).toHaveTextContent("Draft");
    expect(noteLine()).toHaveTextContent("Write a private note…");
  });
});

test("closed and opened again, the note and the cursor are where they were", async () => {
  await renderAndSettle(
    <Writer
      kind={privateKind() as unknown as EventNoteKind<BaseModel>}
      isInFeed={true}
    />,
  );

  writeNote(openComposer(), "Half a note.");
  await closeComposer(openComposer());
  expect(document.activeElement).toBe(noteLine());

  fireEvent.click(noteLine());
  await flush();
  expect(noteEditor(openComposer())).toHaveValue("Half a note.");
  expect(document.activeElement).toBe(noteEditor(openComposer()));
});
