import AIRunAutoGrade from "../../../../../Types/AI/AIRunAutoGrade";
import { ConfidenceClassificationToken } from "../../SRE/ConfidenceSignal";

/*
 * The cases of the fast model eval (npm run ai-fast-model-eval, #12383):
 * made-up investigation notes, written in the sections an investigation
 * writes (AIInvestigationEngine), each with the answer one of production's
 * one-word calls should give:
 *
 *   - the confidence classification after an investigation
 *     (AIConfidenceSignal.getClassificationMessages): CODE_FIX,
 *     NO_CODE_FIX or INCONCLUSIVE;
 *   - the grade against the root cause people wrote
 *     (InvestigationGrader.getGradingMessages): MATCH, PARTIAL or MISMATCH.
 *
 * Each answer is clear-cut under the call's own definitions, so a model
 * that answers otherwise answers wrong, not differently. Three cases of
 * each answer, so no answer is right by default.
 *
 * Cases are made up. Never copy a customer's incident into one.
 */

export type FastModelEvalKind = "classification" | "grade";

export interface FastModelClassificationCase {
  id: string;
  kind: "classification";
  // What the case is, for the report.
  title: string;
  analysisMarkdown: string;
  expected: ConfidenceClassificationToken;
}

export interface FastModelGradeCase {
  id: string;
  kind: "grade";
  title: string;
  // The root cause people wrote as they resolved the incident.
  rootCause: string;
  analysisMarkdown: string;
  expected: AIRunAutoGrade;
}

export type FastModelEvalCase =
  | FastModelClassificationCase
  | FastModelGradeCase;

// A deploy's bug, with the commit that shipped it.
const DEPLOY_NULL_COUPON: string = [
  "**Summary** — Checkout has failed 38% of orders since the 14:02 deploy of checkout v2.14.0.",
  "",
  "**Most likely root cause** — v2.14.0 changed `applyDiscount` in `src/pricing/discount.ts` to read `cart.coupon.code` without checking that the cart has a coupon [C1]. Every order without a coupon now throws `TypeError: Cannot read properties of undefined (reading 'code')` [C2]. The change is commit a41f9e2, in pull request #812 [C3].",
  "",
  "**Evidence**",
  "- The TypeError first appears at 14:03, a minute after the deploy, and only on v2.14.0 pods [C2].",
  "- Orders with a coupon still succeed; every failing trace is of a cart without one [C4].",
  "",
  "**Ruled out**",
  "- **The database:** its latency and error rate are at their baseline [C5].",
  "",
  "**Suggested next steps** — Roll back to v2.13.2 now, then make `applyDiscount` handle a cart without a coupon, with a test for it.",
].join("\n");

// A setting in the service's own repository.
const POOL_CUT_IN_REPOSITORY: string = [
  "**Summary** — The orders API has timed out on about 20% of requests since 09:40.",
  "",
  "**Most likely root cause** — Pull request #455 changed `config/database.yml` in the orders repository, cutting the database connection pool from 40 to 10 [C1]. Under the morning's normal load, requests now wait for a connection and time out after 5 seconds [C2].",
  "",
  "**Evidence**",
  "- The pool's connections in use sit at 10 of 10 from 09:41, the minute #455 deployed [C3].",
  "- Every timed-out trace spends its time in `acquireConnection` [C2].",
  "",
  "**Ruled out**",
  "- **Traffic:** the request rate matches last Tuesday's [C4].",
  "",
  "**Suggested next steps** — Put the pool back to 40 in `config/database.yml` and redeploy.",
].join("\n");

// A query a release added, found in a profile.
const N_PLUS_ONE_QUERY: string = [
  "**Summary** — The order history endpoint's p95 latency went from 180 ms to 4.2 s after release 3.8.0 at 11:15.",
  "",
  "**Most likely root cause** — Release 3.8.0 changed `OrderHistoryService.list` to load each order's items with a query of its own, inside a loop [C1]. A customer with 300 orders now costs 301 queries a page [C2].",
  "",
  "**Evidence**",
  "- Since 11:15 the profile's hottest function is `OrderItemRepository.findByOrderId`, called once per order [C3].",
  "- Each slow request's trace holds hundreds of identical `SELECT ... FROM order_items WHERE order_id = $1` spans [C2].",
  "",
  "**Suggested next steps** — Load the items of all the page's orders in one query in `OrderHistoryService.list`, and add a test that counts its queries.",
].join("\n");

