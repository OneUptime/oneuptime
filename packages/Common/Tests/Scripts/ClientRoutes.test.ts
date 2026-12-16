import { describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import path from "path";
import {
  CLIENT_ROUTES_FILE,
  ClientRouteReader,
  SourceFileInfo,
  readRustSource,
  readTypeScriptSource,
} from "../../Scripts/ClientRoutes/ClientRoutes";

/*
 * The routes the clients in this repository call (#14411), as
 * Scripts/ClientRoutes/ClientRoutes.ts reads them from their sources and
 * `npm run generate-client-routes` writes them for ou-app's client_routes
 * test, which requests each from the composed server. The file must be what
 * the clients call now: a page that calls a route the server does not serve
 * fails that test once the file names it.
 */

const COMMON: string = path.resolve(__dirname, "..", "..");
const ROOT: string = path.resolve(COMMON, "..", "..");

/*
 * Runs the TypeScript module the first argument names, transpiling each
 * TypeScript module as it is required, as ts-node --transpile-only does.
 */
const TRANSPILE_ON_REQUIRE: string = [
  'const fs = require("fs");',
  'const ts = require("typescript");',
  'require.extensions[".ts"] = (module, filename) => {',
  '  const output = ts.transpileModule(fs.readFileSync(filename, "utf8"), {',
  "    compilerOptions: {",
  "      module: ts.ModuleKind.CommonJS,",
  "      target: ts.ScriptTarget.ES2022,",
  "      esModuleInterop: true,",
  "    },",
  "    fileName: filename,",
  "  });",
  "  module._compile(output.outputText, filename);",
  "};",
  "require(process.argv[1]);",
].join("\n");

// The routes a client source of these lines calls, as "METHOD path".
const routesOf: (lines: Array<string>) => {
  routes: Array<string>;
  unresolved: Array<string>;
} = (
  lines: Array<string>,
): { routes: Array<string>; unresolved: Array<string> } => {
  const reader: ClientRouteReader = new ClientRouteReader(ROOT);
  const file: string = path.join(ROOT, "packages/Example/src/Example.ts");
  reader.setClientFiles([file]);
  const info: SourceFileInfo = reader.parse(file, lines.join("\n"));
  const read: {
    found: Array<{ method: string; path: string }>;
    unresolved: Array<string>;
  } = readTypeScriptSource(reader, info);

  return {
    routes: Array.from(
      new Set(
        read.found.map((found: { method: string; path: string }) => {
          return `${found.method} ${found.path}`;
        }),
      ),
    ).sort(),
    unresolved: read.unresolved,
  };
};

// The lines that make the API's base URLs, as Common/UI/Config does.
const BASES: Array<string> = [
  'const APP_API_URL: URL = new URL(HTTP_PROTOCOL, HOST, new Route("/api"));',
  'const IDENTITY_URL: URL = new URL(HTTP_PROTOCOL, HOST, new Route("/identity"));',
];

describe("the routes the clients call", () => {
  test("a URL built on an API base is read with the method it is sent with", () => {
    expect(
      routesOf([
        ...BASES,
        "export const load = async (incidentId: ObjectID): Promise<void> => {",
        "  await API.post({",
        "    url: URL.fromString(APP_API_URL.toString()).addRoute(",
        "      `/incident/${incidentId.toString()}/notes`,",
        "    ),",
        "    data: {},",
        "  });",
        '  await API.get({ url: URL.fromURL(IDENTITY_URL).addRoute("/sessions") });',
        "};",
      ]).routes,
    ).toEqual(["GET /identity/sessions", "POST /api/incident/{}/notes"]);
  });

  test("a helper's path is read where it is called, and its base is no call", () => {
    expect(
      routesOf([
        ...BASES,
        "const usage = async (apiPath: string, id: ObjectID): Promise<void> => {",
        "  await API.get({",
        "    url: URL.fromURL(APP_API_URL).addRoute(apiPath).addRoute(`/${id.toString()}/usage`),",
        "  });",
        "};",
        'const MONITOR_PATH: string = "/monitor";',
        "export const monitorUsage = async (id: ObjectID): Promise<void> => {",
        "  await usage(MONITOR_PATH, id);",
        '  await usage("/label", id);',
        "};",
      ]).routes,
    ).toEqual(["GET /api/label/{}/usage", "GET /api/monitor/{}/usage"]);
  });

  test("a URL a helper returns is read with the method each caller sends it with", () => {
    expect(
      routesOf([
        ...BASES,
        "const getUrl = (route: string): URL => {",
        "  return URL.fromString(APP_API_URL.toString()).addRoute(",
        "    new Route(`/workspace-user-group${route}`),",
        "  );",
        "};",
        "export const available = async (): Promise<void> => {",
        '  const url: URL = getUrl("/available").addQueryParam("q", "x");',
        "  await API.get({ url });",
        "};",
        "export const sync = async (id: ObjectID): Promise<void> => {",
        "  await API.post({ url: getUrl(`/sync/${id.toString()}`), data: {} });",
        "};",
      ]).routes,
    ).toEqual([
      "GET /api/workspace-user-group/available",
      "POST /api/workspace-user-group/sync/{}",
    ]);
  });

  test("a table's entries, a string's placeholder and a typed property are read", () => {
    expect(
      routesOf([
        ...BASES,
        'enum Kind { Incident = "incident", Alert = "alert" }',
        "const PATHS: Record<Kind, string> = {",
        '  [Kind.Incident]: "/incident",',
        '  [Kind.Alert]: "/alert",',
        "};",
        'const REFRESH: string = "/network-device/:deviceId/refresh";',
        "export const read = async (data: { kind: Kind; recordId: ObjectID }): Promise<void> => {",
        "  await API.get({",
        "    url: URL.fromURL(APP_API_URL).addRoute(`${PATHS[data.kind]}/access/${data.recordId.toString()}`),",
        "  });",
        "  await API.post({",
        '    url: URL.fromURL(APP_API_URL).addRoute(REFRESH.replace(":deviceId", data.recordId.toString())),',
        "  });",
        "  await API.put({ url: URL.fromURL(APP_API_URL).addRoute(`/page/${data.kind}/${data.recordId}`) });",
        "};",
      ]).routes,
    ).toEqual([
      "GET /api/alert/access/{}",
      "GET /api/incident/access/{}",
      "POST /api/network-device/{}/refresh",
      "PUT /api/page/alert/{}",
      "PUT /api/page/incident/{}",
    ]);
  });

  test("a path written whole, as the mobile app writes it, is read without its query", () => {
    expect(
      routesOf([
        'const BASE: string = "/api/alert-owner-team";',
        "export const list = async (skip: number): Promise<void> => {",
        "  await apiClient.post(`${BASE}/get-list?skip=${skip}`, {});",
        '  await apiClient.get("/api/version");',
        "};",
      ]).routes,
    ).toEqual(["GET /api/version", "POST /api/alert-owner-team/get-list"]);
  });

  test("a URL whose path is not in the sources is listed, not guessed", () => {
    const read: { routes: Array<string>; unresolved: Array<string> } = routesOf(
      [
        ...BASES,
        "export const go = async (route: string): Promise<void> => {",
        "  await API.get({ url: URL.fromURL(APP_API_URL).addRoute(new Route(route)) });",
        "};",
      ],
    );
    expect(read.routes).toEqual([]);
    expect(read.unresolved).toEqual([
      "packages/Example/src/Example.ts:4: URL.fromURL(APP_API_URL).addRoute(new Route(route))",
    ]);
  });

  test("the CLI's routes are read outside its tests", () => {
    expect(
      readRustSource(
        "rust/crates/ou-cli/src/client.rs",
        [
          'let version = self.send_json(reqwest::Method::GET, "/api/version").await?;',
          'let path = format!("/api{api_path}/{id}/get-item");',
          'let applied = self.post_api("/api/data-observability/checks/apply", &body).await?;',
          "#[cfg(test)]",
          "mod tests {",
          '    const SEEN: &str = "/api/test-only";',
          "}",
        ].join("\n"),
      ).map((found: { method: string; path: string }) => {
        return `${found.method} ${found.path}`;
      }),
    ).toEqual([
      "GET /api/version",
      "POST /api/data-observability/checks/apply",
    ]);
  });

  test(`${CLIENT_ROUTES_FILE} is what the clients call now`, () => {
    /*
     * As `npm run generate-client-routes -- --check` runs it, in a process
     * of its own: reading every client's sources takes some 2 GB, more than
     * a test worker's heap has to spare.
     */
    const checked: childProcess.SpawnSyncReturns<string> =
      childProcess.spawnSync(
        process.execPath,
        [
          "--max-old-space-size=4096",
          "-e",
          TRANSPILE_ON_REQUIRE,
          path.join(
            COMMON,
            "Scripts",
            "ClientRoutes",
            "GenerateClientRoutes.ts",
          ),
          "--check",
        ],
        { cwd: COMMON, encoding: "utf8" },
      );

    expect(`${checked.stdout}${checked.stderr}`).toContain(
      `${CLIENT_ROUTES_FILE} names every route the clients call.`,
    );
    expect(checked.status).toBe(0);
  }, 300000);
});
