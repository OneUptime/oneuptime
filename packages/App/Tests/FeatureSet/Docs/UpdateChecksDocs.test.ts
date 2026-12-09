import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { hasPage, readPage } from "./DocsContentSupport";
import { lineShape } from "./DocsPageShape";
import {
  anchorProblems,
  boldSpans,
  cardLines,
  cardTargets,
  inlineCode,
  navTitle,
  tableShape,
} from "./DocsTranslationChecks";
import { describe, expect, it, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Self Hosted > Update and Security Checks: what the daily update check
 * sends, what master admins are shown and emailed, and how to turn the
 * check off or point it at a mirror - for an operator deciding whether
 * their server may contact GitHub. Each claim is held to the code that
 * makes it true:
 *
 *   - the requests are GitHub's API, at the addresses the server uses
 *     unless told otherwise, with nothing about the installation in them;
 *   - the list of releases is read only while a newer release is out, from
 *     the latest release's address without its "/latest", 100 to a page
 *     and 1,000 at most, and OneUptime Health warns of a newer release only
 *     for the reasons the page gives (#12885);
 *   - the check runs on startup and daily, and asks again at most every 12
 *     hours, and at most once an hour after a failed attempt;
 *   - only master admins are told, by the footers' pill and the Admin
 *     Dashboard's notice, and master admins and the Admin Notification
 *     Email are emailed once per advisory;
 *   - DISABLE_UPDATE_CHECK / updateCheck.disabled turn it off, and the two
 *     mirror settings exist in the server, Docker Compose and the chart;
 *   - a failed request is logged at debug, and the last answer kept.
 *
 * Every translation keeps the English page's lines, code, tables, cards and
 * links, is titled as its nav link, and quotes the pill as that language's
 * Dashboard draws it and the settings path as its Admin Dashboard does.
 */

const PAGE: string = "self-hosted/update-checks";
const NAV_TITLE: string = "Update and Security Checks";

const PACKAGES_DIR: string = path.resolve(__dirname, "../../../..");
const REPOSITORY_DIR: string = path.resolve(PACKAGES_DIR, "..");

const TRANSLATIONS: Array<string> = SUPPORTED_DOCS_LANGUAGE_CODES.filter(
  (language: string): boolean => {
    return language !== "en";
  },
);

// A Markdown link's address: [words](address).
const LINK_ADDRESS: RegExp = /\]\(([^)\s]+)\)/g;

function source(relativePath: string): string {
  return fs.readFileSync(path.join(PACKAGES_DIR, relativePath), "utf8");
}

function repositoryFile(relativePath: string): string {
  return fs.readFileSync(path.join(REPOSITORY_DIR, relativePath), "utf8");
}

function linksOut(markdown: string): Array<string> {
  return [...markdown.matchAll(LINK_ADDRESS)]
    .map((match: RegExpMatchArray): string => {
      return match[1]!;
    })
    .filter((address: string): boolean => {
      return !address.startsWith("#");
    });
}

function locale(
  app: "Dashboard" | "AdminDashboard",
  language: string,
): Record<string, unknown> {
  return JSON.parse(
    source(`App/FeatureSet/${app}/src/Locales/${language}.json`),
  ) as Record<string, unknown>;
}

const english: string = readPage("en", PAGE);

const environmentConfig: string = source("Common/Server/EnvironmentConfig.ts");
const job: string = source(
  "App/FeatureSet/Workers/Jobs/InstanceUpdate/CheckForNewVersion.ts",
);
const client: string = source(
  "Common/Server/Utils/UpdateCheck/GitHubUpdateCheck.ts",
);

