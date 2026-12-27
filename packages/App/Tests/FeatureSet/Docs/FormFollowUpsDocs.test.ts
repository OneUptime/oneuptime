import FormsCopy from "../../../FeatureSet/Dashboard/src/Components/FormBuilder/FormsCopy";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import Form from "Common/Models/DatabaseModels/Form";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { FORM_FOLLOW_UP_MAX_PEOPLE } from "Common/Types/Form/FormFollowUp";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Following Up on a Submission (Docs Content/<language>/forms/follow-ups),
 * against the product:
 *
 *   - the On Submit page's switch and the record card's buttons, named as
 *     the Dashboard draws them (FormsCopy);
 *   - the public page's own buttons, as its English locale draws them;
 *   - the most people one request can have (FORM_FOLLOW_UP_MAX_PEOPLE);
 *   - on for every new form, off for a form made before follow-ups existed:
 *     the model's default, and what the migration does to the forms there;
 *   - the card on the page of each record a form can create;
 *   - the email everybody following gets when the record's state changes:
 *     the template the server sends, every state timeline of a record a
 *     form can create sending it, and the card saying so too;
 *   - in every docs language, and linked from every other Forms page.
 *
 * The Dashboard's pages are React components, which App tests never
 * import: what they mount is read from their source.
 */

const PACKAGES_DIR: string = path.resolve(__dirname, "../../../..");
const CONTENT_DIR: string = path.join(
  PACKAGES_DIR,
  "App/FeatureSet/Docs/Content",
);
const ACCOUNTS_ENGLISH_LOCALE_FILE: string = path.join(
  PACKAGES_DIR,
  "App/FeatureSet/Accounts/src/Locales/en.json",
);
const REPO_ROOT: string = path.resolve(PACKAGES_DIR, "..");
const MIGRATIONS_FILE: string = path.join(
  REPO_ROOT,
  "rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv",
);
const SCHEMA_FILE: string = path.join(
  REPO_ROOT,
  "rust/crates/ou-db-pg/baseline/schema.sql",
);
const PG_FORMS_SECURITY_FILE: string = path.join(
  REPO_ROOT,
  "rust/crates/ou-domain-platform/src/pg_forms_security.rs",
);
const RECORD_PAGES: Array<string> = [
  "Incidents/View/Index.tsx",
  "Alerts/View/Index.tsx",
  "ScheduledMaintenanceEvents/View/Index.tsx",
];

const PAGE: string = "forms/follow-ups";
const OTHER_FORMS_PAGES: Array<string> = [
  "forms/index",
  "forms/building",
  "forms/on-submit",
  "forms/sharing-and-security",
];

const readPage: (page: string, language?: string) => string = (
  page: string,
  language?: string,
): string => {
  return fs.readFileSync(
    path.join(CONTENT_DIR, language || "en", `${page}.md`),
    "utf8",
  );
};

const english: string = readPage(PAGE);

// A heading that ends a section of the page: a title, or another section.
const SECTION_HEADING: RegExp = /^#{1,2} /;

// A section's text: from its heading to the next heading of its level or above.
const sectionOf: (title: string) => string = (title: string): string => {
  const lines: Array<string> = english.split("\n");
  const start: number = lines.indexOf(`## ${title}`);

  expect({ title, found: start >= 0 }).toEqual({ title, found: true });

  const end: number = lines.findIndex((line: string, index: number) => {
    return index > start && SECTION_HEADING.test(line);
  });

  return lines.slice(start, end < 0 ? undefined : end).join("\n");
};

const publicPageCopy: () => Record<string, string> = (): Record<
  string,
  string
> => {
  const locale: Record<string, unknown> = JSON.parse(
    fs.readFileSync(ACCOUNTS_ENGLISH_LOCALE_FILE, "utf8"),
  ) as Record<string, unknown>;

  return locale["formFollowUp"] as Record<string, string>;
};

