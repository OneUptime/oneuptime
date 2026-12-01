import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import * as fs from "fs";
import * as path from "path";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * The first page someone sees after signing up, when nobody has invited them
 * anywhere, said "No projects - Get started by creating a new project." It
 * never said what a project is, and the sentence was not translated: a German
 * reader got it in English. It now says, in the words the Create Project
 * dialog uses and in every language they are translated into, that a project
 * holds your monitors, incidents, status pages and team.
 *
 * The real page; the invitations list, the server's settings and the user
 * are stubbed, and react-i18next answers from the REAL locale files.
 */

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

type LocaleData = Record<string, unknown>;

function readLocale(code: string): LocaleData {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${code}.json`), "utf8"),
  ) as LocaleData;
}

const EN: LocaleData = readLocale("en");
const DE: LocaleData = readLocale("de");

let activeLocale: LocaleData = EN;

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: unknown): string => {
          const flat: unknown = activeLocale[key];
          if (typeof flat === "string") {
            return flat;
          }
          if (options && typeof options === "object") {
            return (options as { defaultValue?: string }).defaultValue ?? key;
          }
          return typeof options === "string" ? options : key;
        },
        i18n: {
          language: activeLocale === DE ? "de" : "en",
        },
      };
    },
  };
});

let invitationsWaiting: number = 0;
let projectCreationDisabled: boolean = false;

jest.mock(
  "../../../UI/Components/ProjectInvitations/PendingProjectInvitations",
  () => {
    return {
      __esModule: true,
      default: (props: {
        onInvitationsLoaded: (count: number) => void;
      }): React.ReactElement => {
        const ReactActual: typeof React = jest.requireActual(
          "react",
        ) as typeof React;
        ReactActual.useEffect(() => {
          props.onInvitationsLoaded(invitationsWaiting);
        }, []);
        return ReactActual.createElement("div", {
          "data-testid": "pending-invitations",
        });
      },
    };
  },
);

jest.mock("../../../UI/Utils/GlobalConfig", () => {
  return {
    __esModule: true,
    default: {
      fetchVars: () => {
        return Promise.resolve({
          disableUserProjectCreation: projectCreationDisabled,
        });
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isLoggedIn: (): boolean => {
        return true;
      },
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

import Welcome, {
  WELCOME_PAGE_TITLE,
  WELCOME_ROADMAP_STEPS,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Onboarding/Welcome";
import Route from "../../../Types/API/Route";
import Permission from "../../../Types/Permission";
import PermissionUtil from "../../../UI/Utils/Permission";

const EXPLANATION: string =
  "A project holds your monitors, incidents, status pages and team.";
const OLD_SENTENCE: string = "Get started by creating a new project.";

const showProjectModalMock: MockFunction = getJestMockFunction();

async function renderWelcome(): Promise<void> {
  await act(async () => {
    render(
      <Welcome
        pageRoute={new Route("/dashboard/welcome")}
        currentProject={null}
        hasPaymentMethod={false}
        onClickShowProjectModal={() => {
          showProjectModalMock();
        }}
      />,
    );
  });
}

function emptyState(): HTMLElement {
  const element: HTMLElement | null = document.getElementById(
    "empty-state-no-projects",
  );
  expect(element).not.toBeNull();
  return element!;
}

beforeEach(() => {
  activeLocale = EN;
  invitationsWaiting = 0;
  projectCreationDisabled = false;
  PermissionUtil.setGlobalPermissions({
    globalPermissions: [Permission.User],
    projectIds: [],
    _type: "UserGlobalAccessPermission",
  });
});

afterEach(() => {
  cleanup();
  PermissionUtil.setGlobalPermissions({
    globalPermissions: [],
    projectIds: [],
    _type: "UserGlobalAccessPermission",
  });
  showProjectModalMock.mockReset();
});

describe("with no project and no invitation", () => {
  test("it says what a project is, under Create your first project", async () => {
    await renderWelcome();

    expect(emptyState()).toHaveTextContent("Create your first project");
    expect(emptyState()).toHaveTextContent(EXPLANATION);
  });

  test("the old sentence, which said nothing about projects, is gone", async () => {
    await renderWelcome();

    expect(screen.queryByText(OLD_SENTENCE, { exact: false })).toBeNull();
  });

  test("it speaks as the Create Project dialog does", () => {
    const dialog: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../App/FeatureSet/Dashboard/src/Components/Header/ProjectPicker.tsx",
      ),
      "utf8",
    );

    expect(dialog).toContain(`description="${EXPLANATION}"`);
  });

  test("renders the inline Create Project form directly on Welcome instead of a dead-end modal button", async () => {
    await renderWelcome();

    const inlineForm: HTMLElement = screen.getByTestId(
      "welcome-create-project-form",
    );
    expect(inlineForm).toBeInTheDocument();
    expect(
      within(inlineForm).getByRole("button", { name: "Create Project" }),
    ).toBeInTheDocument();
    expect(
      inlineForm.querySelector("#create-project-from input"),
    ).not.toBeNull();
    expect(showProjectModalMock).not.toHaveBeenCalled();
  });

  test("in German, the whole of it is German", async () => {
    activeLocale = DE;
    await renderWelcome();

    const german: string = String(DE[EXPLANATION]);
    expect(german).toBe(
      "Ein Projekt enthält Ihre Monitore, Vorfälle, Statusseiten und Ihr Team.",
    );
    expect(emptyState()).toHaveTextContent(german);
    expect(emptyState()).toHaveTextContent(
      String(DE["Create your first project"]),
    );
    expect(String(DE["Create your first project"])).toBe(
      "Erstes Projekt erstellen",
    );
    expect(emptyState()).not.toHaveTextContent(EXPLANATION);
  });

  test("every language has its own words for it", () => {
    const codes: Array<string> = fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json") && file !== "en.json";
      })
      .map((file: string): string => {
        return file.replace(/\.json$/, "");
      });

    expect(codes.length).toBeGreaterThanOrEqual(16);

    for (const code of codes) {
      const translated: unknown = readLocale(code)[EXPLANATION];
      expect({ code, isText: typeof translated === "string" }).toEqual({
        code,
        isText: true,
      });
      expect({ code, sameAsEnglish: translated === EXPLANATION }).toEqual({
        code,
        sameAsEnglish: false,
      });
    }
  });
});

/*
 * #9121: the page opened with no heading and no trail (`title={""}`,
 * `breadcrumbLinks={[]}`), on "No projects", which read as a failed load,
 * and a new server's admin met the server setup checklist above it as a
 * second next step. It now has a heading and a trail, says "No projects
 * yet", and Create Project is the one primary button: Home draws the server
 * setup card above the quickstart that Create Project leads to.
 */
describe("one welcoming page with one next step", () => {
  function primaryButtons(): Array<HTMLElement> {
    return screen.getAllByRole("button").filter((button: HTMLElement) => {
      return button.className.includes("bg-indigo-600");
    });
  }

  test("it has a heading and a trail", async () => {
    await renderWelcome();

    expect(WELCOME_PAGE_TITLE).toBe("Welcome to OneUptime");
    expect(
      screen.getByRole("heading", { level: 1, name: WELCOME_PAGE_TITLE }),
    ).toBeInTheDocument();
    expect(
      within(screen.getByRole("navigation")).getByText(WELCOME_PAGE_TITLE),
    ).toBeInTheDocument();
  });

  test("in German, the heading is German", async () => {
    activeLocale = DE;
    await renderWelcome();

    expect(DE[WELCOME_PAGE_TITLE]).toBe("Willkommen bei OneUptime");
    expect(
      screen.getByRole("heading", {
        level: 1,
        name: String(DE[WELCOME_PAGE_TITLE]),
      }),
    ).toBeInTheDocument();
  });

  test("Create Project is the only primary button", async () => {
    await renderWelcome();

    const primary: Array<HTMLElement> = primaryButtons();
    expect(primary).toHaveLength(1);
    expect(primary[0]).toHaveTextContent("Create Project");
  });

  test("with an invitation waiting, creating a project is not primary", async () => {
    invitationsWaiting = 1;
    await renderWelcome();

    expect(primaryButtons()).toHaveLength(0);
    expect(screen.getByTestId("create-new-project-button")).toHaveTextContent(
      "Create Project",
    );
  });

  test("the server setup checklist is not drawn here", () => {
    const source: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../App/FeatureSet/Dashboard/src/Pages/Onboarding/Welcome.tsx",
      ),
      "utf8",
    );

    expect(source).not.toContain("ServerSetupCard");
    expect(source).not.toMatch(/title=\{""\}/);
  });

  test("every language has its own words for the heading and the empty state", () => {
    const codes: Array<string> = fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json") && file !== "en.json";
      })
      .map((file: string): string => {
        return file.replace(/\.json$/, "");
      });

    for (const code of codes) {
      const locale: LocaleData = readLocale(code);
      for (const key of [WELCOME_PAGE_TITLE, "Create your first project"]) {
        const translated: unknown = locale[key];
        expect({ code, key, isText: typeof translated === "string" }).toEqual({
          code,
          key,
          isText: true,
        });
        expect({ code, key, sameAsEnglish: translated === key }).toEqual({
          code,
          key,
          sameAsEnglish: false,
        });
      }
    }
  });
});

describe("what did not change", () => {
  test("where only admins may create projects, it says to ask to join one", async () => {
    projectCreationDisabled = true;
    await renderWelcome();

    expect(
      document.getElementById("empty-state-project-creation-restricted"),
    ).not.toBeNull();
    expect(document.getElementById("empty-state-no-projects")).toBeNull();
    expect(screen.queryByText(EXPLANATION)).toBeNull();
  });

  test("with an invitation waiting, the invitations lead and no empty state competes", async () => {
    invitationsWaiting = 1;
    await renderWelcome();

    expect(screen.getByTestId("pending-invitations")).toBeInTheDocument();
    expect(document.getElementById("empty-state-no-projects")).toBeNull();
    expect(screen.queryByTestId("welcome-roadmap")).toBeNull();
    expect(
      document.getElementById("create-project-alternative"),
    ).not.toBeNull();
  });
});

describe("the three-stage onboarding roadmap", () => {
  test("shows what follows project creation on the no-projects card", async () => {
    await renderWelcome();

    const roadmap: HTMLElement = screen.getByTestId("welcome-roadmap");
    expect(roadmap).toBeInTheDocument();

    for (const step of WELCOME_ROADMAP_STEPS) {
      const item: HTMLElement = within(roadmap).getByTestId(
        `welcome-roadmap-${step.key}`,
      );
      expect(item).toHaveTextContent(step.title);
      expect(item).toHaveTextContent(step.description);
    }
  });

  test("the welcome page and its cards span the full page width without narrow centring", async () => {
    let container!: HTMLElement;
    await act(async () => {
      const rendered: ReturnType<typeof render> = render(
        <Welcome
          pageRoute={new Route("/dashboard/welcome")}
          currentProject={null}
          hasPaymentMethod={false}
          onClickShowProjectModal={() => {
            showProjectModalMock();
          }}
        />,
      );
      container = rendered.container;
    });

    const pageRoot: HTMLElement = container.firstElementChild as HTMLElement;
    expect(pageRoot.className).toContain("max-w-full");
    expect(pageRoot.className).not.toContain("mx-auto");
    expect(pageRoot.className).not.toContain("max-w-7xl");

    const card: HTMLElement = emptyState();
    expect(card.className).toContain("w-full");
    expect(card.className).not.toContain("mx-auto");
    expect(card.className).not.toContain("max-w-3xl");
  });

  test("with pending invitations, the alternative create-project card spans the full width too", async () => {
    invitationsWaiting = 1;
    await renderWelcome();

    const alternative: HTMLElement | null = document.getElementById(
      "create-project-alternative",
    );
    expect(alternative).not.toBeNull();
    expect(alternative!.className).toContain("w-full");
    expect(alternative!.className).not.toContain("mx-auto");
    expect(alternative!.className).not.toContain("max-w-3xl");
  });

  test("is translated in every non-English locale", () => {
    const codes: Array<string> = fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json") && file !== "en.json";
      })
      .map((file: string): string => {
        return file.replace(/\.json$/, "");
      });

    for (const code of codes) {
      const locale: LocaleData = readLocale(code);
      for (const step of WELCOME_ROADMAP_STEPS) {
        for (const key of [step.title, step.description]) {
          const translated: unknown = locale[key];
          expect({ code, key, isText: typeof translated === "string" }).toEqual(
            { code, key, isText: true },
          );
          expect({ code, key, sameAsEnglish: translated === key }).toEqual({
            code,
            key,
            sameAsEnglish: false,
          });
        }
      }
    }
  });
});
