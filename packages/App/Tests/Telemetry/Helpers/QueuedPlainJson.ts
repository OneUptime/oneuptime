import { expect } from "@jest/globals";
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
