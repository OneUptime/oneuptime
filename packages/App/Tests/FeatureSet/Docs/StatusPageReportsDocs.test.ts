import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MORE_FIELDS_SECTION_TITLE } from "Common/UI/Components/FoldedSection/FoldedSectionTitles";
import StatusPageReportScheduleUtil from "Common/Utils/StatusPage/ReportSchedule";
import { StatusPageReportsCopy } from "../../../FeatureSet/Dashboard/src/Components/StatusPage/StatusPageReportsCopy";

/*
 * Status page email reports had no page in the docs at all, while switching
 * them on meant making a schedule up. Now the Email Reports card is a switch
 * with a default schedule, and the English Subscribers & Announcements page
 * has an "Email reports" section that says what the switch does, what the
 * default schedule is, where the schedule is changed, that switching off
 * needs nothing and keeps the schedule, and what the API and Terraform get
 * when they switch reports on without a schedule.
 *
 * Markdown is not compiled, so this is what notices the docs drifting from
 * the card: the names it uses are read from the card's own copy.
 *
 * What another language's page has to name is looked for in each language.
 */

const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

const SUBSCRIBERS_PAGE: string = "en/status-pages/subscribers.md";

function readPage(relativePath: string): string {
  return fs.readFileSync(path.join(CONTENT_DIR, relativePath), "utf8");
}

// The words of a language, in a folder of the repository.
function readLocale<T>(folder: string, language: string): T {
  const file: string = path.resolve(
    __dirname,
    "../../../../..",
    folder,
    `${language}.json`,
  );

  return JSON.parse(fs.readFileSync(file, "utf8")) as T;
}

// The text of a "## " section, up to the next one.
function readSection(page: string, heading: string): string {
  const start: number = page.indexOf(`\n## ${heading}\n`);

  expect([heading, start]).not.toEqual([heading, -1]);

  const next: number = page.indexOf("\n## ", start + 1);

  return page.slice(start, next === -1 ? undefined : next);
}

