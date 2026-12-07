import logger, { RecentLogEntry } from "../Logger";
import {
  CHECK_IN_LOG_LINES_FIELD,
  CHECK_IN_LOG_LINES_MAX,
  CheckInLogLine,
  CheckInLogLines,
  FLEET_LOG_MAX_MESSAGE_LENGTH,
  FLEET_LOG_MAX_REPLICA_LENGTH,
  FLEET_LOG_MAX_STACK_LENGTH,
  FleetLogLevel,
  isFleetLogKeptLevel,
  readFleetLogLevel,
  truncateFleetLogText,
} from "../../../Types/Fleet/FleetLog";
import { JSONObject } from "../../../Types/JSON";

/*
 * WHAT A GLOBAL PROBE'S OR THE GLOBAL RUNNER'S CHECK-IN SAYS OF ITS OWN
 * WARNINGS AND ERRORS (#12827).
 *
 * A global probe or the global Runner has no Valkey of its own, so OneUptime
 * Health > Diagnostic Logs hears of its lines through its check-in: each
 * carries the warning and error lines it logged since the last check-in
 * the server answered (at most CHECK_IN_LOG_LINES_MAX, the latest), read
 * from the logger's ring buffer, already redacted as its own log is. A
 * check-in that fails sends them again with the next.
 *
 * Only a global probe or the global Runner sends them: a project's own
 * probe or Runner runs on its project's machines, and its lines stay there.
 */
export class CheckInLogLineSender {
  // The logger's count of lines up to which a check-in the server answered carried them.
  private sentUpTo: number = 0;

  // The count up to which the check-in on its way read them.
  private readUpTo: number | null = null;

  /*
   * What a check-in carries of the lines logged since the last one the
   * server answered: CHECK_IN_LOG_LINES_FIELD, or nothing when there are
   * none. Never throws.
   */
  public read(hostname: string): JSONObject {
    try {
      const count: number = logger.getRecordedCount();
      const lines: Array<CheckInLogLine> = [];

      for (const entry of logger.getRecentLogsSince(this.sentUpTo)) {
        const line: CheckInLogLine | null = CheckInLogLineSender.lineOf(entry);

        if (line) {
          lines.push(line);
        }
      }

      this.readUpTo = count;

      const name: string = truncateFleetLogText(
        hostname.trim(),
        FLEET_LOG_MAX_REPLICA_LENGTH,
      );

      if (lines.length === 0 || !name) {
        return {};
      }

      const sent: CheckInLogLines = {
        hostname: name,
        lines: lines.slice(-CHECK_IN_LOG_LINES_MAX),
      };

      return { [CHECK_IN_LOG_LINES_FIELD]: sent as unknown as JSONObject };
    } catch {
      return {};
    }
  }

  /*
   * The server answered the check-in that carried them: the next carries
   * only what was logged after.
   */
  public markSent(): void {
    if (this.readUpTo !== null) {
      this.sentUpTo = this.readUpTo;
      this.readUpTo = null;
    }
  }

  private static lineOf(entry: RecentLogEntry): CheckInLogLine | null {
    const level: FleetLogLevel | null = readFleetLogLevel(entry.level);

    if (!level || !isFleetLogKeptLevel(level)) {
      return null;
    }

    return {
      time: entry.time,
      level: level,
      reference: entry.reference || null,
      message: truncateFleetLogText(
        entry.message,
        FLEET_LOG_MAX_MESSAGE_LENGTH,
      ),
      stack: entry.stack
        ? truncateFleetLogText(entry.stack, FLEET_LOG_MAX_STACK_LENGTH)
        : null,
    };
  }
}

const CheckInLogLineSenderInstance: CheckInLogLineSender =
  new CheckInLogLineSender();

export default CheckInLogLineSenderInstance;
