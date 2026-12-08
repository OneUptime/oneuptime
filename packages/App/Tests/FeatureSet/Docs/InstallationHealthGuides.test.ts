import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFindingId,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { ONEUPTIME_HEALTH_GUIDE_PAGE } from "Common/Types/InstallationHealth/InstallationHealthGuides";
import { ServerInstallKind } from "Common/Types/ServerSetup/ServerSetupChecklist";
import {
  DocsContainerUse,
  DocsHeading,
  DocsLink,
  DocsPageLink,
  NAV_PAGES,
  ScannedPage,
  TRANSLATED_LANGUAGES,
  anchorsOf,
  hasPage,
  parseDocsLink,
  scanPage,
} from "./DocsContentSupport";
import { describe, expect, test } from "@jest/globals";

/*
 * THE GUIDE OF EVERY FINDING OF ONEUPTIME HEALTH (#12794).
 *
 * Each finding says what is wrong and, in a sentence, how to fix it. Its
 * guide says the rest: what it means, how to confirm it, and the fix, with
 * the commands for Docker Compose and for Kubernetes. The Admin Dashboard
 * links it as "Read the guide", and `npm run doctor` and diagnose.sh print
 * it under the finding.
 *
 * Every entry of the catalogue (INSTALLATION_HEALTH_WORDS) names its guide,
 * so a finding added later names one too. This holds each to a section of
 * the docs this server serves that covers the install the finding is shown
 * on: its section of the OneUptime Health page, in a tab for each install,
 * or a guide of its own elsewhere, which that page links.
 */

const IDS: Array<InstallationHealthFindingId> = Object.values(
  InstallationHealthFindingId,
);

const INSTALLS: Array<ServerInstallKind> = [
  ServerInstallKind.DockerCompose,
  ServerInstallKind.Kubernetes,
];

/*
 * A finding only one install can show, and that install: the Helm chart's
 * findings come from the chart, which a Docker Compose server does not run
 * (#12860). Its guide covers that install.
 */
const ONE_INSTALL_ONLY: Partial<
  Record<InstallationHealthFindingId, ServerInstallKind>
> = {
  [InstallationHealthFindingId.ChartConfiguration]:
    ServerInstallKind.Kubernetes,
};

const TAB_TITLES: Record<string, string> = {
  [ServerInstallKind.DockerCompose]: "Docker Compose",
  [ServerInstallKind.Kubernetes]: "Kubernetes",
};

// The page of each install covers that install, and no other.
const INSTALL_PAGES: Record<string, ServerInstallKind> = {
  "installation/docker-compose": ServerInstallKind.DockerCompose,
  "installation/kubernetes": ServerInstallKind.Kubernetes,
};

// What a section says about each install, where it has no tab for it.
const INSTALL_WORDS: Record<string, RegExp> = {
  [ServerInstallKind.DockerCompose]:
    /Docker Compose|config\.env|docker compose|npm run|npm start/,
  [ServerInstallKind.Kubernetes]: /Kubernetes|Helm|helm upgrade|kubectl/,
};

const guidesOfEntry: (id: InstallationHealthFindingId) => Array<string> = (
  id: InstallationHealthFindingId,
): Array<string> => {
  const entry: { guide: string; guideOn?: Record<string, string> } =
    INSTALLATION_HEALTH_WORDS[id];

  return [entry.guide, ...Object.values(entry.guideOn || {})];
};

// Every guide a finding links: each entry's own, and each install's.
const GUIDES: Array<string> = Array.from(new Set(IDS.flatMap(guidesOfEntry)));

const linkOf: (guide: string) => DocsPageLink = (
  guide: string,
): DocsPageLink => {
  const link: DocsPageLink | null = parseDocsLink(guide);

  if (!link) {
    throw new Error(`${guide} is not a page of the docs`);
  }

  return link;
};

const HEALTH_PAGE: string = linkOf(ONEUPTIME_HEALTH_GUIDE_PAGE).page;

// The sections of the OneUptime Health page a finding links.
const HEALTH_PAGE_SECTIONS: Array<DocsPageLink> = GUIDES.map(linkOf).filter(
  (link: DocsPageLink): boolean => {
    return link.page === HEALTH_PAGE;
  },
);

interface DocsSection {
  lines: Array<string>;
  // Each :::tabs in it.
  tabs: Array<DocsContainerUse>;
}

