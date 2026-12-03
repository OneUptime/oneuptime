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
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import FileModel from "../../../../Common/Models/DatabaseModels/File";
import MimeType from "../../../../Common/Types/File/MimeType";
import IncidentInternalNote from "../../../../Common/Models/DatabaseModels/IncidentInternalNote";
import IncidentPublicNote from "../../../../Common/Models/DatabaseModels/IncidentPublicNote";
import ObjectID from "../../../../Common/Types/ObjectID";
import Permission from "../../../../Common/Types/Permission";

const createMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const postMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
        i18n: { language: "en" },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      create: (...args: Array<unknown>) => {
        return createMock(...args);
      },
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>) => {
        return postMock(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return err instanceof Error ? err.message : String(err);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): ObjectID => {
        return new ObjectID("00000000-0000-4000-8000-000000000001");
      },
      getCurrentProject: () => {
        return {
          id: new ObjectID("00000000-0000-4000-8000-000000000001"),
        };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return true;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return [
          {
            permission: Permission.ProjectOwner,
          },
        ];
      },
      getProjectPermissions: () => {
        return {
          permissions: [
            {
              permission: Permission.ProjectOwner,
            },
          ],
        };
      },
    },
  };
});

jest.mock("../../../UI/Components/Markdown.tsx/MarkdownEditor", () => {
  return {
    __esModule: true,
    default: (props: {
      initialValue?: string;
      placeholder?: string;
      onChange?: (value: string) => void;
    }): ReactElement => {
      return (
        <textarea
          aria-label="Note text"
          placeholder={props.placeholder}
          value={props.initialValue || ""}
          onChange={(event: React.ChangeEvent<HTMLTextAreaElement>) => {
            props.onChange?.(event.target.value);
          }}
        />
      );
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Incident/SubscriberAudienceSummary",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="subscriber-audience-summary" />;
      },
    };
  },
);

