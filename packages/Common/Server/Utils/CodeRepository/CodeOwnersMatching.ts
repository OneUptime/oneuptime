import CodeRepositoryType from "../../../Types/CodeRepository/CodeRepositoryType";
import {
  CodeOwnersFile,
  GITHUB_CODE_OWNERS_PATHS,
  GITLAB_CODE_OWNERS_PATHS,
  getCodeOwnersOfPath,
  isCodeOwner,
  isCodeOwnerTeam,
  parseCodeOwners,
} from "../../../Utils/CodeRepository/CodeOwners";

/*
 * Which of a CODEOWNERS file's owners a set of changed files has, and which
 * of them a pull request asks to review: the half of CodeOwnersResolver that
 * reads no repository, keeps no cache and imports no database.
 *
 * Its own module so that the Runner, which reads CODEOWNERS through the code
 * host's API and has no database, matches owners without loading the
 * resolver, whose repositories come through CodeRepositoryService and so
 * the whole database layer. The Runner image keeps only what its imports
 * reach (Scripts/Docker/PruneUnreachablePackages.js), and that layer starts
 * a worker by a computed name, which the walk refuses: the image did not
 * build (Tests/Ops/PruneUnreachablePackages.test.js, "the real Runner").
 */

// Where Forgejo and Gitea look for CODEOWNERS, plus common fallback paths.
export const FORGEJO_CODE_OWNERS_PATHS: ReadonlyArray<string> = [
  "CODEOWNERS",
  ".forgejo/CODEOWNERS",
  ".gitea/CODEOWNERS",
  ".github/CODEOWNERS",
  "docs/CODEOWNERS",
];

// Default cap on auto-requested PR reviewers so a broad diff never spams dozens of people.
export const DEFAULT_MAX_CODE_OWNER_REVIEWERS: number = 5;

// Hard upper bound matching GitHub's requested_reviewers limit (15).
export const MAX_CODE_OWNER_REVIEWERS_CAP: number = 15;

// Maximum total unique owners retained for triage / display metadata.
export const MAX_CODE_OWNERS_RETURNED: number = 50;

// GitLab project / group access token bot usernames (`project_123_bot_abcdef...`).
const GITLAB_TOKEN_BOT_RE: RegExp = /^(?:project|group)_\d+_bot_[a-f0-9]+$/i;

// Known automated bot handles that should never be requested as human reviewers.
const KNOWN_BOT_HANDLES: ReadonlySet<string> = new Set<string>([
  "oneuptime[bot]",
  "oneuptime-bot",
  "oneuptime-ai-bot",
  "dependabot[bot]",
  "renovate[bot]",
  "github-actions[bot]",
]);

export enum CodeOwnerKind {
  User = "user",
  Team = "team",
  Email = "email",
}

export interface ClassifiedCodeOwner {
  kind: CodeOwnerKind;
  // Owner token exactly as written in CODEOWNERS (`@alice`, `@acme/payments`, `ops@acme.com`).
  raw: string;
  // Normalized identifier without leading `@` (`alice`, `acme/payments`, `ops@acme.com`).
  handle: string;
  // Leading organization/group segment for team handles (`acme`).
  org?: string | undefined;
  // GitHub/Forgejo team slug (`payments`) for two-segment `@org/team` handles.
  teamSlug?: string | undefined;
}

export interface MatchedFileCodeOwners {
  filePath: string;
  owners: Array<string>;
}

