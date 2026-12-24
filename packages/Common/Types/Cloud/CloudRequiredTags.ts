import { translationKey } from "../Translator";

/*
 * REQUIRED TAGS (#11012): THE TAG KEYS A PROJECT'S CLOUD RESOURCES MUST
 * CARRY, as the Dashboard shows and edits them. A project says which keys
 * every resource must carry (team, env, cost-center) - for every account,
 * or for one - and, for each, the values allowed: a list, where an entry
 * with `*` or `?` in it is a pattern. The server says what a resource
 * lacks and what fits it (cloud_tags/rules.rs of ou-domain-core).
 */

// The most allowed values one required tag holds, and how long each may be.
export const CLOUD_REQUIRED_TAG_MAX_ALLOWED_VALUES: number = 100;
export const CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH: number = 256;

// What the server refuses more and longer ones with (required_tags.rs).
export const CLOUD_REQUIRED_TAG_TOO_MANY_VALUES_ERROR: string = translationKey(
  "A required tag can have at most 100 allowed values. A pattern such as prod-* stands for several.",
);
export const CLOUD_REQUIRED_TAG_VALUE_TOO_LONG_ERROR: string = translationKey(
  "An allowed value can be at most 256 characters long.",
);

// What a resource lacks of one required tag.
export enum CloudTagProblem {
  // It carries no value for the key, in any spelling.
  Missing = "missing",
  // It carries a value that is none of the allowed ones.
  NotAllowed = "not-allowed",
}

// A key as keys are compared: trimmed, in lower case.
export function normalizeCloudTagKey(key: unknown): string {
  return typeof key === "string" ? key.trim().toLowerCase() : "";
}

/*
 * The allowed values as a person types them - "payments, search, prod-*",
 * one a line or separated by commas - kept trimmed, once each (whatever
 * the case).
 */
export function parseCloudTagAllowedValues(text: string): Array<string> {
  const values: Map<string, string> = new Map();

  for (const entry of text.split(/[,\n]/)) {
    const value: string = entry.trim();
    const folded: string = value.toLowerCase();

    if (value && !values.has(folded)) {
      values.set(folded, value);
    }
  }

  return Array.from(values.values());
}

// Why a required tag cannot have these allowed values; null when it can.
export function getCloudTagAllowedValuesProblem(
  values: ReadonlyArray<string>,
): string | null {
  const isAnyTooLong: boolean = values.some((value: string): boolean => {
    return value.length > CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH;
  });

  if (isAnyTooLong) {
    return CLOUD_REQUIRED_TAG_VALUE_TOO_LONG_ERROR;
  }

  return values.length > CLOUD_REQUIRED_TAG_MAX_ALLOWED_VALUES
    ? CLOUD_REQUIRED_TAG_TOO_MANY_VALUES_ERROR
    : null;
}

// A share, worked out from what carries a tag and what could.
export interface CloudTagCoverageCount {
  covered: number;
  total: number;
}

/*
 * A share in percent, 0 to 100, to one decimal; null when there is nothing
 * to measure (no spend, no resources), which is never 0%.
 */
export function getCloudTagCoveragePercent(
  count: CloudTagCoverageCount | null | undefined,
): number | null {
  if (!count) {
    return null;
  }

  const total: number = Number(count.total);
  const covered: number = Number(count.covered);

  if (!Number.isFinite(total) || total <= 0 || !Number.isFinite(covered)) {
    return null;
  }

  const share: number = Math.min(1, Math.max(0, covered / total));

  return Math.round(share * 1000) / 10;
}

// Where a suggested value comes from: a wire value, stored with each finding.
export enum CloudTagSuggestionSource {
  // The team that owns the resource (owner rules and teams).
  OwnerTeam = "owner-team",
  // The App Platforms environment the resource is part of.
  Environment = "environment",
  // The value the resources beside it agree on.
  Neighbours = "neighbours",
  // The only value the required tag allows.
  OnlyAllowedValue = "only-allowed-value",
}

export interface CloudTagSuggestion {
  key: string;
  value: string;
  source: CloudTagSuggestionSource;
  // What it was read from: the team's or environment's name, the stack, the name prefix.
  detail?: string | undefined;
  // How many resources beside it carry the value (Neighbours).
  count?: number | undefined;
}
