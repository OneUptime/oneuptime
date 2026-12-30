import { describe, expect, test } from "@jest/globals";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import CallAndSmsProviderTypes, {
  CALL_AND_SMS_PROVIDER_CATALOG,
  CALL_AND_SMS_PROVIDER_TYPES,
  CALL_CAPABLE_PROVIDER_TYPES,
  CallAndSmsProviderType,
  DEFAULT_CALL_AND_SMS_PROVIDER_TYPE,
  INCOMING_CALL_CAPABLE_PROVIDER_TYPES,
  SMS_CAPABLE_PROVIDER_TYPES,
} from "../../../Types/CallAndSMS/CallAndSmsProviderType";
import {
  getTableColumns,
  TableColumnMetadata,
} from "../../../Types/Database/TableColumn";
import Dictionary from "../../../Types/Dictionary";

describe("CallAndSmsProviderType catalog and helpers", () => {
  test("lists all 13 providers and defaults to Twilio", () => {
    expect(CALL_AND_SMS_PROVIDER_TYPES).toHaveLength(13);
    expect(DEFAULT_CALL_AND_SMS_PROVIDER_TYPE).toBe(
      CallAndSmsProviderType.Twilio,
    );

    for (const type of CALL_AND_SMS_PROVIDER_TYPES) {
      expect(CALL_AND_SMS_PROVIDER_CATALOG[type].type).toBe(type);
      expect(CALL_AND_SMS_PROVIDER_CATALOG[type].label.length).toBeGreaterThan(
        0,
      );
    }
  });

  /*
   * What sends SMS and what makes calls is held to the server's list
   * (RustCallAndSmsProviderSettingsGuard).
   */
  test("calls come in through these", () => {
    expect(INCOMING_CALL_CAPABLE_PROVIDER_TYPES).toEqual([
      CallAndSmsProviderType.Twilio,
      CallAndSmsProviderType.Telnyx,
      CallAndSmsProviderType.Vonage,
      CallAndSmsProviderType.Plivo,
      CallAndSmsProviderType.SipVoiceGateway,
    ]);
  });

  /*
   * The server's own SMS and call providers (GlobalConfig) list their values
   * member by member, as a column that takes only some of its enum does
   * (ColumnAllowedValues): exactly the providers that send SMS, and those
   * that place calls.
   */
  test("the server's SMS and call provider settings take exactly the providers that send SMS and place calls", () => {
    const columns: Dictionary<TableColumnMetadata> = getTableColumns(
      new GlobalConfig(),
    );

    expect(columns["smsProvider"]?.allowedValues).toEqual([
      ...SMS_CAPABLE_PROVIDER_TYPES,
    ]);
    expect(columns["callProvider"]?.allowedValues).toEqual([
      ...CALL_CAPABLE_PROVIDER_TYPES,
    ]);
  });

  test("isProviderType accepts valid enum strings and refuses invalid/prototype values", () => {
    for (const type of CALL_AND_SMS_PROVIDER_TYPES) {
      expect(CallAndSmsProviderTypes.isProviderType(type)).toBe(true);
      expect(CallAndSmsProviderTypes.toProviderType(type)).toBe(type);
    }

    for (const bad of [
      "",
      "twilio",
      "SMPP ",
      "__proto__",
      "constructor",
      null,
      undefined,
      42,
      {},
      [],
    ]) {
      expect(CallAndSmsProviderTypes.isProviderType(bad)).toBe(false);
      expect(CallAndSmsProviderTypes.toProviderType(bad)).toBe(
        CallAndSmsProviderType.Twilio,
      );
    }
  });
});
