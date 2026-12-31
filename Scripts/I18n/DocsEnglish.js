"use strict";

/*
 * Finds the sentences of a translated docs page that still stand in English.
 *
 * A sentence added to an English page and copied into its translations as it
 * was stayed English there: in December 2026 a reader met 233 of them on 43
 * pages, in the middle of a page in their own language (#22153). How much of
 * a page is English, which ValidateLocales.js reads as well, tells a page
 * nobody translated, never a single sentence.
 *
 * Each sentence is compared with those of its English line. What names a
 * thing is left out, since it may stay as it is: code, an address, a name in
 * bold, what a product says, between quotation marks or in italics, and the
 * title of a page elsewhere. A sentence that is English word for word around
 * them is found, also when a name in it is translated.
 *
 * So are a table's headings, a diagram's labels and the caption of a diagram
 * or a code sample. These are short: a heading of one word ("Shell") cannot be
 * told from a name, and is not found.
 *
 * A line of names with a word or two between them, "- Form **On Submit**
 * webhooks" or "`ApiId` (without `ApiName`)", is as short. It is found when the
 * whole line is still the English one (#22195): around names that nobody
 * translated, the words were not translated either.
 */

const {
  pairedLines,
} = require("../../packages/App/Tests/FeatureSet/Docs/DocsLinePairing.ts");

// How the workflow templates for another product are called: "Create a Jira issue when an incident is declared".
const WORKFLOW_TEMPLATES = {
  sentences:
    /^(?:Acknowledge|Add|Close|Comment|Copy|Create|Declare|Move|Resolve) .*(?:Jira|Dynamics 365|Zabbix) /,
  why: "names of workflow templates, which the Dashboard shows in English",
};
const ON_CALL_MESSAGE = {
  sentences: /is now on call for Payments/,
  why: "the message a channel gets, which the server writes in English",
};

/*
 * The sentences that stay English in the translations, and why. An entry no
 * translation needs any more fails the check, so the list holds what is so
 * today.
 */
const STAYS_ENGLISH = [
  {
    page: "configuration/label-and-owner-rules.md",
    sentences: /^Choose at least one /,
    why: "what the API answers, in English",
  },
  {
    page: "forms/on-submit.md",
    sentences: /^(?:Submitted through the form|Which office are you in)/,
    why: "the private note a form writes, in English, with a form's own question",
  },
  {
    page: "incidents/states-and-severities.md",
    sentences:
      /^(?:Examples include|Issues with low impact|Most customers|We might have some workarounds)/,
    why: "the descriptions a new project's severities have, in English",
  },
  { page: "integrations/jira.md", ...WORKFLOW_TEMPLATES },
  { page: "integrations/microsoft-dynamics-365.md", ...WORKFLOW_TEMPLATES },
  { page: "integrations/zabbix.md", ...WORKFLOW_TEMPLATES },
  {
    page: "monitor/network-vendor-guides.md",
    sentences: /^No light, No module, Disabled$/,
    why: "why a switch's port is down, which the probe says in English",
  },
  {
    page: "on-call/calendar-feeds.md",
    sentences: /^Outlook on the web$/,
    why: "how Microsoft calls it in Japanese too",
  },
  {
    page: "self-hosted/microsoft-teams-integration.md",
    sentences: /Accounts in this organizational directory only/,
    why: "what the reader picks in Microsoft's Azure portal",
  },
  {
    page: "self-hosted/private-network-access.md",
    sentences: /^Webhook URL resolves to a private/,
    why: "what the server answers, in English",
  },
  {
    page: "self-hosted/settings-reference.md",
    sentences:
      /^(?:its page in the Admin Dashboard|more than a restart|set in the shell)/,
    why: "what the tables further down say in each row, which npm run generate-settings writes in English",
  },
  {
    page: "slo/error-budget-policy.md",
    sentences:
      /^(?:Half of the error budget|Review risky changes|Only reliability improvements|The error budget is spent|only fixes for this SLO)/,
    why: "the texts of the recommended policy, which an SLO gets in English",
  },
  {
    page: "status-pages/public-api.md",
    sentences: /^404: Status Page not found$/,
    why: "what the server answers, in English",
  },
  {
    page: "telemetry/host-otel-collector.md",
    sentences: /^The system cannot find the file specified$/,
    why: "what Windows answers",
  },
  { page: "workspace-connections/microsoft-teams.md", ...ON_CALL_MESSAGE },
  { page: "workspace-connections/slack.md", ...ON_CALL_MESSAGE },
];

