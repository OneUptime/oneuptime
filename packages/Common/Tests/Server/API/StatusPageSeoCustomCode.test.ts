import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageAPI, {
  StatusPageSeoEntry,
} from "../../../Server/API/StatusPageAPI";
import StatusPageService from "../../../Server/Services/StatusPageService";
import BlockedProjectStatusPages from "../../../Server/Utils/StatusPage/BlockedProjectStatusPages";
import StatusPageReadCache from "../../../Server/Utils/StatusPage/StatusPageReadCache";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, it, jest } from "@jest/globals";

/*
 * WHETHER A STATUS PAGE HAS CODE OF ITS OWN, FOR ITS HTML (#12407).
 *
 * A status page's HTML links the stylesheet its app's build compiled for
 * every class OneUptime's code writes. A page's own header and footer HTML,
 * and its JavaScript, may write any Tailwind class, which only Tailwind's
 * runtime styles: where that code is served, the page loads the runtime, as
 * every page did before (App/FeatureSet/Frontend/Utils/StatusPage.ts,
 * statusPageLoadsTailwindRuntime). What the page's HTML is rendered with
 * (/seo, readSeoEntry) says whether it has any, and the classes its HTML
 * writes, so a page whose classes the stylesheet holds links it alone
 * (#12502) - never the code itself.
 */

const HEADER_HTML: string = '<nav class="mx-auto max-w-5xl">Acme</nav>';
const FOOTER_HTML: string = '<footer class="py-8">Acme Inc.</footer>';
const CUSTOM_JAVASCRIPT: string = "window.acmeWidget = true;";

type ReadSeoEntry = (
  statusPageId: ObjectID,
) => Promise<StatusPageSeoEntry | null>;

