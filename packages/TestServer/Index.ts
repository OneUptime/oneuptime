import http from "http";
import Sleep from "Common/Types/Sleep";
import { JSONObject } from "Common/Types/JSON";

interface TestServerState {
  responseCode: number;
  responseTime: number;
  responseBody: string;
  responseType: string;
  responseHeaders: Record<string, string>;
}

const state: TestServerState = {
  responseCode: 200,
  responseTime: 0,
  responseBody: "",
  responseType: "JSON",
  responseHeaders: {},
};

const readBody: (req: http.IncomingMessage) => Promise<string> = (
  req: http.IncomingMessage,
): Promise<string> => {
  return new Promise(
    (resolve: (value: string) => void, reject: (reason?: unknown) => void) => {
      const chunks: Array<Buffer> = [];
      req.on("data", (chunk: Buffer) => {
        chunks.push(chunk);
      });
      req.on("end", () => {
        resolve(Buffer.concat(chunks).toString("utf8"));
      });
      req.on("error", reject);
    },
  );
};

const server: http.Server = http.createServer(
  async (
    req: http.IncomingMessage,
    res: http.ServerResponse,
  ): Promise<void> => {
    try {
      const urlPath: string = (req.url || "/").split("?")[0] || "/";

      if (
        urlPath === "/status" ||
        urlPath === "/status/live" ||
        urlPath === "/status/ready"
      ) {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ status: "ok" }));
        return;
      }

      if (
        req.method === "POST" &&
        (urlPath === "/settings" || urlPath === "/test-server/settings")
      ) {
        const raw: string = await readBody(req);
        const data: JSONObject = raw ? (JSON.parse(raw) as JSONObject) : {};

        state.responseType =
          typeof data["responseType"] === "string"
            ? data["responseType"]
            : "JSON";
        state.responseCode =
          typeof data["responseCode"] === "number" ? data["responseCode"] : 200;
        state.responseTime =
          typeof data["responseTime"] === "number" ? data["responseTime"] : 0;
        state.responseBody =
          typeof data["responseBody"] === "string" ? data["responseBody"] : "";

        const rawHeaders: unknown = data["responseHeaders"];
        if (typeof rawHeaders === "string" && rawHeaders.trim()) {
          state.responseHeaders = JSON.parse(rawHeaders) as Record<
            string,
            string
          >;
        } else if (rawHeaders && typeof rawHeaders === "object") {
          state.responseHeaders = rawHeaders as Record<string, string>;
        } else {
          state.responseHeaders = {};
        }

        res.writeHead(200, { "Content-Type": "application/json" });
        res.end("{}");
        return;
      }

      if (urlPath === "/" || urlPath === "/test-server") {
        if (state.responseTime > 0) {
          await Sleep.sleep(state.responseTime);
        }

        res.writeHead(state.responseCode, state.responseHeaders);
        res.end(state.responseBody);
        return;
      }

      res.writeHead(404, { "Content-Type": "text/plain" });
      res.end("Not Found");
    } catch (err) {
      res.writeHead(500, { "Content-Type": "application/json" });
      res.end(
        JSON.stringify({
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    }
  },
);

const port: number = Number.parseInt(process.env["PORT"] || "3800", 10);

server.listen(port, () => {
  // eslint-disable-next-line no-console
  console.log(`TestServer listening on port ${port}`);
});
