// UX rule: Docs/ux/README.md#a-records-overview
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * "Adding a note from an event's overview uses the same composer as its Notes
 * page. It opens where it is, from one line at the top of the feed, never in
 * a dialog over the record the note is about."
 *
 * The incident, alert, scheduled maintenance and both episode feeds each drew
 * their own "Add Public Note" / "Add Private Note" ModelFormModal - eight of
 * them. Each turned on the form's summary, which made it a two-step wizard
 * (write, Next, then a Summary page repeating what was typed); the public
 * ones asked a required Posted At up front; none had the Notes page's
 * templates, Draft with AI, or who the note reaches; and the incident's was
 * named "create-incident-state-timeline" and described "this state change".
 *
 * Then the feeds and the header's Post Update opened that composer in dialogs
 * of their own: they covered the alert the note was about (#21625), and the
 * feed's lost what was written when they closed (#21626).
 *
 * Now a note is written in one place, EventNoteComposer, which opens in the
 * page: above the notes on the Notes pages (EventNotes), and at the top of
 * the feed on the event's own page (useFeedNoteComposer), where every button
 * that adds a note leads. What makes each kind of note what it is lives once
 * per event type, in Components/EventNotes/NoteKinds, and both places read
 * it. This keeps it that way for every page written later.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const NOTE_KINDS_DIR: string = "Components/EventNotes/NoteKinds";

interface NoteKindCase {
  // The note model.
  model: string;
  // The function in the event's NoteKinds module that builds it.
  kindFunction: string;
  kindFile: string;
  // The Notes page that writes it.
  page: string;
  // The event's own page, which writes it at the top of its feed.
  eventPage: string;
  feed: string;
}

const NOTE_KINDS: Array<NoteKindCase> = [
  {
    model: "IncidentPublicNote",
    kindFunction: "getIncidentPublicNoteKind",
    kindFile: `${NOTE_KINDS_DIR}/IncidentNoteKinds.tsx`,
    page: "Pages/Incidents/View/PublicNote.tsx",
    eventPage: "Pages/Incidents/View/Index.tsx",
    feed: "Components/Incident/IncidentFeed.tsx",
  },
  {
    model: "IncidentInternalNote",
    kindFunction: "getIncidentPrivateNoteKind",
    kindFile: `${NOTE_KINDS_DIR}/IncidentNoteKinds.tsx`,
    page: "Pages/Incidents/View/InternalNote.tsx",
    eventPage: "Pages/Incidents/View/Index.tsx",
    feed: "Components/Incident/IncidentFeed.tsx",
  },
  {
    model: "AlertInternalNote",
    kindFunction: "getAlertPrivateNoteKind",
    kindFile: `${NOTE_KINDS_DIR}/AlertNoteKinds.ts`,
    page: "Pages/Alerts/View/InternalNote.tsx",
    eventPage: "Pages/Alerts/View/Index.tsx",
    feed: "Components/Alert/AlertFeed.tsx",
  },
  {
    model: "ScheduledMaintenancePublicNote",
    kindFunction: "getScheduledMaintenancePublicNoteKind",
    kindFile: `${NOTE_KINDS_DIR}/ScheduledMaintenanceNoteKinds.ts`,
    page: "Pages/ScheduledMaintenanceEvents/View/PublicNote.tsx",
    eventPage: "Pages/ScheduledMaintenanceEvents/View/Index.tsx",
    feed: "Components/ScheduledMaintenance/ScheduledMaintenanceFeed.tsx",
  },
  {
    model: "ScheduledMaintenanceInternalNote",
    kindFunction: "getScheduledMaintenancePrivateNoteKind",
    kindFile: `${NOTE_KINDS_DIR}/ScheduledMaintenanceNoteKinds.ts`,
    page: "Pages/ScheduledMaintenanceEvents/View/InternalNote.tsx",
    eventPage: "Pages/ScheduledMaintenanceEvents/View/Index.tsx",
    feed: "Components/ScheduledMaintenance/ScheduledMaintenanceFeed.tsx",
  },
  {
    model: "IncidentEpisodePublicNote",
    kindFunction: "getIncidentEpisodePublicNoteKind",
    kindFile: `${NOTE_KINDS_DIR}/IncidentEpisodeNoteKinds.ts`,
    page: "Pages/Incidents/EpisodeView/PublicNote.tsx",
    eventPage: "Pages/Incidents/EpisodeView/Index.tsx",
    feed: "Components/IncidentEpisode/IncidentEpisodeFeed.tsx",
  },
  {
    model: "IncidentEpisodeInternalNote",
    kindFunction: "getIncidentEpisodePrivateNoteKind",
    kindFile: `${NOTE_KINDS_DIR}/IncidentEpisodeNoteKinds.ts`,
    page: "Pages/Incidents/EpisodeView/InternalNote.tsx",
    eventPage: "Pages/Incidents/EpisodeView/Index.tsx",
    feed: "Components/IncidentEpisode/IncidentEpisodeFeed.tsx",
  },
  {
    model: "AlertEpisodeInternalNote",
    kindFunction: "getAlertEpisodePrivateNoteKind",
    kindFile: `${NOTE_KINDS_DIR}/AlertEpisodeNoteKinds.ts`,
    page: "Pages/Alerts/EpisodeView/InternalNote.tsx",
    eventPage: "Pages/Alerts/EpisodeView/Index.tsx",
    feed: "Components/AlertEpisode/AlertEpisodeFeed.tsx",
  },
];

const NOTE_MODELS: Array<string> = NOTE_KINDS.map(
  (kind: NoteKindCase): string => {
    return kind.model;
  },
);

/*
 * Places that write a note without the composer, and why that is right.
 */
const NOTE_WRITERS_WITHOUT_THE_COMPOSER: Record<string, string> = {
  "Components/Telemetry/InvestigationDrawer.tsx":
    "Pins a telemetry investigation to an incident as a private note it builds itself (the investigation's query and link). Nobody types the note, so there is nothing to compose.",
};

/*
 * Places that only read an incident's notes - never write one, so there is
 * nothing to compose - and why.
 */
const NOTE_READERS: Record<string, string> = {
  "Components/Postmortem/Document/usePostmortemIncidentFacts.ts":
    "Reads the incident's notes, oldest first, to put its timeline into the postmortem as a table (#12075). It writes none.",
};

const SOURCE_FILE: RegExp = /\.tsx?$/;
const DRAWS_THE_COMPOSER: RegExp = /<EventNoteComposer[<\s]/;
const DRAWS_A_DIALOG: RegExp = /<Modal[<\s]/;

// The forms a note could be written through.
const FORM_HOSTS: Array<string> = [
  "ModelFormModal",
  "ModelForm",
  "BasicFormModal",
  "BasicForm",
  "ModelTable",
  "CardModelDetail",
];

function squash(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

function read(relativePath: string): string {
  return squash(
    fs.readFileSync(path.join(DASHBOARD_SRC, relativePath), "utf8"),
  );
}

// Dashboard sources, as paths relative to src with "/" separators.
function listSources(directory: string = DASHBOARD_SRC): Array<string> {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const entryPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      if (entry.name === "Locales" || entry.name === "node_modules") {
        continue;
      }

      files.push(...listSources(entryPath));
    } else if (SOURCE_FILE.test(entry.name)) {
      files.push(
        path.relative(DASHBOARD_SRC, entryPath).split(path.sep).join("/"),
      );
    }
  }

  return files;
}

