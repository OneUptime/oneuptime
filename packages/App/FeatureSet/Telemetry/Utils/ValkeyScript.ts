import { ClientType } from "Common/Server/Infrastructure/Redis";
import { createHash } from "crypto";

/*
 * A Lua script run on Valkey by its SHA (EVALSHA), and by its text (EVAL)
 * the first time a server has not seen it - after a restart, or a SCRIPT
 * FLUSH - so its text crosses the wire once per server, not per call.
 * AiDailyUsageCounter and TelemetryIngestionBudgetCounter run their scripts
 * the same way.
 */
export default class ValkeyScript {
  public readonly source: string;
  public readonly sha: string;

  public constructor(source: string) {
    this.source = source;
    this.sha = createHash("sha1").update(source).digest("hex");
  }

  public async run(data: {
    client: ClientType;
    keys: Array<string>;
    args: Array<string | number>;
  }): Promise<unknown> {
    try {
      return await data.client.evalsha(
        this.sha,
        data.keys.length,
        ...data.keys,
        ...data.args,
      );
    } catch (err) {
      const message: string = err instanceof Error ? err.message : String(err);

      if (!message.includes("NOSCRIPT")) {
        throw err;
      }

      return await data.client.eval(
        this.source,
        data.keys.length,
        ...data.keys,
        ...data.args,
      );
    }
  }
}
