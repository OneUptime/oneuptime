import { readRefusalValues } from "Common/Types/Exception/RefusalWithValues";
import { OnCallPolicyRunRecordKind } from "Common/Types/OnCallDutyPolicy/OnCallPolicyRunLine";
import { errorInSentence } from "Common/UI/Utils/ErrorInSentence";
import { joinSentences } from "Common/UI/Utils/SentenceSeparator";
import {
  PluralTemplate,
  TemplateValues,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * WHAT THE SERVER WRITES ABOUT A MESSAGE, IN THE READER'S WORDS (#22215).
 *
 * Why an SMS or a call went out or did not is one line the server writes
 * once, in English, for readers of every language: into the message's log,
 * into the notification of the page it was sent for, and beside the steps of
 * a page's run. Here is what those lines look like and what their reader gets
 * for each: whole sentences of the Dashboard's own, with the line's values.
 *
 * A line is read whole or not at all. One that is not here, or that gives a
 * reason that is not, is shown as the server wrote it, never half of it in
 * the reader's words. Only what somebody else said - a provider, in its
 * answer - is quoted in a sentence as it is.
 *
 * Both sides are held to the same lists: message_lines.json of the server's
 * crate ou-notifications and on_call_log_lines.json of ou-domain-incidents.
 * Their tests say when the server writes something else, and
 * RustMessageLines.test.ts and RustOnCallLogLines.test.ts when it is not read
 * here. A line changed there needs its words here, and older rows keep theirs.
 */

export interface ServerLine {
  // As the server writes it, its values as {{placeholders}}.
  line: string;
  // What its reader gets for it, a sentence each.
  says: ReadonlyArray<string>;
}

const PROJECT_BLOCKED: string = translationKey(
  "This project has been blocked. Please contact your administrator.",
);
const POLICY_DELETED: string = translationKey(
  "Execution stopped because the on-call policy was deleted.",
);
const NOT_REACHED: string = translationKey("{{name}} could not be reached.");
const RETURNED_HTTP: string = translationKey(
  "{{name}} returned HTTP {{code}}.",
);
const WHO_CAN_ADD_TWILIO: string = translationKey(
  "The OneUptime server's administrator can add one in Admin Dashboard > Settings > Call and SMS, or a Project Owner, a Project Admin or someone with Create Call and SMS can add this project's own in Project Settings > Notifications > Notification Channels.",
);

// The server writes PROJECT_BLOCKED now.
export const PROJECT_BLOCKED_IN_OLDER_ROWS: string = "Project is blocked.";

// The lines whose reader gets the same sentence.
const SAID_AS_WRITTEN: ReadonlyArray<string> = [
  // On its way.
  translationKey("Sending SMS..."),
  translationKey("Placing call..."),
  translationKey("Sending email to {{address}}."),
  translationKey("Sending SMS to {{phone}}."),
  translationKey("Making a call to {{phone}}."),
  translationKey("Sending WhatsApp message to {{phone}}."),
  // Telegram, Slack, Microsoft Teams and Mattermost.
  translationKey("Sending {{name}} message."),
  translationKey("Sending push notification."),
  translationKey("Sending repeat push notification (#{{number}})."),
  translationKey("Sending webhook notification."),
  // Not sent.
  PROJECT_BLOCKED,
  translationKey("OneUptime could not read its database."),
  translationKey(
    "OneUptime could not read this server's keys for browser push.",
  ),
  // What a provider answered, or the server's own SMS and call gateway.
  translationKey("Accepted by {{name}}."),
  RETURNED_HTTP,
  translationKey("Sent to the SMS and call gateway (HTTP {{code}})."),
  translationKey(
    "The SMS and call gateway placed the call, and will say how it ended.",
  ),
  translationKey(
    "Not delivered: the SMS and call gateway answered HTTP {{code}}.",
  ),
  translationKey(
    "Not delivered: the SMS and call gateway could not be reached.",
  ),
  // Where a page and its run are.
  translationKey("Paging level '{{level}}'."),
  translationKey(
    "The page to this person on level '{{level}}' could not go out.",
  ),
  translationKey("The page to this person could not go out."),
  translationKey(
    "Nobody at a later level could be paged. Waiting before it goes on.",
  ),
  translationKey("Waiting for scheduled notification rules."),
  translationKey("Error occurred while paging the people this page names."),
  translationKey("On-call policy was deleted. Execution did not start."),
];

export const SERVER_LINES: ReadonlyArray<ServerLine> = [
  ...SAID_AS_WRITTEN.map((line: string): ServerLine => {
    return { line: line, says: [line] };
  }),
  {
    line: "{{channel}} not sent: This project has been blocked. Please contact your administrator.",
    says: [PROJECT_BLOCKED],
  },
  { line: PROJECT_BLOCKED_IN_OLDER_ROWS, says: [PROJECT_BLOCKED] },
  // "On-call duty" is On-Call's older name: rows keep it, nobody reads it.
  {
    line: "Execution stopped because the on-call duty policy was deleted.",
    says: [POLICY_DELETED],
  },
  {
    line: "Stopped because the on-call duty policy was deleted.",
    says: [POLICY_DELETED],
  },
  {
    line: `No Twilio account is set up to send SMS. ${WHO_CAN_ADD_TWILIO}`,
    says: [
      translationKey("No Twilio account is set up to send SMS."),
      WHO_CAN_ADD_TWILIO,
    ],
  },
  {
    line: `No Twilio account is set up to make phone calls. ${WHO_CAN_ADD_TWILIO}`,
    says: [
      translationKey("No Twilio account is set up to make phone calls."),
      WHO_CAN_ADD_TWILIO,
    ],
  },
  {
    line: "Webhook endpoint could not be reached: {{why}}.",
    says: [translationKey("The webhook's address could not be reached.")],
  },
  { line: "{{name}} could not be reached: {{why}}.", says: [NOT_REACHED] },
  { line: "{{name}}: request failed ({{why}}).", says: [NOT_REACHED] },
  { line: "{{name}} returned HTTP {{code}}: {{words}}", says: [RETURNED_HTTP] },
  {
    line: "Not sent yet. OneUptime tries again until the page is answered. Last try: {{last}}",
    says: [
      translationKey(
        "Not sent yet. OneUptime tries again until the page is answered.",
      ),
    ],
  },
  {
    line: "It is not known whether this arrived. OneUptime sends it again until the page is answered. Last try: {{last}}",
    says: [
      translationKey(
        "It is not known whether this arrived. OneUptime sends it again until the page is answered.",
      ),
    ],
  },
  {
    line: "Not sent, and not tried again because {{because}}. Last try: {{last}}",
    says: [translationKey("This was not sent.")],
  },
  {
    line: "It is not known whether this arrived. It is not sent again because {{because}}. Last try: {{last}}",
    says: [translationKey("It is not known whether this arrived.")],
  },
  {
    line: "OneUptime stopped while this was on its way, so it may not have arrived. It is not sent again because {{because}}.",
    says: [
      translationKey(
        "OneUptime stopped while this was on its way, so it may not have arrived.",
      ),
    ],
  },
];

// Why whoever was asked gave no answer: {{why}}.
export const NO_ANSWER_REASONS: ReadonlyMap<string, string> = new Map([
  [
    "its host name was not found",
    translationKey("Its host name was not found."),
  ],
  [
    "its host name could not be looked up",
    translationKey("Its host name could not be looked up."),
  ],
  ["the connection was refused", translationKey("The connection was refused.")],
  ["it did not answer in time", translationKey("It did not answer in time.")],
  ["the connection broke off", translationKey("The connection broke off.")],
  [
    "the outbound proxy could not be reached",
    translationKey("The outbound proxy could not be reached."),
  ],
  [
    "the outbound proxy answered 407 and did not accept the user name and password it was given",
    translationKey(
      "The outbound proxy did not accept the user name and password it was given.",
    ),
  ],
  // That it could not be reached says it all.
  ["it could not be connected to", ""],
]);

const PAGE_ACKNOWLEDGED: string = translationKey(
  "Execution completed because this page was acknowledged.",
);

// Why a notification is not sent again: {{because}}.
export const NOT_SENT_AGAIN_REASONS: ReadonlyMap<string, string> = new Map([
  [
    "this way to reach the person is no longer set up",
    translationKey(
      "It is not sent again because this way to reach the person is no longer set up.",
    ),
  ],
  [
    "the page was deleted",
    translationKey("It is not sent again because the page was deleted."),
  ],
  [
    "OneUptime tried for a day",
    translationKey("It is not sent again because OneUptime tried for a day."),
  ],
  // The page is over. Its own line says so in these words (OnCallLogLineWords).
  ["the page was answered", PAGE_ACKNOWLEDGED],
  ["this page is acknowledged", PAGE_ACKNOWLEDGED],
  [
    "this page again is acknowledged",
    translationKey(
      "Execution completed because this page again was acknowledged.",
    ),
  ],
  [
    "the page names no incident, alert or episode",
    translationKey(
      "Execution completed because this page names no incident, alert or episode.",
    ),
  ],
  [
    "the person is no longer a member of the project",
    translationKey(
      "Stopped because this person is no longer a member of the project. Their remaining notification rules were not run.",
    ),
  ],
  ...Object.values(OnCallPolicyRunRecordKind).flatMap(
    (kind: OnCallPolicyRunRecordKind): Array<[string, string]> => {
      return ["acknowledged", "resolved", "deleted"].map(
        (became: string): [string, string] => {
          return [
            `the ${kind} is ${became}`,
            `Execution completed because the ${kind} was ${became}.`,
          ];
        },
      );
    },
  ),
]);

// What follows a line about a message that may have arrived.
const MAY_HAVE_BEEN_SENT: string = translationKey(
  "The message may have been sent all the same.",
);

const TRIED: PluralTemplate = {
  one: "OneUptime tried {{count}} time.",
  other: "OneUptime tried {{count}} times.",
};

// How a line says so of its last try, before its full stop.
const TRIED_IN_A_LINE: RegExp = / \(tried (\d+) times\)/;

const NAME: RegExp = /^(?!the )[^.:()]+$/i;
const HTTP_CODE: RegExp = /^\d{3}$/;
const NUMBER: RegExp = /^\d+$/;

/*
 * What a value of a line of the server's can be. Another one is somebody
 * else's sentence: "Sorry. The number" and "the push service" are no names.
 * A reason has to be one of those above.
 */
const VALUES: Readonly<Record<string, (value: string) => boolean>> = {
  name: (value: string): boolean => {
    return NAME.test(value);
  },
  code: (value: string): boolean => {
    return HTTP_CODE.test(value);
  },
  number: (value: string): boolean => {
    return NUMBER.test(value);
  },
  why: (value: string): boolean => {
    return NO_ANSWER_REASONS.has(value);
  },
  because: (value: string): boolean => {
    return NOT_SENT_AGAIN_REASONS.has(value);
  },
};

type Values = Partial<Record<string, string>>;

// The values of `text` when it is `line`, else null.
function readValues(line: string, text: string): Values | null {
  if (line === text) {
    return {};
  }

  const values: Values | null = readRefusalValues(
    { template: line, terms: [] },
    text,
  ) as Values | null;

  return values &&
    Object.entries(values).every(
      ([name, value]: [string, string | undefined]): boolean => {
        return VALUES[name]?.(value || "") ?? true;
      },
    )
    ? values
    : null;
}

// A line in the reader's words.
interface LineWords {
  // The Dashboard's own sentences.
  sentences: Array<string>;
  // What it quotes, after them: a provider, or what its last try came to.
  quoted: string;
}

function readLine(translator: Translator, text: string): LineWords | null {
  for (const { line, says } of SERVER_LINES) {
    const values: Values | null = readValues(line, text);

    if (values) {
      return {
        sentences: [
          ...says,
          NO_ANSWER_REASONS.get(values["why"] || "") || "",
          NOT_SENT_AGAIN_REASONS.get(values["because"] || "") || "",
        ].map((sentence: string): string => {
          return translator.translateTemplate(
            sentence,
            values as TemplateValues,
            {
              setsValuesApart: true,
            },
          );
        }),
        quoted: getQuotedWords(translator, values),
      };
    }
  }

  return null;
}

function getQuotedWords(translator: Translator, values: Values): string {
  const { words, last } = values;

  if (words) {
    return translator.translateTemplate(
      translationKey("Provider error: {{error}}"),
      { error: errorInSentence(words) },
      { setsValuesApart: true },
    );
  }

  return last
    ? translator.translateTemplate(
        translationKey("The last try failed with: {{error}}"),
        {
          error: errorInSentence(getMessageLineWords(translator, last) ?? last),
        },
        { setsValuesApart: true },
      )
    : "";
}

/*
 * A line the server wrote about a message, or beside a step of a page's run,
 * in the reader's words. Null for any other, which is to be shown as written.
 */
export function getMessageLineWords(
  translator: Translator,
  statusMessage: string | null | undefined,
): string | null {
  const text: string = (statusMessage || "").trim();
  const whole: LineWords | null = readLine(translator, text);

  if (whole) {
    return joinSentences([...whole.sentences, whole.quoted]);
  }

  // It may say how often it was tried, and that it may be there all the same.
  const tries: string | undefined = TRIED_IN_A_LINE.exec(text)?.[1];
  const once: string = text.replace(TRIED_IN_A_LINE, "");
  const mayBeThere: boolean = once.endsWith(MAY_HAVE_BEEN_SENT);
  const words: LineWords | null = readLine(
    translator,
    mayBeThere ? once.slice(0, -MAY_HAVE_BEEN_SENT.length).trim() : once,
  );

  return (
    words &&
    joinSentences([
      ...words.sentences,
      mayBeThere ? translator.translateTemplate(MAY_HAVE_BEEN_SENT) : "",
      tries ? translator.translatePlural(TRIED, Number(tries)) : "",
      words.quoted,
    ])
  );
}
