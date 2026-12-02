import {
  formatOutput,
  formatQuiet,
  formatYaml,
  printSuccess,
  printError,
  printWarning,
  printInfo,
} from "../Core/OutputFormatter";
import { JSONObject } from "Common/Types/JSON";

describe("OutputFormatter", () => {
  let consoleLogSpy: jest.SpyInstance;
  let consoleErrorSpy: jest.SpyInstance;
  let originalNoColor: string | undefined;
  let originalArgv: string[];

  beforeEach(() => {
    consoleLogSpy = jest.spyOn(console, "log").mockImplementation(() => {});
    consoleErrorSpy = jest.spyOn(console, "error").mockImplementation(() => {});
    originalNoColor = process.env["NO_COLOR"];
    originalArgv = [...process.argv];
  });

  afterEach(() => {
    consoleLogSpy.mockRestore();
    consoleErrorSpy.mockRestore();
    if (originalNoColor !== undefined) {
      process.env["NO_COLOR"] = originalNoColor;
    } else {
      delete process.env["NO_COLOR"];
    }
    process.argv = originalArgv;
  });

  describe("formatOutput with JSON format", () => {
    it("should format single object as JSON", () => {
      const data: Record<string, string> = { id: "123", name: "Test" };
      const result: string = formatOutput(data, "json");
      expect(JSON.parse(result)).toEqual(data);
    });

    it("should format array as JSON", () => {
      const data: Record<string, string>[] = [
        { id: "1", name: "A" },
        { id: "2", name: "B" },
      ];
      const result: string = formatOutput(data, "json");
      expect(JSON.parse(result)).toEqual(data);
    });

    it("should format null as JSON", () => {
      const result: string = formatOutput(null, "json");
      expect(result).toBe("null");
    });

    it("should format number as JSON", () => {
      const result: string = formatOutput(42, "json");
      expect(result).toBe("42");
    });

    it("should format string as JSON", () => {
      const result: string = formatOutput("hello", "json");
      expect(result).toBe('"hello"');
    });

    it("should format boolean as JSON", () => {
      const result: string = formatOutput(true, "json");
      expect(result).toBe("true");
    });
  });

  describe("formatOutput with table format", () => {
    it("should format array as table", () => {
      const data: Record<string, string>[] = [
        { _id: "1", name: "A" },
        { _id: "2", name: "B" },
      ];
      const result: string = formatOutput(data, "table");
      expect(result).toContain("1");
      expect(result).toContain("A");
      expect(result).toContain("2");
      expect(result).toContain("B");
    });

    it("should handle empty array", () => {
      const result: string = formatOutput([], "table");
      expect(result).toBe("No results found.");
    });

    it("should handle single object as key-value table", () => {
      const data: Record<string, string> = { name: "Test", status: "Active" };
      const result: string = formatOutput(data, "table");
      expect(result).toContain("Test");
      expect(result).toContain("Active");
    });

    it("should return 'No data returned.' for null in table mode", () => {
      const result: string = formatOutput(null, "table");
      expect(result).toBe("No data returned.");
    });

    it("should return 'No data returned.' for undefined in table mode", () => {
      const result: string = formatOutput(undefined as any, "table");
      expect(result).toBe("No data returned.");
    });

    it("should return 'No data returned.' for empty string in table mode", () => {
      const result: string = formatOutput("" as any, "table");
      expect(result).toBe("No data returned.");
    });

    it.each([
      { data: 42, expected: "42" },
      { data: 0, expected: "0" },
      { data: false, expected: "false" },
      { data: "hello", expected: "hello" },
    ])(
      "should print scalar $data as-is in table mode",
      ({
        data,
        expected,
      }: {
        data: number | boolean | string;
        expected: string;
      }) => {
        expect(formatOutput(data, "table")).toBe(expected);
      },
    );

    it("should fallback to JSON for array of non-objects", () => {
      const data: string[] = ["a", "b", "c"];
      const result: string = formatOutput(data, "table");
      // First item is not an object, so should fallback to JSON
      expect(result).toContain('"a"');
    });

    it("should truncate long string values", () => {
      const longValue: string = "x".repeat(100);
      const data: Record<string, string>[] = [{ _id: "1", field: longValue }];
      const result: string = formatOutput(data, "table");
      expect(result).toContain("...");
    });

    it("should truncate long object values", () => {
      const bigObj: Record<string, string> = { a: "x".repeat(80) };
      const data: JSONObject[] = [{ _id: "1", nested: bigObj }];
      const result: string = formatOutput(data, "table");
      expect(result).toContain("...");
    });

    it("should show short object values without truncation", () => {
      const smallObj: Record<string, number> = { a: 1 };
      const data: JSONObject[] = [{ _id: "1", nested: smallObj }];
      const result: string = formatOutput(data, "table");
      expect(result).toContain('{"a":1}');
    });

    it("should render null values as empty in table", () => {
      const data: JSONObject[] = [{ _id: "1", value: null }];
      const result: string = formatOutput(data, "table");
      expect(result).toContain("1");
    });

    it("should render undefined values as empty in table", () => {
      const data: JSONObject[] = [{ _id: "1", value: undefined }];
      const result: string = formatOutput(data, "table");
      expect(result).toContain("1");
    });

    it("should unwrap OneUptime typed wrapper objects and format ISO timestamps concisely in tables", () => {
      process.env["NO_COLOR"] = "1";
      const data: JSONObject[] = [
        {
          _id: "inc-1",
          title: "API latency spike",
          currentIncidentStateId: {
            _type: "ObjectID",
            value: "state-uuid-123",
          },
          createdAt: {
            _type: "DateTime",
            value: "2026-10-14T09:12:44.000Z",
          },
          incidentSeverity: {
            _id: "sev-1",
            name: "Critical",
          },
          labels: [
            { _id: "lbl-1", name: "production" },
            { _id: "lbl-2", name: "p1" },
          ],
        },
      ];

      const result: string = formatOutput(data, "table");
      expect(result).toContain("state-uuid-123");
      expect(result).toContain("2026-10-14 09:12:44 UTC");
      expect(result).toContain("Critical");
      expect(result).toContain("production, p1");
      expect(result).not.toContain('"_type"');
      expect(result).not.toContain('"_id":"sev-1"');
    });

    it("should NOT hard-truncate scalar values at 60 characters in single object view (get <id>)", () => {
      process.env["NO_COLOR"] = "1";
      const longDescription: string =
        "https://status.oneuptime.example.com/incidents/6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11/full-diagnostics-report";
      const data: JSONObject = {
        _id: "inc-1",
        description: longDescription,
        createdAt: { _type: "DateTime", value: "2026-10-14T09:12:44.000Z" },
        severity: { _id: "sev-1", name: "Critical" },
      };

      const result: string = formatOutput(data, "table");
      expect(result).toContain(longDescription);
      expect(result).not.toContain("...");
      expect(result).toContain("2026-10-14 09:12:44 UTC");
      expect(result).toContain("Critical");
    });
  });

  describe("formatOutput with YAML format (-o yaml)", () => {
    it("should format arrays of objects as valid YAML", () => {
      const data: JSONObject[] = [
        { _id: "1", name: "Checkout", active: true, count: 3 },
        { _id: "2", name: "Billing: EU", tags: ["prod", "p1"] },
      ];
      const result: string = formatOutput(data, "yaml");
      expect(result).toContain("- _id: \"1\"");
      expect(result).toContain("  name: Checkout");
      expect(result).toContain("  active: true");
      expect(result).toContain("  count: 3");
      expect(result).toContain('  name: "Billing: EU"');
      expect(result).toContain("  tags:\n    - prod\n    - p1");
    });

    it("should safely quote YAML-ambiguous scalars and format multiline strings as block scalars", () => {
      const result: string = formatYaml({
        boolLike: "true",
        nullLike: "null",
        empty: "",
        notes: "line one\nline two",
        nested: { a: null, b: [] },
      });
      expect(result).toContain('boolLike: "true"');
      expect(result).toContain('nullLike: "null"');
      expect(result).toContain('empty: ""');
      expect(result).toContain("notes: |-\n  line one\n  line two");
      expect(result).toContain("nested:\n  a: null\n  b: []");
    });
  });

  describe("formatQuiet (-q / --quiet)", () => {
    it("should emit newline-delimited IDs for arrays including wrapped ObjectIDs", () => {
      const data: JSONObject[] = [
        { _id: "id-1", name: "First" },
        { _id: { _type: "ObjectID", value: "id-2" }, name: "Second" },
        { id: "id-3" },
      ];
      expect(formatQuiet(data)).toBe("id-1\nid-2\nid-3");
    });

    it("should emit an empty string for empty arrays or null", () => {
      expect(formatQuiet([])).toBe("");
      expect(formatQuiet(null)).toBe("");
    });

    it("should extract single object IDs and pass scalars through", () => {
      expect(formatQuiet({ _id: "inc-99", title: "Outage" })).toBe("inc-99");
      expect(formatQuiet(42)).toBe("42");
    });
  });

  describe("formatOutput with wide format", () => {
    it("should show all columns in wide mode", () => {
      const data: Record<string, string>[] = [
        {
          _id: "1",
          name: "A",
          col1: "x",
          col2: "y",
          col3: "z",
          col4: "w",
          col5: "v",
          col6: "u",
          col7: "t",
        },
      ];
      const result: string = formatOutput(data, "wide");
      expect(result).toContain("col7");
    });

    it("should limit columns in non-wide table mode", () => {
      const data: Record<string, string>[] = [
        {
          _id: "1",
          name: "A",
          col1: "x",
          col2: "y",
          col3: "z",
          col4: "w",
          col5: "v",
          col6: "u",
          col7: "t",
        },
      ];
      const result: string = formatOutput(data, "table");
      // Table mode should limit to 6 columns, so col7 should not appear
      expect(result).not.toContain("col7");
    });

    it("should prioritize common columns in non-wide mode", () => {
      const data: Record<string, string>[] = [
        {
          extra1: "a",
          extra2: "b",
          extra3: "c",
          extra4: "d",
          extra5: "e",
          extra6: "f",
          _id: "1",
          name: "Test",
          title: "Title",
          status: "Active",
          createdAt: "2024-01-01",
          updatedAt: "2024-01-02",
        },
      ];
      const result: string = formatOutput(data, "table");
      // Priority columns should appear
      expect(result).toContain("_id");
      expect(result).toContain("name");
    });
  });

  describe("format auto-detection", () => {
    it("should default to JSON when not a TTY", () => {
      const originalIsTTY: boolean | undefined = process.stdout.isTTY;
      Object.defineProperty(process.stdout, "isTTY", {
        value: false,
        writable: true,
        configurable: true,
      });

      const data: Record<string, string> = { id: "1" };
      const result: string = formatOutput(data);
      expect(() => {
        return JSON.parse(result);
      }).not.toThrow();

      Object.defineProperty(process.stdout, "isTTY", {
        value: originalIsTTY,
        writable: true,
        configurable: true,
      });
    });

    it("should default to table when TTY", () => {
      const originalIsTTY: boolean | undefined = process.stdout.isTTY;
      Object.defineProperty(process.stdout, "isTTY", {
        value: true,
        writable: true,
        configurable: true,
      });

      const data: Record<string, string>[] = [{ _id: "1", name: "Test" }];
      const result: string = formatOutput(data);
      // Table format contains box-drawing characters
      expect(result).toContain("\u2500");

      Object.defineProperty(process.stdout, "isTTY", {
        value: originalIsTTY,
        writable: true,
        configurable: true,
      });
    });

    it("should handle unknown format string and default to table via TTY check", () => {
      const data: Record<string, string>[] = [{ _id: "1" }];
      // "unknown" is not json/table/wide, so cliFormat falls through and TTY detection occurs
      const originalIsTTY: boolean | undefined = process.stdout.isTTY;
      Object.defineProperty(process.stdout, "isTTY", {
        value: true,
        writable: true,
        configurable: true,
      });

      const result: string = formatOutput(data, "unknown");
      expect(result).toContain("\u2500");

      Object.defineProperty(process.stdout, "isTTY", {
        value: originalIsTTY,
        writable: true,
        configurable: true,
      });
    });
  });

  describe("color handling", () => {
    it("should respect NO_COLOR env variable in table rendering", () => {
      process.env["NO_COLOR"] = "1";
      const data: Record<string, string>[] = [{ _id: "1", name: "A" }];
      const result: string = formatOutput(data, "table");
      // Should not contain ANSI color codes
      // eslint-disable-next-line no-control-regex
      expect(result).not.toMatch(/\x1b\[/);
    });

    it("should respect --no-color argv flag in table rendering", () => {
      process.argv.push("--no-color");
      const data: Record<string, string>[] = [{ _id: "1", name: "A" }];
      const result: string = formatOutput(data, "table");
      // eslint-disable-next-line no-control-regex
      expect(result).not.toMatch(/\x1b\[/);
    });

    it("should render single object without color when NO_COLOR set", () => {
      process.env["NO_COLOR"] = "1";
      const data: Record<string, string> = { name: "Test" };
      const result: string = formatOutput(data, "table");
      // eslint-disable-next-line no-control-regex
      expect(result).not.toMatch(/\x1b\[/);
      expect(result).toContain("name");
    });
  });

  describe("printSuccess", () => {
    it("should log success message with color", () => {
      delete process.env["NO_COLOR"];
      // Remove --no-color from argv if present
      process.argv = process.argv.filter((a: string) => {
        return a !== "--no-color";
      });
      printSuccess("OK");
      expect(consoleLogSpy).toHaveBeenCalled();
    });

    it("should log success message without color when NO_COLOR is set", () => {
      process.env["NO_COLOR"] = "1";
      printSuccess("OK");
      expect(consoleLogSpy).toHaveBeenCalledWith("OK");
    });
  });

  describe("printError", () => {
    it("should log error message with color", () => {
      delete process.env["NO_COLOR"];
      process.argv = process.argv.filter((a: string) => {
        return a !== "--no-color";
      });
      printError("fail");
      expect(consoleErrorSpy).toHaveBeenCalled();
    });

    it("should log error message without color when NO_COLOR is set", () => {
      process.env["NO_COLOR"] = "1";
      printError("fail");
      expect(consoleErrorSpy).toHaveBeenCalledWith("fail");
    });
  });

  describe("printWarning", () => {
    it("should log warning message with color", () => {
      delete process.env["NO_COLOR"];
      process.argv = process.argv.filter((a: string) => {
        return a !== "--no-color";
      });
      printWarning("warn");
      expect(consoleErrorSpy).toHaveBeenCalled();
    });

    it("should log warning message without color when NO_COLOR is set", () => {
      process.env["NO_COLOR"] = "1";
      printWarning("warn");
      expect(consoleErrorSpy).toHaveBeenCalledWith("warn");
    });
  });

  describe("printInfo", () => {
    it("should log info message with color", () => {
      delete process.env["NO_COLOR"];
      process.argv = process.argv.filter((a: string) => {
        return a !== "--no-color";
      });
      printInfo("info");
      expect(consoleLogSpy).toHaveBeenCalled();
    });

    it("should log info message without color when NO_COLOR is set", () => {
      process.env["NO_COLOR"] = "1";
      printInfo("info");
      expect(consoleLogSpy).toHaveBeenCalledWith("info");
    });
  });
});
