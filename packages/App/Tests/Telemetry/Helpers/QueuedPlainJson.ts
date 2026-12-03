import { expect } from "@jest/globals";
import zlib from "zlib";
import { binaryToBase64Replacer } from "../../../FeatureSet/Telemetry/Utils/BinaryToBase64Replacer";

/*
 * A job a producer queued with a body it built itself as OTLP JSON
 * (#12283). The job says so (bodyIsPlainJson), and nothing in its body is
 * something binaryToBase64Replacer would rewrite. So the plain
 * JSON.stringify the queue now writes it with stores the very bytes the
 * replacer stored.
 */
export function expectQueuedAsPlainJson(job: unknown): void {
  expect(job).toEqual(expect.any(Object));

  const request: { body?: unknown; bodyIsPlainJson?: unknown } = job as {
    body?: unknown;
    bodyIsPlainJson?: unknown;
  };

  expect(request.bodyIsPlainJson).toBe(true);

  const plain: string = JSON.stringify(request.body);

  expect(plain).toBe(JSON.stringify(request.body, binaryToBase64Replacer));

  // A body with something in it: an empty one would prove nothing.
  expect(plain.length).toBeGreaterThan(40);
}

// A job as the queue was handed it by a producer that queues staged JSON.
export interface StagedProfileJob {
  // The body, as stored.
  stored: Buffer;
  // The JSON it decodes to.
  json: string;
  contentType: string | undefined;
  contentEncoding: string | undefined;
  // The size the ingestion budget, and the worker, count it at.
  ingestBytes: number | undefined;
}

/*
 * A job whose OTLP JSON a translation thread built and staged (#12286), as
 * Pyroscope's profiles are queued: the very text the queue wrote for the
 * object it was handed before (#12283) - a plain JSON.stringify, which is
 * the replacer's text, with nothing in it to rewrite - zstd-coded, labelled
 * as JSON, and counted at the JSON's size, as the queue counted it then.
 */
export function expectQueuedAsStagedJson(job: StagedProfileJob): void {
  expect(job.contentType).toBe("application/json");
  expect(job.contentEncoding).toBe("zstd");
  expect(
    zlib
      .zstdDecompressSync(job.stored as unknown as Uint8Array)
      .toString("utf8"),
  ).toBe(job.json);

  const parsed: unknown = JSON.parse(job.json);

  expect(job.json).toBe(JSON.stringify(parsed));
  expect(job.json).toBe(JSON.stringify(parsed, binaryToBase64Replacer));
  expect(job.ingestBytes).toBe(Buffer.byteLength(job.json));

  // A body with something in it: an empty one would prove nothing.
  expect(job.json.length).toBeGreaterThan(40);
}
