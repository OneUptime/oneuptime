import { POLICY_KIND_BY_RESOURCE_TYPE } from "./KubernetesPolicyObjects";

/*
 * ------------------------------------------------------------------
 * HOW OFTEN THE AGENT SENDS A KUBERNETES OBJECT THAT DID NOT CHANGE
 * (#12488).
 *
 * The kubernetes-agent chart pulls every inventoried object every
 * resourceSpecs.interval (five minutes). A kind whose verdicts read
 * nothing of elapsed time can be watched instead (#12449): each change as
 * it happens, and an hourly pull for the objects that did not change. Its
 * rows are then seen once an hour, and the stale sweep, which deletes a
 * row not seen for 15 minutes, would delete them between two resyncs.
 *
 * So the agent says how often it sends such an object, on every record of
 * the kind - the watch's and the resync pull's - with this attribute, as
 * a number of seconds or a duration ("3600", "3600s", "60m", "1h"). The
 * row keeps it (KubernetesResource.refreshIntervalMinutes), and the sweep
 * waits three intervals for it, as it waits three pulls for the others.
 * A record without it - every chart released so far - is pulled every
 * interval, and swept as it always was.
 *
 * These keys are the agent's contract: never rename one.
 * ------------------------------------------------------------------
 */
export const KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE: string =
  "oneuptime.k8s.object.refresh_interval";

/*
 * The kinds whose refresh interval is kept: the compliance kinds and
 * PersistentVolumes. Any other kind is judged against the time it was last
 * seen - a pod pending for five minutes, a container OOMKilled in the last
 * hour - so it keeps the five-minute pull whatever its records say.
 */
export const KUBERNETES_WATCHABLE_KINDS: ReadonlySet<string> = new Set<string>([
  ...Object.values(POLICY_KIND_BY_RESOURCE_TYPE),
  "PersistentVolume",
]);

// The longest refresh interval kept: a day. A longer one is kept as a day.
export const KUBERNETES_OBJECT_REFRESH_INTERVAL_MAX_MINUTES: number = 24 * 60;

// A duration's hours, minutes and seconds, each at most once and in that order.
const DURATION_PATTERN: RegExp =
  /^(?:(\d{1,6})h)?(?:(\d{1,6})m)?(?:(\d{1,7})s)?$/;

// Seconds as digits alone.
const SECONDS_PATTERN: RegExp = /^\d{1,7}$/;

// A value's length beyond which it is no duration this reads.
const MAX_DURATION_TEXT_LENGTH: number = 32;

// A refresh interval in seconds, or null when the value says none.
function toSeconds(value: unknown): number | null {
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }
  if (typeof value !== "string") {
    return null;
  }
  const text: string = value.trim().toLowerCase();
  if (!text || text.length > MAX_DURATION_TEXT_LENGTH) {
    return null;
  }
  if (SECONDS_PATTERN.test(text)) {
    return Number(text);
  }
  const match: RegExpMatchArray | null = text.match(DURATION_PATTERN);
  if (!match || (!match[1] && !match[2] && !match[3])) {
    return null;
  }
  return (
    Number(match[1] || 0) * 3600 +
    Number(match[2] || 0) * 60 +
    Number(match[3] || 0)
  );
}

/*
 * The attribute as a log record's attributes carry it: the record's own,
 * else its resource's - which ingest keeps under "resource." - so the agent
 * may set it on each record or once on the watch's resource.
 */
export function getKubernetesObjectRefreshIntervalAttribute(
  attributes: Record<string, unknown>,
): unknown {
  const own: unknown = attributes[KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE];
  if (own !== undefined && own !== null && own !== "") {
    return own;
  }
  return attributes[`resource.${KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE}`];
}

/*
 * How often, in whole minutes, the agent sends an object of this kind that
 * did not change, as its record says: null for a kind that cannot be
 * watched, and for a value that is not a positive duration - the default,
 * every pull. At most a day.
 */
export function getKubernetesObjectRefreshIntervalMinutes(data: {
  kind: string;
  value: unknown;
}): number | null {
  if (!KUBERNETES_WATCHABLE_KINDS.has(data.kind)) {
    return null;
  }
  const seconds: number | null = toSeconds(data.value);
  if (seconds === null || seconds <= 0) {
    return null;
  }
  return Math.min(
    Math.ceil(seconds / 60),
    KUBERNETES_OBJECT_REFRESH_INTERVAL_MAX_MINUTES,
  );
}
