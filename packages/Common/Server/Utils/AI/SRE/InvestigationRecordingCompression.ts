import { promisify } from "util";
import zlib from "zlib";
import { InvestigationRecording } from "../../../../Types/AI/InvestigationRecording";

/*
 * HOW A RECORDING IS STORED (#12381).
 *
 * A recording is mostly telemetry text: JSON rows of logs, metrics and
 * traces. Postgres compresses a large jsonb value itself (TOAST, pglz by
 * default), to about a quarter of its JSON; Brotli takes the same text to
 * about an eighth. So a recording is kept as Brotli in a bytea column
 * (AIRunRecording.compressedRecording), about half of what the same
 * recording took as TOASTed jsonb - and the WAL, replicas and backups that
 * carry the row carry that much less. AIRunRecordingPostgres measures both
 * with pg_column_size.
 *
 * Compressed on the thread pool (zlib's asynchronous calls), never on the
 * event loop: some 40 ms for a recording of a megabyte, once per recorded
 * run.
 */

// Brotli's quality: past 5, each step costs far more time than it saves bytes.
export const RECORDING_BROTLI_QUALITY: number = 5;

/*
 * The most bytes a stored recording may inflate to: far above its caps
 * (Types/AI/InvestigationRecording), so only a value that is no recording
 * of ours reaches it.
 */
export const MAX_INFLATED_RECORDING_BYTES: number = 64 * 1024 * 1024;

const brotliCompress: (
  buffer: zlib.InputType,
  options: zlib.BrotliOptions,
) => Promise<Buffer> = promisify(zlib.brotliCompress);

const brotliDecompress: (
  buffer: zlib.InputType,
  options: zlib.BrotliOptions,
) => Promise<Buffer> = promisify(zlib.brotliDecompress);

export default class InvestigationRecordingCompression {
  // The recording's JSON, compressed as AIRunRecording keeps it.
  public static async compress(
    recording: InvestigationRecording,
  ): Promise<Buffer> {
    const json: Buffer = Buffer.from(JSON.stringify(recording), "utf8");

    return brotliCompress(json, {
      params: {
        [zlib.constants.BROTLI_PARAM_MODE]: zlib.constants.BROTLI_MODE_TEXT,
        [zlib.constants.BROTLI_PARAM_QUALITY]: RECORDING_BROTLI_QUALITY,
        [zlib.constants.BROTLI_PARAM_SIZE_HINT]: json.length,
      },
    });
  }

  /*
   * A stored recording, as JSON: whatever it holds, for the caller to check
   * it is a recording. Throws when it is not Brotli, or inflates past
   * MAX_INFLATED_RECORDING_BYTES, or is not JSON.
   */
  public static async inflate(compressed: Buffer): Promise<unknown> {
    const json: Buffer = await brotliDecompress(compressed, {
      maxOutputLength: MAX_INFLATED_RECORDING_BYTES,
    });

    return JSON.parse(json.toString("utf8"));
  }
}