describe("what a status page's HTML is rendered with (/seo)", () => {
  const statusPageId: ObjectID = ObjectID.generate();

  afterEach(() => {
    jest.restoreAllMocks();
    StatusPageReadCache.clearAll();
  });

  const storedPage: (code: {
    headerHTML?: string | undefined;
    footerHTML?: string | undefined;
    customJavaScript?: string | undefined;
  }) => StatusPage = (code: {
    headerHTML?: string | undefined;
    footerHTML?: string | undefined;
    customJavaScript?: string | undefined;
  }): StatusPage => {
    const statusPage: StatusPage = new StatusPage();
    statusPage.id = statusPageId;
    statusPage.name = "Acme Status";
    statusPage.isPublicStatusPage = true;
    statusPage.isArchived = false;

    if (code.headerHTML !== undefined) {
      statusPage.headerHTML = code.headerHTML;
    }

    if (code.footerHTML !== undefined) {
      statusPage.footerHTML = code.footerHTML;
    }

    if (code.customJavaScript !== undefined) {
      statusPage.customJavaScript = code.customJavaScript;
    }

    return statusPage;
  };

  // Private to the API: what /seo and getSeoByIdOrDomain keep.
  const readSeoEntry: ReadSeoEntry = (
    id: ObjectID,
  ): Promise<StatusPageSeoEntry | null> => {
    return StatusPageAPI["readSeoEntry"](id);
  };

  it("reads the page's header and footer HTML and its JavaScript", async () => {
    const findOneBy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(StatusPageService, "findOneBy")
      .mockResolvedValue(storedPage({}));

    await readSeoEntry(statusPageId);

    const select: Record<string, unknown> = (
      findOneBy.mock.calls[0]![0] as { select: Record<string, unknown> }
    ).select;

    expect(select["headerHTML"]).toBe(true);
    expect(select["footerHTML"]).toBe(true);
    expect(select["customJavaScript"]).toBe(true);
  });

  it.each([
    ["header HTML", true, { headerHTML: HEADER_HTML }],
    ["footer HTML", true, { footerHTML: FOOTER_HTML }],
    ["JavaScript", true, { customJavaScript: CUSTOM_JAVASCRIPT }],
    [
      "all three",
      true,
      {
        headerHTML: HEADER_HTML,
        footerHTML: FOOTER_HTML,
        customJavaScript: CUSTOM_JAVASCRIPT,
      },
    ],
    ["none", false, {}],
    [
      "each of them empty",
      false,
      { headerHTML: "", footerHTML: "", customJavaScript: "" },
    ],
  ])(
    "a page with %s has code of its own: %s",
    async (_name: string, expected: boolean, code: Record<string, string>) => {
      jest
        .spyOn(StatusPageService, "findOneBy")
        .mockResolvedValue(storedPage(code));

      const entry: StatusPageSeoEntry | null = await readSeoEntry(statusPageId);

      expect(entry?.hasCustomCode).toBe(expected);
    },
  );

  it.each([
    ["header HTML", ["max-w-5xl", "mx-auto"], { headerHTML: HEADER_HTML }],
    ["footer HTML", ["py-8"], { footerHTML: FOOTER_HTML }],
    [
      "header and footer HTML",
      ["max-w-5xl", "mx-auto", "py-8"],
      { headerHTML: HEADER_HTML, footerHTML: FOOTER_HTML },
    ],
    // JavaScript may add any class while it runs: only the runtime can tell.
    ["JavaScript", null, { customJavaScript: CUSTOM_JAVASCRIPT }],
    [
      "all three",
      null,
      {
        headerHTML: HEADER_HTML,
        footerHTML: FOOTER_HTML,
        customJavaScript: CUSTOM_JAVASCRIPT,
      },
    ],
    ["none", [], {}],
  ])(
    "a page with %s writes the classes %j (#12502)",
    async (
      _name: string,
      expected: Array<string> | null,
      code: Record<string, string>,
    ) => {
      jest
        .spyOn(StatusPageService, "findOneBy")
        .mockResolvedValue(storedPage(code));

      const entry: StatusPageSeoEntry | null = await readSeoEntry(statusPageId);

      expect(entry?.customCodeClasses).toEqual(expected);
    },
  );

  it("keeps whether the page has code, and the classes its HTML writes, never the code", async () => {
    jest.spyOn(StatusPageService, "findOneBy").mockResolvedValue(
      storedPage({
        headerHTML: HEADER_HTML,
        footerHTML: FOOTER_HTML,
      }),
    );

    const kept: string = JSON.stringify(await readSeoEntry(statusPageId));

    expect(kept).toContain("mx-auto");
    expect(kept).not.toContain("Acme Inc.");
    expect(kept).not.toContain("<nav");
    expect(kept).not.toContain("class=");

    jest.restoreAllMocks();
    jest.spyOn(StatusPageService, "findOneBy").mockResolvedValue(
      storedPage({
        headerHTML: HEADER_HTML,
        footerHTML: FOOTER_HTML,
        customJavaScript: CUSTOM_JAVASCRIPT,
      }),
    );

    const keptWithJavaScript: string = JSON.stringify(
      await readSeoEntry(statusPageId),
    );

    expect(keptWithJavaScript).not.toContain("Acme Inc.");
    expect(keptWithJavaScript).not.toContain("mx-auto");
    expect(keptWithJavaScript).not.toContain("acmeWidget");
  });

  it("is handed to the frontend's server with the page's /seo", async () => {
    jest
      .spyOn(StatusPageService, "resolveStatusPageIdOrNull")
      .mockResolvedValue(statusPageId);
    jest
      .spyOn(BlockedProjectStatusPages, "isStatusPageOfBlockedProject")
      .mockResolvedValue(false);
    jest
      .spyOn(StatusPageService, "getProjectIdOfStatusPage")
      .mockResolvedValue(null);
    jest
      .spyOn(StatusPageService, "findOneBy")
      .mockResolvedValue(storedPage({ footerHTML: FOOTER_HTML }));

    const answer: Awaited<ReturnType<typeof StatusPageAPI.getSeoByIdOrDomain>> =
      await StatusPageAPI.getSeoByIdOrDomain("status.acme.example");

    expect(answer).toMatchObject({
      status: "ok",
      hasCustomCode: true,
      customCodeClasses: ["py-8"],
    });
    expect(JSON.stringify(answer)).not.toContain("Acme Inc.");
  });
});
