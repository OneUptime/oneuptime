import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

const PACKAGES_ROOT: string = path.resolve(__dirname, "../../..");
const REPO_ROOT: string = path.resolve(PACKAGES_ROOT, "..");
const APP_ROOT: string = path.join(PACKAGES_ROOT, "App");

const FRONTENDS: Array<{ name: string; route: string; view: string }> = [
  { name: "accounts", route: "/accounts", view: "Accounts" },
  { name: "dashboard", route: "/dashboard", view: "Dashboard" },
  { name: "admin", route: "/admin", view: "AdminDashboard" },
  { name: "status-page", route: "/status-page", view: "StatusPage" },
  {
    name: "public-dashboard",
    route: "/public-dashboard",
    view: "PublicDashboard",
  },
];

function read(filePath: string): string {
  return fs.readFileSync(filePath, "utf8");
}

function withoutLineComments(source: string): string {
  return source.replace(/\/\/.*$/gm, " ");
}

const rustSpaSource: string = withoutLineComments(
  readRustModuleSource(
    path.join(REPO_ROOT, "rust", "crates", "ou-frontend-host", "src", "spa.rs"),
  ),
);
const rustAppFrontendSource: string = withoutLineComments(
  read(
    path.join(
      REPO_ROOT,
      "rust",
      "crates",
      "ou-app",
      "src",
      "frontend",
      "mod.rs",
    ),
  ),
);

describe("all frontend env.js routes use the hardened serializer", () => {
  test("the Rust frontend host registers exactly the five shipped frontend prefixes", () => {
    const routePrefixBlock: string =
      rustSpaSource
        .split("pub fn route_prefix(self) -> &'static str {")[1]
        ?.split("\n    }")[0] || "";
    const configuredPrefixes: Array<string> = [
      ...routePrefixBlock.matchAll(/[=]> "([^"]+)"/g),
    ].map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(configuredPrefixes.sort()).toEqual(
      FRONTENDS.map((frontend: { route: string }): string => {
        return frontend.route;
      }).sort(),
    );
  });

  test("the Rust frontend host derives every env.js route from its registered prefix", () => {
    expect(rustSpaSource).toContain('if path == format!("{prefix}/env.js") {');
    expect(rustSpaSource).toContain("return self.env_js_response();");
    expect(rustAppFrontendSource).toContain('if rest == "/env.js" {');
    expect(rustAppFrontendSource).toContain(
      "return Some(self.env_js(frontend.carries_help_and_support()).await);",
    );
  });

  test("both /env.js and inline scripts use the shared hardened serializer", () => {
    expect(rustSpaSource).toContain(
      "frontend_environment_script(&self.public_env_json().to_string())",
    );
    expect(rustSpaSource).toContain(
      "frontend_environment_script(&inline_script_json(&self.public_env_json()))",
    );
    expect(rustSpaSource).toContain("self.render_inline_env_js()");
  });

  test("the env.js response helper makes every env.js route private and non-cacheable", () => {
    expect(rustSpaSource).toContain(
      'pub const FRONTEND_ENVIRONMENT_CACHE_CONTROL: &str = "private, no-store, no-cache, must-revalidate";',
    );
    expect(rustSpaSource).toContain(
      "(header::CACHE_CONTROL, FRONTEND_ENVIRONMENT_CACHE_CONTROL)",
    );
    expect(rustSpaSource).toContain('(header::PRAGMA, "no-cache")');
    expect(rustSpaSource).toContain(
      '(header::X_CONTENT_TYPE_OPTIONS, "nosniff")',
    );
  });

  test.each(FRONTENDS)(
    "$route index page loads only its own env.js route",
    (frontend: { name: string; route: string; view: string }) => {
      const template: string = read(
        path.join(APP_ROOT, "FeatureSet", frontend.view, "views", "index.ejs"),
      );
      const envScripts: Array<string> = [
        ...template.matchAll(/<script\s+src="([^"]*env\.js)"/g),
      ].map((match: RegExpMatchArray): string => {
        return match[1] as string;
      });

      expect(envScripts).toEqual([`${frontend.route}/env.js`]);
    },
  );

  test("backend OTLP environment variables and header credentials are explicitly denied from frontend env", () => {
    const denyBlock: string =
      rustSpaSource
        .split("pub const FRONTEND_ENV_DENY_LIST: &[&str] = &[")[1]
        ?.split("];")[0] || "";

    expect(denyBlock).toContain('"OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT"');
    expect(denyBlock).toContain('"OPENTELEMETRY_EXPORTER_OTLP_HEADERS"');
    expect(rustSpaSource).toContain("pub fn is_otlp_headers_variable(");
  });
});
