import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The Public Notes tab of an incident, a scheduled maintenance event and an
 * incident episode is a thin page around the shared notes feed
 * (Components/EventNotes). The page reads the event's own "notified
 * subscribers when it started" flag through useParentNotifyDefault and hands
 * it to the event's note kind (Components/EventNotes/NoteKinds), which the
 * feed's composer (EventNoteComposer) turns into where "Notify status page
 * subscribers" starts on a new public note, and why. The event's own page
 * builds the same kind from the default it loaded, for the composer at the
 * top of its feed (useFeedNoteComposer).
 *
 * What these pin is the wiring between the pieces. What the composer then
 * does with the flag - that it is what gets posted, ticked or not - is pinned
 * against the rendered feed in Common/Tests/App/Dashboard/EventNotes.test.tsx,
 * PublicNotePagesNotifyDefault.test.tsx and FeedNoteComposer.test.tsx.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

export function readDashboardSource(...relativePath: Array<string>): string {
  return fs
    .readFileSync(path.join(DASHBOARD_SRC, ...relativePath), "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

function indexOfOrFail(source: string, fragment: string): number {
  const index: number = source.indexOf(fragment);

  if (index < 0) {
    throw new Error(`Expected source to contain: ${fragment}`);
  }

  return index;
}

export const HELPER_IMPORT: string =
  'import PublicNoteSubscriberNotificationDefault from "Common/Types/StatusPage/PublicNoteSubscriberNotificationDefault";';

export const EVENT_NOTES_FILE: Array<string> = [
  "Components",
  "EventNotes",
  "EventNotes.tsx",
];

// The create half of the notes feed, which the event's own feed draws too.
export const EVENT_NOTE_COMPOSER_FILE: Array<string> = [
  "Components",
  "EventNotes",
  "EventNoteComposer.tsx",
];

export const FEED_NOTE_COMPOSER_FILE: Array<string> = [
  "Components",
  "EventNotes",
  "useFeedNoteComposer.tsx",
];

export const PARENT_NOTIFY_DEFAULT_FILE: Array<string> = [
  "Components",
  "EventNotes",
  "useParentNotifyDefault.ts",
];

export interface PublicNotesTabCase {
  // e.g. "incident"
  eventName: string;
  file: Array<string>;
  // The event's model, e.g. "Incident".
  parentModel: string;
  // The note model the feed posts, e.g. "IncidentPublicNote".
  noteModel: string;
  // The note's foreign key to the event, e.g. "incidentId".
  parentIdField: string;
  /*
   * The event's note kinds (Components/EventNotes/NoteKinds/...) and the
   * function there that builds this public note's kind, e.g.
   * "getIncidentPublicNoteKind". Its event id argument is named after
   * parentIdField.
   */
  kindFile: Array<string>;
  kindFunction: string;
  // The event's own flag, e.g. "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated".
  parentFlag: string;
  // The resolver argument's name and the helper it goes through.
  resolveArgument: string;
  helperCall: string;
  // e.g. "PublicNoteSubscriberNotificationDefault.quietIncidentDescription".
  quietDescriptionReference: string;
  /*
   * The "who will be notified" element the tab hands the feed, as written in
   * the source - the incident tab's SubscriberAudienceSummary, which counts
   * the status pages the incident's scope lets through. Left out for a tab
   * that shows no audience, which then must not hand the feed one.
   */
  audienceSummary?: string | undefined;
  // A neighbour's helper call and wording, easy to copy over by mistake.
  foreignReferences?: Array<string> | undefined;
  /*
   * The event can be private (incidents and incident episodes): a private
   * one takes no public notes (Common/Types/StatusPage/
   * PrivateRecordPublicNotes). The tab reads whether it is, through the
   * shared rule, and the kind says so to the feed (isPrivateEvent). Left
   * out for an event that cannot be private, whose tab must not ask.
   */
  canBePrivate?: boolean | undefined;
  /*
   * The event's API path, where the composer asks whether a status page
   * shows the event and whether a note notifies anyone (#9735):
   * "/incident" asks POST /incident/public-note-reach.
   */
  statusPageReachApiPath: string;
}

export const PRIVATE_RULE_IMPORT: string =
  'import PrivateRecordPublicNotes from "Common/Types/StatusPage/PrivateRecordPublicNotes";';

export function describePublicNotesTab(tab: PublicNotesTabCase): void {
  describe(`${tab.eventName} Public Notes tab`, () => {
    const source: string = readDashboardSource(...tab.file);
    const kindSource: string = readDashboardSource(...tab.kindFile);
    // The kind function, up to the next one in its module.
    const kindStart: number = kindSource.indexOf(
      `export function ${tab.kindFunction}(`,
    );
    const kindEnd: number = kindSource.indexOf(
      "export function ",
      kindStart + 1,
    );
    const kind: string =
      kindStart < 0
        ? ""
        : kindSource.slice(kindStart, kindEnd < 0 ? undefined : kindEnd);
    const lookup: string =
      source.match(
        new RegExp(
          `useParentNotifyDefault<${tab.parentModel}>\\(\\{[\\s\\S]*?\\}, \\}\\);`,
        ),
      )?.[0] || "";
    const feed: string =
      source.match(
        new RegExp(`<EventNotes<${tab.noteModel}>[\\s\\S]*?\\/>`),
      )?.[0] || "";

    test(`loads only the ${tab.eventName}'s own notify setting${tab.canBePrivate ? ", and whether it is private" : ""}`, () => {
      expect(lookup).not.toBe("");
      expect(lookup).toContain(`modelType: ${tab.parentModel},`);
      expect(lookup).toContain("id: modelId,");
      expect(lookup).toContain(
        tab.canBePrivate
          ? `select: { ${tab.parentFlag}: true, isPrivate: true, },`
          : `select: { ${tab.parentFlag}: true, },`,
      );
    });

    test(
      tab.canBePrivate
        ? `reads whether the ${tab.eventName} is private by the shared rule, which takes no public notes`
        : `never asks whether the ${tab.eventName} is private: it cannot be`,
      () => {
        if (tab.canBePrivate) {
          expect(source).toContain(PRIVATE_RULE_IMPORT);
          expect(lookup).toContain(
            `resolveIsPrivate: (${tab.resolveArgument}: ${tab.parentModel} | null): boolean => { return !PrivateRecordPublicNotes.takesPublicNotes(${tab.resolveArgument}); },`,
          );
          expect(kind).toContain("isPrivateEvent: data.isPrivate === true,");
          return;
        }

        expect(source).not.toContain("isPrivate");
        expect(source).not.toContain("PrivateRecordPublicNotes");
        expect(kind).not.toContain("isPrivateEvent");
      },
    );

    test("derives the default from the shared helper", () => {
      expect(source).toContain(HELPER_IMPORT);
      expect(lookup).toContain(
        `resolve: (${tab.resolveArgument}: ${tab.parentModel} | null): boolean => { return PublicNoteSubscriberNotificationDefault.${tab.helperCall}( ${tab.resolveArgument}, ); },`,
      );

      for (const reference of tab.foreignReferences || []) {
        expect(source).not.toContain(reference);
      }
    });

    test("does not render the notes feed until the default is known", () => {
      expect(source).toContain(
        "if (isNotifyingByDefault === null) { return <PageSkeleton />; }",
      );
      expect(
        indexOfOrFail(source, "if (isNotifyingByDefault === null)"),
      ).toBeLessThan(indexOfOrFail(source, `<EventNotes<${tab.noteModel}>`));
    });

    /*
     * When nobody explained why, the error says what failed - the public
     * notes did not load - not "This did not finish." (#7647). How the page
     * draws it, in the reader's language, is pinned in
     * Common/Tests/App/Dashboard/NoteActionErrorsInReadersLanguage.test.tsx.
     */
    test(`shows an error instead of the feed when the ${tab.eventName} cannot be loaded, saying the public notes did not load`, () => {
      expect(source).toContain(
        "if (error) { return ( <ErrorMessage message={error} whatFailed={translateString(PUBLIC_NOTES_LOAD_FAILED)} /> ); }",
      );
      expect(source).toContain(
        'import useParentNotifyDefault, { PUBLIC_NOTES_LOAD_FAILED, } from "../../../Components/EventNotes/useParentNotifyDefault";',
      );
      expect(source).toContain(
        "const { translateString } = useTranslateValue();",
      );
      expect(indexOfOrFail(source, "if (error)")).toBeLessThan(
        indexOfOrFail(source, `<EventNotes<${tab.noteModel}>`),
      );
    });

    test("hands the feed this event's public note kind, built from the default", () => {
      expect(feed).not.toBe("");
      expect(feed).toBe(
        `<EventNotes<${tab.noteModel}> key={modelId.toString()} {...${tab.kindFunction}({ ${tab.parentIdField}: modelId, isNotifyingByDefault,${tab.canBePrivate ? " isPrivate," : ""} })} currentProject={props.currentProject} />`,
      );
      expect(source).toContain(
        `import { ${tab.kindFunction} } from "../../../Components/EventNotes/NoteKinds/`,
      );
    });

    test("the kind is this event's public note, with the default and the quiet explanation", () => {
      expect(kind).not.toBe("");
      expect(kind).toContain(
        `modelType: ${tab.noteModel}, visibility: "public",`,
      );
      expect(kind).toContain(`parentIdField: "${tab.parentIdField}",`);
      expect(kind).toContain(`parentId: ${tab.parentIdField},`);

      const settings: string = `subscriberNotifications: { isNotifyingByDefault: data.isNotifyingByDefault, quietDescription: ${tab.quietDescriptionReference},`;

      expect(kind).toContain(settings);

      if (tab.audienceSummary) {
        expect(kind).toContain(
          `${settings} audienceSummary: ${tab.audienceSummary}`,
        );
      } else {
        expect(kind).toContain(`${settings} },`);
        expect(kindSource).not.toContain("audienceSummary");
      }

      for (const reference of tab.foreignReferences || []) {
        expect(kindSource).not.toContain(reference);
      }
    });

    /*
     * Whether "Public" may say a status page, and the notify box that
     * subscribers are notified, is the server's answer for this event,
     * through its own API (#9735).
     */
    test(`the kind asks where a note is shown through the ${tab.eventName}'s own API`, () => {
      expect(kind).toContain(
        `statusPageReach: { apiPath: "${tab.statusPageReachApiPath}", },`,
      );
      expect(kind.split("statusPageReach:").length - 1).toBe(1);
    });

    test(`starts a new feed per ${tab.eventName}, so a draft never follows you to the next one`, () => {
      expect(feed).toContain("key={modelId.toString()}");
    });
  });
}

/*
 * The shared pieces every Public Notes tab above relies on.
 */
export function describeSharedPublicNoteWiring(): void {
  describe("the shared notes composer", () => {
    const source: string = readDashboardSource(...EVENT_NOTE_COMPOSER_FILE);
    const notes: string = readDashboardSource(...EVENT_NOTES_FILE);
    const feed: string = readDashboardSource(...FEED_NOTE_COMPOSER_FILE);

    test("starts a new public note's checkbox from the event's default instead of hard-coding true", () => {
      expect(source).toContain(
        "const isNotifyingByDefault: boolean = kind.subscriberNotifications?.isNotifyingByDefault ?? true;",
      );
      expect(source).toContain(
        "shouldNotify: draft.shouldNotify ?? isNotifyingByDefault,",
      );
      expect(source).not.toContain("shouldNotify: true");
    });

    test("always sends the flag as a value, never leaving it to the server's fallback", () => {
      expect(source).toContain(
        'if (isNotifyControlShown) { record["shouldStatusPageSubscribersBeNotifiedOnNoteCreated"] = draft.shouldNotify ?? isNotifyingByDefault; }',
      );
    });

    /*
     * Unticked by default, the box says why with the page's quiet
     * description - through the composer's words for where the note shows,
     * which say it while a page shows the event or that is not known
     * (PublicNoteReachCopy, pinned in Common's PublicNoteReachCopy test).
     */
    test("explains an unticked default with the page's quiet description", () => {
      expect(source).toContain(
        'getCreateNotifyDescriptions({ eventNoun: kind.eventNoun, reach: reach.reach, isNotifyingByDefault: isNotifyingByDefault, quietDescription: kind.subscriberNotifications?.quietDescription || "", });',
      );
      expect(source).toContain(
        "checkedDescription: notifyDescriptions.checked, uncheckedDescription: notifyDescriptions.unchecked,",
      );
    });

    /*
     * What the composer says of a status page is the server's answer for
     * this event (#9735): the Notes page asks once and hands it down; the
     * composer in a feed asks for itself, once it is opened - never both,
     * and never for a private incident or episode, which takes no public
     * notes.
     */
    test("asks where a note is shown once: the Notes page for its composer, the feed's for itself when opened", () => {
      expect(notes).toContain(
        "const reachRequest: PublicNoteReachRequest | null = isPublic && !isPrivateEvent && props.statusPageReach && mayWritePublicNotes ? { apiPath: props.statusPageReach.apiPath, eventId: props.parentId, } : null;",
      );
      expect(notes).toContain(
        "const reach: PublicNoteReachState = usePublicNoteReach(reachRequest);",
      );
      expect(notes).toContain(
        "statusPageReach={reachRequest ? reach : undefined}",
      );
      expect(source).toContain(
        "const isAsking: boolean = props.isOpen || !props.feed;",
      );
      expect(source).toContain(
        "const ownReachRequest: PublicNoteReachRequest | null = isAsking && !props.statusPageReach && isPublic && kind.statusPageReach && !kind.isPrivateEvent && createGate.isAllowed ? { apiPath: kind.statusPageReach.apiPath, eventId: kind.parentId, } : null;",
      );
      expect(source).toContain(
        "const reach: PublicNoteReachState = props.statusPageReach || ownReach;",
      );
    });

    test("says beside Public, on a note being edited and when deleting one only what is true of the status page", () => {
      expect(source).toContain(
        "getPublicNotesCopyForReach({ copy: visibilityCopy, eventNoun: kind.eventNoun, reach: reach.reach, translator: translator, })",
      );
      expect(notes).toContain(
        "getPublicNotesCopyForReach({ copy: visibilityCopy, eventNoun: props.eventNoun, reach: reach.reach, translator: translator, })",
      );
    });

    test("opens the composer only when asked, not because of the default", () => {
      /*
       * Folded, unless the page was opened to write a note (?compose=1, where
       * "Add Private Note" on a private incident's public notes leads).
       */
      expect(notes).toContain(
        "const [isComposerOpen, setIsComposerOpen] = useState<boolean>(() => { return isComposerOpenRequested(window.location.search); });",
      );
      expect(notes).not.toMatch(/setIsComposerOpen\([^)]*isNotifyingByDefault/);
      expect(source).not.toMatch(/onOpenChange\([^)]*isNotifyingByDefault/);
    });

    test("the Notes page and the event's own feed are the same composer", () => {
      expect(notes).toContain("<EventNoteComposer<TNote> kind={props}");
      expect(feed).toContain(
        "<EventNoteComposer<BaseModel> key={eventId} kind={kind}",
      );
    });
  });

  describe("the event's notify default lookup", () => {
    const source: string = readDashboardSource(...PARENT_NOTIFY_DEFAULT_FILE);

    test("reloads the setting per event and drops a stale answer", () => {
      expect(source).toContain("let isStale: boolean = false;");
      expect(source).toContain(
        'if (!isStale) { setLoaded({ id, isNotifyingByDefault: props.resolve(parent), isPrivate: props.resolveIsPrivate ? props.resolveIsPrivate(parent) : false, error: "", }); }',
      );
      expect(source).toContain("return () => { isStale = true; }; }, [id]);");
    });

    test("never pairs one event with another event's answer", () => {
      expect(source).toContain(
        'if (!loaded || loaded.id !== id) { return { isNotifyingByDefault: null, isPrivate: false, error: "" }; }',
      );
    });

    test("turns a failed load into a readable error rather than a default", () => {
      expect(source).toContain(
        "if (!isStale) { setLoaded({ id, isNotifyingByDefault: null, isPrivate: false, error: API.getFriendlyMessage(err), }); }",
      );
    });
  });
}
