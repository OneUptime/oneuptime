import { describe, expect, test } from "@jest/globals";
import path from "path";
import DataAsset from "../../../Models/DatabaseModels/DataAsset";
import {
  DataIssueOutcome,
  MAX_DATA_OBSERVABILITY_ISSUES_PAGE,
} from "../../../Types/DataObservability/DataObservabilityApiTypes";
import RecommendationType from "../../../Types/Recommendation/RecommendationType";
import { readRustModuleSource } from "../../Helpers/RustSource";

/*
 * What the Dashboard and the server both say of dismissing Data
 * Observability's issues (#14495), held to each other.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");

const WHO_MAY_DISMISS: RegExp =
  /const DATA_OBSERVABILITY_OPERATE: &\[&str\] = &\[([^\]]+)\]/;

function rust(modulePath: string): string {
  return readRustModuleSource(path.join(REPO_ROOT, "rust/crates", modulePath));
}

describe("dismissing a data issue", () => {
  test("is locked for exactly who the server refuses", () => {
    const allowed: RegExpExecArray | null = WHO_MAY_DISMISS.exec(
      rust("ou-domain-platform/src/security_data"),
    );

    // A table's update list is what the page asks of the reader (IssueActions).
    expect([...new DataAsset().getUpdatePermissions()].sort()).toEqual(
      Array.from(
        allowed![1]!.matchAll(/"([^"]+)"/g),
        (role: RegExpMatchArray): string => {
          return role[1]!;
        },
      ).sort(),
    );
  });

  test("names as many issues at a time as one page of them holds", () => {
    const dismissals: string = rust(
      "ou-domain-platform/src/data_observability/issue_dismissals.rs",
    );

    expect(MAX_DATA_OBSERVABILITY_ISSUES_PAGE).toBe(1000);
    expect(dismissals).toContain("const MAX_ISSUES_NAMED: usize = 1_000;");
    expect(
      rust("ou-domain-platform/src/data_observability/overview.rs"),
    ).toContain("const MAX_ISSUES_PAGE: usize = 1_000;");
  });

  test("is answered, and kept, in words both know", () => {
    const dismissals: string = rust(
      "ou-domain-platform/src/data_observability/issue_dismissals.rs",
    );

    for (const outcome of Object.values(DataIssueOutcome)) {
      expect(dismissals).toContain(`=> "${outcome}",`);
    }

    expect(dismissals).toContain(
      `const DATA_ISSUE: &str = "${RecommendationType.DataIssue}";`,
    );
    expect(rust("ou-model-hooks/src/recommendation.rs")).toContain(
      `"${RecommendationType.DataIssue}"`,
    );
  });
});
