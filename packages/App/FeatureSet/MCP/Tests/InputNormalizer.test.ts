/**
 * Tests for MCP plain DateTime and Color input normalization.
 */

import { describe, expect, it, jest } from "@jest/globals";

jest.mock("../Utils/MCPLogger");

import API from "Common/Utils/API";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import OneUptimeApiService from "../Services/OneUptimeApiService";
import ModelType from "../Types/ModelType";
import OneUptimeOperation from "../Types/OneUptimeOperation";
import {
  normalizeHexColorString,
  normalizeIsoDateString,
  normalizeQueryValues,
  normalizeRecordWriteData,
} from "../Utils/InputNormalizer";

describe("InputNormalizer", () => {
  describe("normalizeIsoDateString", () => {
    it("normalizes ISO-8601 date-time and date-only strings into DateTime envelopes", () => {
      expect(
        normalizeIsoDateString("declaredAt", "2026-07-04T00:00:00Z"),
      ).toEqual({
        _type: "DateTime",
        value: "2026-07-04T00:00:00.000Z",
      });
      expect(normalizeIsoDateString("startsAt", "2026-07-04")).toEqual({
        _type: "DateTime",
        value: "2026-07-04T00:00:00.000Z",
      });
      expect(
        normalizeIsoDateString("endsAt", "2026-07-04T14:30:00+02:00"),
      ).toEqual({
        _type: "DateTime",
        value: "2026-07-04T12:30:00.000Z",
      });
    });

    it("rejects non-ISO strings and impossible calendar dates", () => {
      expect(() => {
        return normalizeIsoDateString("declaredAt", "tomorrow");
      }).toThrow(/Invalid date for 'declaredAt'/);

      expect(() => {
        return normalizeIsoDateString("declaredAt", "2026-02-30");
      }).toThrow(/not a valid calendar date/);
    });
  });

  describe("normalizeHexColorString", () => {
    it("normalizes 6-digit and 3-digit hex strings into Color envelopes", () => {
      expect(normalizeHexColorString("color", "#FF0000")).toEqual({
        _type: "Color",
        value: "#ff0000",
      });
      expect(normalizeHexColorString("color", "#f0a")).toEqual({
        _type: "Color",
        value: "#ff00aa",
      });
    });

    it("rejects non-hex color strings", () => {
      expect(() => {
        return normalizeHexColorString("color", "red");
      }).toThrow(/Invalid color for 'color'/);

      expect(() => {
        return normalizeHexColorString("color", "#12345");
      }).toThrow(/Invalid color for 'color'/);
    });
  });

  describe("normalizeRecordWriteData", () => {
    it("normalizes DateTime and Color columns while preserving existing envelopes and plain strings", () => {
      const incidentData: JSONObject = normalizeRecordWriteData("Incident", {
        title: "Database outage",
        declaredAt: "2026-07-04T00:00:00Z",
      });

      expect(incidentData).toEqual({
        title: "Database outage",
        declaredAt: {
          _type: "DateTime",
          value: "2026-07-04T00:00:00.000Z",
        },
      });

      const labelData: JSONObject = normalizeRecordWriteData("Label", {
        name: "Production",
        color: "#0f0",
      });

      expect(labelData).toEqual({
        name: "Production",
        color: {
          _type: "Color",
          value: "#00ff00",
        },
      });

      // Existing envelopes pass through untouched.
      const existingEnvelope: JSONObject = {
        name: "Staging",
        color: { _type: "Color", value: "#32a852" },
      };
      expect(normalizeRecordWriteData("Label", existingEnvelope)).toEqual(
        existingEnvelope,
      );
    });
  });

  describe("normalizeQueryValues", () => {
    it("normalizes direct DateTime strings while leaving operator envelopes untouched", () => {
      const directQuery: JSONObject = normalizeQueryValues(
        "Incident",
        ModelType.Database,
        {
          declaredAt: "2026-07-04T00:00:00Z",
          title: "Outage",
        },
      );
      expect(directQuery).toEqual({
        declaredAt: {
          _type: "DateTime",
          value: "2026-07-04T00:00:00.000Z",
        },
        title: "Outage",
      });

      const operatorQuery: JSONObject = {
        declaredAt: {
          _type: "GreaterThan",
          value: "2026-07-04T00:00:00.000Z",
        },
      };
      expect(
        normalizeQueryValues("Incident", ModelType.Database, operatorQuery),
      ).toEqual(operatorQuery);
    });
  });

  describe("OneUptimeApiService integration", () => {
    it("sends normalized DateTime and Color envelopes to the REST API on create and update", async () => {
      OneUptimeApiService.initialize({ url: "https://oneuptime.example.com" });

      const postSpy: jest.SpyInstance = jest
        .spyOn(API, "post")
        .mockResolvedValue(
          new HTTPResponse(200, { _id: "1" }, {}),
        ) as unknown as jest.SpyInstance;
      const putSpy: jest.SpyInstance = jest
        .spyOn(API, "put")
        .mockResolvedValue(
          new HTTPResponse(200, {}, {}),
        ) as unknown as jest.SpyInstance;

      try {
        await OneUptimeApiService.executeOperation(
          "Label",
          OneUptimeOperation.Create,
          ModelType.Database,
          "/label",
          { name: "Urgent", color: "#f00" } as any,
          "test-key",
        );

        const postCallArgs: { data?: unknown } | undefined = postSpy.mock
          .calls[0]?.[0] as { data?: unknown } | undefined;
        expect(postCallArgs?.data).toEqual({
          data: {
            name: "Urgent",
            color: { _type: "Color", value: "#ff0000" },
          },
        });

        await OneUptimeApiService.executeOperation(
          "Incident",
          OneUptimeOperation.Update,
          ModelType.Database,
          "/incident",
          {
            id: "550e8400-e29b-41d4-a716-446655440000",
            declaredAt: "2026-07-04T10:00:00Z",
          } as any,
          "test-key",
        );

        const putCallArgs: { data?: unknown } | undefined = putSpy.mock
          .calls[0]?.[0] as { data?: unknown } | undefined;
        expect(putCallArgs?.data).toEqual({
          data: {
            declaredAt: {
              _type: "DateTime",
              value: "2026-07-04T10:00:00.000Z",
            },
          },
        });
      } finally {
        postSpy.mockRestore();
        putSpy.mockRestore();
      }
    });
  });
});
