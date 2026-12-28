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

function withoutCommentsAndSquashed(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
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
const rustAppFrontendSquashed: string = withoutCommentsAndSquashed(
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
const rustAppFrontendEnvSquashed: string = withoutCommentsAndSquashed(
  read(
    path.join(
      REPO_ROOT,
      "rust",
      "crates",
      "ou-app",
      "src",
      "frontend",
      "env.rs",
    ),
  ),
);
const rustAppHttpSource: string = withoutLineComments(
  read(path.join(REPO_ROOT, "rust", "crates", "ou-app", "src", "http.rs")),
);

describe("all frontend env.js routes use the hardened serializer", () => {
  test("the Rust frontend host registers exactly the five shipped frontend prefixes", () => {
    const routePrefixBlock: string =
      rustAppFrontendSource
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
    expect(rustAppFrontendSource).toContain(
      "let prefix = site.frontend.route_prefix();",
    );
    expect(rustAppFrontendSource).toContain(
      "let Some(rest) = path.strip_prefix(prefix) else {",
    );
    expect(rustAppFrontendSource).toContain('if rest == "/env.js" {');
    expect(rustAppFrontendSource).toContain(
      "return Some(self.env_js(frontend.carries_help_and_support()).await);",
    );
  });

  test("both /env.js and inline scripts use the shared hardened serializer", () => {
    expect(rustAppFrontendEnvSquashed).toMatch(
      /frontend_environment_script\(\s*&Value::Object\(self\.variables_for\(include_help_and_support\)\.await\)\.to_string\(\),?\s*\)/,
    );
    expect(rustAppFrontendEnvSquashed).toMatch(
      /frontend_environment_script\(\s*&inline_script_json\(\s*&Value::Object\(\s*self\.variables_for\(include_help_and_support\)\.await,?\s*\)\s*\)\s*\)/,
    );
    expect(rustAppFrontendSquashed).toMatch(
      /self\s*\.environment\s*\.script_for\(include_help_and_support\)\s*\.await/,
    );
    expect(rustAppFrontendSquashed).toMatch(
      /self\s*\.environment\s*\.inline_script_for\(include_help_and_support\)\s*\.await/,
    );
  });

  test("the env.js response helper makes every env.js route private and non-cacheable", () => {
    expect(rustSpaSource).toContain(
      'pub const FRONTEND_ENVIRONMENT_CACHE_CONTROL: &str = "private, no-store, no-cache, must-revalidate";',
    );
    expect(rustAppFrontendSource).toContain(
      "set_environment_cache_headers(response.headers_mut());",
    );
    expect(rustAppFrontendSquashed).toContain(
      "headers.insert( CACHE_CONTROL, HeaderValue::from_static(FRONTEND_ENVIRONMENT_CACHE_CONTROL), );",
    );
    expect(rustAppFrontendSource).toContain(
      'headers.insert(PRAGMA, HeaderValue::from_static("no-cache"));',
    );
    expect(rustAppFrontendSource).toContain(
      'headers.insert(EXPIRES, HeaderValue::from_static("0"));',
    );
    expect(rustAppHttpSource).toContain(
      "middleware::from_fn_with_state(settings, default_headers)",
    );
    expect(rustAppHttpSource).toContain(
      'headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));',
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