export interface ResolvedCodeOwners {
  // Repository path of the CODEOWNERS file that matched, or null when none exists.
  codeOwnersPath: string | null;
  // All deduplicated non-excluded raw owners (`@alice`, `@acme/payments`, `ops@acme.com`), prioritized by match count.
  owners: Array<string>;
  // Individual user handles (without leading `@`), filtered and capped for reviewer requests.
  reviewers: Array<string>;
  // Individual user handles as written (`@alice`), deduplicated and filtered (for triage/display).
  userHandles: Array<string>;
  // Team handles as written (`@acme/payments`), deduplicated and filtered (for triage/display).
  teamHandles: Array<string>;
  // GitHub/Forgejo team slugs (`payments`) matching the repo org (when given), capped with `reviewers`.
  teamReviewers: Array<string>;
  // Email owners (`ops@acme.com`), deduplicated and filtered.
  emails: Array<string>;
  // Per-file matched owners (for files that matched at least one non-excluded owner).
  fileOwners: Array<MatchedFileCodeOwners>;
  // True when more requestable reviewers/teams matched than `maxReviewers` allowed.
  wasCapped: boolean;
}

export interface ResolveCodeOwnersOptions {
  filePaths: ReadonlyArray<string>;
  // Repository organization/owner name (used to ensure GitHub/Forgejo team_reviewers belong to this org).
  organizationName?: string | undefined;
  // Handles/usernames/emails to omit (e.g. PR author, bot account).
  excludeHandles?: ReadonlyArray<string> | undefined;
  // Omit obvious bot handles (`*[bot]`, GitLab token bots). Default: true.
  excludeBots?: boolean | undefined;
  // Max combined requestable reviewers (`reviewers` + `teamReviewers`). Default: 5.
  maxReviewers?: number | undefined;
  // Host provider (determines whether team handles can be requested as PR reviewers).
  provider?: CodeRepositoryType | undefined;
  // Path of the CODEOWNERS file that produced the parsed rules.
  codeOwnersPath?: string | null | undefined;
}

// Empty result returned whenever no CODEOWNERS file exists or nothing matches.
export function emptyResolvedCodeOwners(
  codeOwnersPath: string | null = null,
): ResolvedCodeOwners {
  return {
    codeOwnersPath,
    owners: [],
    reviewers: [],
    userHandles: [],
    teamHandles: [],
    teamReviewers: [],
    emails: [],
    fileOwners: [],
    wasCapped: false,
  };
}

// Where a given code host looks for its CODEOWNERS file, in precedence order.
export function getCodeOwnersSearchPaths(
  provider?: CodeRepositoryType | undefined,
): ReadonlyArray<string> {
  if (provider === CodeRepositoryType.GitLab) {
    return GITLAB_CODE_OWNERS_PATHS;
  }

  if (provider === CodeRepositoryType.Forgejo) {
    return FORGEJO_CODE_OWNERS_PATHS;
  }

  return GITHUB_CODE_OWNERS_PATHS;
}

// Normalize a repo-relative path for CODEOWNERS matching.
export function normalizeCodeOwnersFilePath(filePath: string): string {
  return (filePath || "")
    .trim()
    .replace(/\\/g, "/")
    .replace(/\/{2,}/g, "/")
    .replace(/^(\.\/)+/, "")
    .replace(/^\/+/, "");
}

// Whether an owner handle belongs to an automated bot account.
export function isBotCodeOwnerHandle(handle: string): boolean {
  const normalized: string = (handle || "")
    .trim()
    .replace(/^@+/, "")
    .toLowerCase();

  if (!normalized) {
    return false;
  }

  if (normalized.endsWith("[bot]") || KNOWN_BOT_HANDLES.has(normalized)) {
    return true;
  }

  if (GITLAB_TOKEN_BOT_RE.test(normalized)) {
    return true;
  }

  return false;
}

