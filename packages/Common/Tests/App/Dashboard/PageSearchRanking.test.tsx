import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import * as React from "react";
import Permission from "../../../Types/Permission";
import GlobalEvents from "../../../UI/Utils/GlobalEvents";
import { goTo, PROJECT_ID } from "./SideMenuHarness";
import DashboardCommandPalette from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPalette";
import EventName from "../../../../App/FeatureSet/Dashboard/src/Utils/EventName";

/*
 * What Search (Cmd/Ctrl+K) puts first, through the real palette, the real
 * page index and the real products menu, in English. Each row reads
 * "<title> — <breadcrumb>" (a product has no breadcrumb), in the order the
 * palette lists them; Enter opens the first.
 */

jest.mock("react-i18next", () => {
  const nodeFs: typeof import("fs") = jest.requireActual(
    "fs",
  ) as typeof import("fs");
  const nodePath: typeof import("path") = jest.requireActual(
    "path",
  ) as typeof import("path");

  const english: Record<string, unknown> = JSON.parse(
    nodeFs.readFileSync(
      nodePath.join(
        __dirname,
        "..",
        "..",
        "..",
        "..",
        "App",
        "FeatureSet",
        "Dashboard",
        "src",
        "Locales",
        "en.json",
      ),
      "utf8",
    ),
  ) as Record<string, unknown>;

  const translate: (key: string, defaultValue?: unknown) => string = (
    key: string,
    defaultValue?: unknown,
  ): string => {
    if (typeof english[key] === "string") {
      return english[key] as string;
    }

    let value: unknown = english;

    for (const part of key.split(".")) {
      if (typeof value !== "object" || value === null) {
        value = undefined;
        break;
      }

      value = (value as Record<string, unknown>)[part];
    }

    if (typeof value === "string") {
      return value;
    }

    return typeof defaultValue === "string" ? defaultValue : key;
  };

  return {
    useTranslation: () => {
      return { t: translate };
    },
  };
});

jest.mock("../../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;
  const config: Record<string, unknown> = { ...actual };

  Object.defineProperty(config, "BILLING_ENABLED", {
    enumerable: true,
    value: true,
  });

  return config;
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (): Promise<unknown> => {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 10 });
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return [Permission.ProjectOwner];
      },
      // The rows PermissionGate reads the blocks from: none.
      getProjectPermissions: (): null => {
        return null;
      },
    },
  };
});

const openPalette: () => void = (): void => {
  render(<DashboardCommandPalette />);
  act((): void => {
    GlobalEvents.dispatchEvent(EventName.COMMAND_PALETTE_TOGGLE);
  });
};

// The rows a query lists, in order: "<title> — <breadcrumb>".
const rows: (query: string) => Array<string> = (
  query: string,
): Array<string> => {
  fireEvent.change(screen.getByTestId("command-palette-input"), {
    target: { value: query },
  });

  return screen.queryAllByRole("option").map((option: HTMLElement): string => {
    const title: string =
      option.querySelector("p.font-medium")?.textContent || "";
    const breadcrumb: HTMLElement | null = option.querySelector(
      '[data-testid$="-breadcrumb"]',
    );

    if (!breadcrumb) {
      return title;
    }

    const crumbs: string = Array.from(breadcrumb.childNodes)
      .filter((node: ChildNode): boolean => {
        return !(
          node instanceof HTMLElement && node.classList.contains("sr-only")
        );
      })
      .map((node: ChildNode): string => {
        return node.textContent || "";
      })
      .join("")
      .replace(/›/g, " › ")
      .replace(/\s+/g, " ")
      .trim();

    return `${title} — ${crumbs}`;
  });
};

beforeEach(() => {
  cleanup();
  window.localStorage.clear();
  goTo(`/dashboard/${PROJECT_ID}/home`);
  openPalette();
});

