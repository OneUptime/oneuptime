import { describe, expect, it } from "@jest/globals";
import slugify from "Common/Utils/MarkdownSlugify";
import fs from "fs";
import path from "path";

/*
 * HOW A SERVER ADDS PEOPLE WITHOUT AN INVITATION, IN EVERY LANGUAGE (#14611).
 *
 * Inviting People has the section: what the switch does, where it is and who
 * should leave it off. Every other page that says people are invited sends its
 * reader there, for a server that adds them at once. A reader finds the switch
 * by its name, so each language's page writes it, its confirmation's button and
 * the way to it as that language's Admin Dashboard does.
 */

const FEATURE_SETS: string = path.resolve(__dirname, "../../../FeatureSet");
const CONTENT_DIR: string = path.join(FEATURE_SETS, "Docs/Content");

const INVITING_PEOPLE: string = "permissions/inviting-people";
const HARDENING: string = "self-hosted/hardening";

// The pages that say people are invited, and point at the section.
const PAGES_THAT_POINT_AT_IT: Array<string> = [
  "permissions/index",
  "terraform/people-and-teams",
  "ai/ask-ai",
  HARDENING,
];

const LANGUAGES: Array<string> = fs.readdirSync(CONTENT_DIR).sort();

interface AdminLocale {
  "Add Without Invitation": string;
  sideMenu: { settings: string; settingsAuthentication: string };
  pages: {
    settings: {
      authentication: { joinWithoutInvitationSwitchTitle: string };
    };
  };
}

function readPage(language: string, page: string): Array<string> {
  return fs
    .readFileSync(path.join(CONTENT_DIR, language, `${page}.md`), "utf8")
    .split("\n");
}

function readLocale<T>(dashboard: string, language: string): T {
  return JSON.parse(
    fs.readFileSync(
      path.join(FEATURE_SETS, dashboard, `src/Locales/${language}.json`),
      "utf8",
    ),
  ) as T;
}

function switchTitle(admin: AdminLocale): string {
  return admin.pages.settings.authentication.joinWithoutInvitationSwitchTitle;
}

// The section of Inviting People that names the switch, its heading first.
function readSection(language: string): Array<string> {
  const lines: Array<string> = readPage(language, INVITING_PEOPLE);
  const title: string = `**${switchTitle(readLocale<AdminLocale>("AdminDashboard", language))}**`;
  const named: number = lines.findIndex((line: string): boolean => {
    return line.includes(title);
  });

  expect({ language, namesTheSwitch: named > 0 }).toEqual({
    language,
    namesTheSwitch: true,
  });

  const headings: Array<number> = lines.flatMap(
    (line: string, at: number): Array<number> => {
      return line.startsWith("## ") ? [at] : [];
    },
  );
  const start: number = Math.max(
    ...headings.filter((at: number): boolean => {
      return at < named;
    }),
  );

  return lines.slice(
    start,
    headings.find((at: number): boolean => {
      return at > start;
    }),
  );
}

function addressOfSection(language: string): string {
  return `#${slugify(readSection(language)[0]!.replace("## ", ""))}`;
}

describe("the docs on adding people without an invitation", () => {
  it("are read in all seventeen languages", () => {
    expect(LANGUAGES).toHaveLength(17);
  });

  it.each(LANGUAGES)(
    "in %s: the section names the way there, the switch and its button as the Admin Dashboard does",
    (language: string) => {
      const admin: AdminLocale = readLocale<AdminLocale>(
        "AdminDashboard",
        language,
      );
      const section: string = readSection(language).join("\n");
      const { settings, settingsAuthentication } = admin.sideMenu;
      // A path reads from the right on a page written from the right.
      const arrow: string = language === "fa" ? "←" : "→";

      expect(section).toContain(
        `**${settings} ${arrow} ${settingsAuthentication}**`,
      );
      expect(section).toContain(`**${switchTitle(admin)}**`);
      expect(section).toContain(`**${admin["Add Without Invitation"]}**`);
      // Whoever is added shows as this on the Users page, not as Invited.
      expect(section).toContain(
        `**${readLocale<Record<string, string>>("Dashboard", language)["Member"]}**`,
      );
    },
  );

  it.each(LANGUAGES)(
    "in %s: it warns a server of more than one organization, and names OneUptime Cloud",
    (language: string) => {
      const section: Array<string> = readSection(language);

      expect(section).toContain("> [!WARNING]");
      expect(section[2]).toContain("OneUptime Cloud");
    },
  );

  it.each(LANGUAGES)(
    "in %s: every page that says people are invited links to it",
    (language: string) => {
      const address: string = addressOfSection(language);

      expect(readPage(language, INVITING_PEOPLE).join("\n")).toContain(
        `](${address})`,
      );

      for (const page of PAGES_THAT_POINT_AT_IT) {
        expect({
          page,
          links: readPage(language, page).filter((line: string): boolean => {
            return line.includes(`](/docs/${INVITING_PEOPLE}${address})`);
          }).length,
        }).toEqual({ page, links: 1 });
      }
    },
  );

  it.each(LANGUAGES)(
    "in %s: the hardening guide says to leave the switch off, by its name",
    (language: string) => {
      const admin: AdminLocale = readLocale<AdminLocale>(
        "AdminDashboard",
        language,
      );
      const bullet: string | undefined = readPage(language, HARDENING).find(
        (line: string): boolean => {
          return line.includes(`**${switchTitle(admin)}**`);
        },
      );

      expect(bullet).toContain(addressOfSection(language));
      expect(bullet).toContain(admin.sideMenu.settingsAuthentication);
    },
  );

  it("in English: it is off until a master admin turns it on, as the server's column starts", () => {
    expect(readSection("en")[2]).toContain(
      "This is off until a master admin turns it on, and OneUptime Cloud does not have it.",
    );

    const { columns }: { columns: Array<Record<string, unknown>> } = JSON.parse(
      fs.readFileSync(
        path.resolve(
          FEATURE_SETS,
          "../../../rust/schema-ir/postgres/GlobalConfig.json",
        ),
        "utf8",
      ),
    );

    expect(columns).toContainEqual(
      expect.objectContaining({
        name: "addTeamMembersWithoutInvitation",
        nullable: false,
        defaultValue: "false",
      }),
    );
  });
});