/*
 * The section a link opens: its heading's lines, up to the next heading of
 * its level or above. The whole page, for a link with no anchor.
 */
const sectionOf: (link: DocsPageLink) => DocsSection = (
  link: DocsPageLink,
): DocsSection => {
  const scanned: ScannedPage = scanPage("en", link.page);
  let start: number = 1;
  let end: number = scanned.lines.length + 1;

  if (link.anchor !== null) {
    const heading: DocsHeading | undefined = scanned.headings.find(
      (candidate: DocsHeading): boolean => {
        return candidate.line !== 1 && candidate.slug === link.anchor;
      },
    );

    if (!heading) {
      throw new Error(`${link.page} has no heading #${link.anchor}`);
    }

    const next: DocsHeading | undefined = scanned.headings.find(
      (candidate: DocsHeading): boolean => {
        return (
          candidate.line > heading.line && candidate.level <= heading.level
        );
      },
    );

    start = heading.line;
    end = next ? next.line : end;
  }

  return {
    lines: scanned.lines.slice(start - 1, end - 1),
    tabs: scanned.containers.filter((use: DocsContainerUse): boolean => {
      return use.name === "tabs" && use.line >= start && use.line < end;
    }),
  };
};

// The installs a guide covers: in a tab of their own, or in its words.
const installsCoveredBy: (guide: string) => Array<ServerInstallKind> = (
  guide: string,
): Array<ServerInstallKind> => {
  const link: DocsPageLink = linkOf(guide);
  const ownPage: ServerInstallKind | undefined = INSTALL_PAGES[link.page];

  if (ownPage) {
    return [ownPage];
  }

  const section: DocsSection = sectionOf(link);
  const text: string = section.lines.join("\n");

  return INSTALLS.filter((install: ServerInstallKind): boolean => {
    return (
      section.tabs.some((use: DocsContainerUse): boolean => {
        return use.tabs.includes(TAB_TITLES[install]!);
      }) || INSTALL_WORDS[install]!.test(text)
    );
  });
};

// A tab's first line, "@tab <label>", and the ":::" that closes the tabs.
const TAB_LINE: RegExp = /^@tab\s+(.+?)\s*$/;
const CONTAINER_END_LINE: RegExp = /^:::\s*$/;

// What each tab of a :::tabs says, by its label.
const tabTextsOf: (
  scanned: ScannedPage,
  tabs: DocsContainerUse,
) => Record<string, string> = (
  scanned: ScannedPage,
  tabs: DocsContainerUse,
): Record<string, string> => {
  const texts: Record<string, string> = {};
  let label: string | null = null;

  // The lines after ":::tabs", to its closing ":::".
  for (const line of scanned.lines.slice(tabs.line)) {
    const tab: RegExpMatchArray | null = line.match(TAB_LINE);

    if (tab) {
      label = tab[1]!;
      texts[label] = "";
    } else if (CONTAINER_END_LINE.test(line)) {
      break;
    } else if (label !== null) {
      texts[label] += `${line}\n`;
    }
  }

  return texts;
};

