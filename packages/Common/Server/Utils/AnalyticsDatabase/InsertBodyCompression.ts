import { Readable, Transform, pipeline } from "stream";
import zlib from "zlib";

/*
 * HOW A TELEMETRY INSERT'S BODY GOES TO CLICKHOUSE (#12228).
 *
 * @clickhouse/client gzips a request body at zlib's default level, 6,
 * whenever request compression is on, and it was on for every pool,
 * including the ingest pool that every telemetry insert goes through. On a
 * 30 MiB batch of spans that is about 150 ms of the writer's CPU, on one of
 * libuv's four threads, and ClickHouse inflates it again. When ClickHouse
 * runs on the same host, as it does in the compose files, the bytes never
 * leave the machine.
 *
 * Insert bodies are now compressed here, and go through a client that sends
 * them with their Content-Encoding and leaves them alone
 * (ClickhouseDatabase.getInsertBodyClient):
 *
 *   - zstd, level 1, the default. On a 30 MiB batch of spans it took 20 ms
 *     of CPU where gzip-6 took 150 ms, and sent 25% fewer bytes. ClickHouse
 *     spent the same CPU on the insert, within noise.
 *   - gzip, level 1, for a proxy in front of ClickHouse that cannot read
 *     zstd: about 70 ms, and 40% more bytes than gzip-6.
 *   - none: the body as it is.
 *
 * CLICKHOUSE_INSERT_COMPRESSION picks one; anything but gzip or none means
 * zstd. CLICKHOUSE_COMPRESSION_REQUEST=false, which turns compression off
 * for every request, turns it off for inserts too. The compose files set it
 * by default, because their ClickHouse runs on the same host. The Helm chart
 * sets neither variable, so its inserts go as zstd.
 */
export type InsertBodyCompression = "zstd" | "gzip" | "none";

export const INSERT_BODY_COMPRESSION_VARIABLE: string =
  "CLICKHOUSE_INSERT_COMPRESSION";

export const REQUEST_COMPRESSION_VARIABLE: string =
  "CLICKHOUSE_COMPRESSION_REQUEST";

export const INSERT_BODY_ZSTD_LEVEL: number = 1;

export const INSERT_BODY_GZIP_LEVEL: number = 1;

// Node has had zstd since 22.15 and 23.8; the images run 26.
export function isZstdAvailable(): boolean {
  return typeof zlib.createZstdCompress === "function";
}

// Read as ClickhouseConfig reads CLICKHOUSE_COMPRESSION_REQUEST: on unless it says false, 0 or no.
function isTurnedOff(value: string | undefined): boolean {
  const raw: string = (value || "").trim().toLowerCase();
  return raw === "false" || raw === "0" || raw === "no";
}

export function readInsertBodyCompression(
  env: Record<string, string | undefined> = process.env,
): InsertBodyCompression {
  if (isTurnedOff(env[REQUEST_COMPRESSION_VARIABLE])) {
    return "none";
  }

  const raw: string = (env[INSERT_BODY_COMPRESSION_VARIABLE] || "")
    .trim()
    .toLowerCase();

  if (raw === "gzip" || raw === "none") {
    return raw;
  }

  return isZstdAvailable() ? "zstd" : "gzip";
}

// The Content-Encoding header for a body compressed this way, or null for a body sent as it is.
export function getContentEncoding(
  compression: InsertBodyCompression,
): string | null {
  return compression === "none" ? null : compression;
}

// The body, compressed as `compression` says, as it streams.
export function compressInsertBody(
  body: Readable,
  compression: InsertBodyCompression,
): Readable {
  if (compression === "none") {
    return body;
  }

  const compressor: Transform =
    compression === "zstd"
      ? zlib.createZstdCompress({
          params: {
            [zlib.constants.ZSTD_c_compressionLevel]: INSERT_BODY_ZSTD_LEVEL,
          },
        })
      : zlib.createGzip({ level: INSERT_BODY_GZIP_LEVEL });

  /*
   * If the body fails, the compressor is destroyed with its error, and the
   * request the client pipes the compressor into fails with it. If the
   * request fails first, the client destroys the compressor, and the
   * pipeline destroys the body.
   */
  return pipeline(body, compressor, (): void => {
    return;
  });
}