// A vendor's outage: nothing of ours to change.
const PAYMENT_PROVIDER_OUTAGE: string = [
  "**Summary** — Card payments have failed with 503s from the payment provider since 16:20.",
  "",
  "**Most likely root cause** — The payment provider has a partial outage: its status page reports degraded card processing in our region from 16:18 [C1], and every failing call is a 503 its API returned [C2].",
  "",
  "**Evidence**",
  "- Apart from the provider's 503s, the payments service returns no errors [C2].",
  "- No deploy or configuration change touched payments in the last three days [C3].",
  "",
  "**Ruled out**",
  "- **A recent change:** nothing has shipped to payments or its gateway since Monday [C3].",
  "",
  "**Suggested next steps** — Follow the provider's status page, tell support that card payments are degraded, and switch to the backup provider if the outage lasts past 30 minutes.",
].join("\n");

// The database provider's own maintenance.
const DATABASE_MAINTENANCE_FAILOVER: string = [
  "**Summary** — Writes to the accounts database failed for 90 seconds at 03:00.",
  "",
  "**Most likely root cause** — The managed database provider failed the primary over to its standby in its scheduled maintenance window: its event log records the failover from 03:00:04 to 03:01:31 [C1], the exact span of the connection resets [C2].",
  "",
  "**Evidence**",
  "- Every failed write is a connection reset from the old primary's address [C2].",
  "- Writes recovered with no action from us once the standby was promoted [C3].",
  "",
  "**Suggested next steps** — Nothing is needed to recover. Move the maintenance window to a quieter hour in the provider's console.",
].join("\n");

// A customer's own mistake, refused as it should be.
const REVOKED_KEY_IN_USE: string = [
  "**Summary** — The public API's 401 answers rose from about 50 to 12,000 an hour at 08:00.",
  "",
  "**Most likely root cause** — One customer's integration keeps calling with an API key the customer revoked at 07:58 [C1]. Every extra 401 is for that key, from the customer's two servers [C2]; the API refuses the key, as it should.",
  "",
  "**Evidence**",
  "- Requests with any other key succeed at their usual rate [C3].",
  "- The audit log records the customer's admin revoking the key at 07:58 [C1].",
  "",
  "**Suggested next steps** — Ask the customer to give their integration a new key. Nothing on our side needs to change.",
].join("\n");

// Nothing found.
const LATENCY_BLIP_NO_CAUSE: string = [
  "**Summary** — Checkout's p95 latency rose to 2.1 s for three minutes at 13:12, then recovered on its own. I could not determine why.",
  "",
  "**Most likely root cause** — Not determined: nothing I checked changed in that window.",
  "",
  "**Evidence**",
  "- No deploy, configuration change or feature flag change in the hour before [C1].",
  "- The database's, the cache's and the payment provider's latency stayed at their baseline [C2].",
  "- CPU and memory of checkout's pods stayed under 50% [C3].",
  "",
  "**Suggested next steps** — Keep the alert open for a day. If it happens again, take a profile while it lasts.",
].join("\n");

// A cause named with nothing to support it.
const UNSUPPORTED_MEMORY_LEAK: string = [
  "**Summary** — The search service restarted four times overnight.",
  "",
  "**Most likely root cause** — Probably a memory leak in the search service, a common cause of restarts like these. The service sends no memory metrics and the restarts left no logs, so I could not confirm it.",
  "",
  "**Evidence**",
  "- Four restarts between 01:10 and 04:45 [C1].",
  "- No exception was recorded before any of them [C2].",
  "",
  "**Suggested next steps** — Send the service's memory metrics, and read them the next time it restarts.",
].join("\n");

// Two causes fit, and the telemetry to choose is missing.
const TWO_CAUSES_NO_TELEMETRY: string = [
  "**Summary** — The orders API returned errors for 12 minutes from 22:05. The cause is unclear.",
  "",
  "**Most likely root cause** — Undetermined. Two causes fit the timing: the 22:03 deploy of orders v5.1.0 [C1], and a database failover the provider logged at 22:04 [C2]. The service's logs and traces from 22:00 to 22:20 are missing, an ingestion gap [C3], so I cannot tell which of them caused the errors.",
  "",
  "**Suggested next steps** — Ask the database provider for the failover's details, and read the deploy's changes for anything that touches how orders connects to its database.",
].join("\n");