// Stands for what names a thing, in the English line and in the translated one.
const NAMED = "…";
const CODE = /(`+)(.+?)\1/g;
const LINK_ELSEWHERE = /!?\[[^\]]*\]\(https?:[^)]*\)/g;
const LINK = /!?\[([^\]]*)\]\([^)]*\)/g;
const ADDRESS = /https?:\/\/[^\s)]+/g;
const PLACEHOLDER = /\{\{[^{}]*\}\}/g;
const TAG = /<[^<>]*>/g;
const BOLD = /\*\*(.+?)\*\*/g;
const ITALICS =
  /(?<![\p{L}\p{N}_*])([_*])(?![\s_*])(.+?)(?<![\s_*])\1(?![\p{L}\p{N}_*])/gu;
const QUOTED =
  /"[^"]*"|“[^“”]*”|„[^„“”]*[“”]|”[^”]*”|«[^«»]*»|»[^«»]*«|「[^「」]*」|『[^『』]*』|‘[^‘’]*’/g;
// A field with what to put in it: "**Bot handle:** oneuptime-bot".
const FIELD = /(\*\*[^*]+[:：]\s*\*\*)\s*/g;
// The lead of a paragraph in bold is a sentence of its own: "**Bytes are counted as stored.** A budget …".
const ENDS_A_SENTENCE = /[.!?。！？।؟]$/;

// The marks a line starts with, before its words.
const LINE_START =
  /^\s*(?:>\s*)*(?:\[!\w+\]\s*)?(?:#{1,6}\s+|[-*+]\s+|\d+\.\s+|:::\w*\s*|@tab\s+)?/;
const BETWEEN_SENTENCES =
  /(?<=[.!?:;])[)\]]*\s+|(?<=[。！？：；।؟؛])|\s+[—–]\s+|\s*\|\s*/;
const AROUND_A_SENTENCE = /^[\s.,:;!?()[\]*_-]+|[\s.,:;!?()[\]*_-]+$/g;
const SPACES = /\s+/g;

const FENCE = /^\s*(?:```|~~~)\s*(\w*)/;
// The row under a table's headings: "| --- | :---: |".
const UNDER_HEADINGS = /^\s*\|?\s*:?-{3,}:?\s*(?:\|\s*:?-{3,}:?\s*)*\|?\s*$/;
const CAPTION = /\btitle="([^"]*)"/;
// In a diagram: the words of a box or an arrow, how a state or a side is called, and what one side says to another.
const LABEL = /"([^"]*)"|\|([^|"]*)\||\sas\s+(.+)$|:\s+(.+)$/g;
// Outside code spans, a file, a path or a setting is known by its signs: "fluentd.conf on this host", "notification.time_to_send".
const NAME_IN_CODE = /\S*(?:[_/$=@~\\{}]|\w[.:]\w|[a-z][A-Z]|(?<!\S)\.\w)\S*/g;

