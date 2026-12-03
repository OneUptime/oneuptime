import ObjectID from "../../../../Types/ObjectID";
import GlobalCache from "../../../Infrastructure/GlobalCache";
import CaptureSpan from "../../Telemetry/CaptureSpan";

/*
 * THE SLACK NAMES MESSAGES LEAD WITH, ASKED OF SLACK ONCE IN A WHILE.
 *
 * A message somebody who linked their Slack account writes - a note, a
 * state change, an owner added - leads with their name as Slack shows it
 * (WorkspaceUtil.getUserStringForWorkspace). Slack was asked for it
 * (users.info) before every such message: an incident with 20 notes from
 * one responder asked 20 times, each before its note went out, and
 * users.info shares the workspace's rate limit with the posts themselves
 * (#12477).
 *
 * What Slack answered is remembered per project and Slack account, for
 * every server:
 *
 *   - a name, for NAME_CACHE_SECONDS: a name changed in Slack heads
 *     messages within that long;
 *   - no name, for NO_NAME_CACHE_SECONDS: the lookup failed (Slack
 *     rate-limited it or could not be reached), or Slack answered without
 *     a name - which is how it reports an error of its own (ok: false), a
 *     passing one included. The message it was for leads with the OneUptime
 *     name, as before, and so do the messages in the meantime, at once,
 *     rather than each waiting out the retries again.
 *
 * A cache that cannot be read or written asks Slack every time, as before.
 */

const CACHE_NAMESPACE: string = "workspace-slack-user-name";

// Before a name in the cache, so that no name reads as the marker below.
const NAME_PREFIX: string = "name:";

// What the cache holds for an account Slack gave no name for.
const NO_NAME: string = "-";

export default class SlackUserNames {
  public static readonly NAME_CACHE_SECONDS: number = 10 * 60;

  public static readonly NO_NAME_CACHE_SECONDS: number = 60;

  /*
   * The Slack name of an account: remembered, or asked of Slack through
   * `lookUp` and remembered. Null when Slack gave none, or the lookup
   * failed, not long ago. Throws what `lookUp` threw.
   */
  @CaptureSpan()
  public static async get(data: {
    projectId: ObjectID;
    slackUserId: string;
    lookUp: () => Promise<string | null>;
  }): Promise<string | null> {
    const cacheKey: string = `${data.projectId.toString()}:${data.slackUserId}`;
    const cached: string | null = await SlackUserNames.readCache(cacheKey);

    if (cached === NO_NAME) {
      return null;
    }

    if (cached?.startsWith(NAME_PREFIX)) {
      return cached.slice(NAME_PREFIX.length) || null;
    }

    let name: string | null = null;

    try {
      name = (await data.lookUp()) || null;
    } catch (err) {
      await SlackUserNames.writeCache({
        key: cacheKey,
        value: NO_NAME,
        expiresInSeconds: SlackUserNames.NO_NAME_CACHE_SECONDS,
      });

      throw err;
    }

    await SlackUserNames.writeCache(
      name
        ? {
            key: cacheKey,
            value: `${NAME_PREFIX}${name}`,
            expiresInSeconds: SlackUserNames.NAME_CACHE_SECONDS,
          }
        : {
            key: cacheKey,
            value: NO_NAME,
            expiresInSeconds: SlackUserNames.NO_NAME_CACHE_SECONDS,
          },
    );

    return name;
  }

  private static async readCache(key: string): Promise<string | null> {
    try {
      return await GlobalCache.getString(CACHE_NAMESPACE, key);
    } catch {
      return null;
    }
  }

  private static async writeCache(data: {
    key: string;
    value: string;
    expiresInSeconds: number;
  }): Promise<void> {
    try {
      await GlobalCache.setString(CACHE_NAMESPACE, data.key, data.value, {
        expiresInSeconds: data.expiresInSeconds,
      });
    } catch {
      // Without the cache, the next message asks Slack again.
    }
  }
}
