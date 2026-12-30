import SubscriberNotificationPreviewCopy, {
  formatPreviewText,
} from "../../FeatureSet/Dashboard/src/Components/StatusPage/SubscriberNotificationPreviewCopy";
import {
  describeHiddenPages,
  describeNoteShownLater,
  describeNothingSent,
  describePreviewStatusPage,
  describeTemplateChoice,
} from "../../FeatureSet/Dashboard/src/Components/Incident/SubscriberNotificationPreviewText";
import {
  getIncidentCreatedPreviewRequest,
  getPublicNotePreviewRequest,
} from "../../FeatureSet/Dashboard/src/Components/Incident/SubscriberNotificationPreviewRequests";
import { TranslateFunction } from "../../FeatureSet/Dashboard/src/Components/Incident/SubscriberAudienceText";
import ObjectID from "Common/Types/ObjectID";
import IncidentSubscriberAudience from "Common/Types/StatusPage/IncidentSubscriberAudience";
import SubscriberNotificationPreview, {
  SubscriberEmailTemplateChoiceReason,
  SubscriberNotificationPreviewEvent,
  SubscriberNotificationPreviewNothingSentReason,
} from "Common/Types/StatusPage/SubscriberNotificationPreview";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { DASHBOARD_LANGUAGES } from "Common/Tests/Helpers/TranslatedLanguages";

/*
 * 'Preview notification', 'Send test to me' and the template editor's live
 * preview, on the dashboard side:
 *
 *   - every string is in all seventeen Dashboard locales, with its
 *     {{placeholders}} (the dashboard translates by English text, so a
 *     string with no entry silently stays English);
 *   - the 'Preview' link's accessible name holds the word it shows, in every
 *     locale;
 *   - what the dialog says for each reason, page and count, through the
 *     locale lookup with the placeholders filled in after it;
 *   - the requests the dashboard builds from the Declare Incident form and
 *     the note being written;
 *   - that the pages are wired where the feature says they are, to the
 *     routes the notification API mounts, with the link on the line of the
 *     value it previews;
 *   - that the link stays a small link: none of the bordered button it
 *     replaced.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const LOCALES_DIR: string = path.join(DASHBOARD_SRC, "Locales");

const OTHER_LOCALES: Array<string> = [...DASHBOARD_LANGUAGES];

// Strings that were in the locales already, for other features.
const SHARED_WITH_OTHER_FEATURES: Array<string> = ["Subject"];

const STRINGS: Array<string> = Array.from(
  new Set(Object.values(SubscriberNotificationPreviewCopy)),
);

const PLACEHOLDER: RegExp = /\{\{[^}]+\}\}/g;

function placeholders(text: string): Array<string> {
  return (text.match(PLACEHOLDER) || []).sort();
}

function readLocale(locale: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
}

function readSource(...relativePath: Array<string>): string {
  return fs
    .readFileSync(path.join(DASHBOARD_SRC, ...relativePath), "utf8")
    .replace(/\s+/g, " ");
}

const english: TranslateFunction = (text: string): string => {
  return text;
};

// Marks every looked-up string, so a test can see what was translated.
const marked: TranslateFunction = (text: string): string => {
  return `<${text}>`;
};

describe("preview strings in every Dashboard locale", () => {
  test("there are strings to check", () => {
    expect(STRINGS.length).toBeGreaterThan(30);
  });

  test.each(STRINGS)("en.json maps %j to itself", (text: string) => {
    expect(readLocale("en")[text]).toBe(text);
  });

  describe.each(OTHER_LOCALES)("%s", (locale: string) => {
    const translations: Record<string, unknown> = readLocale(locale);

    test.each(
      STRINGS.filter((text: string): boolean => {
        return !SHARED_WITH_OTHER_FEATURES.includes(text);
      }),
    )("translates %j", (text: string) => {
      const value: unknown = translations[text];

      expect(typeof value).toBe("string");
      expect((value as string).trim().length).toBeGreaterThan(0);
      expect(value).not.toBe(text);
      expect(placeholders(value as string)).toEqual(placeholders(text));
    });
  });
});

/*
 * "This preview notification button is quite big." The link shows one word,
 * 'Preview', beside the value it previews, and is named 'Preview
 * notification' so it says what it previews when read on its own. A name
 * that holds the word on screen lets a voice command say what it sees
 * ("click Vorschau") - WCAG 2.5.3, Label in Name - so every locale's name
 * holds that locale's word.
 */
