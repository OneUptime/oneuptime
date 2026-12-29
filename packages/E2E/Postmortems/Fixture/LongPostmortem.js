/*
 * A postmortem as long as the ones a large team signs off on (#16271): some
 * 22 pages, and as many threads on its words as asked for - not spread
 * evenly, as people's are not. Some paragraphs carry four, one after the
 * other, some whole sections none, and a few threads run to replies and long
 * comments. The same words and the same threads every time, so a test can
 * name one: thread 1 is on the first words anybody commented on, thread 2 on
 * the next.
 */

// Each section, and how its paragraphs' threads are spread: how many each carries.
const SECTIONS = [
  ["Summary", [2, 1, 0]],
  ["Impact on customers", [1, 0, 4, 1, 0, 2, 1, 1]],
  ["Detection", [0, 1, 1, 0, 2, 0, 1, 1, 3]],
  ["How the team responded", [1, 1, 0, 2, 0, 0, 1, 4, 1]],
  ["Background: how writes reach the primary", [0, 0, 0, 0, 0, 0, 0, 0]],
  ["Root cause", [3, 1, 2, 0, 1, 4, 1, 1, 2]],
  ["Contributing factors", [1, 2, 0, 1, 1, 0, 3, 1]],
  ["What the graphs showed", [0, 1, 0, 2, 1, 1, 0, 1, 2]],
  ["Recovery", [1, 4, 0, 1, 1, 2, 0, 1, 1]],
  ["Data checks after recovery", [0, 0, 1, 0, 0, 0, 0, 0]],
  ["Communication", [2, 1, 1, 0, 3, 1, 0, 1]],
  ["What went well", [1, 1, 2, 1, 0, 1, 4]],
  ["What went wrong", [2, 1, 3, 1, 1, 0, 2, 1]],
  ["Where we got lucky", [1, 0, 1, 2]],
  ["Follow-up work", [1, 1, 4, 1, 2, 1, 0, 3]],
];

const SERVICES = [
  "the checkout API",
  "the payments worker",
  "the primary Postgres node",
  "the read replica in Frankfurt",
  "the WAL archiver",
  "the order search index",
  "the connection pooler",
  "the billing export",
  "the status page",
  "the nightly backup job",
];

const EVENTS = [
  "stopped accepting writes",
  "queued requests it could not finish",
  "fell behind by several gigabytes",
  "restarted without its last checkpoint",
  "retried every request three times",
  "reported itself healthy",
  "ran with the credentials of the old bucket",
  "filled its own disk with log lines",
  "timed out after thirty seconds",
];

const REASONS = [
  "because the alert it depends on was still on the old channel",
  "while the on-call engineer was looking at a different graph",
  "after the retention job had been switched off for the migration",
  "since nobody had tested what happens when the archive is unreachable",
  "as the runbook named a host that no longer exists",
  "although the dashboard for the cluster showed plenty of room",
  "because two teams each believed the other owned it",
];

const DETAILS = [
  "The change that led to it went through review like any other, and nothing in it looked unusual at the time.",
  "Customers who retried a few minutes later were served, which is why the first tickets described it as slowness rather than an outage.",
  "We confirmed it against the logs of all three availability zones, and the timestamps agree to within a second.",
  "The numbers in this section leave out internal traffic and the synthetic checks, which would otherwise make it look smaller than it was.",
  "It had happened once before, in March, and was closed as a one-off without anybody writing down what brought it back.",
  "From the outside the two failures look the same, and that cost the team most of the first ten minutes.",
];

const NOTES = [
  "Do we know why?",
  "Can we link the graph here?",
  "This does not match what I saw in the logs. The first error I can find is four minutes earlier, on the replica.",
  "Who owns this now?",
  "I would say this more plainly for the customer-facing version: they do not know what a checkpoint is.",
  "Is this still true after last week's change?",
  "Suggest moving this up, it is the most important sentence on the page.",
  "We should add the exact number of affected orders. Finance asked for it twice, and the figure in the ticket is not the one we reported to them in the end.",
  "+1, this one surprised me too.",
  "Can someone from the database team confirm?",
  "Please add the time in UTC.",
];

const REPLIES = [
  "Yes, I will add it today.",
  "Confirmed, it was the retention job.",
  "Good point. I changed the wording, have another look?",
  "I am not sure, let me ask the platform team.",
];

const pick = (list, index) => {
  return list[index % list.length];
};

const capitalized = (text) => {
  return text.charAt(0).toUpperCase() + text.slice(1);
};

/*
 * The words the thread numbered `number` is on: told apart by the time they
 * name, so each is found once in the postmortem.
 */
const wordsOf = (number) => {
  const minutes = 9 * 60 + 12 + number;
  const time = `${String(Math.floor(minutes / 60)).padStart(2, "0")}:${String(minutes % 60).padStart(2, "0")}`;

  return `${pick(SERVICES, number * 3)} ${pick(EVENTS, number * 7)} at ${time}`;
};

/*
 * The postmortem as Markdown, and its threads in the order their words come:
 * each with its `words`, its `note` and its `replies`. Asked for fewer than
 * its paragraphs hold, it leaves some out all along it, not at its end; asked
 * for more, the last ones have no words, and are on the whole of it.
 */
export function writeLongPostmortem(count) {
  // Two rounds of each section's paragraphs: the length of the real ones.
  const sections = SECTIONS.map(([title, spread]) => {
    return [title, [...spread, ...spread]];
  });
  const room = sections.reduce((sum, [, spread]) => {
    return (
      sum +
      spread.reduce((ofSection, threadsHere) => {
        return ofSection + threadsHere;
      }, 0)
    );
  }, 0);
  const onWords = Math.min(count, room);
  const blocks = [];
  const threads = [];
  let paragraph = 0;
  let place = 0;

  for (const [title, spread] of sections) {
    blocks.push(`## ${title}`);

    for (const threadsHere of spread) {
      paragraph++;
      const sentences = [];

      if (paragraph === 1) {
        // Where Bob Jones writes, when he is there too (collaborator=bob).
        sentences.push(
          "The primary Postgres node ran out of disk space at 09:12 UTC, and the checkout API returned errors to about 4% of customers.",
        );
      }

      sentences.push(pick(DETAILS, paragraph));

      for (let index = 0; index < threadsHere; index++) {
        place++;

        // This place left without a thread, so the others reach the end.
        if (
          Math.floor((place * onWords) / room) ===
          Math.floor(((place - 1) * onWords) / room)
        ) {
          continue;
        }

        const number = threads.length + 1;
        const words = wordsOf(number);

        sentences.push(
          `In the end ${words}, ${pick(REASONS, number + paragraph)}.`,
        );
        threads.push({
          words: words,
          note: pick(NOTES, number * 5),
          replies:
            number % 4 === 0
              ? REPLIES.slice(0, 1 + (Math.floor(number / 4) % 3))
              : [],
        });
      }

      if (threadsHere === 0) {
        sentences.push(
          `${capitalized(pick(SERVICES, paragraph * 7))} was not part of it, ${pick(REASONS, paragraph * 5)}.`,
        );
      }

      blocks.push(sentences.join(" "));
    }
  }

  while (threads.length < count) {
    threads.push({
      words: null,
      note: pick(NOTES, threads.length),
      replies: [],
    });
  }

  return { markdown: blocks.join("\n\n"), threads: threads };
}