describe("what the maintainer searched for comes first", () => {
  test("'api keys' and 'API key' open API Keys", () => {
    expect(rows("api keys")[0]).toBe("API Keys — Project Settings › Advanced");
    expect(rows("API key")[0]).toBe("API Keys — Project Settings › Advanced");
  });

  /*
   * The page is named for the action done on it since #9134, so the action
   * stands in for it: one row, not two of one name.
   */
  test("'delete project' offers the action, once", () => {
    expect(rows("delete project")[0]).toBe(
      "Delete Project — Project Settings › Danger Zone",
    );
    expect(
      rows("delete project").filter((row: string): boolean => {
        return row.startsWith("Delete Project — ");
      }),
    ).toHaveLength(1);
  });

  test("on-call schedules and policies, however they are written", () => {
    for (const query of [
      "on-call schedules",
      "on call schedule",
      "oncall schedules",
    ]) {
      expect(rows(query)[0]).toBe("On-Call Schedules — On-Call › Schedules");
    }

    for (const query of [
      "on-call policy",
      "On Call Policies",
      "oncall policy",
    ]) {
      expect(rows(query)[0]).toBe("On-Call Policies — On-Call › Policies");
    }
  });

  test("'pager', 'escalation' and 'rota' find on-call, and only on-call", () => {
    expect(rows("pager")).toEqual(
      expect.arrayContaining([
        "On-Call",
        "On-Call Policies — On-Call › Policies",
      ]),
    );
    // "pager" is a real word here: Status Pages is not offered for it.
    expect(rows("pager")).not.toContain("Status Pages");

    expect(rows("escalation").slice(0, 2)).toEqual([
      "On-Call",
      "On-Call Policies — On-Call › Policies",
    ]);

    expect(rows("rota")[0]).toBe("On-Call Schedules — On-Call › Schedules");
  });
});

describe("a name many pages share gives way to a distinctive one", () => {
  test("'api' opens API Keys before the thirty Developer pages called API", () => {
    const listed: Array<string> = rows("api");

    expect(listed[0]).toBe("API Keys — Project Settings › Advanced");
    expect(listed).toContain("API — Incidents › Developer");
    expect(listed.indexOf("API — Incidents › Developer")).toBeGreaterThan(0);
  });

  test("'settings' opens Project Settings and User Settings before a page called Settings", () => {
    const listed: Array<string> = rows("settings");

    expect(listed.slice(0, 2)).toEqual(["Project Settings", "User Settings"]);
    expect(listed.indexOf("Settings — Incidents › AI")).toBeGreaterThan(1);
  });

  test("'monitors' opens the Monitors product, where Security Events monitors are listed too", () => {
    const listed: Array<string> = rows("monitors");

    expect(listed[0]).toBe("Monitors");
    expect(listed).toContain("All Monitors — Monitors");
    // Security Events has no Monitors page of its own any more.
    expect(
      listed.filter((row: string): boolean => {
        return row.includes("Security Events");
      }),
    ).toEqual([]);
  });

  test("'slack' lists every Slack page, Project Settings first", () => {
    const listed: Array<string> = rows("slack");

    expect(listed[0]).toBe("Slack — Project Settings › Workspace");
    expect(listed).toEqual(
      expect.arrayContaining([
        "Slack — Incidents › Workspace",
        "Slack — Alerts › Workspace",
        "Slack — On-Call › Workspace",
        "Slack — User Settings › Workspace",
      ]),
    );
  });
});

