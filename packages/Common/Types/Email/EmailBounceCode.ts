/*
 * WHETHER A BOUNCE WAS THE ADDRESS'S (#13086).
 *
 * A hard bounce the server's own mail service reports (EmailEvents,
 * #12950) says what the recipient's mail server answered: a reply code
 * (RFC 5321, "550") and, mostly, an enhanced status code (RFC 3463,
 * "5.1.1"). On-call readiness counts an email address as no longer getting
 * its person's pages only on bounces that are the address's - its mailbox
 * does not exist, is disabled or full, its domain takes no email - never on
 * one that is the sender's or the message's: a refusal as spam, a sender
 * not authenticated (SPF, DKIM, DMARC), a message too large. Only on what
 * is certain, as an SMS's Twilio code is read (TwilioSendFailure), and with
 * the codes a failed send's are read as one recipient's (EmailSendFailure):
 *
 *   - an answer with an enhanced code that says something is judged by it
 *     alone: 5.1.1 (no such mailbox), 5.1.2 (no such domain), 5.1.3 (an
 *     address that is not valid), 5.1.6 (a mailbox that moved), 5.1.10 (a
 *     domain that takes no email), 5.2.1 (a mailbox disabled), 5.2.2 (a
 *     mailbox full) and 5.4.1 (Microsoft 365's "Recipient address
 *     rejected: Access denied", for an address it does not know). Every
 *     other - 5.7.1 among them - is not the address's;
 *   - an answer with none, or with one that says only that it failed
 *     (5.0.0), by its reply code: 550 (mailbox unavailable), 551 (not a
 *     mailbox of that server) and 553 (a mailbox name not allowed);
 *   - an answer with no code at all is nobody's: some mail services report
 *     a bounce without one.
 *
 * React-free and server-safe.
 */

// "5.1.1": an enhanced status code (RFC 3463), not part of a longer number or a word.
const ENHANCED_CODE: RegExp =
  /(?:^|[^\w.])([245]\.\d{1,3}\.\d{1,3})(?!\w|\.\d)/g;

// "550", "550-": a reply code (RFC 5321), not the digits of an address or a host.
const REPLY_CODE: RegExp = /(?:^|[^\w.])([245]\d{2})(?!\w|\.\d|@)/g;

// The enhanced codes of a bounce that is the address's, with what each means.
const ADDRESS_ENHANCED_CODES: Readonly<Record<string, string>> = {
  "5.1.1": "The mailbox does not exist",
  "5.1.2": "The address's domain does not exist or cannot take email",
  "5.1.3": "The address is not valid",
  "5.1.6": "The mailbox has moved, with no forwarding address",
  "5.1.10": "The address's domain takes no email",
  "5.2.1": "The mailbox is disabled",
  "5.2.2": "The mailbox is full",
  "5.4.1": "The recipient's mail server does not take email for the address",
};

// The reply codes of one, when its answer has no enhanced code that says something.
const ADDRESS_REPLY_CODES: Readonly<Record<string, string>> = {
  "550": "The mailbox is unavailable",
  "551": "The mailbox is not on that mail server",
  "553": "The mailbox name is not allowed",
};

/*
 * Every code of a kind in these texts, in order. Each kind's pattern is
 * written here, never handed in (PatternsAProjectWritesGuard).
 */
function findCodes(
  texts: Array<string>,
  kind: "enhanced" | "reply",
): Array<string> {
  const codes: Array<string> = [];

  for (const text of texts) {
    const matches: IterableIterator<RegExpMatchArray> =
      kind === "enhanced"
        ? text.matchAll(ENHANCED_CODE)
        : text.matchAll(REPLY_CODE);

    for (const match of matches) {
      if (match[1]) {
        codes.push(match[1]);
      }
    }
  }

  return codes;
}

/*
 * The code of a bounce that is the address's - "550 5.1.1", "5.2.2", "550" -
 * from the mail service's code for it and what the recipient's mail server
 * answered; null for any other bounce.
 */
export function getEmailBounceAddressCode(data: {
  code?: string | null | undefined;
  answer?: string | null | undefined;
}): string | null {
  const texts: Array<string> = [data.code || "", data.answer || ""];

  const enhanced: string | undefined = findCodes(texts, "enhanced").find(
    (code: string): boolean => {
      return !code.endsWith(".0.0");
    },
  );
  const reply: string | undefined = findCodes(texts, "reply")[0];

  if (enhanced) {
    if (!ADDRESS_ENHANCED_CODES[enhanced]) {
      return null;
    }

    return reply && reply.startsWith("5") ? `${reply} ${enhanced}` : enhanced;
  }

  return reply && ADDRESS_REPLY_CODES[reply] ? reply : null;
}

/*
 * What such a code means, by its enhanced code where it has one: "The
 * mailbox does not exist" for "550 5.1.1". Null for any other code.
 */
export function getEmailBounceAddressCodeMeaning(code: string): string | null {
  const parts: Array<string> = code.trim().split(/\s+/);
  const last: string = parts[parts.length - 1] || "";

  return ADDRESS_ENHANCED_CODES[last] || ADDRESS_REPLY_CODES[last] || null;
}