const SOURCES: Array<{ file: string; source: string }> = listSources().map(
  (file: string): { file: string; source: string } => {
    return { file, source: read(file) };
  },
);

// What an event's own page hands the composer at the top of its feed.
function getComposerOptions(source: string): string {
  const start: number = source.indexOf(
    "const noteComposer: FeedNoteComposerControls = useFeedNoteComposer({",
  );

  expect(start).toBeGreaterThan(-1);

  return source.slice(start, source.indexOf(" }); ", start));
}

// The feed components: everything drawn in a FeedCard.
const FEEDS: Array<{ file: string; source: string }> = SOURCES.filter(
  (entry: { file: string; source: string }): boolean => {
    return (
      entry.file.startsWith("Components/") &&
      entry.file.endsWith("Feed.tsx") &&
      entry.source.includes("<FeedCard")
    );
  },
);

describe("the scan", () => {
  test("reads the dashboard and finds every event feed", () => {
    expect(SOURCES.length).toBeGreaterThan(500);

    const feedFiles: Array<string> = FEEDS.map(
      (entry: { file: string }): string => {
        return entry.file;
      },
    );

    for (const kind of NOTE_KINDS) {
      expect(feedFiles).toContain(kind.feed);
    }
  });
});

describe("no note form outside the composer", () => {
  test.each(NOTE_MODELS)(
    "no form, table or detail card is built on %s",
    (model: string) => {
      const offenders: Array<string> = SOURCES.filter(
        (entry: { file: string; source: string }): boolean => {
          return FORM_HOSTS.some((host: string): boolean => {
            /*
             * `<Host` (with or without a type argument) whose own props
             * name the note model. Props end at the first "/>" or ">" after
             * the model, which is enough to tell this host's modelType from
             * another element's.
             */
            return new RegExp(
              `<${host}(<${model}>)?[\\s\\S]{0,400}?modelType=\\{${model}\\}`,
            ).test(entry.source);
          });
        },
      ).map((entry: { file: string }): string => {
        return entry.file;
      });

      expect(offenders).toEqual([]);
    },
  );

  test.each(NOTE_MODELS)(
    "%s is configured in its NoteKinds module and nowhere else",
    (model: string) => {
      const kind: NoteKindCase = NOTE_KINDS.find(
        (candidate: NoteKindCase): boolean => {
          return candidate.model === model;
        },
      )!;

      const configuring: Array<string> = SOURCES.filter(
        (entry: { file: string; source: string }): boolean => {
          return (
            entry.source.includes(`modelType: ${model},`) ||
            entry.source.includes(`modelType={${model}}`)
          );
        },
      )
        .map((entry: { file: string }): string => {
          return entry.file;
        })
        .filter((file: string): boolean => {
          return (
            !NOTE_WRITERS_WITHOUT_THE_COMPOSER[file] && !NOTE_READERS[file]
          );
        });

      expect(configuring).toEqual([kind.kindFile]);
      expect(read(kind.kindFile).split(`modelType: ${model},`).length - 1).toBe(
        1,
      );
    },
  );

  test("each place that only reads notes says why, and writes none", () => {
    for (const [file, reason] of Object.entries(NOTE_READERS)) {
      const source: string = read(file);

      expect(reason.length).toBeGreaterThan(20);
      expect(source).toContain("ModelAPI.getList");
      expect(source).not.toMatch(
        /ModelAPI\.(create|createOrUpdate|updateById)\(/,
      );
    }
  });

  test("each place that writes a note without the composer says why", () => {
    for (const [file, reason] of Object.entries(
      NOTE_WRITERS_WITHOUT_THE_COMPOSER,
    )) {
      const source: string = read(file);

      expect(
        NOTE_MODELS.some((model: string): boolean => {
          return source.includes(`modelType: ${model}`);
        }),
      ).toBe(true);
      expect(reason.length).toBeGreaterThan(40);
    }
  });
});

const EVENT_PAGES: Array<{ eventPage: string; feed: string }> = Array.from(
  new Map(
    NOTE_KINDS.map(
      (kind: NoteKindCase): [string, { eventPage: string; feed: string }] => {
        return [kind.eventPage, { eventPage: kind.eventPage, feed: kind.feed }];
      },
    ),
  ).values(),
);

describe("an event's own page writes notes at the top of its feed", () => {
  test("every event that has notes is looked at", () => {
    expect(EVENT_PAGES).toHaveLength(5);
  });

  test.each(NOTE_KINDS)(
    "$eventPage writes $model with the composer",
    (kind: NoteKindCase) => {
      const source: string = read(kind.eventPage);
      const options: string = getComposerOptions(source);

      expect(options).toContain(
        kind.model.endsWith("PublicNote")
          ? `publicNoteKind: ${kind.kindFunction}({`
          : `privateNoteKind: ${kind.kindFunction}({`,
      );
    },
  );

  test.each(EVENT_PAGES)(
    "$eventPage hands the one composer to its feed, its header and its message",
    (entry: { eventPage: string; feed: string }) => {
      const source: string = read(entry.eventPage);

      expect(source).toContain(
        'import useFeedNoteComposer, { FeedNoteComposerControls, } from "../../../Components/EventNotes/useFeedNoteComposer";',
      );
      expect(source).toContain("noteComposer={noteComposer.composer}");
      expect(source).toContain("...noteComposer.actions,");
      expect(read(entry.feed)).toContain("composer={props.noteComposer}");
    },
  );

  test("a posted note is in the feed at once: each page asks its feed again", () => {
    for (const { eventPage } of EVENT_PAGES) {
      expect(getComposerOptions(read(eventPage))).toMatch(
        /onPosted: (refreshFeed,|\(\) => \{ set\w+Token\()/,
      );
    }
  });

  test.each(FEEDS)(
    "$file draws no form summary step",
    (entry: { file: string; source: string }) => {
      expect(entry.source).not.toMatch(/summary: \{ ?enabled: true/);
      expect(entry.source).not.toContain("summary:");
    },
  );

  test.each(FEEDS)(
    "$file spells out no way to add a note of its own",
    (entry: { file: string; source: string }) => {
      expect(entry.source).not.toContain('"Add Public Note"');
      expect(entry.source).not.toContain('"Add Private Note"');
      expect(entry.source).not.toContain('title: "Posted At"');
      expect(entry.source).not.toContain("showPublicNoteModal");
      expect(entry.source).not.toContain("showPrivateNoteModal");
    },
  );
});

describe("the Notes pages read the same kinds", () => {
  test.each(NOTE_KINDS)(
    "$page renders its notes from $kindFunction",
    (kind: NoteKindCase) => {
      const source: string = read(kind.page);

      expect(source).toContain(
        `<EventNotes<${kind.model}> key={modelId.toString()} {...${kind.kindFunction}({`,
      );
      expect(source).toContain("currentProject={props.currentProject}");
      expect(read(kind.kindFile)).toContain(
        `export function ${kind.kindFunction}(`,
      );
    },
  );

  test("the kinds live in one module per event type, and nothing else lives there", () => {
    const files: Array<string> = fs
      .readdirSync(path.join(DASHBOARD_SRC, NOTE_KINDS_DIR))
      .map((name: string): string => {
        return `${NOTE_KINDS_DIR}/${name}`;
      })
      .sort();

    expect(files).toEqual(
      Array.from(
        new Set(
          NOTE_KINDS.map((kind: NoteKindCase): string => {
            return kind.kindFile;
          }),
        ),
      ).sort(),
    );
  });
});

describe("the composer opens in the page, and keeps what is written", () => {
  const composer: string = read("Components/EventNotes/EventNoteComposer.tsx");
  const hook: string = read("Components/EventNotes/useFeedNoteComposer.tsx");

  const EVENT_NOTES: Array<{ file: string; source: string }> = SOURCES.filter(
    (entry: { file: string }): boolean => {
      return entry.file.startsWith("Components/EventNotes/");
    },
  );

  test("only the composer and its two hosts draw it", () => {
    const drawing: Array<string> = SOURCES.filter(
      (entry: { file: string; source: string }): boolean => {
        return DRAWS_THE_COMPOSER.test(entry.source);
      },
    ).map((entry: { file: string }): string => {
      return entry.file;
    });

    expect(drawing.sort()).toEqual([
      "Components/EventNotes/EventNotes.tsx",
      "Components/EventNotes/useFeedNoteComposer.tsx",
    ]);
  });

  test("no dialog holds it: the only ones here ask a question or draft with AI", () => {
    for (const { file, source } of EVENT_NOTES) {
      expect({ file, hasDialog: DRAWS_A_DIALOG.test(source) }).toEqual({
        file,
        hasDialog: false,
      });
    }

    expect(composer).not.toContain("ModelFormModal");
    expect(composer).not.toContain("BasicForm");
    expect(composer).not.toContain("summary:");
  });

  test("what is written is kept as it is typed, and only Discard asks", () => {
    expect(composer).toContain(
      "const written: EventNoteDraftHandle = useEventNoteDraft({",
    );
    // Close folds it, asking nothing.
    expect(composer).toContain(
      "const close: () => void = (): void => { shouldFocusPrompt.current = true; props.onOpenChange(false); };",
    );
    expect(composer).toContain("onCancel={close}");
    // Both ways into throwing a draft away are behind the question.
    expect(composer.split("written.discard()").length - 1).toBe(1);
    expect(composer).toContain(
      "onSubmit={() => { setIsDiscardConfirmOpen(false); setPostError(null); written.discard(); close(); }}",
    );
  });

  test("the posting time stays behind the composer's own control, closed until asked", () => {
    const noteComposer: string = read("Components/EventNotes/NoteComposer.tsx");

    expect(noteComposer).toContain(
      "const [isPostedAtOpen, setIsPostedAtOpen] = useState<boolean>(false);",
    );
    expect(composer).toContain(
      'record["postedAt"] = draft.postedAt || OneUptimeDate.getCurrentDate();',
    );
  });

  test("the feed's composer is gated like the Notes page's", () => {
    /*
     * On a private event's page, asked with what the reader holds on it: a
     * note goes on it only through a team of theirs that owns it
     * (PrivateRecordScope).
     */
    expect(hook).toContain(
      "const privateGate: NoteCreateGate = getNoteKindCreateGate( options.privateNoteKind, translator, privateRecordGate(new options.privateNoteKind.modelType()), );",
    );
    /*
     * And a private event's locked public note points to a private note
     * unless the private note is refused them too, asked the same way.
     */
    expect(hook).toContain(
      "getNoteKindCreateGate( options.publicNoteKind, translator, privateRecordGate(new options.publicNoteKind.modelType()), !isNoteCreateRefused(privateGate), )",
    );
    /*
     * The kind's gate is the composer's own, and locks a private event's
     * public note with why it takes none.
     */
    expect(composer).toContain(
      'if (kind.isPrivateEvent && kind.visibility === "public") { return { isShown: true, isDisabled: true, tooltip: getPrivateEventPublicNoteRefusal( kind.eventNoun, translator, isPrivateNoteOffered !== false, ), }; } return getNoteCreateGate(kind.modelType, options);',
    );
  });

  test("an internal remark reaches a public note only by the switch, and only where no public draft waits", () => {
    expect(hook.split("moveEventNoteDraft(").length - 1).toBe(1);
    expect(hook).toContain(
      "const switchAudience: () => void = (): void => { if (!hasOtherDraft) { moveEventNoteDraft(",
    );
    expect(hook).toContain("onSwitch={switchAudience}");
    // Nobody else moves a draft from one kind to the other.
    expect(
      SOURCES.filter((entry: { source: string }): boolean => {
        return entry.source.includes("moveEventNoteDraft(");
      })
        .map((entry: { file: string }): string => {
          return entry.file;
        })
        .sort(),
    ).toEqual([
      "Components/EventNotes/EventNoteDraftStorage.ts",
      "Components/EventNotes/useFeedNoteComposer.tsx",
    ]);
  });
});
