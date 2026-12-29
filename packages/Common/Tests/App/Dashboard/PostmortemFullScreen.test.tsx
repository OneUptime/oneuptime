import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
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
import { Editor } from "@tiptap/core";
import React, { ReactElement } from "react";
import * as Y from "yjs";
import * as awarenessProtocol from "y-protocols/awareness";
import getJestMockFunction, { MockFunction } from "../../MockType";
import FakePostmortemDocumentServer from "../../Helpers/FakePostmortemDocumentServer";

/*
 * AN INCIDENT'S POSTMORTEM, WRITTEN FULL SCREEN (issue #12705).
 *
 * The incident's Postmortem page, rendered for real inside the Dashboard's
 * own frame - its header, menus, breadcrumbs, footer and the app's layers -
 * with the postmortem's live document in the real editor, through the
 * in-memory server the page tests use (FakePostmortemDocumentServer).
 *
 * What each part pins:
 *
 *   - Full Screen, in the card's header and its ⋯, puts the postmortem
 *     alone over the whole window under a bar that names the incident and
 *     keeps who is here, the saving, Comments and the ⋯; Exit Full Screen,
 *     the ⋯ and Escape put it back.
 *   - Nothing is lost on the way: the same editor and live document, the
 *     words written, their undo, a comment half written.
 *   - One Escape does one thing: a menu, a dialog, the "/" list and the
 *     menu over selected words each take their own first.
 *   - The page behind is still and out of reach; the app's own layers are
 *     not; the words being read stay where they were on the screen.
 *   - The focus: the caret back in the postmortem for someone who may write
 *     it, the view for anyone else and on a touch screen; Full Screen again
 *     once it is closed from its bar.
 */

const INCIDENT_ID: string = "22222222-2222-4222-8222-222222222222";
const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const SOMEONE_ELSE_ID: string = "13131313-1313-4313-8313-131313131313";

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const openDocumentMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return createOrUpdateMock(...args);
      },
      create: (...args: Array<unknown>): unknown => {
        return createOrUpdateMock(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
      deleteItem: (): Promise<unknown> => {
        return Promise.resolve({});
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

// The live document, through the in-memory server; no other realtime events.
jest.mock("../../../UI/Utils/Realtime", () => {
  return {
    __esModule: true,
    default: {
      isStarted: (): boolean => {
        return false;
      },
      listenToModelEvent: (): (() => void) => {
        return (): void => {};
      },
      openPostmortemDocument: (...args: Array<unknown>): unknown => {
        return openDocumentMock(...args);
      },
    },
  };
});

let permissionsForTest: Array<string> = [];

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return permissionsForTest;
      },
      getProjectPermissions: (): {
        permissions: Array<Record<string, unknown>>;
      } => {
        return {
          permissions: permissionsForTest.map(
            (permission: string): Record<string, unknown> => {
              return {
                permission,
                labelIds: [],
                _type: "UserPermission",
              };
            },
          ),
        };
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: permissionsForTest };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "12121212-1212-4212-8212-121212121212";
          },
        };
      },
      getName: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "Morgan Lee";
          },
        };
      },
      getEmail: (): null => {
        return null;
      },
    },
  };
});

// The action items under the postmortem have their own suite: here, part of the page behind it.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/ActionItems/PostmortemActionItems",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return (
          <div data-testid="postmortem-action-items-stub">
            <button type="button">Track action item</button>
          </div>
        );
      },
    };
  },
);

import IncidentPostmortem from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/Postmortem";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import { POSTMORTEM_COMMENTS_LIST_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemCommentsPanel";
import {
  POSTMORTEM_EXIT_FULL_SCREEN_BUTTON_TEST_ID,
  POSTMORTEM_FULL_SCREEN_BAR_TEST_ID,
  POSTMORTEM_FULL_SCREEN_BUTTON_TEST_ID,
  POSTMORTEM_SCROLLER_TEST_ID,
  POSTMORTEM_SLOT_TEST_ID,
  POSTMORTEM_VIEW_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemWorkspace";
import { getReadingAnchor } from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/usePostmortemFullScreen";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentPostmortemStatus from "../../../Models/DatabaseModels/IncidentPostmortemStatus";
import IncidentPostmortemVersion from "../../../Models/DatabaseModels/IncidentPostmortemVersion";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import User from "../../../Models/DatabaseModels/User";
import Color from "../../../Types/Color";
import Route from "../../../Types/API/Route";
import PostmortemVersionKind from "../../../Types/Incident/PostmortemVersionKind";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import Navigation from "../../../UI/Utils/Navigation";
import { resetPageScrollLockForTesting } from "../../../UI/Utils/PageScrollLock";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import Toast from "../../../UI/Utils/Toast";

const WAIT: { timeout: number } = { timeout: 20000 };

const PAGE_PROPS: PageComponentProps = {
  pageRoute: new Route("/dashboard"),
  currentProject: null,
  hasPaymentMethod: false,
};

const OWNER: Array<string> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
  Permission.ProjectOwner,
];

const VIEWER: Array<string> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
  Permission.Viewer,
];

const NOTE: string = "## Impact\n\nCheckout failed for 20 minutes.";

const DRAFT_ID: string = "44444444-4444-4444-8444-444444444442";
const RESOLVED_STATE_ID: string = "45454545-4545-4545-8545-454545454543";
const DECLARED_AT: Date = new Date("2026-11-30T09:00:00.000Z");

interface StoredIncident {
  numberWithPrefix: string | null;
  title: string;
}

let storedIncident: StoredIncident = {
  numberWithPrefix: "INC-42",
  title: "Checkout failed",
};
let documentServer: FakePostmortemDocumentServer =
  new FakePostmortemDocumentServer("");

function incident(): Incident {
  const model: Incident = new Incident();
  model._id = INCIDENT_ID;
  model.incidentNumber = 42;

  if (storedIncident.numberWithPrefix) {
    model.incidentNumberWithPrefix = storedIncident.numberWithPrefix;
  }

  model.title = storedIncident.title;
  model.postmortemNote = NOTE;
  model.declaredAt = DECLARED_AT;
  model.createdAt = DECLARED_AT;
  model.postmortemStatusId = new ObjectID(DRAFT_ID);
  model.showPostmortemOnStatusPage = false;
  model.notifySubscribersOnPostmortemPublished = true;
  model.isVisibleOnStatusPage = true;
  model.isPrivate = false;
  model.postmortemAttachments = [];
  return model;
}

