import {
  DocumentNode,
  DocumentNodeType,
  createTextNode,
} from "Common/Utils/CollaborativeDocument/DocumentJson";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  EventStateTimelineDate,
  getEventEndDateForCurrentState,
} from "../../../Utils/EventDuration";
import {
  EventResponseTimes,
  getEventResponseTimes,
} from "../../../Utils/EventOverview";

/*
 * WHAT THE POSTMORTEM EDITOR PUTS INTO A POSTMORTEM, AND THE FACTS BESIDE IT
 * (#12075). Pure: no React, no API calls, so each is checked on its own.
 *
 *   - The structured template: the sections a postmortem answers, each with
 *     a line saying what goes there, in the language of whoever inserts it.
 *   - The incident's timeline as a table: when, and what happened - its
 *     state changes and its notes - to start the Timeline section from.
 *   - The key facts: when the incident started, was first acknowledged and
 *     first resolved, and how long it lasted, read off its state timeline as
 *     the incident's overview reads them (EventOverview).
 */

export interface PostmortemTemplateSection {
  heading: string;
  prompt: string;
}

// The sections of a postmortem, in the order they are read.
export const POSTMORTEM_TEMPLATE_SECTIONS: ReadonlyArray<PostmortemTemplateSection> =
  [
    {
      heading: translationKey("Summary"),
      prompt: translationKey(
        "What happened, in two or three sentences anyone can read.",
      ),
    },
    {
      heading: translationKey("Impact"),
      prompt: translationKey(
        "Who was affected, how, and for how long. Numbers help: requests failed, customers, revenue.",
      ),
    },
    {
      heading: translationKey("Timeline"),
      prompt: translationKey(
        "The key moments, from the first sign to full recovery. Type /timeline to start from the incident's.",
      ),
    },
    {
      heading: translationKey("Root Cause"),
      prompt: translationKey("Why it happened: the cause under the symptoms."),
    },
    {
      heading: translationKey("Contributing Factors"),
      prompt: translationKey(
        "What made it more likely, worse or longer: missing alerts, unclear runbooks, risky changes.",
      ),
    },
    {
      heading: translationKey("What Went Well"),
      prompt: translationKey("What helped the team find and fix it."),
    },
    {
      heading: translationKey("What Went Wrong"),
      prompt: translationKey("What slowed the team down or made it worse."),
    },
    {
      heading: translationKey("Where We Got Lucky"),
      prompt: translationKey("What could have made it worse, but did not."),
    },
    {
      heading: translationKey("Action Items"),
      prompt: translationKey(
        "What the team will do so it does not happen again. Track each one under Action Items.",
      ),
    },
    {
      heading: translationKey("Lessons Learned"),
      prompt: translationKey("What everyone should take away from it."),
    },
  ];

/*
 * The structured template as blocks: each section a heading, its prompt in
 * italics to write over. Worded by the translator of whoever inserts it.
 */
export const getStructuredTemplateBlocks: (
  translator: Translator,
) => Array<DocumentNode> = (translator: Translator): Array<DocumentNode> => {
  const blocks: Array<DocumentNode> = [];

  for (const section of POSTMORTEM_TEMPLATE_SECTIONS) {
    blocks.push({
      type: DocumentNodeType.Heading,
      attrs: { level: 2 },
      content: [
        createTextNode(
          translator.translateText(section.heading) || section.heading,
        ),
      ],
    });
    blocks.push({
      type: DocumentNodeType.Paragraph,
      content: [
        createTextNode(
          translator.translateText(section.prompt) || section.prompt,
          [{ type: "italic" }],
        ),
      ],
    });
  }

  return blocks;
};

export interface PostmortemTimelineEvent {
  at: Date;
  // What happened, as plain words.
  text: string;
}

const cell: (type: DocumentNodeType, text: string) => DocumentNode = (
  type: DocumentNodeType,
  text: string,
): DocumentNode => {
  return {
    type: type,
    attrs: { colspan: 1, rowspan: 1 },
    content: [
      {
        type: DocumentNodeType.Paragraph,
        content: text ? [createTextNode(text)] : [],
      },
    ],
  };
};

/*
 * The incident's timeline as a table, oldest first: a header row, then a
 * row for each moment, its time written by `formatTime` (the reader's zone
 * and clock). Null when there is nothing to put in it.
 */