const WORD = /[A-Za-z][A-Za-z'’-]*/g;
const LOWERCASE = /^[a-z]/;
// The words that hold an English sentence together. A name has few of them, and its other words in capitals: "Waiting for Details".
const COMMON_WORDS = new Set(
  "a an and are as at be been but by can cannot do does each every for from has have how if in into is it its no not of on one only or so than that the their them then these they this those to was were what when where which who whose will with you your".split(
    " ",
  ),
);

// The words that join names in English and in no language of the docs: "is" does so in Dutch as well, "for" in Danish.
const JOINING_WORDS = new Set("and from or the when with without".split(" "));

// A line's sentences, with "…" for each name in them.
function sentencesOf(line) {
  return line
    .replace(LINE_START, "")
    .replace(FIELD, "$1: ")
    .replace(CODE, NAMED)
    .replace(LINK_ELSEWHERE, NAMED)
    .replace(LINK, "$1")
    .replace(ADDRESS, NAMED)
    .replace(PLACEHOLDER, NAMED)
    .replace(TAG, " ")
    .replace(BOLD, (_bold, inner) => {
      return ENDS_A_SENTENCE.test(inner) ? inner : NAMED;
    })
    .replace(QUOTED, NAMED)
    .replace(ITALICS, NAMED)
    .split(BETWEEN_SENTENCES)
    .map((sentence) => {
      return sentence.replace(AROUND_A_SENTENCE, "").replace(SPACES, " ");
    });
}

// What the labels on a diagram's line say, each on one line.
function labelsOf(line) {
  return [...line.matchAll(LABEL)].map(([, quoted, onArrow, name, said]) => {
    return (quoted ?? onArrow ?? name ?? said)
      .replace(TAG, " ")
      .replace(NAME_IN_CODE, NAMED)
      .replace(SPACES, " ")
      .trim();
  });
}

function captionsOf(line) {
  const caption = CAPTION.exec(line);
  return caption ? [caption[1].replace(NAME_IN_CODE, NAMED)] : [];
}

// How many words a text has, and how many of them are common ones or, in lower case, others.
function wordsIn(text) {
  const words = text.match(WORD) || [];
  const isCommon = (word) => {
    return COMMON_WORDS.has(word[0].toLowerCase() + word.slice(1));
  };
  return {
    all: words.length,
    lowercase: words.filter((word) => {
      return LOWERCASE.test(word);
    }).length,
    common: words.filter(isCommon).length,
    ordinary: words.filter((word) => {
      return LOWERCASE.test(word) && !isCommon(word);
    }).length,
    joining: words.filter((word) => {
      return JOINING_WORDS.has(word);
    }).length,
    // A program's name may be in lower case, "prometheus-nats-exporter".
    plain: words.filter((word) => {
      return LOWERCASE.test(word) && !isCommon(word) && !word.includes("-");
    }).length,
  };
}

/*
 * What can be left in English, and how it is told from names and from words
 * that two languages share: "Monitor online" is German as well, "Request
 * Body" is a field.
 */
const PROSE = {
  textsOf: sentencesOf,
  isEnglish: ({ all, common, ordinary }) => {
    return all >= 4 && common >= 2 && ordinary >= 1;
  },
};
// In a line that is the English one as a whole, the few words around a name too.
const UNCHANGED = {
  textsOf: sentencesOf,
  isEnglish: (words, text) => {
    return (
      PROSE.isEnglish(words) ||
      (text.includes(NAMED) &&
        (words.joining >= 1 || (words.all >= 2 && words.plain >= 1)))
    );
  },
};
const LABELS = {
  textsOf: labelsOf,
  isEnglish: ({ common, ordinary }) => {
    return common >= 1 && ordinary >= 1;
  },
};
// A table's headings are as short as labels: "Line to add".
const HEADINGS = {
  ...LABELS,
  textsOf: (line) => {
    return sentencesOf(line.replace(NAME_IN_CODE, NAMED));
  },
};
const CAPTIONS = {
  textsOf: captionsOf,
  isEnglish: ({ lowercase }) => {
    return lowercase >= 1;
  },
};

/*
 * What an English line says, each text with its longest word: a translation
 * without that word has not got the text, which spares taking most lines
 * apart. A line is kept for its other translations.
 */
const englishLines = new Map(
  [PROSE, UNCHANGED, LABELS, HEADINGS, CAPTIONS].map((kind) => {
    return [kind, new Map()];
  }),
);
function englishTextsOf(kind, line) {
  const known = englishLines.get(kind);
  if (!known.has(line)) {
    const texts = kind
      .textsOf(line)
      .filter((text) => {
        return kind.isEnglish(wordsIn(text), text);
      })
      .map((text) => {
        const longestWord = text.match(WORD).reduce((longest, word) => {
          return word.length > longest.length ? word : longest;
        });
        return { text, longestWord };
      });
    known.set(line, texts);
  }
  return known.get(line);
}

function textsInBoth(kind, english, translated) {
  const said = englishTextsOf(kind, english).filter(({ longestWord }) => {
    return translated.includes(longestWord);
  });
  if (said.length === 0) {
    return [];
  }
  const translatedTexts = new Set(kind.textsOf(translated));
  return said
    .map(({ text }) => {
      return text;
    })
    .filter((text) => {
      return translatedTexts.has(text);
    });
}

function isUnchanged({ english, text }) {
  return (
    english.trim().replace(SPACES, " ") === text.trim().replace(SPACES, " ")
  );
}

/*
 * The sentences of a translated page that its English page has word for word,
 * each with its line. `generatedFrom` is the line below which a generator
 * writes the page, in English in every language, or 0.
 */
function sentencesLeftInEnglish(english, translated, generatedFrom = 0) {
  const left = [];
  // The language of the code sample the line is in, "mermaid" for a diagram.
  let sample;
  const pairs = pairedLines(english.split("\n"), translated.split("\n"));
  for (const [index, pair] of pairs.entries()) {
    const line = pair.line + 1;
    if (generatedFrom > 0 && line >= generatedFrom) {
      break;
    }
    let kind = PROSE;
    const fence = pair.code && FENCE.exec(pair.text);
    if (fence) {
      kind = CAPTIONS;
      sample = sample === undefined ? fence[1] : undefined;
    } else if (pair.code) {
      kind = LABELS;
      if (sample !== "mermaid") {
        continue;
      }
    } else if (UNDER_HEADINGS.test(pairs[index + 1]?.text ?? "")) {
      kind = HEADINGS;
    } else if (isUnchanged(pair)) {
      kind = UNCHANGED;
    }
    for (const sentence of textsInBoth(kind, pair.english, pair.text)) {
      left.push({ line, sentence });
    }
  }
  return left;
}

module.exports = {
  STAYS_ENGLISH,
  sentencesLeftInEnglish,
};
