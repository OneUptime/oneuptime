/**
 * The status-page HTML renderer must apply the fallback-only CSP to every
 * status-page index document it renders, including the generic fallback
 * document when the status-page lookup returns no data.
 *
 * Importing the renderer starts a server, so this follows the established
 * source-wiring convention used by SearchEngineIndexingWiring.test.ts.
 */
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

const REPO_ROOT: string = path.join(__dirname, "..", "..", "..", "..");

function readSquashedRust(...relativeParts: Array<string>): string {
  return fs
    .readFileSync(path.join(REPO_ROOT, ...relativeParts), "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

const policiesCode: string = readSquashedRust(
  "rust",
  "crates",
  "ou-security",
  "src",
  "http_guards",
  "policies.rs",
);
const publicPagesCode: string = readSquashedRust(
  "rust",
  "crates",
  "ou-app",
  "src",
  "frontend",
  "public_pages.rs",
);

describe("status-page CSP wiring in the Rust frontend host", () => {
  it("defines the shared fallback CSP policy and document path helper", () => {
    expect(policiesCode).toContain(
      "pub const STATUS_PAGE_FALLBACK_CSP: &str =",
    );
    expect(policiesCode).toContain(
      "pub fn is_fallback_document_path(path: &str) -> bool",
    );
  });

  it("applies the fallback CSP while preparing the status-page index document", () => {
    expect(policiesCode).toContain(
      "if Self::is_fallback_document_path(path) {",
    );
    expect(policiesCode).toContain(
      "HeaderValue::from_static(STATUS_PAGE_FALLBACK_CSP)",
    );
    expect(publicPagesCode).toContain(
      "StatusPageContentSecurityPolicy::apply(path, headers);",
    );
  });

  it("applies the policy to fallback documents too, not only when the lookup succeeds", () => {
    const fallbackBranch: number = publicPagesCode.indexOf(
      "None => ( StatusCode::OK, StatusPageHead::fallback(rss_feed_path, preview.is_none()), )",
    );
    const policyCall: number = publicPagesCode.indexOf(
      "StatusPageContentSecurityPolicy::apply(path, headers);",
    );

    expect(fallbackBranch).toBeGreaterThan(-1);
    expect(policyCall).toBeGreaterThan(-1);
    expect(fallbackBranch).toBeLessThan(policyCall);
  });
});