function listOf<T>(rows: Array<T>): {
  data: Array<T>;
  count: number;
  skip: number;
  limit: number;
} {
  return { data: rows, count: rows.length, skip: 0, limit: 100 };
}

function draftStatus(): IncidentPostmortemStatus {
  const status: IncidentPostmortemStatus = new IncidentPostmortemStatus();
  status._id = DRAFT_ID;
  status.name = "Draft";
  status.order = 1;
  status.color = new Color("#6b7280");
  status.isDraftStatus = true;
  return status;
}

function resolvedState(): IncidentState {
  const state: IncidentState = new IncidentState();
  state._id = RESOLVED_STATE_ID;
  state.name = "Resolved";
  state.order = 1;
  state.color = new Color("#16a34a");
  state.isResolvedState = true;
  return state;
}

function resolvedTimeline(): IncidentStateTimeline {
  const timeline: IncidentStateTimeline = new IncidentStateTimeline();
  timeline._id = "46464646-4646-4646-8646-464646464646";
  timeline.incidentStateId = new ObjectID(RESOLVED_STATE_ID);
  timeline.incidentState = resolvedState();
  timeline.startsAt = new Date("2026-11-30T10:30:00.000Z");
  return timeline;
}

function savedVersion(): IncidentPostmortemVersion {
  const version: IncidentPostmortemVersion = new IncidentPostmortemVersion();
  version._id = "57575757-5757-4757-8757-575757575757";
  version.kind = PostmortemVersionKind.Saved;
  version.name = "Sent to the customer";
  version.markdown = "## Impact\n\nCheckout failed.";
  version.createdAt = new Date("2026-12-01T09:00:00.000Z");

  const by: User = new User();
  by._id = SOMEONE_ELSE_ID;
  by.name = "Sam Rivera" as never;
  version.createdByUser = by;
  return version;
}

// ---- the Dashboard around the page ---------------------------------------------

/*
 * As the Dashboard draws it (src/Index.tsx, Components/MasterPage): its
 * root, the master page with its alerts, header and footer, the page's
 * <main> holding the app's own layers beside the routes, and the notes and
 * the new version's notice beside the app. The incident's page is drawn
 * where a route draws it.
 */
function drawApp(): HTMLElement {
  document.body.innerHTML = `
    <div id="root">
      <div data-testid="master">
        <div data-testid="top-alert"><a href="#billing">Pay invoices</a></div>
        <div data-testid="master-page">
          <a data-testid="skip-link" href="#main-content">Skip to main content</a>
          <div data-testid="top-section"><header><a href="#home">Home</a></header><nav><a href="#incidents">Incidents</a></nav></div>
          <div data-testid="master-page-content">
            <main id="main-content">
              <div data-testid="ask-ai"><button type="button">Ask AI</button></div>
              <div data-testid="routes">
                <div data-testid="breadcrumbs"><a href="#incidents">Incidents</a></div>
                <nav data-testid="side-menu"><a href="#postmortem">Postmortem</a></nav>
                <div data-testid="column"><div data-testid="incident-header"><h1>Checkout failed</h1></div><div id="page-mount"></div></div>
              </div>
            </main>
            <footer data-testid="footer"><a href="#docs">Docs</a></footer>
          </div>
        </div>
      </div>
      <div data-testid="new-version-notice"></div>
      <div data-testid="toast-region"><button type="button">Close note</button></div>
    </div>
  `;

  return document.getElementById("page-mount")!;
}

const PAGE_AROUND: Array<string> = [
  "top-alert",
  "skip-link",
  "top-section",
  "footer",
  "breadcrumbs",
  "side-menu",
  "incident-header",
];

const APP_LAYERS: Array<string> = [
  "ask-ai",
  "new-version-notice",
  "toast-region",
];

// Whether each element is out of reach: inert itself, or inside what is.
function inertOf(ids: Array<string>): Record<string, boolean> {
  const out: Record<string, boolean> = {};

  for (const id of ids) {
    out[id] = screen.getByTestId(id).closest("[inert]") !== null;
  }

  return out;
}

function allAre(ids: Array<string>, value: boolean): Record<string, boolean> {
  const out: Record<string, boolean> = {};

  for (const id of ids) {
    out[id] = value;
  }

  return out;
}

// ---- the page ------------------------------------------------------------------

beforeAll(() => {
  /*
   * What ProseMirror measures, which jsdom does not draw: a line of words.
   * A focused editor scrolls its caret into view with these.
   */
  const box: () => DOMRect = (): DOMRect => {
    return {
      x: 100,
      y: 200,
      width: 80,
      height: 18,
      top: 200,
      left: 100,
      right: 180,
      bottom: 218,
      toJSON: (): Record<string, never> => {
        return {};
      },
    } as DOMRect;
  };

  Range.prototype.getBoundingClientRect = box;
  Range.prototype.getClientRects = (): DOMRectList => {
    const rect: DOMRect = box();

    return {
      length: 1,
      item: (): DOMRect => {
        return rect;
      },
      0: rect,
      [Symbol.iterator]: function* (): Generator<DOMRect> {
        yield rect;
      },
    } as unknown as DOMRectList;
  };
  document.elementFromPoint = (): null => {
    return null;
  };
  window.scrollBy = (): void => {};
});

beforeEach(() => {
  permissionsForTest = OWNER;
  storedIncident = { numberWithPrefix: "INC-42", title: "Checkout failed" };
  PermissionGate.clearPermissionPropsCache();
  resetPageScrollLockForTesting();
  document.body.style.removeProperty("overflow");
  document.documentElement.scrollTop = 0;

  getListMock.mockReset();
  getListMock.mockImplementation(
    async (...args: Array<unknown>): Promise<unknown> => {
      const modelType: unknown = (args[0] as { modelType: unknown }).modelType;

      if (modelType === IncidentPostmortemStatus) {
        return listOf([draftStatus()]);
      }

      if (modelType === IncidentState) {
        return listOf([resolvedState()]);
      }

      if (modelType === IncidentStateTimeline) {
        return listOf([resolvedTimeline()]);
      }

      if (modelType === IncidentPostmortemVersion) {
        return listOf([savedVersion()]);
      }

      return listOf([]);
    },
  );

  getItemMock.mockReset();
  getItemMock.mockImplementation(async (): Promise<Incident> => {
    return incident();
  });

  createOrUpdateMock.mockReset();
  createOrUpdateMock.mockResolvedValue({ data: {} });
  updateByIdMock.mockReset();
  updateByIdMock.mockResolvedValue({});

  openDocumentMock.mockReset();
  openDocumentMock.mockImplementation((...args: Array<unknown>): unknown => {
    return documentServer.open(
      (
        args[0] as {
          handlers: Parameters<FakePostmortemDocumentServer["open"]>[0];
        }
      ).handlers,
    );
  });

  jest
    .spyOn(Navigation, "getLastParamAsObjectID")
    .mockReturnValue(new ObjectID(INCIDENT_ID));
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
});