describe("the link's name holds the word it shows, in every locale", () => {
  test("one word on screen, a name that says what it previews", () => {
    expect(SubscriberNotificationPreviewCopy.previewButton).toBe("Preview");
    expect(SubscriberNotificationPreviewCopy.previewButtonAccessibleName).toBe(
      "Preview notification",
    );
    // The dialog it opens has that name for its title.
    expect(SubscriberNotificationPreviewCopy.dialogTitle).toBe(
      SubscriberNotificationPreviewCopy.previewButtonAccessibleName,
    );
  });

  test.each(["en", ...OTHER_LOCALES])("%s", (locale: string) => {
    const translations: Record<string, unknown> = readLocale(locale);
    const word: unknown =
      translations[SubscriberNotificationPreviewCopy.previewButton];
    const name: unknown =
      translations[
        SubscriberNotificationPreviewCopy.previewButtonAccessibleName
      ];

    expect(typeof word).toBe("string");
    expect(typeof name).toBe("string");
    expect({
      locale: locale,
      name: name,
      holdsWord: String(name).includes(String(word)),
    }).toEqual({
      locale: locale,
      name: name,
      holdsWord: true,
    });
  });

  test("the six locales reworded so their names hold the word", () => {
    // Each read "see the notification" before, without the word "Preview".
    expect(readLocale("de")["Preview notification"]).toBe(
      "Vorschau der Benachrichtigung",
    );
    expect(readLocale("da")["Preview notification"]).toBe(
      "Forhåndsvisning af notifikation",
    );
    expect(readLocale("nl")["Preview notification"]).toBe(
      "Voorbeeld van de melding",
    );
    expect(readLocale("no")["Preview notification"]).toBe(
      "Forhåndsvisning av varsling",
    );
    expect(readLocale("pt")["Preview notification"]).toBe(
      "Pré-visualização da notificação",
    );
    expect(readLocale("sv")["Preview notification"]).toBe(
      "Förhandsgranskning av avisering",
    );
  });
});