describe("Update and Security Checks, in English", () => {
  test("is in the Self Hosted section of the nav, after Behind a VPN or Firewall", () => {
    const nav: string = source("App/FeatureSet/Docs/Utils/Nav.ts");
    const firewall: number = nav.indexOf(
      'url: "/docs/self-hosted/behind-a-firewall"',
    );
    const thisPage: number = nav.indexOf(`url: "/docs/${PAGE}"`);

    expect(firewall).toBeGreaterThan(-1);
    expect(thisPage).toBeGreaterThan(firewall);
    expect(nav).toContain(`title: "${NAV_TITLE}",`);
    expect(english.split("\n")[0]).toBe(`# ${NAV_TITLE}`);
  });

  test("names the requests at the addresses the server asks by default", () => {
    for (const [setting, address] of [
      [
        "LATEST_RELEASE_CHECK_URL",
        "https://api.github.com/repos/OneUptime/oneuptime/releases/latest",
      ],
      [
        "SECURITY_ADVISORIES_CHECK_URL",
        "https://api.github.com/repos/OneUptime/oneuptime/security-advisories",
      ],
    ] as Array<[string, string]>) {
      expect(environmentConfig).toContain(
        `process.env["${setting}"] ||\n    "${address}",`,
      );
      expect(english).toContain(`| \`${setting}\` | \`${address}\` |`);
    }

    expect(english).toContain(
      "| `GET /repos/OneUptime/oneuptime/releases/latest` |",
    );
    expect(english).toContain(
      "| `GET /repos/OneUptime/oneuptime/security-advisories?state=published` |",
    );
    expect(client).toContain('.addQueryParam("state", "published")');
  });

  // #12885: the breaking changes between the version that runs and the latest.
  test("reads the list of releases only while a newer release is out, where the page says", () => {
    const newerReleases: string = source(
      "Common/Types/UpdateCheck/NewerReleases.ts",
    );

    expect(english).toContain(
      "| `GET /repos/OneUptime/oneuptime/releases` | Only while a newer release is out, and once for each latest release:",
    );
    expect(job).toContain(
      "? GitHubUpdateCheck.getReleasesUrl(LatestReleaseCheckUrl)",
    );
    expect(job).toContain("NewerReleasesUtil.isReadDue({");
    expect(newerReleases).toContain(
      "!VersionUtil.isUpdateAvailable({\n        currentVersion: current,\n        latestVersion: latest,\n      })\n    ) {\n      return false;",
    );

    // 100 to a page, 1,000 at most, and nothing about the installation.
    expect(client).toContain("export const RELEASES_PER_PAGE: number = 100;");
    expect(newerReleases).toContain(
      "export const MAX_NEWER_RELEASES: number = 1000;",
    );
    expect(client).toContain(
      '.addQueryParam("per_page", String(RELEASES_PER_PAGE))\n        .addQueryParam("page", String(page));',
    );
    expect(english).toContain(
      "GitHub lists the releases newest first, 100 to a page, and the check reads the list until it reaches the version you run, at most 1,000 releases.",
    );

    // A mirror's address without "/releases/latest" has no list.
    expect(client).toContain(
      "const LATEST_RELEASE_SUFFIX: RegExp = /\\/releases\\/latest\\/?$/;",
    );
    expect(client).toContain(
      'address.replace(LATEST_RELEASE_SUFFIX, "/releases")',
    );
    expect(english).toContain(
      "The check reads the list of releases at the latest release's address without its `/latest`. A mirror whose address does not end in `/releases/latest` has no list to read",
    );
  });

  // #12895: the stable channel's latest release is the newest one labelled stable.
  test("on the stable channel, reads the newest stable release from the list, where the page says", () => {
    const releaseChannel: string = source(
      "Common/Types/UpdateCheck/ReleaseChannel.ts",
    );

    // APP_TAG on Docker Compose; updateCheck.channel, else image.tag, on the chart.
    expect(repositoryFile("docker-compose.base.yml")).toContain(
      "UPDATE_CHANNEL: ${APP_TAG:-release}",
    );
    expect(
      repositoryFile(
        "HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_helpers.tpl",
      ),
    ).toContain(
      '- name: UPDATE_CHANNEL\n  value: {{ default (toString (default "release" $.Values.image.tag)) (($.Values.updateCheck).channel) | quote }}',
    );
    expect(environmentConfig).toContain('process.env["UPDATE_CHANNEL"],');
    expect(releaseChannel).toContain(
      "return tag === ReleaseChannel.Stable\n      ? ReleaseChannel.Stable\n      : ReleaseChannel.Release;",
    );

    // In place of the latest release, each time the check asks for it.
    expect(job).toContain("await GitHubUpdateCheck.fetchChannelRelease({");
    expect(client).toContain(
      "if (data.channel !== ReleaseChannel.Stable) {\n      return this.fetchLatestRelease(data.latestReleaseUrl);\n    }",
    );
    expect(client).toContain(
      "return this.fetchNewestStableRelease(releasesUrl);",
    );
    expect(client).toContain(
      '!ReleaseChannelUtil.isStableRelease(json["body"])',
    );
    expect(english).toContain(
      "On the stable channel, `APP_TAG=stable` with Docker Compose or `updateCheck.channel: stable` with Kubernetes, the check reads the list of releases for the latest release instead, every time: the newest release whose notes say it is a stable release.",
    );

    // A mirror with no list fails the check as an answer that is not GitHub's.
    expect(client).toContain(
      "if (!releasesUrl) {\n      return failed(\n        UpdateCheckFailure.MalformedResponse,",
    );
    expect(
      source(
        "App/FeatureSet/AdminDashboard/src/Components/SecurityAdvisories/SecurityAdvisoryNotice.tsx",
      ),
    ).toContain(
      '"The check on {{date}} got an answer that is not GitHub\'s, so this is what an earlier check found."',
    );
    expect(english).toContain(
      "On the stable channel, the check finds the newest stable release in that list: a mirror with no list has no stable release to offer, and the Admin Dashboard says the answer is not GitHub's.",
    );

    /*
     * The pill's tooltip names the channel, with a newer release out, and
     * the edition label's version card with one out or none.
     */
    expect(
      source("Common/UI/Components/UpdateStatus/UpdateStatusPill.tsx"),
    ).toContain(
      '"Version {{latest}} is the newest stable release. This installation runs {{current}}, and follows the stable channel."',
    );
    const editionLabel: string = source(
      "Common/UI/Components/EditionLabel/EditionLabel.tsx",
    );
    expect(editionLabel).toContain(
      "updateStatus?.channel === ReleaseChannel.Stable;",
    );
    expect(editionLabel).toContain(
      '"Follows the stable channel: releases that have been out for a week with no fix release."',
    );
    expect(english).toContain(
      "  - On the stable channel, the newer release is the newest stable release. The pill's tooltip says the installation follows the stable channel, and the edition label says so too, with or without a newer release.",
    );
  });

  test("says when OneUptime Health warns of a newer release, as its finding does", () => {
    const finding: string = source(
      "Common/Types/InstallationHealth/UpdateAvailableHealth.ts",
    );

    expect(finding).toContain("export const UPDATE_BEHIND_DAYS: number = 30;");
    expect(english).toContain(
      "It warns while there are any, while an advisory affects your version, while it cannot tell what lies in between, or once a newer release has been out for more than 30 days. Otherwise it notes the release, without a warning.",
    );
  });

  test("sends nothing about the installation: no token, no version, OneUptime as the User-Agent", () => {
    expect(client).toContain('"User-Agent": "OneUptime",');
    expect(client).not.toContain("AppVersion");
    expect(client).not.toContain("Authorization");
    expect(english).toContain(
      "not the version you run, not its address, and nothing about your users, projects or monitoring data",
    );
    expect(english).toContain("a `User-Agent` that names OneUptime");
  });

  test("says when it asks, as the job is scheduled and gated", () => {
    expect(job).toContain(
      "schedule: IsDevelopment ? EVERY_THREE_HOURS : EVERY_DAY,",
    );
    expect(job).toContain("runOnStartup: true,");
    expect(job).toContain(
      "export const MIN_HOURS_BETWEEN_CHECKS: number = 12;",
    );
    expect(job).toContain(
      "export const MIN_MINUTES_BETWEEN_ATTEMPTS: number = 60;",
    );
    expect(english).toContain(
      "The check runs when the worker starts and once a day after that. It asks GitHub again at most every 12 hours, and at most once an hour after a request that failed.",
    );
  });

  test("tells master admins only, as the server answers only them", () => {
    const api: string = source("Common/Server/API/GlobalConfigAPI.ts");

    expect(api).toContain(
      "`${new this.entityType().getCrudApiPath()?.toString()}/update-status`,\n      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,",
    );
    expect(english).toContain("Only master admins are told.");
  });

  test("quotes the pill as the footers draw it, and the settings path as the Admin Dashboard does", () => {
    const pill: string = source(
      "Common/UI/Components/UpdateStatus/UpdateStatusPill.tsx",
    );

    expect(pill).toContain(
      'updateAvailable: translationKey("Update available"),',
    );
    expect(pill).toContain(
      'securityUpdate: translationKey("Security update"),',
    );
    expect(boldSpans(english)).toEqual([
      "Update available",
      "Security update",
      "Settings",
      "Emails",
    ]);
    expect(
      (locale("AdminDashboard", "en")["sideMenu"] as Record<string, string>)[
        "settingsEmails"
      ],
    ).toBe("Emails");
  });

  test("emails master admins and the Admin Notification Email, once per advisory", () => {
    const notification: string = source(
      "App/FeatureSet/Workers/Jobs/InstanceUpdate/SecurityAdvisoryNotification.ts",
    );

    expect(notification).toContain("isMasterAdmin: true,");
    expect(notification).toContain("data.adminNotificationEmail");
    expect(notification).toContain(
      '(update as Record<string, unknown>)["securityAdvisoriesEmailed"] = record;',
    );
    expect(english).toContain(
      "Your master admins and the Admin Notification Email (**Settings** > **Emails** in the Admin Dashboard) get one email about each advisory that affects your version, and never a second one.",
    );
  });

  test("turns it off with the settings the server, Docker Compose and the chart read", () => {
    // Read by the shared parser since #12876: true, in any case, turns it off.
    expect(environmentConfig).toContain(
      'export const DisableUpdateCheck: boolean = parseBooleanEnvVar(\n  "DISABLE_UPDATE_CHECK",\n  false,\n);',
    );
    expect(job).toContain("if (DisableUpdateCheck) {");
    expect(repositoryFile("config.example.env")).toContain(
      "\nDISABLE_UPDATE_CHECK=false\n",
    );
    expect(repositoryFile("config.example.env")).toContain(
      "\nSECURITY_ADVISORIES_CHECK_URL=\n",
    );
    expect(repositoryFile("docker-compose.base.yml")).toContain(
      "SECURITY_ADVISORIES_CHECK_URL: ${SECURITY_ADVISORIES_CHECK_URL:-}",
    );

    const helpers: string = repositoryFile(
      "HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_helpers.tpl",
    );

    expect(helpers).toContain(
      "- name: DISABLE_UPDATE_CHECK\n  value: {{ default false $.Values.updateCheck.disabled | squote }}",
    );
    expect(helpers).toContain(
      '- name: LATEST_RELEASE_CHECK_URL\n  value: {{ default "" $.Values.updateCheck.url | quote }}',
    );
    expect(helpers).toContain(
      '- name: SECURITY_ADVISORIES_CHECK_URL\n  value: {{ default "" (($.Values.updateCheck).securityAdvisoriesUrl) | quote }}',
    );

    const values: string = repositoryFile(
      "HelmChart/Public/oneuptime/values.yaml",
    );

    expect(values).toContain(
      "updateCheck:\n  disabled: false\n  url:\n  securityAdvisoriesUrl:\n",
    );

    expect(english).toContain("```yaml\nupdateCheck:\n  disabled: true\n```");
    expect(english).toContain("```bash\nDISABLE_UPDATE_CHECK=true\n```");
    expect(english).toContain(
      "| `updateCheck.url` | `LATEST_RELEASE_CHECK_URL` |",
    );
    expect(english).toContain(
      "| `updateCheck.securityAdvisoriesUrl` | `SECURITY_ADVISORIES_CHECK_URL` |",
    );
  });

  test("says a failed request is logged at debug and the last answer kept", () => {
    expect(job).toContain("Keeping the last one read.");
    expect(job).toContain("Keeping the last ones read.");
    expect(job).not.toMatch(/logger\.(error|warn)\(/);
    expect(english).toContain(
      "The worker logs it at debug level, keeps what it read last, and tries again later.",
    );
  });

  test("is linked from the Architecture page's list of outbound connections", () => {
    expect(readPage("en", "self-hosted/architecture")).toContain(
      "([Update and Security Checks](/docs/self-hosted/update-checks))",
    );
  });

  test("links to the upgrade guide the footers and the notice open", () => {
    expect(linksOut(english)).toContain("/docs/installation/upgrading");
    expect(source("Common/UI/Utils/UpdateStatus.ts")).toContain(
      "return `${DOCS_URL.toString()}/installation/upgrading`;",
    );
    expect(source("Common/UI/Utils/UpdateStatus.ts")).toContain(
      `return \`\${DOCS_URL.toString()}/${PAGE}\`;`,
    );
  });
});

describe.each(TRANSLATIONS)(
  "Update and Security Checks, in %s",
  (language: string) => {
    it("is translated", () => {
      expect(hasPage(language, PAGE)).toBe(true);
    });

    const translated: () => string = (): string => {
      return readPage(language, PAGE);
    };

    it("is titled as its nav link", () => {
      const title: string = navTitle(language, NAV_TITLE);

      expect(title).toBeTruthy();
      expect(title).not.toBe(NAV_TITLE);
      expect(translated().split("\n")[0]).toBe(`# ${title}`);
    });

    it("keeps every line where the English page has it", () => {
      expect(lineShape(translated())).toEqual(lineShape(english));
    });

    it("keeps the English page's code, tables and links", () => {
      expect(inlineCode(translated())).toEqual(inlineCode(english));
      expect(tableShape(translated())).toEqual(tableShape(english));
      expect(linksOut(translated())).toEqual(linksOut(english));
      expect(cardTargets(cardLines(translated()))).toEqual(
        cardTargets(cardLines(english)),
      );
    });

    it("links only to headings it has", () => {
      expect(anchorProblems(language, PAGE)).toEqual([]);
    });

    it("quotes the pill as its Dashboard draws it, and the settings path as its Admin Dashboard does", () => {
      const dashboard: Record<string, unknown> = locale("Dashboard", language);
      const admin: Record<string, unknown> = locale("AdminDashboard", language);

      expect(boldSpans(translated())).toEqual([
        dashboard["Update available"],
        dashboard["Security update"],
        admin["Settings"],
        (admin["sideMenu"] as Record<string, string>)["settingsEmails"],
      ]);
    });

    it("links the Architecture page's outbound list to it, named as its nav link", () => {
      const line: string | undefined = readPage(
        language,
        "self-hosted/architecture",
      )
        .split("\n")
        .find((candidate: string): boolean => {
          return candidate.includes("DISABLE_UPDATE_CHECK=true");
        });

      expect(line).toContain(
        `[${navTitle(language, NAV_TITLE)}](/docs/self-hosted/update-checks)`,
      );
    });
  },
);