afterEach(() => {
  cleanup();
  Toast.dismissAll();
  jest.restoreAllMocks();
  document.body.innerHTML = "";
  document.body.style.removeProperty("overflow");
  resetPageScrollLockForTesting();
  document.documentElement.scrollTop = 0;
  document.documentElement.style.removeProperty("--app-header-height");
});

const settle: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    for (let turn: number = 0; turn < 5; turn++) {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
    }
  });
};

async function renderPage(
  options: { canEdit?: boolean | undefined } = {},
): Promise<void> {
  documentServer = new FakePostmortemDocumentServer(NOTE);
  documentServer.canEdit = options.canEdit ?? true;

  const mount: HTMLElement = drawApp();

  await act(async () => {
    render(<IncidentPostmortem {...PAGE_PROPS} />, { container: mount });
  });

  // The Publishing card has read the incident, and the live postmortem has loaded.
  await screen.findByText("Postmortem visible on Status Page?", {}, WAIT);
  await screen.findByTestId("collaborative-editor-content", {}, WAIT);
  await within(editorContent()).findByText(
    "Checkout failed for 20 minutes.",
    {},
    WAIT,
  );
  await settle();
}

function view(): HTMLElement {
  return screen.getByTestId(POSTMORTEM_VIEW_TEST_ID);
}

function slot(): HTMLElement {
  return screen.getByTestId(POSTMORTEM_SLOT_TEST_ID);
}

function scroller(): HTMLElement {
  return screen.getByTestId(POSTMORTEM_SCROLLER_TEST_ID);
}

function bar(): HTMLElement {
  return screen.getByTestId(POSTMORTEM_FULL_SCREEN_BAR_TEST_ID);
}

function isShownFullScreen(): boolean {
  return view().getAttribute("data-full-screen") === "true";
}

function editorContent(): HTMLElement {
  return screen.getByTestId("collaborative-editor-content");
}

// The editor TipTap keeps on its element.
function editorOf(element: HTMLElement): Editor {
  return (element as HTMLElement & { editor: Editor }).editor;
}

function fullScreenButton(): HTMLElement {
  return screen.getByTestId(POSTMORTEM_FULL_SCREEN_BUTTON_TEST_ID);
}

function exitButton(): HTMLElement {
  return screen.getByTestId(POSTMORTEM_EXIT_FULL_SCREEN_BUTTON_TEST_ID);
}

function moreButton(): HTMLElement {
  return screen.getByRole("button", { name: "More postmortem options" });
}

async function press(element: Element): Promise<void> {
  await act(async () => {
    fireEvent.click(element);
  });
  await settle();
}

/*
 * Escape, as a browser sends it: with its key code, 27, by which the editor
 * (ProseMirror) marks every Escape pressed in it as handled, whatever it did.
 */
async function pressEscape(
  target?: Element | null | undefined,
  init: Partial<KeyboardEventInit> & { keyCode?: number } = {},
): Promise<void> {
  await act(async () => {
    fireEvent.keyDown(target || document.activeElement || document.body, {
      key: "Escape",
      keyCode: 27,
      ...init,
    });
  });
  await settle();
}

// A frame of the browser's: the editor takes the focus back on the next one.
async function nextFrame(): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 50);
    });
  });
}

// Full Screen, and the focus where it lands: on the postmortem, a frame later for the editor.
async function goFullScreen(): Promise<void> {
  await press(fullScreenButton());

  await waitFor(() => {
    expect(view().contains(document.activeElement)).toBe(true);
  }, WAIT);
  await nextFrame();
}

async function openMoreMenu(): Promise<void> {
  await press(moreButton());
  await screen.findByRole("menu", {}, WAIT);
}

function menuItems(): Array<string> {
  return within(document.documentElement)
    .getAllByRole("menuitem")
    .map((item: HTMLElement): string => {
      return item.textContent || "";
    });
}

async function chooseMenuItem(name: string): Promise<void> {
  await press(within(document.documentElement).getByRole("menuitem", { name }));
}

// Words selected as a person selects them, in the postmortem's paragraph that says `words`.
async function selectWords(words: string): Promise<void> {
  const editor: Editor = editorOf(editorContent());
  const paragraph: HTMLElement = within(editorContent()).getByText(words);
  const text: Node = paragraph.firstChild!;
  const start: number = editor.view.posAtDOM(text, 0);

  await act(async () => {
    editor.view.dom.focus();
    window.getSelection()!.setBaseAndExtent(text, 0, text, 8);
    editor.commands.setTextSelection({ from: start, to: start + 8 });
  });
  await settle();
}

// Someone else with the postmortem open, as their page tells the server.
function someoneElseOpensIt(): () => void {
  const theirDocument: Y.Doc = new Y.Doc();
  const theirs: awarenessProtocol.Awareness = new awarenessProtocol.Awareness(
    theirDocument,
  );

  theirs.setLocalStateField("user", {
    id: SOMEONE_ELSE_ID,
    name: "Sam Rivera",
    color: "#0ea5e9",
  });
  documentServer.sendAwarenessAsSomeoneElse(
    awarenessProtocol.encodeAwarenessUpdate(theirs, [theirDocument.clientID]),
  );

  return (): void => {
    theirs.destroy();
  };
}