describe("the breadcrumb tells pages apart and narrows a search", () => {
  test("'custom fields' lists one row per product, each saying where it is", () => {
    expect(rows("custom fields")).toEqual(
      expect.arrayContaining([
        "Custom Fields — Incidents › Settings",
        "Custom Fields — Alerts › Settings",
        "Custom Fields — Monitors › Settings",
        "Custom Fields — On-Call › Settings",
        "Custom Fields — Status Pages › Settings",
        "Custom Fields — Teams › Settings",
        "Custom Fields — Users › Settings",
      ]),
    );
  });

  test("'incident custom fields' and 'custom fields incidents' open the Incidents one", () => {
    expect(rows("incident custom fields")[0]).toBe(
      "Custom Fields — Incidents › Settings",
    );
    expect(rows("custom fields incidents")[0]).toBe(
      "Custom Fields — Incidents › Settings",
    );
  });

  test("'incident settings' lists the pages of Incidents > Settings, incident-named ones first", () => {
    const listed: Array<string> = rows("incident settings");

    expect(listed[0]).toMatch(
      /^Incident (State|Severity|Templates|Roles) — Incidents › Settings$/,
    );
    expect(listed).toContain("Custom Fields — Incidents › Settings");
    expect(listed).not.toContain("Owner Rules — Incidents › Rules");
  });

  /*
   * The AI section of Incidents and Alerts has a page called Settings too;
   * naming AI finds it, and naming neither product's settings page leaves
   * it after Incidents > Settings.
   */
  test("'incident ai settings' and 'alert ai settings' open each product's AI settings", () => {
    expect(rows("incident ai settings")[0]).toBe("Settings — Incidents › AI");
    expect(rows("alert ai settings")[0]).toBe("Settings — Alerts › AI");
    expect(rows("incident settings")).toContain("Settings — Incidents › AI");
  });

  test("the AI section's Insights and Activity are found by the product and the page", () => {
    expect(rows("incident ai insights")[0]).toBe("Insights — Incidents › AI");
    expect(rows("alert ai insights")[0]).toBe("Insights — Alerts › AI");
    expect(rows("incident ai logs")[0]).toBe("Activity — Incidents › AI");
    expect(rows("alert ai logs")[0]).toBe("Activity — Alerts › AI");
    expect(rows("recurring problems")).toEqual(
      expect.arrayContaining([
        "Insights — Incidents › AI",
        "Insights — Alerts › AI",
      ]),
    );
  });

  test("'user settings' opens User Settings, then its own pages", () => {
    const listed: Array<string> = rows("user settings");

    expect(listed[0]).toBe("User Settings");
    expect(listed).toContain(
      "Notification Methods — User Settings › Alerts & Notifications",
    );
  });

  test("a word that only names where pages live finds the product, not every page in it", () => {
    const listed: Array<string> = rows("incidents");

    expect(listed[0]).toBe("Incidents");
    // No page is listed for living in Incidents alone.
    expect(listed).not.toContain("Owner Rules — Incidents › Rules");
    expect(listed).not.toContain("Custom Fields — Incidents › Settings");
  });
});

describe("search forgives the way people type", () => {
  test("case, accents and punctuation do not matter", () => {
    expect(rows("NOTIFICATION-SETTINGS")[0]).toMatch(
      /^Notification Settings — /,
    );
    // The page's old name, which Search still knows it by.
    expect(rows("dángér zóne")[0]).toBe(
      "Delete Project — Project Settings › Danger Zone",
    );
  });

  test("words can come in any order, and a plural need not match", () => {
    expect(rows("keys api")[0]).toBe("API Keys — Project Settings › Advanced");
    expect(rows("policies on-call")[0]).toBe(
      "On-Call Policies — On-Call › Policies",
    );
  });

  test("other words for a page find it", () => {
    expect(rows("2fa")[0]).toBe(
      "Two-factor authentication — User Profile › Security",
    );
    expect(rows("change password")[0]).toBe(
      "Password Management — User Profile › Security",
    );
    expect(rows("saml")[0]).toBe("SSO — Project Settings › Security");
    expect(rows("invoices")[0]).toBe(
      "Invoices — Project Settings › Billing and Invoices",
    );
  });

  test("a typo is forgiven when nothing matches as typed", () => {
    expect(rows("incidnets")[0]).toBe("Incidents");
    expect(rows("shedules")).toContain(
      "On-Call Schedules — On-Call › Schedules",
    );
  });

  test("initials find a page when nothing matches better", () => {
    expect(rows("ak")[0]).toBe("API Keys — Project Settings › Advanced");
    expect(rows("ocp")[0]).toBe("On-Call Policies — On-Call › Policies");

    // "ai" names the AI pages, so Active Incidents is not offered for its initials.
    const ai: Array<string> = rows("ai");
    expect(ai.length).toBeGreaterThan(0);
    expect(
      ai.filter((row: string): boolean => {
        return row.startsWith("Active ");
      }),
    ).toEqual([]);
  });

  test("nothing is listed for words nothing holds", async () => {
    const previousFetch: unknown = (globalThis as unknown as { fetch: unknown })
      .fetch;
    (globalThis as unknown as { fetch: unknown }).fetch =
      (): Promise<unknown> => {
        return Promise.reject(new Error("offline"));
      };

    try {
      expect(rows("zzzz nothing here")).toEqual([]);
      expect(
        screen.getByTestId("command-palette-searching-empty"),
      ).toBeInTheDocument();
      expect(
        await screen.findByTestId("command-palette-empty"),
      ).toBeInTheDocument();
    } finally {
      (globalThis as unknown as { fetch: unknown }).fetch = previousFetch;
    }
  });
});