export const getTimelineTable: (data: {
  events: Array<PostmortemTimelineEvent>;
  timeHeading: string;
  eventHeading: string;
  formatTime: (date: Date) => string;
  maxRows?: number | undefined;
}) => DocumentNode | null = (data: {
  events: Array<PostmortemTimelineEvent>;
  timeHeading: string;
  eventHeading: string;
  formatTime: (date: Date) => string;
  maxRows?: number | undefined;
}): DocumentNode | null => {
  const events: Array<PostmortemTimelineEvent> = data.events
    .filter((event: PostmortemTimelineEvent): boolean => {
      return (
        event.at instanceof Date &&
        !Number.isNaN(event.at.getTime()) &&
        event.text.trim() !== ""
      );
    })
    .sort((a: PostmortemTimelineEvent, b: PostmortemTimelineEvent): number => {
      return a.at.getTime() - b.at.getTime();
    })
    .slice(0, data.maxRows ?? 200);

  if (events.length === 0) {
    return null;
  }

  return {
    type: DocumentNodeType.Table,
    content: [
      {
        type: DocumentNodeType.TableRow,
        content: [
          cell(DocumentNodeType.TableHeader, data.timeHeading),
          cell(DocumentNodeType.TableHeader, data.eventHeading),
        ],
      },
      ...events.map((event: PostmortemTimelineEvent): DocumentNode => {
        return {
          type: DocumentNodeType.TableRow,
          content: [
            cell(DocumentNodeType.TableCell, data.formatTime(event.at)),
            cell(
              DocumentNodeType.TableCell,
              event.text.replace(/\s+/g, " ").trim(),
            ),
          ],
        };
      }),
    ],
  };
};

/*
 * An image or a link, and what is passed over where nothing closes one: no
 * later one is closed there either, so a line is read once, not once for
 * each bracket in it.
 */
const IMAGE_OR_LINK_PATTERNS: ReadonlyArray<RegExp> = [
  /!\[(?:([^\]]*)\]\([^)]*\)|[^\]]*(?:\](?:\([^)]*)?)?)/g,
  /\[(?:([^\]]*)\]\([^)]*\)|[^\]]*(?:\](?:\([^)]*)?)?)/g,
];

/*
 * A note's first line, as a timeline row reads it: Markdown's marks taken
 * off, cut to a sentence's length.
 */
export const getNoteSummary: (markdown: string | null | undefined) => string = (
  markdown: string | null | undefined,
): string => {
  const firstLine: string =
    String(markdown || "")
      .split("\n")
      .map((line: string): string => {
        return line.trim();
      })
      .find((line: string): boolean => {
        return line !== "";
      }) || "";

  const plain: string = IMAGE_OR_LINK_PATTERNS.reduce(
    (line: string, pattern: RegExp): string => {
      return line.replace(
        pattern,
        (whole: string, words: string | undefined): string => {
          return words ?? whole;
        },
      );
    },
    firstLine,
  )
    .replace(/^#{1,6}\s+/, "")
    .replace(/^[-*+]\s+|^\d+[.)]\s+|^>\s*/, "")
    .replace(/[*_~`]/g, "")
    .trim();

  return plain.length > 160 ? `${plain.slice(0, 159).trimEnd()}…` : plain;
};

export interface PostmortemKeyFacts {
  startedAt?: Date | undefined;
  acknowledgedAt?: Date | undefined;
  resolvedAt?: Date | undefined;
  // When the incident is resolved now: the end of its duration.
  durationEndsAt?: Date | undefined;
  isResolved: boolean;
}

/*
 * When the incident started, was first acknowledged and first resolved, and
 * whether it is resolved now - one reading of its state timeline, the one
 * its overview's stat bar makes.
 */
export const getPostmortemKeyFacts: (data: {
  declaredAt?: Date | undefined;
  timelines: Array<EventStateTimelineDate>;
  acknowledgedStateIds: Array<string>;
  resolvedStateIds: Array<string>;
}) => PostmortemKeyFacts = (data: {
  declaredAt?: Date | undefined;
  timelines: Array<EventStateTimelineDate>;
  acknowledgedStateIds: Array<string>;
  resolvedStateIds: Array<string>;
}): PostmortemKeyFacts => {
  const times: EventResponseTimes = getEventResponseTimes({
    timelines: data.timelines,
    startedAt: data.declaredAt,
    acknowledgedStateIds: data.acknowledgedStateIds,
    resolvedStateIds: data.resolvedStateIds,
  });

  const durationEndsAt: Date | undefined = getEventEndDateForCurrentState(
    data.timelines,
    data.resolvedStateIds,
  );

  return {
    startedAt: times.startedAt,
    acknowledgedAt: times.acknowledgedAt,
    resolvedAt: times.resolvedAt,
    durationEndsAt: durationEndsAt,
    isResolved: Boolean(durationEndsAt),
  };
};
