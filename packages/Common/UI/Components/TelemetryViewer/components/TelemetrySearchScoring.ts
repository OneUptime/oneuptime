/*
 * Substring + token-boundary scoring and match highlighting for telemetry
 * search autocomplete (attribute keys, field names, and values).
 *
 * Scoring tiers (higher wins):
 *   1. Exact match              (1000)
 *   2. Prefix match             (800 - length penalty)
 *   3. Token-boundary match     (500 - position & length penalty)
 *      — after '.', '_', '-', '/', ':', ' ', or a camelCase hump
 *   4. Substring match          (200 - position & length penalty)
 *
 * So `@status` surfaces `http.status_code` ahead of `custom_mystatus`,
 * `@pod` finds `k8s.pod.name`, and `service:pay` finds `acme-payments-api`.
 */

export interface SearchSuggestionMatch {
  score: number;
  matchStart: number;
  matchEnd: number;
}

export interface HighlightParts {
  before: string;
  match: string;
  after: string;
}

const SEPARATOR_CHARS: ReadonlySet<string> = new Set([
  ".",
  "_",
  "-",
  "/",
  ":",
  " ",
]);

function isTokenBoundary(candidate: string, index: number): boolean {
  if (index <= 0) {
    return true;
  }

  const prev: string = candidate[index - 1] || "";
  if (SEPARATOR_CHARS.has(prev)) {
    return true;
  }

  const curr: string = candidate[index] || "";
  // camelCase boundary: lowercase followed by uppercase (e.g. `requestId` matching `id`)
  return prev >= "a" && prev <= "z" && curr >= "A" && curr <= "Z";
}

export function matchSearchSuggestion(
  candidate: string,
  query: string,
): SearchSuggestionMatch | null {
  if (!query) {
    return { score: 0, matchStart: 0, matchEnd: 0 };
  }

  const lowerCandidate: string = candidate.toLowerCase();
  const lowerQuery: string = query.toLowerCase();

  if (lowerCandidate === lowerQuery) {
    return {
      score: 1000,
      matchStart: 0,
      matchEnd: query.length,
    };
  }

  if (lowerCandidate.startsWith(lowerQuery)) {
    return {
      score: 800 - (candidate.length - query.length) * 0.01,
      matchStart: 0,
      matchEnd: query.length,
    };
  }

  // Search all occurrences to prefer a token-boundary match over an earlier mid-word substring.
  let firstSubstringIndex: number = -1;
  let searchFrom: number = 0;

  while (searchFrom <= lowerCandidate.length - lowerQuery.length) {
    const idx: number = lowerCandidate.indexOf(lowerQuery, searchFrom);
    if (idx === -1) {
      break;
    }

    if (firstSubstringIndex === -1) {
      firstSubstringIndex = idx;
    }

    if (isTokenBoundary(candidate, idx)) {
      return {
        score: 500 - idx * 0.1 - candidate.length * 0.01,
        matchStart: idx,
        matchEnd: idx + query.length,
      };
    }

    searchFrom = idx + 1;
  }

  if (firstSubstringIndex >= 0) {
    return {
      score: 200 - firstSubstringIndex * 0.1 - candidate.length * 0.01,
      matchStart: firstSubstringIndex,
      matchEnd: firstSubstringIndex + query.length,
    };
  }

  return null;
}

export function filterAndScoreSuggestions(
  candidates: ReadonlyArray<string>,
  query: string,
): Array<string> {
  if (!query) {
    return [...candidates];
  }

  const scored: Array<{ item: string; score: number; index: number }> = [];

  for (let i: number = 0; i < candidates.length; i++) {
    const item: string = candidates[i]!;
    const match: SearchSuggestionMatch | null = matchSearchSuggestion(
      item,
      query,
    );

    if (match) {
      scored.push({ item, score: match.score, index: i });
    }
  }

  scored.sort(
    (
      a: { item: string; score: number; index: number },
      b: { item: string; score: number; index: number },
    ): number => {
      if (b.score !== a.score) {
        return b.score - a.score;
      }
      return a.index - b.index;
    },
  );

  return scored.map((entry: { item: string }): string => {
    return entry.item;
  });
}

export function splitSuggestionHighlight(
  text: string,
  query: string | undefined,
): HighlightParts | null {
  if (!query) {
    return null;
  }

  const match: SearchSuggestionMatch | null = matchSearchSuggestion(
    text,
    query,
  );
  if (!match || match.matchEnd <= match.matchStart) {
    return null;
  }

  return {
    before: text.slice(0, match.matchStart),
    match: text.slice(match.matchStart, match.matchEnd),
    after: text.slice(match.matchEnd),
  };
}
