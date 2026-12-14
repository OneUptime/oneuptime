/**
 * Both status-page HTML renderers must apply the fallback-only CSP before
 * doing the status-page lookup. Applying it afterwards would leave the
 * generic fallback document unprotected whenever that lookup throws.
 *
 * Importing either renderer starts a server, so this follows the established
 * source-wiring convention used by SearchEngineIndexingWiring.test.ts.
 */
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

const REPO_ROOT: string = path.join(__dirname, "..", "..", "..", "..");

function readRustSpa(): string {
  return fs
    .readFileSync(
      path.join(
        REPO_ROOT,
        "rust",
        "crates",
        "ou-frontend-host",
        "src",
        "spa.rs",
      ),
      "utf8",
    )
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

const spaCode: string = readRustSpa();

describe("status-page CSP wiring in the Rust frontend host", () => {
  it("defines the shared fallback CSP policy and document path helper", () => {
    expect(spaCode).toContain("pub const STATUS_PAGE_FALLBACK_CSP: &str =");
    expect(spaCode).toContain(
      "pub fn is_status_page_fallback_document_path(path: &str) -> bool",
    );
  });

  it("applies the fallback CSP while preparing the status-page index document", () => {
    expect(spaCode).toContain(
      "if is_status_page_fallback_document_path(request_path) {",
    );
    expect(spaCode).toContain(
      "HeaderValue::from_static(STATUS_PAGE_FALLBACK_CSP)",
    );
  });

  it("applies the policy before the status-page lookup can fail", () => {
    const policyCall: number = spaCode.indexOf(
      "HeaderValue::from_static(STATUS_PAGE_FALLBACK_CSP)",
    );
    const dataLookup: number = spaCode.indexOf(
      "resolve_status_page(id_or_host, is_preview_path)",
    );

    expect(policyCall).toBeGreaterThan(-1);
    expect(dataLookup).toBeGreaterThan(-1);
    expect(policyCall).toBeLessThan(dataLookup);
  });
});