import {
  clearEventNoteDraft,
  EventNoteDraftKey,
  loadEventNoteDraft,
  RestoredEventNoteDraft,
  saveEventNoteDraft,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteDraftStorage";
import useHeroPostUpdate, {
  HeroPostUpdateControls,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/useHeroPostUpdate";
import { EventNoteKind } from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteKind";

const INCIDENT_ID: ObjectID = new ObjectID(
  "00000000-0000-4000-8000-000000000777",
);

function buildPublicKind(): EventNoteKind<IncidentPublicNote> {
  return {
    modelType: IncidentPublicNote,
    visibility: "public",
    eventNoun: "incident",
    parentIdField: "incidentId",
    parentId: INCIDENT_ID,
    subscriberNotifications: {
      isNotifyingByDefault: true,
      quietDescription: "Notifies nobody.",
    },
    statusPageReach: {
      apiPath: "/incident",
    },
  };
}

function buildPrivateKind(): EventNoteKind<IncidentInternalNote> {
  return {
    modelType: IncidentInternalNote,
    visibility: "private",
    eventNoun: "incident",
    parentIdField: "incidentId",
    parentId: INCIDENT_ID,
  };
}

interface HarnessProps {
  onPosted?: () => void;
}

const HeroPostUpdateComposerHarness: React.FunctionComponent<HarnessProps> = (
  props: HarnessProps,
): ReactElement => {
  const controls: HeroPostUpdateControls = useHeroPostUpdate({
    actionId: "incident-post-update-btn",
    actionLabel: "Post Update",
    dialogTitle: "Post Update",
    publicNoteKind: buildPublicKind(),
    privateNoteKind: buildPrivateKind(),
    onPosted: props.onPosted || (() => {}),
  });

  return (
    <div>
      <button
        type="button"
        data-testid="open-hero-composer"
        onClick={controls.openComposer}
      >
        Open
      </button>
      {controls.dialog}
    </div>
  );
};

describe("EventNoteDraftStorage (#11992)", () => {
  beforeEach(() => {
    window.sessionStorage.clear();
  });

  afterEach(() => {
    window.sessionStorage.clear();
  });

  test("persists and rehydrates text, attachments, and notify preference", () => {
    const file: FileModel = new FileModel();
    file._id = "00000000-0000-4000-8000-000000000901";
    file.id = new ObjectID("00000000-0000-4000-8000-000000000901");
    file.name = "trace.png";
    file.fileType = MimeType.png;

    const key: EventNoteDraftKey = {
      recordType: "incidentId",
      recordId: INCIDENT_ID.toString(),
      visibility: "public",
    };

    saveEventNoteDraft(key, {
      note: "Investigating elevated 502s in us-east-1.",
      attachments: [file],
      shouldNotify: false,
    });

    const restored: RestoredEventNoteDraft | null = loadEventNoteDraft(key);
    expect(restored).not.toBeNull();
    expect(restored?.note).toBe("Investigating elevated 502s in us-east-1.");
    expect(restored?.shouldNotify).toBe(false);
    expect(restored?.attachments).toHaveLength(1);
    expect(restored?.attachments[0]?.id?.toString()).toBe(
      "00000000-0000-4000-8000-000000000901",
    );
    expect(restored?.attachments[0]?.name).toBe("trace.png");

    // Blank draft removes the stored key automatically.
    saveEventNoteDraft(key, { note: "   ", attachments: [] });
    expect(loadEventNoteDraft(key)).toBeNull();

    // Explicit clear removes stored key.
    saveEventNoteDraft(key, { note: "Keep", attachments: [] });
    clearEventNoteDraft(key);
    expect(loadEventNoteDraft(key)).toBeNull();
  });
});

describe("Hero Post Update draft protection & audience clarity (#11992)", () => {
  beforeEach(() => {
    window.sessionStorage.clear();
    createMock.mockReset();
    getListMock.mockReset();
    postMock.mockReset();

    createMock.mockResolvedValue({ data: {} } as never);
    getListMock.mockResolvedValue({ data: [], count: 0 } as never);
    postMock.mockResolvedValue({
      data: {
        shownOnStatusPageCount: 1,
        notifyingStatusPageCount: 1,
      },
    } as never);
  });

  afterEach(() => {
    cleanup();
    window.sessionStorage.clear();
    jest.restoreAllMocks();
  });

  test("switching Public <-> Private keeps every typed word and updates audience clarity notice", async () => {
    render(<HeroPostUpdateComposerHarness />);

    await act(async () => {
      fireEvent.click(screen.getByTestId("open-hero-composer"));
    });

    const dialog: HTMLElement = screen.getByRole("dialog");
    const editor: HTMLTextAreaElement = within(dialog).getByLabelText(
      "Note text",
    ) as HTMLTextAreaElement;

    // Public tab shows customer-facing audience clarity banner with Switch to Private Note CTA.
    const notice: HTMLElement = within(dialog).getByTestId(
      "hero-post-update-audience-notice",
    );
    expect(notice).toHaveAttribute("data-visibility", "public");
    expect(
      within(dialog).getByTestId("hero-post-update-switch-to-private"),
    ).toBeInTheDocument();

    fireEvent.change(editor, {
      target: { value: "Mitigation deployed to canary; error rate dropping." },
    });
    expect(editor).toHaveValue(
      "Mitigation deployed to canary; error rate dropping.",
    );

    // Switch to Private via the 1-click safety CTA: typed draft MUST be preserved.
    await act(async () => {
      fireEvent.click(
        within(dialog).getByTestId("hero-post-update-switch-to-private"),
      );
    });

    expect(
      within(dialog).getByTestId("hero-post-update-audience-notice"),
    ).toHaveAttribute("data-visibility", "private");
    expect(
      within(dialog).getByTestId("hero-post-update-audience-notice"),
    ).toHaveTextContent("Internal note");
    expect(within(dialog).getByLabelText("Note text")).toHaveValue(
      "Mitigation deployed to canary; error rate dropping.",
    );

    // Switch back to Public: draft is STILL intact.
    await act(async () => {
      fireEvent.click(
        within(dialog).getByTestId("hero-post-update-public-toggle"),
      );
    });

    expect(within(dialog).getByLabelText("Note text")).toHaveValue(
      "Mitigation deployed to canary; error rate dropping.",
    );
  });

  test("restores unsent draft from sessionStorage with Draft restored pill and clears on discard or submit", async () => {
    const onPosted: MockFunction = getJestMockFunction();
    const firstRender: RenderResult = render(
      <HeroPostUpdateComposerHarness onPosted={onPosted} />,
    );

    await act(async () => {
      fireEvent.click(screen.getByTestId("open-hero-composer"));
    });

    const firstEditor: HTMLTextAreaElement = screen.getByLabelText(
      "Note text",
    ) as HTMLTextAreaElement;
    fireEvent.change(firstEditor, {
      target: { value: "Draft surviving an accidental page reload." },
    });

    // Simulate reload / remount without submitting.
    firstRender.unmount();

    render(<HeroPostUpdateComposerHarness onPosted={onPosted} />);

    await act(async () => {
      fireEvent.click(screen.getByTestId("open-hero-composer"));
    });

    expect(screen.getByLabelText("Note text")).toHaveValue(
      "Draft surviving an accidental page reload.",
    );
    expect(screen.getByTestId("note-draft-restored-pill")).toHaveTextContent(
      "Draft restored",
    );

    // Clicking Discard clears draft and sessionStorage immediately.
    await act(async () => {
      fireEvent.click(screen.getByTestId("note-draft-discard-button"));
    });

    expect(screen.getByLabelText("Note text")).toHaveValue("");
    expect(screen.queryByTestId("note-draft-restored-pill")).toBeNull();
    expect(
      loadEventNoteDraft({
        recordType: "incidentId",
        recordId: INCIDENT_ID.toString(),
        visibility: "public",
      }),
    ).toBeNull();

    // Type a new note and submit: clears sessionStorage on success.
    fireEvent.change(screen.getByLabelText("Note text"), {
      target: { value: "Final customer update." },
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    });

    await waitFor(() => {
      expect(onPosted).toHaveBeenCalledTimes(1);
    });

    expect(
      loadEventNoteDraft({
        recordType: "incidentId",
        recordId: INCIDENT_ID.toString(),
        visibility: "public",
      }),
    ).toBeNull();
  });
});