describe("Subscribers & Announcements (English): Email reports", () => {
  const page: string = readPage(SUBSCRIBERS_PAGE);
  const section: string = readSection(page, "Email reports");

  it("is a section of its own, before the notification templates, and the page's opening says it covers reports", () => {
    expect(page.indexOf("\n## Email reports\n")).toBeLessThan(
      page.indexOf("\n## Customizing notification templates\n"),
    );
    expect(page).toContain("the email report subscribers can get every month");
  });

  it("says where reports are set, by the card's and the switch's own names", () => {
    expect(section).toContain(`**${StatusPageReportsCopy.cardTitle}**`);
    expect(section).toContain(
      "**Status Pages → your page → Advanced → Sharing & Reports** (on the **Reports** tab)",
    );
    expect(section).toContain(`**${StatusPageReportsCopy.switchTitle}**`);
    expect(section).toContain("saves as soon as you flip it");
    expect(section).toContain("There is nothing to fill in either way.");
  });

  it("gives the default schedule the server fills in: the 1st of every month at 09:00, covering the calendar month before", () => {
    expect(StatusPageReportScheduleUtil.DEFAULT_SEND_HOUR).toBe(9);
    expect(StatusPageReportScheduleUtil.DEFAULT_SEND_DAY_OF_MONTH).toBe(1);

    expect(section).toContain(
      "a report on the 1st of every month at 09:00, starting on the next 1st of the month, each covering the whole calendar month before it",
    );
    expect(section).toContain("the report sent on 1 November covers October");
    expect(section).toContain(
      "09:00 is in the report time zone, which is UTC unless you change it.",
    );
  });

  it("says where the schedule is changed, naming the dialog's fields and its fold", () => {
    expect(section).toContain(
      `**${StatusPageReportsCopy.editScheduleButton}**`,
    );
    expect(section).toContain("**How often**");
    expect(section).toContain("**First report on**");
    expect(section).toContain(`Under **${MORE_FIELDS_SECTION_TITLE}**`);
    expect(section).toContain("**Report Timezone**");
    expect(section).toContain("**Reporting period**");
  });

  it("says turning reports off keeps the schedule, and that the missed report is not sent", () => {
    expect(section).toContain("**Turning reports off** keeps the schedule.");
    expect(section).toContain("does not send the report it missed");
  });

  it("says a report that did not reach everyone is tried again, and until when", () => {
    expect(section).toContain(
      "is tried again every minute until the next one is due, and nobody gets it twice",
    );
    expect(section).toContain("The card says which report that is and why");
  });

  it("says who gets reports, the test report, and the plan", () => {
    expect(section).toContain(
      "Reports go to the page's email subscribers who have not turned them off",
    );
    expect(section).toContain("**Send Test Report**");
    expect(section).toContain("**Growth** plan");
  });

  it("says reports can always be switched off, on any plan, and that switching them on needs Growth", () => {
    expect(section).toContain(
      "turning reports on needs the **Growth** plan or above",
    );
    expect(section).toContain("Turning them off works on every plan");
    expect(section).toContain("switching reports on again needs **Growth**");
  });

  it("says what the API and Terraform get when they switch reports on without a schedule", () => {
    expect(section).toContain("**Through the API or Terraform**");
    expect(section).toContain("`isReportEnabled`");
    expect(section).toContain("`reportStartDateTime`");
    expect(section).toContain("`reportRecurringInterval`");
    expect(section).toContain("same default schedule");
    expect(section).toContain("A schedule you send with it is kept");
    expect(section).toContain("`sendNextReportBy`");
  });

  it("says when the first report goes out for an interval sent without a start, and that an unreadable schedule is refused", () => {
    expect(section).toContain(
      "Send `reportRecurringInterval` without `reportStartDateTime` and the first report goes out at 09:00 at the start of the next period of that interval",
    );
    expect(section).toContain("the next Monday for a weekly one");
    expect(section).toContain(
      "an hourly schedule starts at the next full hour",
    );
    expect(section).toContain(
      "refuses a `reportStartDateTime` or `reportRecurringInterval` it cannot read",
    );
  });

  it("says what to do when the card says the reports are not scheduled", () => {
    expect(section).toContain(
      `If the card says **${StatusPageReportsCopy.notScheduled.split(".")[0]}** while reports are on, save the schedule with **${StatusPageReportsCopy.editScheduleButton}**`,
    );
  });

  /*
   * Issue #9030: a resource nothing was measured for in the report's window
   * has no figures, a dash, with the status page's own words for it, and is
   * left out of the averages - what StatusPageService builds and the
   * built-in email draws.
   */
  it("says what a resource nothing was measured for reads in the report, as the report builds it (#9030)", () => {
    const reportTypes: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../Common/Types/StatusPage/StatusPageReport.ts",
      ),
      "utf8",
    );
    const frozenResources: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../Common/Utils/StatusPage/FrozenMonitorResources.ts",
      ),
      "utf8",
    );
    const worker: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../rust/crates/ou-workers/src/executors/status_pages.rs",
      ),
      "utf8",
    );
    const subscriberWorker: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../rust/crates/ou-workers/src/executors/status_page_subscribers/reports.rs",
      ),
      "utf8",
    );
    const template: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../rust/crates/ou-notifications/templates/StatusPageSubscriberReport.hbs",
      ),
      "utf8",
    );

    expect(reportTypes).toContain("notMonitoredText?: string | undefined;");
    expect(frozenResources).toContain("overview.notMonitoredYet");
    expect(frozenResources).toContain("overview.notMonitored");
    expect(worker).toContain("send_status_page_reports(");
    expect(subscriberWorker).toContain(
      "pub async fn send_status_page_reports(",
    );
    expect(template).toContain("{{this.notMonitoredText}}");

    expect(section).toContain(
      "A resource nothing was measured for in that time, because nothing had checked it yet or its monitoring was off, has no uptime or downtime in the report: both read as a dash, with Not monitored yet or Not monitored under its name as on the status page, and it is left out of its group's and the page's average uptime.",
    );
  });

  /*
   * And in every docs language, in the words that language's status page
   * shows for such a resource (overview.notMonitoredYet and
   * overview.notMonitored), which the report itself writes there too.
   */
  it("names it, in every docs language, as that language's status page does (#9030)", () => {
    for (const language of fs.readdirSync(CONTENT_DIR).sort()) {
      if (language === "en") {
        continue;
      }

      const overview: Record<string, string> = (
        JSON.parse(
          fs.readFileSync(
            path.resolve(
              __dirname,
              "../../../FeatureSet/StatusPage/src/Locales",
              `${language}.json`,
            ),
            "utf8",
          ),
        ) as { overview: Record<string, string> }
      ).overview;

      const words: string = readPage(`${language}/status-pages/subscribers.md`);

      expect({
        language,
        notMonitoredYet: words.includes(overview["notMonitoredYet"]!),
        notMonitored: words.includes(overview["notMonitored"]!),
      }).toEqual({ language, notMonitoredYet: true, notMonitored: true });
    }
  });

  /*
   * Issue #12474: a subscriber can stop the report and keep everything else,
   * and the card says what a new one starts with. The page names the switch,
   * the checkbox, the two links of the email and the API's names, each as
   * that language's Dashboard, status page and emails show it.
   */
  it("says in every docs language how a subscriber stops the report alone, by the names they see (#12474)", () => {
    const languages: Array<string> = fs.readdirSync(CONTENT_DIR).sort();

    expect(languages.length).toBe(17);

    for (const language of languages) {
      const dashboard: Record<string, string> = readLocale(
        "packages/App/FeatureSet/Dashboard/src/Locales",
        language,
      );
      const statusPage: { subscribe: { report: { title: string } } } =
        readLocale("packages/App/FeatureSet/StatusPage/src/Locales", language);
      const emails: Record<string, string> = readLocale(
        "rust/locales",
        language,
      );
      const words: string = readPage(`${language}/status-pages/subscribers.md`);
      const checkbox: string = `**${statusPage.subscribe.report.title}**`;
      const named: Array<string> = [
        `**${dashboard[StatusPageReportsCopy.newSubscribersTitle]}**`,
        `**${dashboard["Is Subscribed to Reports"]}**`,
        `**${emails["Manage Subscription"]}**`,
        `**${emails["Unsubscribe"]}**`,
        "`{{manageSubscriptionUrl}}`",
        "`{{unsubscribeUrl}}`",
        "`sendReportsToNewSubscribers`",
        "`isSubscribedToReports`",
      ];

      expect({
        language,
        // With the event types, on the Update Subscription page, with the reports.
        checkbox: words.split(checkbox).length - 1,
        missing: named.filter((name: string): boolean => {
          return name.includes("undefined") || !words.includes(name);
        }),
      }).toEqual({ language, checkbox: 3, missing: [] });
    }
  });

  it("says that nobody who was subscribed loses the report, and whom the switch is for", () => {
    expect(section).toContain(
      "Everyone who subscribed before reports became a choice still gets them.",
    );
    expect(section).toContain(
      "Flipping it changes nothing for the subscribers the page has.",
    );
    expect(section).toContain(
      "clearing the checkbox stops the report alone, and **Unsubscribe** ends the whole subscription",
    );
  });

  it("links only to sections the page has", () => {
    const anchors: Array<string> = Array.from(
      section.matchAll(/\]\(#([a-z0-9-]+)\)/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    expect(anchors.length).toBeGreaterThan(0);

    const headings: Array<string> = Array.from(
      page.matchAll(/^#{2,4} (.+)$/gm),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!
        .toLowerCase()
        .replace(/[^a-z0-9 -]/g, "")
        .trim()
        .replace(/ +/g, "-");
    });

    for (const anchor of anchors) {
      expect([anchor, headings.includes(anchor)]).toEqual([anchor, true]);
    }
  });
});