/*
 * A setting is found by the name its card or switch shows, not only by the
 * menu entry of the page that holds it (PageSearchIndex: a page's
 * settings). Each of these found nothing, or another page, before. The
 * result is the setting itself, by that name, and says the page it is on:
 * a row called "Billing" for "cancel plan" never said why it was found.
 */
describe("a setting is found by the name its card shows", () => {
  test.each([
    [
      "require sso to sign in",
      "Require SSO to Sign In — Project Settings › Security › SSO",
    ],
    // On Products, under Monitors, since Feature Flags went (#7324).
    ["monitor groups", "Monitor Groups — Project Settings › Basic › Products"],
    ["feature flags", "Products — Project Settings › Basic"],
    [
      "customer support access",
      "Customer Support Access — Project Settings › Basic › Project",
    ],
    [
      "cancel plan",
      "Cancel Plan — Project Settings › Billing and Invoices › Billing",
    ],
    [
      "business details",
      "Business Details / Billing Address — Project Settings › Billing and Invoices › Billing",
    ],
    // A folded card: its page took the name the switches' card had (#6817).
    [
      "custom smtp configs",
      "Custom SMTP Configs — Project Settings › Notifications › Notification Channels",
    ],
    ["ai context", "AI context — Project Settings › AI › AI Features"],
    [
      "daily ai spend limit",
      "Daily AI Spend Limit (USD) — Project Settings › AI › AI Features",
    ],
    ["timezone", "Timezone — User Profile › Basic › Overview"],
    ["time zone", "Timezone — User Profile › Basic › Overview"],
    [
      "remind me before shifts",
      "Remind me before shifts — User Settings › Profile & Calendar › Calendar Feed",
    ],
  ])('"%s" lists %s first', (query: string, row: string) => {
    expect(rows(query)[0]).toBe(row);
  });

  /*
   * Require SSO to Sign In was Require SSO for Login, and Force SSO for
   * Login before that (#9278): people who learned those names still find
   * the page that holds the switch.
   */
  test.each(["require sso for login", "force sso for login"])(
    '"%s", an old name, still finds the SSO page',
    (query: string) => {
      expect(rows(query)[0]).toBe("SSO — Project Settings › Security");
    },
  );

  test("a setting is listed among the pages, by how well it matches", () => {
    /*
     * The SSO page, then its four cards that hold the word, then the pages
     * that only hold it inside a keyword ("processors"): a group of their
     * own would have drawn every page above every setting.
     */
    expect(rows("sso").slice(0, 6)).toEqual([
      "SSO — Project Settings › Security",
      "SSO Sign-in Link — Project Settings › Security › SSO",
      "SSO Settings — Project Settings › Security › SSO",
      "Require SSO to Sign In — Project Settings › Security › SSO",
      "Manage Sign-In with SSO — Project Settings › Security › SSO",
      "Pipelines — Logs › Log Settings",
    ]);
  });

  test("a setting never comes before the page it is on", () => {
    /*
     * "saml" is a word for the SSO page and the name of its SAML card;
     * "sso link" is a word for the page and in its SSO Sign-in Link card's
     * name. The page first, its card right after it.
     */
    expect(rows("saml").slice(0, 2)).toEqual([
      "SSO — Project Settings › Security",
      "SAML — Project Settings › Security › SSO",
    ]);
    expect(rows("sso link").slice(0, 2)).toEqual([
      "SSO — Project Settings › Security",
      "SSO Sign-in Link — Project Settings › Security › SSO",
    ]);
    // The card's old name still finds its page (#9918).
    expect(rows("test single sign on")[0]).toBe(
      "SSO — Project Settings › Security",
    );
  });

  test("a page whose own name matches as well comes before a setting", () => {
    expect(rows("billing").slice(0, 2)).toEqual([
      "Billing — Project Settings › Billing and Invoices",
      "Business Details / Billing Address — Project Settings › Billing and Invoices › Billing",
    ]);
  });
});
