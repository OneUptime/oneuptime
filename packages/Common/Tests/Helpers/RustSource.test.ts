import { stripInlineRustTestModules } from "./RustSource";
import { describe, expect, test } from "@jest/globals";

describe("stripInlineRustTestModules", () => {
  test("removes an inline #[cfg(test)] mod tests block and keeps production code", () => {
    const source: string = [
      'pub fn real() -> &\'static str { "powermax_array_info" }',
      "",
      "#[cfg(test)]",
      "mod tests {",
      '    const FAKE: &str = "powermax_unknown_metric";',
      "    #[test]",
      "    fn sample() {",
      '        let brace = "}";',
      '        let raw = r#"}"#;',
      "        let ch = '}';",
      "        /* nested /* } */ comment */",
      "        // line comment with }",
      "        assert_eq!(FAKE, brace);",
      "    }",
      "}",
      "",
      'pub fn after() -> &\'static str { "powermax_volume_info" }',
    ].join("\n");

    const stripped: string = stripInlineRustTestModules(source);
    expect(stripped).toContain('"powermax_array_info"');
    expect(stripped).toContain('"powermax_volume_info"');
    expect(stripped).not.toContain("powermax_unknown_metric");
  });

  test("handles attributes and visibility between #[cfg(test)] and mod", () => {
    const source: string = [
      'pub const LIVE: &str = "ok";',
      "#[cfg(test)]",
      "#[allow(clippy::unwrap_used)]",
      "pub(crate) mod unit_tests {",
      '    const TEST_ONLY: &str = "hidden";',
      "}",
    ].join("\n");

    const stripped: string = stripInlineRustTestModules(source);
    expect(stripped).toContain('"ok"');
    expect(stripped).not.toContain('"hidden"');
  });

  test("keeps external #[cfg(test)] mod tests; declarations and #[cfg(test)] mentions inside strings", () => {
    const source: string = [
      'pub const DOC: &str = "#[cfg(test)] mod fake { \\"kept\\" }";',
      "#[cfg(test)]",
      "mod tests;",
      'pub const AFTER: &str = "still_here";',
    ].join("\n");

    expect(stripInlineRustTestModules(source)).toBe(source);
  });
});
