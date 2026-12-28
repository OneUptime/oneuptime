import Email from "../Types/Email";
import ObjectID from "../Types/ObjectID";
import { JSONObject } from "../Types/JSON";

/*
 * Parsing, validation and deduplication for batch user invitations (#12003).
 *
 * Accepts a single email address or multiple addresses separated by commas,
 * semicolons, newlines or whitespace. Pure and React-free so both the email
 * input field and the Users invite handler share identical logic.
 */

export interface ParsedInviteEmails {
  emails: Array<string>;
  invalidEmails: Array<string>;
  duplicateCount: number;
}

const INVITE_EMAIL_SEPARATOR: RegExp = /[\s,;]+/;

export function parseInviteEmails(raw: string): ParsedInviteEmails {
  const tokens: Array<string> = raw
    .split(INVITE_EMAIL_SEPARATOR)
    .map((token: string): string => {
      return token.trim();
    })
    .filter((token: string): boolean => {
      return token.length > 0;
    });

  const seen: Set<string> = new Set<string>();
  const emails: Array<string> = [];
  const invalidEmails: Array<string> = [];
  let duplicateCount: number = 0;

  for (const token of tokens) {
    if (!Email.isValid(token)) {
      invalidEmails.push(token);
      continue;
    }

    const normalized: string = token.toLowerCase();

    if (seen.has(normalized)) {
      duplicateCount += 1;
      continue;
    }

    seen.add(normalized);
    emails.push(normalized);
  }

  return {
    emails: emails,
    invalidEmails: invalidEmails,
    duplicateCount: duplicateCount,
  };
}

const MULTI_INVITE_TOKEN_SEPARATOR: RegExp = /[\n\r,;]/;

export function hasMultipleInviteTokens(raw: string): boolean {
  return MULTI_INVITE_TOKEN_SEPARATOR.test(raw);
}

export function normalizePastedInviteEmails(pastedText: string): string {
  return pastedText
    .split(INVITE_EMAIL_SEPARATOR)
    .map((token: string): string => {
      return token.trim();
    })
    .filter((token: string): boolean => {
      return token.length > 0;
    })
    .join(", ");
}

/*
 * Reads one or more team IDs from a single-select or multi-select form field
 * (string, ObjectID, DropdownOption / Team object, or array thereof).
 */
export function extractInviteTeamIds(value: unknown): Array<string> {
  if (!value) {
    return [];
  }

  if (Array.isArray(value)) {
    const ids: Array<string> = [];
    const seen: Set<string> = new Set<string>();

    for (const item of value) {
      for (const id of extractInviteTeamIds(item)) {
        const lower: string = id.toLowerCase();
        if (!seen.has(lower)) {
          seen.add(lower);
          ids.push(id);
        }
      }
    }

    return ids;
  }

  if (value instanceof ObjectID) {
    return [value.toString()];
  }

  if (typeof value === "string") {
    return ObjectID.isValidUUID(value) ? [value] : [];
  }

  if (typeof value === "object") {
    const record: JSONObject = value as JSONObject;
    return extractInviteTeamIds(record["_id"])[0]
      ? extractInviteTeamIds(record["_id"])
      : extractInviteTeamIds(record["value"])[0]
        ? extractInviteTeamIds(record["value"])
        : extractInviteTeamIds(record["id"]);
  }

  return [];
}