// Classify one valid CODEOWNERS token into user handle, team handle, or email.
export function classifyCodeOwner(
  rawOwner: string,
): ClassifiedCodeOwner | null {
  const token: string = (rawOwner || "").trim();

  if (!token || !isCodeOwner(token)) {
    return null;
  }

  if (token.startsWith("@")) {
    const withoutAt: string = token.slice(1);

    if (isCodeOwnerTeam(token)) {
      const parts: Array<string> = withoutAt.split("/");
      const org: string = parts[0] || "";
      /*
       * GitHub and Forgejo team_reviewers take the team slug within the
       * repository's organization (`@acme/payments` -> `payments`). Nested
       * GitLab subgroups (`@acme/backend/payments`) have no single slug.
       */
      const teamSlug: string | undefined =
        parts.length === 2 && parts[1] ? parts[1] : undefined;

      return {
        kind: CodeOwnerKind.Team,
        raw: token,
        handle: withoutAt,
        org: org || undefined,
        teamSlug,
      };
    }

    return {
      kind: CodeOwnerKind.User,
      raw: token,
      handle: withoutAt,
    };
  }

  return {
    kind: CodeOwnerKind.Email,
    raw: token,
    handle: token.toLowerCase(),
  };
}

function buildExcludedSet(
  excludeHandles?: ReadonlyArray<string> | undefined,
): Set<string> {
  const excluded: Set<string> = new Set<string>();

  if (!excludeHandles) {
    return excluded;
  }

  for (const raw of excludeHandles) {
    const trimmed: string = (raw || "").trim().toLowerCase();

    if (!trimmed) {
      continue;
    }

    excluded.add(trimmed);
    excluded.add(trimmed.replace(/^@+/, ""));
  }

  return excluded;
}

function isExcludedOwner(
  classified: ClassifiedCodeOwner,
  excluded: ReadonlySet<string>,
  excludeBots: boolean,
): boolean {
  const rawLower: string = classified.raw.toLowerCase();
  const handleLower: string = classified.handle.toLowerCase();

  if (excluded.has(rawLower) || excluded.has(handleLower)) {
    return true;
  }

  if (
    classified.kind === CodeOwnerKind.Team &&
    classified.teamSlug &&
    excluded.has(classified.teamSlug.toLowerCase())
  ) {
    return true;
  }

  if (
    excludeBots &&
    classified.kind === CodeOwnerKind.User &&
    isBotCodeOwnerHandle(classified.handle)
  ) {
    return true;
  }

  return false;
}

/*
 * Resolve code owners for a set of repository-relative file paths from an
 * already-parsed CODEOWNERS file. Pure and deterministic.
 */
