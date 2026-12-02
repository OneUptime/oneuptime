import { describe, expect, test } from "@jest/globals";
import { isPhoneNotificationMethodUsableForDelivery } from "../../../Types/UserNotification/AdminPhoneVerificationPolicy";
import {
  parseUserProfileImportCsv,
  UserProfileCsvParseResult,
} from "../../../Utils/User/UserProfileCsv";

describe("AdminPhoneVerificationPolicy", () => {
  test("verified phone is always usable regardless of provenance or policy", () => {
    expect(
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: true,
        isAddedByAdmin: false,
        allowUnverifiedAdminPhoneNotifications: false,
      }),
    ).toBe(true);

    expect(
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: true,
        isAddedByAdmin: true,
        allowUnverifiedAdminPhoneNotifications: false,
      }),
    ).toBe(true);
  });

  test("unverified self-added phone is never usable even when self-hosted opt-in is enabled", () => {
    expect(
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: false,
        isAddedByAdmin: false,
        allowUnverifiedAdminPhoneNotifications: true,
      }),
    ).toBe(false);

    expect(
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: undefined,
        isAddedByAdmin: undefined,
        allowUnverifiedAdminPhoneNotifications: true,
      }),
    ).toBe(false);
  });

  test("unverified admin-added phone is usable only when self-hosted opt-in is enabled", () => {
    expect(
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: false,
        isAddedByAdmin: true,
        allowUnverifiedAdminPhoneNotifications: false,
      }),
    ).toBe(false);

    expect(
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: false,
        isAddedByAdmin: true,
        allowUnverifiedAdminPhoneNotifications: true,
      }),
    ).toBe(true);
  });
});

describe("parseUserProfileImportCsv", () => {
  test("parses standard columns with quoted values and trims whitespace", () => {
    const csv: string = [
      "email,name,phone,timezone,language",
      'alice@example.com,"Alice, Ops",+14155550101,America/New_York,en',
      "bob@example.com,Bob Patel,+447700900123,Europe/London,de",
    ].join("\n");

    const parsed: UserProfileCsvParseResult = parseUserProfileImportCsv(csv);

    expect(parsed.fatalError).toBeUndefined();
    expect(parsed.errors).toEqual([]);
    expect(parsed.rows).toEqual([
      {
        rowNumber: 2,
        email: "alice@example.com",
        name: "Alice, Ops",
        phone: "+14155550101",
        timezone: "America/New_York",
        language: "en",
      },
      {
        rowNumber: 3,
        email: "bob@example.com",
        name: "Bob Patel",
        phone: "+447700900123",
        timezone: "Europe/London",
        language: "de",
      },
    ]);
  });

  test("supports firstName + lastName and common header aliases", () => {
    const csv: string = [
      "Email Address,First Name,Last Name,Work Phone,Time Zone,Locale",
      "carol@example.com,Carol,Ng,+14155550199,UTC,fr",
    ].join("\r\n");

    const parsed: UserProfileCsvParseResult = parseUserProfileImportCsv(csv);

    expect(parsed.fatalError).toBeUndefined();
    expect(parsed.errors).toEqual([]);
    expect(parsed.rows).toEqual([
      {
        rowNumber: 2,
        email: "carol@example.com",
        name: "Carol Ng",
        phone: "+14155550199",
        timezone: "UTC",
        language: "fr",
      },
    ]);
  });

  test("reports a fatal error when the email column is missing", () => {
    const parsed: UserProfileCsvParseResult = parseUserProfileImportCsv(
      "name,phone\nAlice,+14155550101",
    );

    expect(parsed.fatalError).toContain("email");
    expect(parsed.rows).toEqual([]);
  });

  test("collects per-row errors for rows missing an email without failing valid rows", () => {
    const csv: string = [
      "email,name",
      ",No Email",
      "valid@example.com,Valid User",
    ].join("\n");

    const parsed: UserProfileCsvParseResult = parseUserProfileImportCsv(csv);

    expect(parsed.fatalError).toBeUndefined();
    expect(parsed.errors).toEqual([
      {
        rowNumber: 2,
        email: "",
        message: "Missing email address.",
      },
    ]);
    expect(parsed.rows).toHaveLength(1);
    expect(parsed.rows[0]!.email).toBe("valid@example.com");
  });

  test("rejects CSVs exceeding the maximum row limit", () => {
    const lines: Array<string> = ["email,name"];
    for (let i: number = 0; i < 501; i++) {
      lines.push(`user${i}@example.com,User ${i}`);
    }

    const parsed: UserProfileCsvParseResult = parseUserProfileImportCsv(
      lines.join("\n"),
    );

    expect(parsed.fatalError).toContain("500");
    expect(parsed.rows).toEqual([]);
  });
});
