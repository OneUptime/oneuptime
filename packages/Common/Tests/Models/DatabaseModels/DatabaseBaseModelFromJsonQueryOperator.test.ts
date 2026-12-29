import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import EmailVerificationToken from "../../../Models/DatabaseModels/EmailVerificationToken";
import StatusPagePrivateUser from "../../../Models/DatabaseModels/StatusPagePrivateUser";
import TableView from "../../../Models/DatabaseModels/TableView";
import User from "../../../Models/DatabaseModels/User";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

describe("DatabaseBaseModel.fromJSON - QueryOperator rejection", () => {
  const operators: Array<[string, JSONObject]> = [
    ["LessThan", { _type: "LessThan", value: "n9z000@euploading.com" }],
    ["LessThanOrEqual", { _type: "LessThanOrEqual", value: "z@example.com" }],
    ["GreaterThan", { _type: "GreaterThan", value: "a@example.com" }],
    [
      "GreaterThanOrEqual",
      { _type: "GreaterThanOrEqual", value: "a@example.com" },
    ],
    ["NotEqual", { _type: "NotEqual", value: "nobody@example.com" }],
    ["EqualTo", { _type: "EqualTo", value: "victim@example.com" }],
    ["NotNull", { _type: "NotNull" }],
    ["IsNull", { _type: "IsNull" }],
    ["Search", { _type: "Search", value: "example.com" }],
    ["Includes", { _type: "Includes", value: ["a@example.com"] }],
    [
      "InBetween",
      {
        _type: "InBetween",
        startValue: "a@example.com",
        endValue: "z@example.com",
      },
    ],
  ];

  test.each(operators)(
    "refuses %s on User.email",
    (_name: string, operatorPayload: JSONObject) => {
      expect(() => {
        BaseModel.fromJSON({ email: operatorPayload }, User);
      }).toThrow(BadDataException);
    },
  );

  test.each(operators)(
    "refuses %s on EmailVerificationToken.token",
    (_name: string, operatorPayload: JSONObject) => {
      expect(() => {
        BaseModel.fromJSON({ token: operatorPayload }, EmailVerificationToken);
      }).toThrow(BadDataException);
    },
  );

  test.each(operators)(
    "refuses %s on StatusPagePrivateUser.statusPageId",
    (_name: string, operatorPayload: JSONObject) => {
      expect(() => {
        BaseModel.fromJSON(
          { statusPageId: operatorPayload },
          StatusPagePrivateUser,
        );
      }).toThrow(BadDataException);
    },
  );

  test("still allows serialized QueryOperator filters inside JSON columns like TableView.query", () => {
    const view: TableView = BaseModel.fromJSON(
      {
        name: "Active Monitors",
        query: {
          createdAt: {
            _type: "GreaterThan",
            value: "2026-01-01T00:00:00.000Z",
          },
        },
      },
      TableView,
    ) as TableView;

    expect(view.name).toBe("Active Monitors");
    expect(view.query).toBeDefined();
  });
});