export function resolveCodeOwnersFromFile(
  file: CodeOwnersFile,
  options: ResolveCodeOwnersOptions,
): ResolvedCodeOwners {
  const codeOwnersPath: string | null = options.codeOwnersPath ?? null;
  const excludeBots: boolean = options.excludeBots !== false;
  const excluded: Set<string> = buildExcludedSet(options.excludeHandles);
  const rawMax: number =
    options.maxReviewers ?? DEFAULT_MAX_CODE_OWNER_REVIEWERS;
  const maxReviewers: number = Math.max(
    0,
    Math.min(MAX_CODE_OWNER_REVIEWERS_CAP, Math.floor(rawMax)),
  );
  const repoOrgLower: string = (options.organizationName || "")
    .trim()
    .toLowerCase();
  const supportsTeamReviewers: boolean =
    options.provider !== CodeRepositoryType.GitLab;

  // Normalize and deduplicate input paths while preserving order.
  const normalizedPaths: Array<string> = [];
  const seenPaths: Set<string> = new Set<string>();

  for (const rawPath of options.filePaths) {
    const normalized: string = normalizeCodeOwnersFilePath(rawPath);

    if (normalized && !seenPaths.has(normalized)) {
      seenPaths.add(normalized);
      normalizedPaths.push(normalized);
    }
  }

  if (normalizedPaths.length === 0 || file.rules.length === 0) {
    return emptyResolvedCodeOwners(codeOwnersPath);
  }

  interface AggregatedOwner {
    classified: ClassifiedCodeOwner;
    matchCount: number;
    firstSeenIndex: number;
  }

  const aggregated: Map<string, AggregatedOwner> = new Map<
    string,
    AggregatedOwner
  >();
  const fileOwners: Array<MatchedFileCodeOwners> = [];
  let seenCounter: number = 0;

  for (const filePath of normalizedPaths) {
    const rawMatched: Array<string> = getCodeOwnersOfPath(file, filePath);
    const keptForFile: Array<string> = [];
    const seenForFile: Set<string> = new Set<string>();

    for (const rawOwner of rawMatched) {
      const classified: ClassifiedCodeOwner | null =
        classifyCodeOwner(rawOwner);

      if (!classified || isExcludedOwner(classified, excluded, excludeBots)) {
        continue;
      }

      const key: string = `${classified.kind}:${classified.handle.toLowerCase()}`;

      if (seenForFile.has(key)) {
        continue;
      }

      seenForFile.add(key);

      const existing: AggregatedOwner | undefined = aggregated.get(key);

      if (existing) {
        existing.matchCount++;
        keptForFile.push(existing.classified.raw);
      } else {
        aggregated.set(key, {
          classified,
          matchCount: 1,
          firstSeenIndex: seenCounter++,
        });
        keptForFile.push(classified.raw);
      }
    }

    if (keptForFile.length > 0) {
      fileOwners.push({
        filePath,
        owners: keptForFile,
      });
    }
  }

  if (aggregated.size === 0) {
    return emptyResolvedCodeOwners(codeOwnersPath);
  }

  // Prioritize owners matching the most changed files; tie-break by first-seen order.
  const ordered: Array<AggregatedOwner> = Array.from(aggregated.values()).sort(
    (a: AggregatedOwner, b: AggregatedOwner): number => {
      if (b.matchCount !== a.matchCount) {
        return b.matchCount - a.matchCount;
      }

      return a.firstSeenIndex - b.firstSeenIndex;
    },
  );

  const owners: Array<string> = [];
  const userHandles: Array<string> = [];
  const teamHandles: Array<string> = [];
  const emails: Array<string> = [];
  const reviewers: Array<string> = [];
  const teamReviewers: Array<string> = [];
  const seenTeamSlugs: Set<string> = new Set<string>();
  let wasCapped: boolean = false;

  for (const entry of ordered) {
    const { classified } = entry;

    if (owners.length < MAX_CODE_OWNERS_RETURNED) {
      owners.push(classified.raw);

      if (classified.kind === CodeOwnerKind.User) {
        userHandles.push(classified.raw);
      } else if (classified.kind === CodeOwnerKind.Team) {
        teamHandles.push(classified.raw);
      } else {
        emails.push(classified.raw);
      }
    }

    const totalRequested: number = reviewers.length + teamReviewers.length;

    if (classified.kind === CodeOwnerKind.User) {
      if (totalRequested < maxReviewers) {
        reviewers.push(classified.handle);
      } else {
        wasCapped = true;
      }
    } else if (
      classified.kind === CodeOwnerKind.Team &&
      supportsTeamReviewers &&
      classified.teamSlug
    ) {
      const orgMatches: boolean =
        !repoOrgLower || (classified.org || "").toLowerCase() === repoOrgLower;
      const slugLower: string = classified.teamSlug.toLowerCase();

      if (orgMatches && !seenTeamSlugs.has(slugLower)) {
        if (totalRequested < maxReviewers) {
          seenTeamSlugs.add(slugLower);
          teamReviewers.push(classified.teamSlug);
        } else {
          wasCapped = true;
        }
      }
    }
  }

  return {
    codeOwnersPath,
    owners,
    reviewers,
    userHandles,
    teamHandles,
    teamReviewers,
    emails,
    fileOwners,
    wasCapped,
  };
}

// Parse raw CODEOWNERS text and resolve owners for the given file paths.
export function resolveCodeOwnersFromText(
  text: string,
  options: ResolveCodeOwnersOptions,
): ResolvedCodeOwners {
  const file: CodeOwnersFile = parseCodeOwners(text || "");

  return resolveCodeOwnersFromFile(file, options);
}
