import { describe, expect, it } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";

const FEATURE_SET: string = path.join(__dirname, "..", "..", "FeatureSet");
const REPO_ROOT: string = path.join(__dirname, "..", "..", "..", "..");
const COMMON_UI: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "Common",
  "UI",
);

function readCode(...relativeParts: Array<string>): string {
  return fs
    .readFileSync(path.join(FEATURE_SET, ...relativeParts), "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

describe("Status Page authentication handoff", () => {
  const masterPage: string = readCode(
    "StatusPage",
    "src",
    "Components",
    "MasterPage",
    "MasterPage.tsx",
  );
  const loginUtil: string = readCode("StatusPage", "src", "Utils", "Login.ts");
  const loginCodeUtil: string = readCode(
    "StatusPage",
    "src",
    "Utils",
    "LoginCode.ts",
  );
  /*
   * Rendered, not read as raw template text. The no-referrer tag and the
   * token-scrubbing bootstrap reach this page through an include of the shared
   * Common/Server/Views/Partials/SensitiveUrlToken partial, so a text-only read
   * sees the include directive and none of what it contributes — and the
   * ordering asserted below is an ordering in the page a browser actually
   * receives. `filename` is what lets ejs resolve that relative include.
   */
  const indexTemplatePath: string = path.join(
    FEATURE_SET,
    "StatusPage",
    "views",
    "index.ejs",
  );
  const statusPageIndex: string = ejs
    .render(
      fs.readFileSync(indexTemplatePath, "utf8"),
      { title: "Acme Status", enableGoogleTagManager: true },
      { filename: indexTemplatePath },
    )
    .replace(/\s+/g, " ");
  const authRouter: string = readRustModuleSource(
    path.join(REPO_ROOT, "rust", "crates", "ou-auth", "src", "router"),
  )
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
  const overview: string = readCode(
    "StatusPage",
    "src",
    "Pages",
    "Overview",
    "Overview.tsx",
  );
  const statusPageUtil: string = readCode(
    "StatusPage",
    "src",
    "Utils",
    "StatusPage.ts",
  );

  it("contains no client-side JWT decoder", () => {
    expect(
      fs.existsSync(path.join(COMMON_UI, "Utils", "JsonWebToken.ts")),
    ).toBe(false);
    expect(masterPage).not.toContain("JSONWebToken");
    expect(masterPage).not.toContain('getQueryStringByName("redirectUrl")');
  });

  it("exchanges the opaque code with the destination-origin server", () => {
    expect(masterPage).toContain("LOGIN_CODE_EXCHANGE_API_URL");
    expect(masterPage).toContain("LoginCodeUtil.consume()");
    expect(loginCodeUtil).toContain('getQueryStringByName("loginCode")');
    expect(masterPage).toContain("LoginUtil.login({ user })");
    expect(masterPage).toContain(
      "Navigation.setQueryString({ loginCode: null, token: null })",
    );
  });

  it("scrubs bearer credentials before loading assets or analytics", () => {
    const capture: number = statusPageIndex.indexOf(
      'searchParams.get("loginCode")',
    );
    const scrub: number = statusPageIndex.indexOf(
      'searchParams.delete("loginCode")',
    );
    const firstExternalScript: number = statusPageIndex.indexOf(
      '<script src="/status-page/env.js">',
    );

    expect(statusPageIndex).toContain(
      '<meta name="referrer" content="no-referrer" />',
    );
    expect(capture).toBeGreaterThan(-1);
    expect(scrub).toBeGreaterThan(capture);
    expect(firstExternalScript).toBeGreaterThan(scrub);
    expect(statusPageIndex).toContain(
      "__ONEUPTIME_STATUS_PAGE_LOGIN_HANDOFF_PENDING__",
    );
  });

  it("treats an invalid callback as bad input without logging out a valid session", () => {
    expect(authRouter).toContain(
      'let spent = "This sign-in link is not valid or has expired."; AuthError::BadData(match kind { PrivateResourceKind::StatusPage => spent.to_string(),',
    );
    expect(masterPage).not.toContain("PageMap.LOGOUT");
    expect(masterPage).not.toContain("PageMap.PREVIEW_LOGOUT");
    expect(masterPage).toContain("Navigation.navigate(overviewRoute");
  });

  it("never installs an authentication cookie from browser-controlled data", () => {
    expect(loginUtil).not.toContain("Cookie.setItem");
    expect(loginUtil).not.toContain("user-token-");
    expect(loginUtil).not.toContain("token:");
  });

  it("SAML and OIDC callbacks emit a short-lived login code with no-cache headers rather than an access token", () => {
    const redirectFn: string =
      authRouter
        .split("async fn issue_private_sso_login_code_redirect(")[1]
        ?.split("fn private_field<")[0] || "";

    expect(redirectFn).toContain("generate_opaque_token()");
    expect(redirectFn).toContain("Duration::from_secs(300)");
    expect(redirectFn).toContain("loginCode={code}");
    expect(redirectFn).not.toContain("token=");
    expect(redirectFn).toContain(
      "message_page::set_no_cache_headers(&mut redirect)",
    );
    expect(authRouter).toContain(
      '"/status-page-idp-login/{statusPageId}/{statusPageSsoId}"',
    );
    expect(authRouter).toContain(
      '"/status-page-oidc-callback/{statusPageId}/{statusPageOidcId}"',
    );
  });

  /*
   * Single sign-on keeps where the visitor was going for the round trip to
   * their identity provider; the overview takes it on the way back in. What
   * comes out of storage is checked again as it is taken - storage is
   * something another script on the origin could have written - and it is
   * kept for this tab and this page only (#5277), never under one name in
   * localStorage that any tab's overview, on any status page, took.
   */
  it("revalidates the stored post-login redirect at its final consumer", () => {
    const take: number = statusPageUtil.indexOf(
      "public static takeSignInRedirect(): string | null {",
    );
    const read: number = statusPageUtil.indexOf(
      "window.sessionStorage.getItem(storageKey)",
      take,
    );
    const validation: number = statusPageUtil.indexOf(
      "return StatusPageUtil.getSafeRedirectPath(redirectPath);",
      read,
    );

    expect(take).toBeGreaterThan(-1);
    expect(read).toBeGreaterThan(take);
    expect(validation).toBeGreaterThan(read);

    const taken: number = overview.indexOf(
      "const signInRedirectPath: string | null = StatusPageUtil.takeSignInRedirect();",
    );
    const navigation: number = overview.indexOf(
      "Navigation.navigate(new Route(signInRedirectPath))",
    );

    expect(taken).toBeGreaterThan(-1);
    expect(navigation).toBeGreaterThan(taken);
    expect(overview).not.toContain('LocalStorage.getItem("redirectUrl")');
    expect(overview).not.toContain(
      "Navigation.navigate(new Route(redirectUrl))",
    );
  });
});