describe("what the dialog says", () => {
  test.each(Object.values(SubscriberNotificationPreviewEvent))(
    "each reason nothing will be sent has its own line, looked up (%s)",
    (event: SubscriberNotificationPreviewEvent) => {
      const lines: Array<string> = Object.values(
        SubscriberNotificationPreviewNothingSentReason,
      ).map(
        (reason: SubscriberNotificationPreviewNothingSentReason): string => {
          return describeNothingSent(reason, event, english);
        },
      );

      expect(new Set(lines).size).toBe(lines.length);
      expect(
        describeNothingSent(
          SubscriberNotificationPreviewNothingSentReason.NoMonitors,
          event,
          marked,
        ),
      ).toBe(`<${SubscriberNotificationPreviewCopy.noMonitors}>`);
    },
  );

  describe("a public note on an incident no status page shows (#9684)", () => {
    const NOTE: SubscriberNotificationPreviewEvent =
      SubscriberNotificationPreviewEvent.IncidentPublicNoteCreated;
    const DECLARE: SubscriberNotificationPreviewEvent =
      SubscriberNotificationPreviewEvent.IncidentCreated;

    // Each reason, and whether a status page shows the incident then.
    const SHOWN_ON_A_PAGE: Record<
      SubscriberNotificationPreviewNothingSentReason,
      boolean
    > = {
      [SubscriberNotificationPreviewNothingSentReason.NoMonitors]: false,
      [SubscriberNotificationPreviewNothingSentReason.HiddenFromStatusPages]:
        false,
      [SubscriberNotificationPreviewNothingSentReason.PrivateIncident]: false,
      [SubscriberNotificationPreviewNothingSentReason.NoStatusPages]: false,
      // The box is off: the pages that list its monitors still show it.
      [SubscriberNotificationPreviewNothingSentReason.NotifyOff]: true,
      // A page shows it, and sends its subscribers nothing.
      [SubscriberNotificationPreviewNothingSentReason.NotificationsOff]: true,
    };

    test("with no page showing it, a note is told that none does yet, not that none will", () => {
      expect(
        describeNothingSent(
          SubscriberNotificationPreviewNothingSentReason.NoStatusPages,
          NOTE,
          english,
        ),
      ).toBe("No status page shows this incident yet.");

      expect(
        describeNothingSent(
          SubscriberNotificationPreviewNothingSentReason.NoStatusPages,
          NOTE,
          marked,
        ),
      ).toBe(`<${SubscriberNotificationPreviewCopy.noStatusPagesForNote}>`);
    });

    test("declaring, it says no page will show it when it is declared - not that none ever will", () => {
      expect(
        describeNothingSent(
          SubscriberNotificationPreviewNothingSentReason.NoStatusPages,
          DECLARE,
          english,
        ),
      ).toBe(
        "No status page that lists these monitors will show this incident when it is declared.",
      );

      expect(
        describeNothingSent(
          SubscriberNotificationPreviewNothingSentReason.NoStatusPages,
          DECLARE,
          marked,
        ),
      ).toBe(`<${SubscriberNotificationPreviewCopy.noStatusPages}>`);
    });

    test.each(
      Object.values(SubscriberNotificationPreviewNothingSentReason).filter(
        (reason: SubscriberNotificationPreviewNothingSentReason): boolean => {
          return (
            reason !==
            SubscriberNotificationPreviewNothingSentReason.NoStatusPages
          );
        },
      ),
    )(
      "%s reads the same for a note and a declare",
      (reason: SubscriberNotificationPreviewNothingSentReason) => {
        expect(describeNothingSent(reason, NOTE, english)).toBe(
          describeNothingSent(reason, DECLARE, english),
        );
      },
    );

    test.each(Object.values(SubscriberNotificationPreviewNothingSentReason))(
      "%s: a note says it shows on a page that starts showing the incident, exactly when no page shows it now",
      (reason: SubscriberNotificationPreviewNothingSentReason) => {
        const expected: string | null = SHOWN_ON_A_PAGE[reason]
          ? null
          : `<${SubscriberNotificationPreviewCopy.noteShownLater}>`;

        expect(describeNoteShownLater(reason, NOTE, marked)).toBe(expected);
      },
    );

    test.each(Object.values(SubscriberNotificationPreviewNothingSentReason))(
      "%s: declaring has no note, so nothing is said of one",
      (reason: SubscriberNotificationPreviewNothingSentReason) => {
        expect(describeNoteShownLater(reason, DECLARE, marked)).toBeNull();
      },
    );

    test("the line says the note shows there, and that nobody is notified then", () => {
      expect(SubscriberNotificationPreviewCopy.noteShownLater).toBe(
        "Any status page that starts showing this incident shows this note too, without notifying its subscribers.",
      );
    });

    /*
     * "will show this incident", with nothing to say when, read as never:
     * a note seemed to go nowhere, though a page that lists one of the
     * incident's monitors later shows it. Said only of the moment an
     * incident is declared.
     */
    test("no reason says a status page will show, or will not show, an incident without saying when", () => {
      const willShow: RegExp = new RegExp("will (not )?show");

      const sentences: Array<string> = [
        ...Object.values(SubscriberNotificationPreviewEvent).flatMap(
          (event: SubscriberNotificationPreviewEvent): Array<string> => {
            return Object.values(
              SubscriberNotificationPreviewNothingSentReason,
            ).flatMap(
              (
                reason: SubscriberNotificationPreviewNothingSentReason,
              ): Array<string> => {
                return [
                  describeNothingSent(reason, event, english),
                  describeNoteShownLater(reason, event, english) || "",
                ];
              },
            );
          },
        ),
      ].filter((sentence: string): boolean => {
        return willShow.test(sentence);
      });

      expect(sentences).toEqual([
        SubscriberNotificationPreviewCopy.noStatusPages,
      ]);
      expect(SubscriberNotificationPreviewCopy.noStatusPages).toContain(
        "when it is declared",
      );
    });
  });

  test("which template and why, with the template's name filled in after the lookup", () => {
    expect(
      describeTemplateChoice(
        {
          usesCustomTemplate: true,
          reason: SubscriberEmailTemplateChoiceReason.CustomTemplate,
          customTemplateName: "Site 03 branded",
        },
        english,
      ),
    ).toBe(
      'This status page\'s custom email template "Site 03 branded" is used.',
    );

    expect(
      describeTemplateChoice(
        {
          usesCustomTemplate: false,
          reason:
            SubscriberEmailTemplateChoiceReason.CustomTemplateNeedsCustomSmtp,
          customTemplateName: "Branded",
        },
        marked,
      ),
    ).toBe(
      `<${SubscriberNotificationPreviewCopy.defaultCustomTemplateNeedsSmtp.replace("{{name}}", "Branded")}>`,
    );

    expect(
      describeTemplateChoice(
        {
          usesCustomTemplate: false,
          reason: SubscriberEmailTemplateChoiceReason.NoCustomTemplate,
        },
        english,
      ),
    ).toBe(SubscriberNotificationPreviewCopy.defaultNoCustomTemplate);

    expect(
      describeTemplateChoice(
        {
          usesCustomTemplate: false,
          reason: SubscriberEmailTemplateChoiceReason.CustomTemplateIsEmpty,
          customTemplateName: "Draft",
        },
        english,
      ),
    ).toBe(
      'The default email is used: the custom template "Draft" has no body.',
    );
  });

  test("a page reads with its 'up to' counts, as the audience summary reads it", () => {
    expect(
      describePreviewStatusPage(
        {
          statusPageId: "b0000000-0000-4000-8000-000000000003",
          name: "Site 03",
          subscriberCounts: {
            ...IncidentSubscriberAudience.getEmptyCounts(),
            email: 41,
            sms: 3,
          },
          subject: "",
          html: "",
          templateChoice: {
            usesCustomTemplate: false,
            reason: SubscriberEmailTemplateChoiceReason.NoCustomTemplate,
          },
        },
        english,
      ),
    ).toBe("Site 03 (up to 41 email, 3 SMS)");
  });

  test("pages the caller cannot see: none, one, or several", () => {
    expect(describeHiddenPages(0, english)).toBeNull();
    expect(describeHiddenPages(1, english)).toBe(
      SubscriberNotificationPreviewCopy.oneHiddenPageNotPreviewed,
    );
    expect(describeHiddenPages(4, marked)).toBe(
      `<${SubscriberNotificationPreviewCopy.hiddenPagesNotPreviewed.replace("{{number}}", "4")}>`,
    );
  });

  test("placeholders are filled in after the lookup", () => {
    expect(
      formatPreviewText(SubscriberNotificationPreviewCopy.sendTestSent, {
        email: "me@acme.com",
      }),
    ).toBe(
      "Test email sent to me@acme.com. It can take a few minutes to arrive.",
    );
  });
});