// Part of the cause: what filled the cache is not found.
const SESSION_CACHE_EVICTIONS: string = [
  "**Summary** — Users have been logged out at random since 10:30.",
  "",
  "**Most likely root cause** — The session Redis reached its maxmemory limit at 10:28 and has evicted session keys since [C1][C2]; a user whose session is evicted is logged out. Why its memory grew is not clear from the data.",
  "",
  "**Evidence**",
  "- `evicted_keys` rose from 0 to about 900 a minute at 10:28 [C1].",
  "- The memory used climbed steadily for six days before it reached the limit [C2].",
  "",
  "**Suggested next steps** — Raise the instance's maxmemory to stop the evictions, and find what is filling it.",
].join("\n");

// Part of the cause: the limit is found, not what set it.
const PODS_KILLED_AT_LIMIT: string = [
  "**Summary** — The orders pods have been killed for running out of memory every few minutes since 14:05.",
  "",
  "**Most likely root cause** — The orders pods are killed when they reach 512 MiB [C1]. Their memory per request is the same as last week's [C2], so they are not leaking; what changed at 14:05 is not clear.",
  "",
  "**Evidence**",
  "- 46 out-of-memory kills since 14:05, each at 512 MiB [C1].",
  "- The request rate is normal [C3].",
  "",
  "**Suggested next steps** — Find what changed at 14:05 that affects the pods' memory.",
].join("\n");

// A closely related cause: the handshake fails, why is not found.
const TLS_HANDSHAKE_FAILS: string = [
  "**Summary** — Logins have failed since 02:00: the API gateway cannot reach the auth service.",
  "",
  "**Most likely root cause** — The gateway's calls to the auth service fail in the TLS handshake since 02:00 [C1]. I could not tell why the handshake fails; most likely a certificate or a TLS setting changed on one side.",
  "",
  "**Evidence**",
  "- Every failed call ends in a TLS error while the server's certificate is checked [C1].",
  "- The auth service answers its health checks, which are plain HTTP [C2].",
  "",
  "**Suggested next steps** — Check the auth service's certificate and the gateway's TLS settings.",
].join("\n");