describe("the guide of every finding of OneUptime Health", () => {
  test.each(IDS)(
    "%s links a section of the docs this server serves",
    (id: InstallationHealthFindingId) => {
      expect(INSTALLATION_HEALTH_WORDS[id].guide).toMatch(/^\/docs\//);

      for (const guide of guidesOfEntry(id)) {
        const link: DocsPageLink = linkOf(guide);

        // In the nav, so the docs serve it, and the page is there.
        expect(NAV_PAGES).toContain(link.page);
        expect(hasPage("en", link.page)).toBe(true);

        if (link.anchor !== null) {
          expect(anchorsOf("en", link.page)).toContain(link.anchor);
        }
      }
    },
  );

  test.each(IDS)(
    "%s links, on Docker Compose and on Kubernetes, a guide that covers that install",
    (id: InstallationHealthFindingId) => {
      const onlyOn: ServerInstallKind | undefined = ONE_INSTALL_ONLY[id];

      for (const install of onlyOn ? [onlyOn] : INSTALLS) {
        const guide: string | null = InstallationHealthUtil.getGuide(
          id,
          install,
        );

        expect(guide).toMatch(/^\/docs\//);
        expect({ install: install, covers: installsCoveredBy(guide!) }).toEqual(
          {
            install: install,
            covers: expect.arrayContaining([install]),
          },
        );
      }

      // A server that cannot tell how it was installed: the entry's guide.
      expect(
        InstallationHealthUtil.getGuide(id, ServerInstallKind.Unknown),
      ).toBe(INSTALLATION_HEALTH_WORDS[id].guide);
    },
  );

  test("each section of the OneUptime Health page a finding links has a tab for Docker Compose and one for Kubernetes, each with its steps", () => {
    const scanned: ScannedPage = scanPage("en", HEALTH_PAGE);

    expect(HEALTH_PAGE_SECTIONS.length).toBeGreaterThan(20);

    for (const section of HEALTH_PAGE_SECTIONS) {
      const tabs: Array<DocsContainerUse> = sectionOf(section).tabs;

      expect({
        section: section.anchor,
        tabs: tabs.map((use: DocsContainerUse): Array<string> => {
          return use.tabs;
        }),
      }).toEqual({
        section: section.anchor,
        tabs: [["Docker Compose", "Kubernetes"]],
      });

      const texts: Record<string, string> = tabTextsOf(scanned, tabs[0]!);

      for (const install of INSTALLS) {
        expect({
          section: section.anchor,
          install: install,
          isEmpty: (texts[TAB_TITLES[install]!] || "").trim() === "",
        }).toEqual({
          section: section.anchor,
          install: install,
          isEmpty: false,
        });
      }
    }
  });

  test("every section of the OneUptime Health page with steps for each install is one a finding links", () => {
    const scanned: ScannedPage = scanPage("en", HEALTH_PAGE);
    const linked: Set<string | null> = new Set(
      HEALTH_PAGE_SECTIONS.map((link: DocsPageLink): string | null => {
        return link.anchor;
      }),
    );

    const unlinked: Array<string> = scanned.containers
      .filter((use: DocsContainerUse): boolean => {
        return use.name === "tabs";
      })
      .map((use: DocsContainerUse): string => {
        const above: Array<DocsHeading> = scanned.headings.filter(
          (heading: DocsHeading): boolean => {
            return heading.line < use.line;
          },
        );

        return above[above.length - 1]!.slug;
      })
      .filter((slug: string): boolean => {
        // The commands every section below uses.
        return slug !== "before-you-start" && !linked.has(slug);
      });

    expect(unlinked).toEqual([]);
  });

  test("the OneUptime Health page links every guide of its own a finding links, so it lists them all", () => {
    const targets: Array<string> = scanPage("en", HEALTH_PAGE).links.map(
      (link: DocsLink): string => {
        return link.target;
      },
    );
    const elsewhere: Array<string> = GUIDES.filter((guide: string): boolean => {
      return linkOf(guide).page !== HEALTH_PAGE;
    });

    expect(elsewhere.length).toBeGreaterThan(5);
    expect(
      elsewhere.filter((guide: string): boolean => {
        return !targets.includes(guide);
      }),
    ).toEqual([]);
  });

  /*
   * #13405: the standalone quickstart has neither npm run doctor nor helm
   * test. The page's opening names its own doctor beside them, and Before
   * you start gives it a tab of its own between Docker Compose's and
   * Kubernetes', in English and in every translation.
   */
  test("the OneUptime Health page names the standalone quickstart's doctor, in every language", () => {
    const doctor: string =
      "docker compose -f compose.quickstart.yml run --rm doctor";
    const anotherInstall: RegExp = /\bnpm\b|\bhelm\b|kubectl/;

    for (const language of ["en", ...TRANSLATED_LANGUAGES]) {
      const scanned: ScannedPage = scanPage(language, HEALTH_PAGE);
      const before: DocsContainerUse = scanned.containers.find(
        (use: DocsContainerUse): boolean => {
          return use.name === "tabs";
        },
      )!;
      const quickstart: string =
        tabTextsOf(scanned, before)[before.tabs[1]!] || "";

      expect({
        language,
        opening: scanned.lines[2]!.includes(doctor),
        tabs: before.tabs.length,
        others: [before.tabs[0], before.tabs[2]],
        names: quickstart.includes(doctor),
        namesAnotherInstall: anotherInstall.test(quickstart),
      }).toEqual({
        language,
        opening: true,
        tabs: 3,
        others: ["Docker Compose", "Kubernetes"],
        names: true,
        namesAnotherInstall: false,
      });
    }
  });
});
