import { describe, expect, test } from "@jest/globals";
import zlib from "zlib";
import OpenAPIUtil, {
  OpenAPISpecResponse,
} from "../../../Server/Utils/OpenAPI";
import {
  categorizeApiResource,
  parseOpenApiSpecGroups,
} from "../../../Utils/ApiResourceCategories";
import { JSONObject } from "../../../Types/JSON";

describe("scoped OpenAPI specs (?group=<category>)", () => {
  test("parses single and comma-separated groups and flags unknown groups", () => {
    expect(parseOpenApiSpecGroups("core")).toEqual({
      groups: ["core"],
      invalid: [],
    });
    expect(parseOpenApiSpecGroups("incidents, monitors , telemetry")).toEqual({
      groups: ["incidents", "monitors", "telemetry"],
      invalid: [],
    });
    expect(parseOpenApiSpecGroups("core,bogus")).toEqual({
      groups: ["core"],
      invalid: ["bogus"],
    });
  });

  test("categorizes key OneUptime resources accurately", () => {
    expect(categorizeApiResource("Incident")).toBe("incidents");
    expect(categorizeApiResource("Monitor")).toBe("monitors");
    expect(categorizeApiResource("OnCallDutyPolicySchedule")).toBe("on-call");
    expect(categorizeApiResource("StatusPage")).toBe("status-pages");
    expect(categorizeApiResource("ServiceLevelObjective")).toBe("slos");
    expect(categorizeApiResource("Log")).toBe("telemetry");
    expect(categorizeApiResource("DataSecurityIssue")).toBe("data-security");
    expect(categorizeApiResource("DataAsset")).toBe("data-observability");
    expect(categorizeApiResource("CloudBudget")).toBe("cloud-costs");
  });

  /*
   * Built as the App's thread builds them (OpenAPISpecThread runs
   * buildOpenAPISpecResponse); OpenAPISpecKeptAfterThread.test.ts holds
   * what the App keeps of them.
   */
  test("builds a compact, valid OpenAPI 3.0 spec for ?group=core and ?group=telemetry", () => {
    const coreResponse: OpenAPISpecResponse =
      OpenAPIUtil.buildOpenAPISpecResponse(["core"]);
    const coreSpec: JSONObject = JSON.parse(
      zlib.gunzipSync(coreResponse.gzip).toString("utf8"),
    ) as JSONObject;

    expect(String(coreSpec["openapi"])).toMatch(/^3\./u);
    expect(coreResponse.bytes).toBeLessThan(5_000_000);
    expect(Object.keys(coreSpec["paths"] as JSONObject).length).toBeGreaterThan(
      50,
    );
    expect(coreSpec["paths"] as JSONObject).toHaveProperty("/monitor/get-list");
    expect(coreSpec["paths"] as JSONObject).toHaveProperty(
      "/incident/get-list",
    );
    expect(coreSpec["paths"] as JSONObject).not.toHaveProperty(
      "/data-security-issue/get-list",
    );

    const telemetryResponse: OpenAPISpecResponse =
      OpenAPIUtil.buildOpenAPISpecResponse(["telemetry"]);
    const telemetrySpec: JSONObject = JSON.parse(
      zlib.gunzipSync(telemetryResponse.gzip).toString("utf8"),
    ) as JSONObject;

    expect(telemetryResponse.bytes).toBeLessThan(4_000_000);
    expect(telemetrySpec["paths"] as JSONObject).toHaveProperty(
      "/logs/get-list",
    );
    expect(telemetrySpec["paths"] as JSONObject).toHaveProperty(
      "/span/get-list",
    );
    expect(telemetrySpec["paths"] as JSONObject).toHaveProperty(
      "/metrics/get-list",
    );
    expect(telemetrySpec["paths"] as JSONObject).not.toHaveProperty(
      "/incident/get-list",
    );
  }, 120000);
});