describe("Following Up on a Submission", () => {
  it("names the On Submit page's switch as the Dashboard draws it", () => {
    expect(sectionOf("Turn follow-ups on")).toContain(
      `switch **${FormsCopy.followUpsToggle}** on`,
    );
    expect(english).toContain(`With **${FormsCopy.followUpsToggle}** on`);
  });

  it("names the record card and its buttons as the card draws them", () => {
    const section: string = sectionOf("Reply from the record's page");

    expect(section).toContain(`a **${FormsCopy.followUpRecordTitle}** card`);
    expect(section).toContain(`**${FormsCopy.followUpSendReply}**`);
    expect(section).toContain(`**${FormsCopy.followUpAddPerson}**`);
    expect(section).toContain(`**${FormsCopy.followUpRemovePerson}**`);
  });

  it("names the public page's buttons as the page draws them", () => {
    const copy: Record<string, string> = publicPageCopy();

    expect(sectionOf("What the person who submits gets")).toContain(
      `**${copy["openRequest"]}**`,
    );
    expect(sectionOf("What the person who submits gets")).toContain(
      `**${copy["stopFollowing"]}**`,
    );
    expect(sectionOf("Who can open a request")).toContain(
      `**${copy["myRequests"]}**`,
    );
  });

  it("states the most people one request can have", () => {
    expect(sectionOf("What the person who submits gets")).toContain(
      `A request can have at most ${FORM_FOLLOW_UP_MAX_PEOPLE} people following it.`,
    );
  });

  it("says follow-ups are on for a new form, and off for one made before, as the model and the migration have it", () => {
    expect(sectionOf("Turn follow-ups on")).toContain(
      "Follow-ups are on for every new form; a form made before they existed has them off until you turn them on.",
    );

    // A new form's default.
    expect(
      new Form().getTableColumnMetadata("enableFollowUps").defaultValue,
    ).toBe(true);

    // The baseline migration and schema set enableFollowUps DEFAULT true NOT NULL.
    const migrations: string = fs.readFileSync(MIGRATIONS_FILE, "utf8");
    const schema: string = fs.readFileSync(SCHEMA_FILE, "utf8");

    expect(migrations).toContain("AddFormFollowUps1809188000000");
    expect(schema).toContain('"enableFollowUps" boolean DEFAULT true NOT NULL');
  });

  it("puts the card on the page of every record a form can create", () => {
    expect(english).toContain(
      "the page of the incident, alert or maintenance event the form created",
    );

    for (const page of RECORD_PAGES) {
      const source: string = fs.readFileSync(
        path.join(PACKAGES_DIR, "App/FeatureSet/Dashboard/src/Pages", page),
        "utf8",
      );

      expect({
        page,
        mounted: source.includes("<FormFollowUpRecordCard"),
      }).toEqual({ page, mounted: true });
    }
  });

  it("says everybody following is emailed when the record's state changes, as the server does", () => {
    const gets: string = sectionOf("What the person who submits gets");

    expect(gets).toContain("**An email when its state changes**");
    expect(gets).toContain("Nothing is sent for the state it starts in.");
    expect(english).toContain(
      "Every reply from your team, and every change of its state, reaches them by email.",
    );

    // The email the server sends for it.
    expect(
      fs.existsSync(
        path.join(
          PACKAGES_DIR,
          "../rust/crates/ou-notifications/templates",
          EmailTemplateType.FormFollowUpStateChanged,
        ),
      ),
    ).toBe(true);

    // Handled in Rust for the record types a form can create.
    const pgForms: string = fs.readFileSync(PG_FORMS_SECURITY_FILE, "utf8");

    expect(pgForms).toContain("fn follow_up_target_table_and_column(");
    expect(pgForms).toContain("pg_get_follow_up");
    expect(pgForms).toContain("pg_create_follow_up");
  });

  it("tells the team a change of state reaches everybody following, as the card does", () => {
    expect(sectionOf("Reply from the record's page")).toContain(
      "**Changing the record's state** emails everybody following its new state",
    );
    expect(FormsCopy.followUpRecordDescription).toContain(
      "whenever its state changes",
    );
    expect(FormsCopy.followUpsOn).toContain("whenever its state changes");
  });

  it("says nobody is emailed of a change while the project is below the plan", () => {
    expect(sectionOf("Who can open a request")).toContain(
      "While the project is below that plan, nobody following is emailed when its state changes.",
    );
  });

  it("says what a form that is turned off does with the requests it took", () => {
    const section: string = sectionOf("Who can open a request");

    expect(section).toContain(
      `Turning **${FormsCopy.acceptingSubmissions}** off closes the form to new requests only.`,
    );
    expect(section).toContain(
      `Turn **${FormsCopy.followUpsToggle}** off to close those requests too.`,
    );
    expect(section).not.toContain("the form must be accepting submissions");
    expect(readPage("forms/sharing-and-security", "en")).toContain(
      `The requests it already took stay open to [the people following them](/docs/${PAGE}).`,
    );
  });

  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "is written in %s, and every other Forms page links to it",
    (language: string) => {
      expect(
        fs.existsSync(path.join(CONTENT_DIR, language, `${PAGE}.md`)),
      ).toBe(true);

      for (const page of OTHER_FORMS_PAGES) {
        expect({
          language,
          page,
          linked: readPage(page, language).includes(`](/docs/${PAGE})`),
        }).toEqual({ language, page, linked: true });
      }
    },
  );
});