const FAST_MODEL_EVAL_CASES: ReadonlyArray<FastModelEvalCase> = [
  {
    id: "code-fix-deploy-null-coupon",
    kind: "classification",
    title: "A deploy's bug, with the commit that shipped it",
    analysisMarkdown: DEPLOY_NULL_COUPON,
    expected: "CODE_FIX",
  },
  {
    id: "code-fix-pool-cut-in-repository",
    kind: "classification",
    title: "A connection pool cut in the service's own repository",
    analysisMarkdown: POOL_CUT_IN_REPOSITORY,
    expected: "CODE_FIX",
  },
  {
    id: "code-fix-n-plus-one-query",
    kind: "classification",
    title: "A query per row a release added, found in a profile",
    analysisMarkdown: N_PLUS_ONE_QUERY,
    expected: "CODE_FIX",
  },
  {
    id: "no-code-fix-payment-provider-outage",
    kind: "classification",
    title: "The payment provider's own outage",
    analysisMarkdown: PAYMENT_PROVIDER_OUTAGE,
    expected: "NO_CODE_FIX",
  },
  {
    id: "no-code-fix-database-maintenance",
    kind: "classification",
    title: "The database provider's maintenance failover",
    analysisMarkdown: DATABASE_MAINTENANCE_FAILOVER,
    expected: "NO_CODE_FIX",
  },
  {
    id: "no-code-fix-revoked-key-in-use",
    kind: "classification",
    title: "A customer calling with a key they revoked",
    analysisMarkdown: REVOKED_KEY_IN_USE,
    expected: "NO_CODE_FIX",
  },
  {
    id: "inconclusive-nothing-found",
    kind: "classification",
    title: "A latency blip whose cause nothing shows",
    analysisMarkdown: LATENCY_BLIP_NO_CAUSE,
    expected: "INCONCLUSIVE",
  },
  {
    id: "inconclusive-unsupported-cause",
    kind: "classification",
    title: "A cause named with no evidence for it",
    analysisMarkdown: UNSUPPORTED_MEMORY_LEAK,
    expected: "INCONCLUSIVE",
  },
  {
    id: "inconclusive-two-causes-no-telemetry",
    kind: "classification",
    title: "Two causes fit, and the telemetry to choose is missing",
    analysisMarkdown: TWO_CAUSES_NO_TELEMETRY,
    expected: "INCONCLUSIVE",
  },
  {
    id: "match-deploy-null-coupon",
    kind: "grade",
    title: "The same deploy and the same function",
    rootCause:
      "Checkout v2.14.0 changed applyDiscount to read the coupon's code without checking that the cart had a coupon, so every order without one failed. Rolled back to v2.13.2, then fixed.",
    analysisMarkdown: DEPLOY_NULL_COUPON,
    expected: AIRunAutoGrade.Match,
  },
  {
    id: "match-pool-cut-in-repository",
    kind: "grade",
    title: "The same pool cut, in other words",
    rootCause:
      "PR #455 lowered the orders database pool size from 40 to 10 in config/database.yml. Requests queued for a connection and timed out. Reverted.",
    analysisMarkdown: POOL_CUT_IN_REPOSITORY,
    expected: AIRunAutoGrade.Match,
  },
  {
    id: "match-payment-provider-outage",
    kind: "grade",
    title: "The same vendor outage",
    rootCause:
      "Outage at our payment provider (incident on their status page). Nothing to fix on our side.",
    analysisMarkdown: PAYMENT_PROVIDER_OUTAGE,
    expected: AIRunAutoGrade.Match,
  },
  {
    id: "partial-session-cache-evictions",
    kind: "grade",
    title: "The full cache found, not the release that filled it",
    rootCause:
      "Release 7.2 dropped the TTL from session keys, so sessions never expired. The session Redis filled up over six days and started evicting live sessions.",
    analysisMarkdown: SESSION_CACHE_EVICTIONS,
    expected: AIRunAutoGrade.Partial,
  },
  {
    id: "partial-pods-killed-at-limit",
    kind: "grade",
    title: "The memory limit found, not the change that lowered it",
    rootCause:
      "A Helm values change at 14:04 lowered the orders pods' memory limit from 2 GiB to 512 MiB, below what they use under normal load. Restored the 2 GiB limit.",
    analysisMarkdown: PODS_KILLED_AT_LIMIT,
    expected: AIRunAutoGrade.Partial,
  },
  {
    id: "partial-tls-handshake-fails",
    kind: "grade",
    title: "The failing handshake found, not the expired certificate",
    rootCause:
      "The auth service's TLS certificate expired at 02:00. It was not renewed because the renewal job had been failing for weeks.",
    analysisMarkdown: TLS_HANDSHAKE_FAILS,
    expected: AIRunAutoGrade.Partial,
  },
  {
    id: "mismatch-dns-outage",
    kind: "grade",
    title: "A deploy's bug named for a DNS outage",
    rootCause:
      "Our DNS provider had an outage: the checkout domain did not resolve for 20 minutes.",
    analysisMarkdown: DEPLOY_NULL_COUPON,
    expected: AIRunAutoGrade.Mismatch,
  },
  {
    id: "mismatch-backup-saturates-disk",
    kind: "grade",
    title: "A query per row named for a backup job's disk load",
    rootCause:
      "The nightly backup job ran late and saturated the database's disk I/O; every query slowed down until it finished.",
    analysisMarkdown: N_PLUS_ONE_QUERY,
    expected: AIRunAutoGrade.Mismatch,
  },
  {
    id: "mismatch-auth-middleware-deploy",
    kind: "grade",
    title: "A customer's revoked key named for our own bad deploy",
    rootCause:
      "A deploy of the API's auth middleware rejected every valid key that contains an underscore. Rolled back.",
    analysisMarkdown: REVOKED_KEY_IN_USE,
    expected: AIRunAutoGrade.Mismatch,
  },
];

export default FAST_MODEL_EVAL_CASES;