describe("going full screen", () => {
  test("the card's header offers Full Screen, a square between Comments and the ⋯, by its name", async () => {
    await renderPage();

    const button: HTMLElement = fullScreenButton();

    expect(button).toHaveAccessibleName("Full Screen");
    expect(button).toHaveTextContent("");
    // Comments, Full Screen, then the ⋯, as the dashboards' toolbar ends.
    expect(
      screen
        .getByTestId("postmortem-comments-toggle")
        .compareDocumentPosition(button) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      button.compareDocumentPosition(moreButton()) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    // On its page: no region of its own, no bar.
    expect(isShownFullScreen()).toBe(false);
    expect(view()).not.toHaveAttribute("role");
    expect(view()).not.toHaveAttribute("tabindex");
    expect(screen.queryByTestId(POSTMORTEM_FULL_SCREEN_BAR_TEST_ID)).toBeNull();
  });

  test("Full Screen puts the postmortem alone over the whole window, a region named for it", async () => {
    await renderPage();
    await goFullScreen();

    expect(isShownFullScreen()).toBe(true);
    expect(view().className).toContain("fixed");
    expect(view().className).toContain("inset-0");
    // Over the Dashboard's header and menus, under the dialogs and menus drawn over it.
    expect(view().className).toContain("z-40");
    expect(view()).toHaveAttribute("role", "region");
    expect(view()).toHaveAccessibleName("Full-screen postmortem");
    expect(within(view()).getByTestId("postmortem-workspace")).toBeVisible();
    expect(within(view()).getByTestId("postmortem-properties")).toBeVisible();
  });

  test("its bar names the postmortem and the incident, in place of the card's header", async () => {
    await renderPage();

    expect(
      screen.getAllByRole("heading", { level: 2, name: "Postmortem" }),
    ).toHaveLength(1);

    await goFullScreen();

    const headings: Array<HTMLElement> = within(view()).getAllByRole(
      "heading",
      { level: 2, name: "Postmortem" },
    );

    expect(headings).toHaveLength(1);
    expect(bar().contains(headings[0]!)).toBe(true);
    expect(
      within(bar()).getByTestId("postmortem-full-screen-incident"),
    ).toHaveTextContent("INC-42 · Checkout failed");
  });

  test("an incident numbered without a prefix is named by its number", async () => {
    storedIncident = { numberWithPrefix: null, title: "Checkout failed" };

    await renderPage();
    await goFullScreen();

    expect(
      within(bar()).getByTestId("postmortem-full-screen-incident"),
    ).toHaveTextContent("#42 · Checkout failed");
  });

  test("the ⋯ offers Full Screen after everything else, and Exit Full Screen while it is", async () => {
    await renderPage();
    await openMoreMenu();

    const items: Array<string> = menuItems();

    expect(items[0]).toBe("Version History");
    expect(items.slice(-4)).toEqual([
      "Copy as Markdown",
      "Download Markdown",
      "Print or Save as PDF",
      "Full Screen",
    ]);

    await chooseMenuItem("Full Screen");

    expect(isShownFullScreen()).toBe(true);

    await waitFor(() => {
      expect(document.activeElement).toBe(editorContent());
    }, WAIT);
    await openMoreMenu();

    // The same items, the last one the way back.
    expect(menuItems()).toEqual([...items.slice(0, -1), "Exit Full Screen"]);

    await chooseMenuItem("Exit Full Screen");

    expect(isShownFullScreen()).toBe(false);
  });

  test("whatever measures itself on a resize hears that its room changed, going in and coming out", async () => {
    await renderPage();

    let resizes: number = 0;
    const onResize: () => void = (): void => {
      resizes++;
    };
    window.addEventListener("resize", onResize);

    try {
      await goFullScreen();
      expect(resizes).toBe(1);

      await press(exitButton());
      expect(resizes).toBe(2);
    } finally {
      window.removeEventListener("resize", onResize);
    }
  });
});

describe("its bar", () => {
  test("keeps who else has it open, whether it is saved, Comments and the ⋯, with Exit Full Screen and its key", async () => {
    await renderPage();
    const stopThem: () => void = someoneElseOpensIt();

    try {
      await goFullScreen();

      await waitFor(() => {
        expect(within(bar()).getByTestId("document-people")).toHaveTextContent(
          "Sam Rivera",
        );
      }, WAIT);
      expect(
        within(bar()).getByTestId("document-save-status"),
      ).toHaveTextContent("Saved");
      expect(
        within(bar()).getByTestId("postmortem-comments-toggle"),
      ).toBeVisible();
      expect(
        within(bar()).getByRole("button", { name: "More postmortem options" }),
      ).toBeVisible();

      const exit: HTMLElement = within(bar()).getByTestId(
        POSTMORTEM_EXIT_FULL_SCREEN_BUTTON_TEST_ID,
      );

      expect(exit).toHaveTextContent("Exit Full Screen");
      expect(exit).toHaveTextContent("Esc");
      expect(exit).toHaveAttribute("aria-keyshortcuts", "Escape");
      // The ⋯ ends the bar, as it ends the card's header.
      expect(
        exit.compareDocumentPosition(moreButton()) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      // Each control is drawn once: in the bar, not in a header behind it.
      expect(screen.getAllByTestId("postmortem-comments-toggle")).toHaveLength(
        1,
      );
      expect(
        screen.queryByTestId(POSTMORTEM_FULL_SCREEN_BUTTON_TEST_ID),
      ).toBeNull();
    } finally {
      stopThem();
    }
  });

  test("Comments opens the discussion beside the postmortem, where it stays in view as the postmortem scrolls", async () => {
    await renderPage();
    await goFullScreen();

    const toggle: HTMLElement = within(bar()).getByTestId(
      "postmortem-comments-toggle",
    );

    expect(toggle).toHaveAttribute("aria-expanded", "false");

    await press(toggle);

    expect(toggle).toHaveAttribute("aria-expanded", "true");

    const column: HTMLElement = document.getElementById("postmortem-comments")!;

    expect(view().contains(column)).toBe(true);
    expect(within(column).getByTestId("postmortem-comments")).toBeVisible();
    // Beside the postmortem from a laptop's width, held in view, its threads scrolling by themselves.
    expect(column.className).toContain("lg:sticky");
    expect(
      within(column).getByTestId(POSTMORTEM_COMMENTS_LIST_TEST_ID).className,
    ).toContain("lg:overflow-y-auto");
    expect(
      column.closest<HTMLElement>("[class*='grid-cols-']")!.className,
    ).toContain("lg:grid-cols-[minmax(0,1fr)_20rem]");
  });
});

describe("nothing is lost on the way in or out", () => {
  test("the same editor, on the same live document: nothing is opened or read again", async () => {
    await renderPage();

    const content: HTMLElement = editorContent();
    const editor: Editor = editorOf(content);
    const opens: number = openDocumentMock.mock.calls.length;

    expect(opens).toBe(1);

    await goFullScreen();

    expect(editorContent()).toBe(content);
    expect(editorOf(editorContent())).toBe(editor);
    expect(editor.isDestroyed).toBe(false);
    expect(view().contains(content)).toBe(true);

    await press(exitButton());

    expect(editorContent()).toBe(content);
    expect(editor.isDestroyed).toBe(false);
    expect(openDocumentMock.mock.calls.length).toBe(opens);
    expect(documentServer.getOpenChannelCount()).toBe(1);
    expect(screen.getByTestId("document-save-status")).toHaveTextContent(
      "Saved",
    );
  });

  test("what is written full screen is saved for everyone, and its undo comes back out with it", async () => {
    await renderPage();
    await goFullScreen();

    const editor: Editor = editorOf(editorContent());

    await act(async () => {
      editor
        .chain()
        .insertContentAt(
          editor.state.doc.content.size,
          "<p>Written full screen.</p>",
        )
        .run();
    });

    await waitFor(() => {
      expect(documentServer.getMarkdown()).toContain("Written full screen.");
    }, WAIT);

    await press(exitButton());

    expect(
      within(editorContent()).getByText("Written full screen."),
    ).toBeVisible();

    // The same history: undo takes back what was written full screen.
    await act(async () => {
      editor.commands.undo();
    });

    expect(
      within(editorContent()).queryByText("Written full screen."),
    ).toBeNull();
    expect(
      within(editorContent()).getByText("Checkout failed for 20 minutes."),
    ).toBeVisible();
  });

  test("what someone else writes while it is full screen shows as they write it", async () => {
    await renderPage();
    await goFullScreen();

    await act(async () => {
      documentServer.writeAsSomeoneElse(`${NOTE}\n\nThe pool was too small.`);
    });

    expect(
      await within(editorContent()).findByText(
        "The pool was too small.",
        {},
        WAIT,
      ),
    ).toBeVisible();
  });

  test("a comment half written stays as it was, in and out", async () => {
    await renderPage();
    await press(screen.getByTestId("postmortem-comments-toggle"));

    const draft: HTMLElement = await screen.findByTestId(
      "postmortem-comment-page-text",
      {},
      WAIT,
    );

    await act(async () => {
      fireEvent.change(draft, { target: { value: "The alert fired late" } });
    });

    await goFullScreen();

    expect(screen.getByTestId("postmortem-comment-page-text")).toBe(draft);
    expect(draft).toHaveValue("The alert fired late");

    await press(exitButton());

    expect(screen.getByTestId("postmortem-comment-page-text")).toBe(draft);
    expect(draft).toHaveValue("The alert fired late");
  });
});

describe("coming back", () => {
  test("Exit Full Screen puts the postmortem back in its place on the page, its header with it", async () => {
    await renderPage();
    await goFullScreen();
    await press(exitButton());

    expect(isShownFullScreen()).toBe(false);
    expect(view().className).toBe("");
    expect(view()).not.toHaveAttribute("role");
    expect(screen.queryByTestId(POSTMORTEM_FULL_SCREEN_BAR_TEST_ID)).toBeNull();
    expect(fullScreenButton()).toBeVisible();
    expect(slot().style.height).toBe("");
    expect(
      screen.getAllByRole("heading", { level: 2, name: "Postmortem" }),
    ).toHaveLength(1);
  });

  test("Escape leaves full screen from inside the postmortem being written, and the caret stays in it", async () => {
    await renderPage();
    await goFullScreen();

    await waitFor(() => {
      expect(document.activeElement).toBe(editorContent());
    }, WAIT);

    await pressEscape(editorContent());

    expect(isShownFullScreen()).toBe(false);
    expect(document.activeElement).toBe(editorContent());
  });

  test("the editor's Escape is spent once it has left full screen: nothing else hears it as unused", async () => {
    await renderPage();
    await goFullScreen();

    const heard: Array<boolean> = [];
    const listener: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      heard.push(event.defaultPrevented);
    };

    window.addEventListener("keydown", listener);

    try {
      await pressEscape(editorContent());
    } finally {
      window.removeEventListener("keydown", listener);
    }

    expect(isShownFullScreen()).toBe(false);
    expect(heard).toEqual([true]);
  });

  test("on the incident's page, an Escape in the postmortem does nothing to it", async () => {
    await renderPage();

    await act(async () => {
      editorContent().focus();
    });
    await pressEscape(editorContent());

    expect(isShownFullScreen()).toBe(false);
    expect(document.activeElement).toBe(editorContent());
    expect(screen.queryByTestId(POSTMORTEM_FULL_SCREEN_BAR_TEST_ID)).toBeNull();
  });

  test("Escape on the bar leaves full screen, and the focus goes to Full Screen", async () => {
    await renderPage();
    await goFullScreen();

    const exit: HTMLElement = exitButton();
    exit.focus();

    await pressEscape(exit);

    expect(isShownFullScreen()).toBe(false);
    expect(document.activeElement).toBe(fullScreenButton());
  });

  test("Escape with nothing focused (the window's own key) leaves too", async () => {
    await renderPage();
    await goFullScreen();

    await act(async () => {
      (document.activeElement as HTMLElement | null)?.blur();
    });
    await pressEscape(document.body);

    expect(isShownFullScreen()).toBe(false);
  });

  test("on the incident's page, Escape does nothing to the postmortem", async () => {
    await renderPage();
    await pressEscape(document.body);

    expect(isShownFullScreen()).toBe(false);
    expect(screen.queryByTestId(POSTMORTEM_FULL_SCREEN_BAR_TEST_ID)).toBeNull();
  });
});

describe("one Escape does one thing", () => {
  test("an open ⋯ takes the first Escape; the next leaves full screen", async () => {
    await renderPage();
    await goFullScreen();
    await openMoreMenu();

    await pressEscape(
      within(document.documentElement).getAllByRole("menuitem")[0],
    );

    expect(screen.queryByRole("menu")).toBeNull();
    expect(isShownFullScreen()).toBe(true);

    await pressEscape();

    expect(isShownFullScreen()).toBe(false);
  });

  test("a dialog the ⋯ opens takes the Escape: Version History closes over the postmortem, which stays full screen", async () => {
    await renderPage();
    await goFullScreen();
    await openMoreMenu();
    await chooseMenuItem("Version History");

    const dialog: HTMLElement = await screen.findByTestId("modal", {}, WAIT);

    expect(
      (await within(dialog).findAllByText("Sent to the customer", {}, WAIT))[0],
    ).toBeVisible();
    // Drawn over the full-screen postmortem: never out of reach behind it.
    expect(dialog.closest("[inert]")).toBeNull();

    await pressEscape(dialog);

    expect(screen.queryByTestId("modal")).toBeNull();
    expect(isShownFullScreen()).toBe(true);

    await pressEscape(document.body);

    expect(isShownFullScreen()).toBe(false);
  });

  test("the '/' list takes the Escape, and the postmortem stays full screen", async () => {
    await renderPage();
    await goFullScreen();

    const editor: Editor = editorOf(editorContent());

    await act(async () => {
      editor.view.dom.focus();
      editor
        .chain()
        .insertContentAt(editor.state.doc.content.size, "<p>/</p>")
        .run();
    });

    expect(
      await screen.findByTestId("collaborative-editor-block-menu", {}, WAIT),
    ).toBeVisible();

    await pressEscape(editorContent());

    await waitFor(() => {
      expect(
        screen.queryByTestId("collaborative-editor-block-menu"),
      ).toBeNull();
    }, WAIT);
    expect(isShownFullScreen()).toBe(true);

    await pressEscape(editorContent());

    expect(isShownFullScreen()).toBe(false);
  });

  test("the menu over selected words takes the Escape, the words still there; the next leaves full screen", async () => {
    await renderPage();
    await goFullScreen();
    await selectWords("Checkout failed for 20 minutes.");

    expect(
      await screen.findByTestId("collaborative-editor-toolbar", {}, WAIT),
    ).toBeVisible();

    await pressEscape(editorContent());

    expect(screen.queryByTestId("collaborative-editor-toolbar")).toBeNull();
    expect(isShownFullScreen()).toBe(true);
    expect(
      within(editorContent()).getByText("Checkout failed for 20 minutes."),
    ).toBeVisible();

    await pressEscape(editorContent());

    expect(isShownFullScreen()).toBe(false);
  });

  test("an Escape that ends the composing of a word, one held down, or one in a chord stays full screen", async () => {
    await renderPage();
    await goFullScreen();

    for (const init of [
      { isComposing: true },
      { keyCode: 229 },
      { repeat: true },
      { ctrlKey: true },
      { metaKey: true },
      { altKey: true },
      { shiftKey: true },
    ]) {
      await pressEscape(editorContent(), init);

      expect({ init, isFullScreen: isShownFullScreen() }).toEqual({
        init,
        isFullScreen: true,
      });
    }
  });

  test("while the browser shows the page full screen (F11), its Escape is the browser's", async () => {
    await renderPage();
    await goFullScreen();

    Object.defineProperty(document, "fullscreenElement", {
      configurable: true,
      get: (): Element => {
        return document.documentElement;
      },
    });

    try {
      await pressEscape(document.body);

      expect(isShownFullScreen()).toBe(true);
    } finally {
      delete (document as unknown as { fullscreenElement?: Element })
        .fullscreenElement;
    }

    await pressEscape(document.body);

    expect(isShownFullScreen()).toBe(false);
  });
});

describe("the page behind it", () => {
  test("is out of reach: its header, menus, breadcrumbs, the incident's header and footer, and wakes when the postmortem comes back", async () => {
    await renderPage();

    expect(inertOf(PAGE_AROUND)).toEqual(allAre(PAGE_AROUND, false));

    await goFullScreen();

    expect(inertOf(PAGE_AROUND)).toEqual(allAre(PAGE_AROUND, true));

    await press(exitButton());

    expect(inertOf(PAGE_AROUND)).toEqual(allAre(PAGE_AROUND, false));
  });

  test("the rest of the incident's Postmortem page - Publishing and the action items - is out of reach too", async () => {
    await renderPage();

    const publishing: HTMLElement = screen.getByText(
      "Postmortem visible on Status Page?",
    );
    const actionItems: HTMLElement = screen.getByTestId(
      "postmortem-action-items-stub",
    );

    expect(publishing.closest("[inert]")).toBeNull();
    expect(actionItems.closest("[inert]")).toBeNull();

    await goFullScreen();

    expect(publishing.closest("[inert]")).not.toBeNull();
    expect(actionItems.closest("[inert]")).not.toBeNull();

    await press(exitButton());

    expect(publishing.closest("[inert]")).toBeNull();
    expect(actionItems.closest("[inert]")).toBeNull();
  });

  test("the app's own layers stay in reach: Ask AI and the dialogs beside the page, the notes and the new version's notice beside the app", async () => {
    await renderPage();
    await goFullScreen();

    expect(inertOf(APP_LAYERS)).toEqual(allAre(APP_LAYERS, false));
    expect(document.getElementById("root")).not.toHaveAttribute("inert");
    // The postmortem itself, and its path, are never inert.
    expect(view().closest("[inert]")).toBeNull();
    expect(editorContent().closest("[inert]")).toBeNull();
    expect(document.getElementById("main-content")).not.toHaveAttribute(
      "inert",
    );
  });

  test("stays still while the postmortem scrolls by itself, its place on the page as tall as it was", async () => {
    await renderPage();

    Object.defineProperty(slot(), "getBoundingClientRect", {
      configurable: true,
      value: (): DOMRect => {
        return { top: 300, height: 1240, bottom: 1540 } as DOMRect;
      },
    });

    expect(document.body.style.overflow).toBe("");

    await goFullScreen();

    expect(document.body.style.overflow).toBe("hidden");
    expect(slot().style.height).toBe("1240px");
    expect(scroller().className).toContain("overflow-y-auto");

    await press(exitButton());

    expect(document.body.style.overflow).toBe("");
    expect(slot().style.height).toBe("");
  });

  test("leaving the page while full screen hands the page back, and closes the postmortem's channel", async () => {
    await renderPage();
    await goFullScreen();

    expect(document.body.style.overflow).toBe("hidden");

    cleanup();

    expect(document.body.style.overflow).toBe("");
    expect(document.querySelectorAll("[inert]")).toHaveLength(0);
    expect(documentServer.getOpenChannelCount()).toBe(0);
  });
});

describe("the words being read stay where they were on the screen", () => {
  test("going in, the postmortem is scrolled to them; coming out, the page is", async () => {
    await renderPage();

    const page: HTMLElement = document.documentElement;
    const documentColumn: HTMLElement = screen.getByTestId(
      "postmortem-document",
    );

    /*
     * The postmortem starts 900px down the page, under the bar 112px down
     * the view. The reader has scrolled 1500px: 600px into the postmortem.
     */
    Object.defineProperty(documentColumn, "getBoundingClientRect", {
      configurable: true,
      value: (): DOMRect => {
        const top: number = isShownFullScreen()
          ? 112 - scroller().scrollTop
          : 900 - page.scrollTop;

        return { top: top, height: 4000, bottom: top + 4000 } as DOMRect;
      },
    });
    page.scrollTop = 1500;

    await goFullScreen();

    expect(scroller().scrollTop).toBe(712);
    expect(documentColumn.getBoundingClientRect().top).toBe(-600);

    // Read on, full screen.
    scroller().scrollTop = 1000;

    await press(exitButton());

    expect(page.scrollTop).toBe(1788);
    expect(documentColumn.getBoundingClientRect().top).toBe(-888);
  });

  test("words already where they will be are left alone", async () => {
    await renderPage();

    const documentColumn: HTMLElement = screen.getByTestId(
      "postmortem-document",
    );

    Object.defineProperty(documentColumn, "getBoundingClientRect", {
      configurable: true,
      value: (): DOMRect => {
        return { top: 112, height: 400, bottom: 512 } as DOMRect;
      },
    });

    await goFullScreen();

    expect(scroller().scrollTop).toBe(0);

    await press(exitButton());

    expect(document.documentElement.scrollTop).toBe(0);
  });

  test("in and straight back out, the page is just as it was left, though the postmortem moved up going in", async () => {
    await renderPage();

    const page: HTMLElement = document.documentElement;
    const documentColumn: HTMLElement = screen.getByTestId(
      "postmortem-document",
    );

    // The view scrolls as a browser's does: never above its top.
    let scrolled: number = 0;

    Object.defineProperty(scroller(), "scrollTop", {
      configurable: true,
      get: (): number => {
        return scrolled;
      },
      set: (value: number): void => {
        scrolled = Math.max(0, value);
      },
    });

    // 500px down the page, under the incident's header; 112px down the view.
    drawAt(
      documentColumn,
      (): number => {
        return isShownFullScreen() ? 112 - scrolled : 500 - page.scrollTop;
      },
      400,
    );
    page.scrollTop = 0;

    await goFullScreen();

    // It could not be scrolled down to where it was: it starts under the bar.
    expect(scrolled).toBe(0);
    expect(documentColumn.getBoundingClientRect().top).toBe(112);

    await press(exitButton());

    // Not scrolled up 388px to keep it under the bar: the page as it was.
    expect(page.scrollTop).toBe(0);
    expect(documentColumn.getBoundingClientRect().top).toBe(500);
  });

  test("deep in the postmortem, the paragraph being read stays put, though the lines above it wrap anew in the wider column", async () => {
    await renderPage();

    const page: HTMLElement = document.documentElement;
    const documentColumn: HTMLElement = screen.getByTestId(
      "postmortem-document",
    );
    const heading: HTMLElement = within(editorContent()).getByText("Impact");
    const paragraph: HTMLElement = within(editorContent()).getByText(
      "Checkout failed for 20 minutes.",
    );

    // The page's sticky header, as MasterPage publishes it; full screen, the bar's 64px.
    page.style.setProperty("--app-header-height", "64px");
    drawAt(
      scroller(),
      (): number => {
        return 64;
      },
      836,
    );

    /*
     * The postmortem starts 900px down the page and 112px down the view.
     * Beside the comments on the page its column is narrower, so the
     * heading wraps onto more lines: the paragraph starts 120px into it
     * there, and 80px into it full screen.
     */
    const columnTop: () => number = (): number => {
      return isShownFullScreen()
        ? 112 - scroller().scrollTop
        : 900 - page.scrollTop;
    };

    drawAt(documentColumn, columnTop, 4000);
    drawAt(heading, columnTop, (): number => {
      return isShownFullScreen() ? 60 : 100;
    });
    drawAt(
      paragraph,
      (): number => {
        return columnTop() + (isShownFullScreen() ? 80 : 120);
      },
      3000,
    );

    // 950px down the page: the heading's last line is under the header; the paragraph is read 70px down.
    page.scrollTop = 950;

    await goFullScreen();

    expect(paragraph.getBoundingClientRect().top).toBe(70);
    expect(scroller().scrollTop).toBe(122);

    // Read on, full screen: the paragraph is now read from 808px above the window.
    scroller().scrollTop = 1000;

    await press(exitButton());

    expect(paragraph.getBoundingClientRect().top).toBe(-808);
    expect(page.scrollTop).toBe(1828);
  });
});

/*
 * Where an element is drawn, as the browser would measure it now: its top
 * from the top of the window, and its height.
 */
function drawAt(
  element: Element,
  top: () => number,
  height: number | (() => number),
): void {
  Object.defineProperty(element, "getBoundingClientRect", {
    configurable: true,
    value: (): DOMRect => {
      const at: number = top();
      const tall: number = typeof height === "number" ? height : height();

      return { top: at, height: tall, bottom: at + tall } as DOMRect;
    },
  });
}

describe("the words being read are the first of the postmortem's blocks on the screen", () => {
  // A postmortem's column, its blocks drawn at these tops and heights.
  function columnOf(blocks: Array<{ top: number; height: number }>): {
    column: HTMLElement;
    blocks: Array<HTMLElement>;
  } {
    const column: HTMLElement = document.createElement("div");
    const content: HTMLElement = document.createElement("div");

    content.className = "collaborative-editor-content";
    column.appendChild(content);

    const drawn: Array<HTMLElement> = blocks.map(
      (block: { top: number; height: number }): HTMLElement => {
        const element: HTMLElement = document.createElement("p");

        drawAt(
          element,
          (): number => {
            return block.top;
          },
          block.height,
        );
        content.appendChild(element);

        return element;
      },
    );

    document.body.appendChild(column);

    return { column: column, blocks: drawn };
  }

  test("is the first block drawn at least partly under the top of what can be read", () => {
    const { column, blocks } = columnOf([
      { top: -300, height: 200 },
      { top: -80, height: 120 },
      { top: 60, height: 40 },
    ]);

    // Under the window's top: the block cut off at its top, its words still being read.
    expect(getReadingAnchor(column, 0)).toBe(blocks[1]);
    // Under a 64px header, which covers that block's last line: the next.
    expect(getReadingAnchor(column, 64)).toBe(blocks[2]);
  });

  test("passes over what is not drawn, such as a hidden block", () => {
    const { column, blocks } = columnOf([
      { top: 0, height: 0 },
      { top: 100, height: 20 },
    ]);

    expect(getReadingAnchor(column, 0)).toBe(blocks[1]);
  });

  test("is the postmortem as a whole when all of it is scrolled past, or nothing of it is drawn yet", () => {
    const scrolledPast: HTMLElement = columnOf([
      { top: -500, height: 100 },
      { top: -300, height: 200 },
    ]).column;
    const notYetDrawn: HTMLElement = document.createElement("div");

    expect(getReadingAnchor(scrolledPast, 0)).toBe(scrolledPast);
    expect(getReadingAnchor(notYetDrawn, 0)).toBe(notYetDrawn);
    expect(getReadingAnchor(null, 0)).toBeNull();
  });
});

describe("the keyboard's focus", () => {
  test("for someone who may write it, the caret goes back into the postmortem where it was", async () => {
    await renderPage();

    const editor: Editor = editorOf(editorContent());

    await act(async () => {
      editor.commands.setTextSelection(5);
    });

    const button: HTMLElement = fullScreenButton();
    button.focus();

    await press(button);

    await waitFor(() => {
      expect(document.activeElement).toBe(editorContent());
    }, WAIT);
    expect(editor.state.selection.head).toBe(5);
    // Ready to write: typing goes into the postmortem.
    expect(editorContent()).toHaveAttribute("contenteditable", "true");
  });

  test("for someone who may only read it, the focus starts on the full-screen view, never the page behind it", async () => {
    permissionsForTest = VIEWER;

    await renderPage();

    expect(editorContent()).toHaveAttribute("contenteditable", "false");

    await goFullScreen();
    // A frame more, for an editor focus that must not come.
    await nextFrame();

    expect(view()).toHaveAttribute("tabindex", "-1");
    expect(document.activeElement).toBe(view());
  });

  test("on a touch screen, the keyboard is not brought up over it: the focus starts on the view", async () => {
    const matchMedia: typeof window.matchMedia | undefined = window.matchMedia;

    window.matchMedia = ((query: string): MediaQueryList => {
      return {
        matches: query === "(pointer: coarse)",
        media: query,
        onchange: null,
        addListener: (): void => {},
        removeListener: (): void => {},
        addEventListener: (): void => {},
        removeEventListener: (): void => {},
        dispatchEvent: (): boolean => {
          return false;
        },
      } as MediaQueryList;
    }) as typeof window.matchMedia;

    try {
      await renderPage();
      await goFullScreen();
      await nextFrame();

      expect(document.activeElement).toBe(view());
    } finally {
      window.matchMedia = matchMedia as typeof window.matchMedia;
    }
  });

  test("Exit Full Screen pressed: the focus goes back to Full Screen", async () => {
    await renderPage();
    await goFullScreen();

    const exit: HTMLElement = exitButton();
    exit.focus();

    await press(exit);

    expect(document.activeElement).toBe(fullScreenButton());
  });

  test("Exit Full Screen from the ⋯: the focus goes back to Full Screen", async () => {
    await renderPage();
    await goFullScreen();
    await openMoreMenu();
    await chooseMenuItem("Exit Full Screen");

    expect(isShownFullScreen()).toBe(false);
    expect(document.activeElement).toBe(fullScreenButton());
  });

  test("a focus already on the postmortem stays where it is going in, as a click that moves no focus (Safari) leaves it", async () => {
    await renderPage();
    await press(screen.getByTestId("postmortem-comments-toggle"));

    const draft: HTMLElement = await screen.findByTestId(
      "postmortem-comment-page-text",
      {},
      WAIT,
    );

    await act(async () => {
      draft.focus();
    });
    // A click: jsdom, as Safari, moves no focus to the button pressed.
    await press(fullScreenButton());
    await nextFrame();

    expect(isShownFullScreen()).toBe(true);
    expect(document.activeElement).toBe(draft);
  });

  test("a comment being written keeps the focus coming out", async () => {
    await renderPage();
    await press(screen.getByTestId("postmortem-comments-toggle"));
    await goFullScreen();

    const draft: HTMLElement = await screen.findByTestId(
      "postmortem-comment-page-text",
      {},
      WAIT,
    );

    await act(async () => {
      draft.focus();
    });
    await pressEscape(draft);

    expect(isShownFullScreen()).toBe(false);
    expect(document.activeElement).toBe(draft);
  });
});

describe("who may do what", () => {
  test("a reader who may only read the postmortem reads it full screen too, with Comments and the ⋯", async () => {
    permissionsForTest = VIEWER;

    await renderPage();
    await goFullScreen();

    expect(isShownFullScreen()).toBe(true);
    expect(editorContent()).toHaveAttribute("contenteditable", "false");
    expect(
      within(bar()).getByTestId("postmortem-comments-toggle"),
    ).toBeVisible();

    await openMoreMenu();

    expect(menuItems()).toEqual(
      expect.arrayContaining(["Copy as Markdown", "Exit Full Screen"]),
    );
  });

  test("a postmortem the server lets this person read but not write is read full screen too", async () => {
    await renderPage({ canEdit: false });
    await goFullScreen();

    expect(isShownFullScreen()).toBe(true);
    expect(editorContent()).toHaveAttribute("contenteditable", "false");

    await nextFrame();

    expect(document.activeElement).toBe(view());
  });
});