describe("the requests the dashboard builds", () => {
  test("from the Declare Incident form, in whatever shape it holds its values", () => {
    expect(
      getIncidentCreatedPreviewRequest({
        values: {
          title: "Checkout failing",
          description: "Payments fail.",
          incidentSeverity: { value: "d0000000-0000-4000-8000-000000000001" },
          currentIncidentState: "f0000000-0000-4000-8000-000000000001",
          monitors: [
            "C0000000-0000-4000-8000-000000000001",
            { _id: "c0000000-0000-4000-8000-000000000002" },
          ],
          statusPages: [new ObjectID("b0000000-0000-4000-8000-000000000001")],
          labels: [{ value: "e0000000-0000-4000-8000-000000000001" }],
          isPrivate: false,
        },
        customFields: { Impact: "High" },
      }),
    ).toEqual({
      event: SubscriberNotificationPreviewEvent.IncidentCreated,
      incident: {
        title: "Checkout failing",
        description: "Payments fail.",
        incidentSeverityId: "d0000000-0000-4000-8000-000000000001",
        currentIncidentStateId: "f0000000-0000-4000-8000-000000000001",
        monitorIds: [
          "c0000000-0000-4000-8000-000000000001",
          "c0000000-0000-4000-8000-000000000002",
        ],
        statusPageIds: ["b0000000-0000-4000-8000-000000000001"],
        labelIds: ["e0000000-0000-4000-8000-000000000001"],
        customFields: { Impact: "High" },
        isPrivate: false,
        shouldStatusPageSubscribersBeNotifiedOnIncidentCreated: true,
      },
    });
  });

  test("an empty form: nothing picked, notify on, private off", () => {
    expect(
      getIncidentCreatedPreviewRequest({
        values: {
          shouldStatusPageSubscribersBeNotifiedOnIncidentCreated: false,
          isPrivate: true,
        },
        customFields: undefined,
      }),
    ).toEqual({
      event: SubscriberNotificationPreviewEvent.IncidentCreated,
      incident: {
        title: "",
        description: "",
        incidentSeverityId: null,
        currentIncidentStateId: null,
        monitorIds: [],
        statusPageIds: [],
        labelIds: [],
        customFields: {},
        isPrivate: true,
        shouldStatusPageSubscribersBeNotifiedOnIncidentCreated: false,
      },
    });
  });

  test("from the note being written; nothing while it is blank", () => {
    const postedAt: Date = new Date("2026-09-27T10:30:00.000Z");

    expect(
      getPublicNotePreviewRequest({
        incidentId: new ObjectID("a0000000-0000-4000-8000-00000000000a"),
        note: "Rolling back.",
        postedAt: postedAt,
      }),
    ).toEqual({
      event: SubscriberNotificationPreviewEvent.IncidentPublicNoteCreated,
      incidentId: "a0000000-0000-4000-8000-00000000000a",
      note: "Rolling back.",
      postedAt: postedAt,
    });

    expect(
      getPublicNotePreviewRequest({
        incidentId: "a0000000-0000-4000-8000-00000000000a",
        note: "   \n ",
        postedAt: null,
      }),
    ).toBeNull();
  });
});

