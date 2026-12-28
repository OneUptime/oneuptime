import http from "http";
import zlib from "zlib";

/*
 * One request, sent with only the headers given, and its answer's bytes as
 * they came over the wire. fetch adds an Accept-Encoding of its own and
 * undoes the answer's Content-Encoding, which hides what a test of the
 * encoding has to see.
 */

export interface RawAnswer {
  status: number;
  headers: http.IncomingHttpHeaders;
  // The body as it came, before any Content-Encoding is undone.
  bytes: Buffer;
}

export const rawRequest: (
  origin: string,
  address: string,
  options?: { method?: string; headers?: http.OutgoingHttpHeaders },
) => Promise<RawAnswer> = (
  origin: string,
  address: string,
  options?: { method?: string; headers?: http.OutgoingHttpHeaders },
): Promise<RawAnswer> => {
  return new Promise<RawAnswer>(
    (resolve: (answer: RawAnswer) => void, reject: (error: Error) => void) => {
      const request: http.ClientRequest = http.request(
        `${origin}${address}`,
        {
          method: options?.method || "GET",
          headers: options?.headers || {},
          // Each request on a connection of its own, closed when it is done.
          agent: false,
        },
        (res: http.IncomingMessage): void => {
          const chunks: Array<Buffer> = [];

          res.on("data", (chunk: Buffer): void => {
            chunks.push(chunk);
          });
          res.on("end", (): void => {
            resolve({
              status: res.statusCode || 0,
              headers: res.headers,
              bytes: Buffer.concat(chunks),
            });
          });
          res.on("error", reject);
        },
      );

      request.on("error", reject);
      request.end();
    },
  );
};

// The answer's text, with a gzip Content-Encoding undone.
export const textOf: (answer: RawAnswer) => string = (
  answer: RawAnswer,
): string => {
  return answer.headers["content-encoding"] === "gzip"
    ? zlib.gunzipSync(answer.bytes).toString("utf8")
    : answer.bytes.toString("utf8");
};