describe("the dashboard is wired where the feature says", () => {
  test("the requests reach the routes the notification API mounts, naming the project", () => {
    const source: string = readSource(
      "Components",
      "Incident",
      "SubscriberNotificationPreviewApi.ts",
    );

    expect(source).toContain(
      `"${SubscriberNotificationPreview.routerPath}${SubscriberNotificationPreview.previewPath}"`,
    );
    expect(source).toContain(
      `"${SubscriberNotificationPreview.routerPath}${SubscriberNotificationPreview.sendTestPath}"`,
    );
    expect(source).toContain("URL.fromString(NOTIFICATION_URL.toString())");
    expect(
      source.split("headers: ModelAPI.getCommonHeaders(),").length - 1,
    ).toBe(2);

    const rustNotificationRouter: string = fs.readFileSync(
      path.join(
        __dirname,
        "..",
        "..",
        "..",
        "..",
        "rust",
        "crates",
        "ou-notifications",
        "src",
        "router",
        "mod.rs",
      ),
      "utf8",
    );

    expect(rustNotificationRouter).toContain("pub fn notification_router");
    expect(SubscriberNotificationPreview.routerPath).toBe(
      "/subscriber-notification-preview",
    );
  });

  test("Declare Incident offers the preview on its last step, with the Details step's values", () => {
    const source: string = readSource("Pages", "Incidents", "Create.tsx");

    expect(source).toContain(
      '<SubscriberNotificationPreviewButton dataTestId="incident-create-preview-notification"',
    );
    expect(source).toContain(
      "return getIncidentCreatedPreviewRequest({ values: item as Record<string, unknown>, customFields: packCustomFieldFormValues({ definitions: detailsStepDefinitions, formValues: item as JSONObject, startingCustomFields: startingCustomFields, isShown: isAskedOnIncidentForm, }), });",
    );
    /*
     * On the summary of the notify field: whether it is ticked, with the
     * preview beside it on one line ("Yes · Preview") - offered only when
     * something can be sent (notifying, not private, on a monitor) - and
     * who it reaches under them.
     */
    expect(source).toContain(
      'getSummaryElement: (item: FormValues<Incident>) => { return ( <> <div className="flex flex-wrap items-center gap-x-3 gap-y-1 focus:outline-none" data-testid="incident-create-notify-subscribers-line" ref={notifyReviewLineRef} tabIndex={-1} > <BooleanValue value={isNotifyTicked(item)} dataTestId="incident-create-notify-subscribers-value" /> {isNotifyingSubscribers(item) && hasMonitors(item) ? ( <SubscriberNotificationPreviewButton dataTestId="incident-create-preview-notification"',
    );
    /*
     * After the preview, on the same line: "Change to Yes" beside the No,
     * where the project starts the box unticked (#7606) - never with the
     * preview, which is offered only while notifying.
     */
    expect(source).toContain(
      "isShown: isAskedOnIncidentForm, }), }); }} /> ) : ( <></> )} {canTickNotifyOnReview(item) ? ( <NotifySubscribersChangeToYes onClick={tickNotifyOnReview} /> ) : ( <></> )} </div> {getAudienceSummary(item)} </> ); },",
    );
    expect(
      source.split("<SubscriberNotificationPreviewButton").length - 1,
    ).toBe(1);
  });

  test("the public note composer offers it while notifying, with the note being written", () => {
    /*
     * The incident's public note kind: the Public Notes page and the Incident
     * Feed's "Add Public Note" dialog both read it.
     */
    const kind: string = readSource(
      "Components",
      "EventNotes",
      "NoteKinds",
      "IncidentNoteKinds.tsx",
    );

    expect(kind).toContain("renderPreview: (draft: {");
    expect(kind).toContain(
      "return getPublicNotePreviewRequest({ incidentId: incidentId, note: draft.note, postedAt: draft.postedAt, });",
    );
    expect(kind).toContain(
      "SubscriberNotificationPreviewCopy.previewButtonDisabledNoNote",
    );

    const notes: string = readSource(
      "Components",
      "EventNotes",
      "EventNoteComposer.tsx",
    );
    expect(notes).toContain("kind.subscriberNotifications?.renderPreview");

    const composer: string = readSource(
      "Components",
      "EventNotes",
      "NoteComposer.tsx",
    );
    expect(composer).toContain(
      "{props.values.shouldNotify && props.notifyPreview ? (",
    );
    /*
     * Beside the box's label, on its line - not inside the label, where a
     * press would tick the box - and the description and who it reaches
     * under them.
     */
    expect(composer).toContain(
      '<div className="flex flex-wrap items-center gap-x-3 gap-y-0.5" data-testid="note-notify-line" > <label htmlFor={notifyId} className="block cursor-pointer text-sm font-medium text-gray-900" > {tx(props.notifyOption.title)} </label> {props.values.shouldNotify && props.notifyPreview ? ( <div className="flex" data-testid="note-notify-preview"> {props.notifyPreview(props.values)} </div> ) : ( <></> )} </div> {notifyDescription.length > 0 ? ( <div className="mt-0.5 space-y-0.5 text-xs text-gray-500" data-testid="note-notify-description" >',
    );
    expect(
      composer.indexOf('data-testid="note-notify-audience"'),
    ).toBeGreaterThan(
      composer.indexOf('data-testid="note-notify-description"'),
    );
    expect(composer.split("props.notifyPreview(props.values)").length - 1).toBe(
      1,
    );
  });

  /*
   * The link replaced a bordered, shadowed button that was as wide as the
   * screen on a phone. It must not grow back into one: it never draws the
   * shared Button, a border, a shadow, a background or a full width, and
   * its icon is the 16px of a line of text.
   */
  test("the link stays a small link", () => {
    // Read as written, so line comments end at their line.
    const code: string = fs
      .readFileSync(
        path.join(
          DASHBOARD_SRC,
          "Components",
          "Incident",
          "SubscriberNotificationPreviewButton.tsx",
        ),
        "utf8",
      )
      .replace(/\/\*[\s\S]*?\*\//g, " ")
      .replace(/\/\/.*$/gm, " ")
      .replace(/\s+/g, " ");
    const classTokens: Array<string> = Array.from(
      code.matchAll(/"([^"]*)"/g),
      (match: RegExpMatchArray): Array<string> => {
        return match[1]!.split(" ");
      },
    ).flat();

    // Not the shared Button (its locked look comes from ButtonStates).
    expect(code).not.toContain('"Common/UI/Components/Button/Button"');
    expect(code).not.toContain("ButtonStyleType");

    // What the old button drew with: a box, a full width, a 20px icon.
    const BIG_BUTTON_CLASS: RegExp =
      /^(?:border|border-[a-z0-9-]+|shadow(?:-[a-z]+)?|bg-[a-z0-9-]+|w-full|md:ml-3|text-base|w-5|h-5)$/;

    for (const token of classTokens) {
      expect({
        token: token,
        isBig: BIG_BUTTON_CLASS.test(token),
      }).toEqual({ token: token, isBig: false });
    }

    expect(code).toContain(
      '<Icon icon={IconProp.Eye} className="h-4 w-4 shrink-0" />',
    );
    expect(code).toContain('type="button"');
    expect(code).toContain('aria-haspopup="dialog"');
    expect(code).toContain(
      "aria-label={translate( SubscriberNotificationPreviewCopy.previewButtonAccessibleName, )}",
    );
    // Grey with nothing to preview, and still a keyboard stop.
    expect(code).toContain("aria-disabled={isDisabled ? true : undefined}");
    expect(code).not.toMatch(/\sdisabled=\{/);
  });

  test("the template editor previews as it is typed, when creating and when editing", () => {
    const create: string = readSource(
      "Pages",
      "StatusPages",
      "Settings",
      "SubscriberNotificationTemplates.tsx",
    );
    const view: string = readSource(
      "Pages",
      "StatusPages",
      "Settings",
      "SubscriberNotificationTemplateView.tsx",
    );

    expect(create).toContain("<SubscriberTemplateLivePreview");
    expect(create).toContain(
      "templateBody={values.templateBody as string | undefined}",
    );
    // Email and the other channels each get it on the edit form.
    expect(view.split("<SubscriberTemplateLivePreview").length - 1).toBe(2);
  });
});
