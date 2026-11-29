import User from "../../../Models/DatabaseModels/User";
import UserIncomingCallNumber from "../../../Models/DatabaseModels/UserIncomingCallNumber";
import UserSMS from "../../../Models/DatabaseModels/UserSMS";
import ProjectCallSMSConfigService from "../../../Server/Services/ProjectCallSMSConfigService";
import SmsService from "../../../Server/Services/SmsService";
import UserIncomingCallNumberService from "../../../Server/Services/UserIncomingCallNumberService";
import UserService from "../../../Server/Services/UserService";
import UserSmsService from "../../../Server/Services/UserSmsService";
import { getCodeTextTranslator } from "../../../Server/Utils/ServerTranslation";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Phone from "../../../Types/Phone";
import SMS from "../../../Types/SMS/SMS";
import {
  VerificationCodeSmsKind,
  getVerificationCodeSms,
} from "../../../Utils/Sms/VerificationCodeSms";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

/*
 * THE TEXT THAT VERIFIES A NUMBER GOES OUT IN ITS OWNER'S LANGUAGE (#11548).
 *
 * Both senders - the number a person is paged on (UserSmsService) and the
 * number an incoming call policy rings them on (UserIncomingCallNumberService)
 * - read the language on the person's account (UserLanguage) and word the
 * text in it: English for one who reads English, and for a read that fails,
 * when the text still goes out.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "1d000000-0000-4000-8000-000000000001",
);
const USER_ID: ObjectID = new ObjectID("1d000000-0000-4000-8000-000000000002");
const ITEM_ID: ObjectID = new ObjectID("1d000000-0000-4000-8000-000000000003");
const CODE: string = "048291";

const SENT: HTTPResponse<JSONObject> = new HTTPResponse<JSONObject>(
  200,
  {},
  {},
);

type SmsOptions = Parameters<typeof SmsService.sendSms>[1];

let sentMessages: Array<string>;
// What the account says the person reads, or a read that fails.
let userLanguage: string | undefined | Error;
let languageReads: Array<string>;

function userSms(): UserSMS {
  const item: UserSMS = new UserSMS();
  item.id = ITEM_ID;
  item.projectId = PROJECT_ID;
  item.userId = USER_ID;
  item.phone = new Phone("+4915112345678");
  return item;
}

function incomingCallNumber(): UserIncomingCallNumber {
  const item: UserIncomingCallNumber = new UserIncomingCallNumber();
  item.id = ITEM_ID;
  item.projectId = PROJECT_ID;
  item.userId = USER_ID;
  item.phone = new Phone("+4915112345679");
  return item;
}

beforeEach(() => {
  sentMessages = [];
  userLanguage = undefined;
  languageReads = [];

  jest
    .spyOn(ProjectCallSMSConfigService, "getProjectDefaultTwilioConfig")
    .mockResolvedValue(undefined);

  jest.spyOn(UserService, "findOneById").mockImplementation((async (data: {
    id: ObjectID;
  }): Promise<User> => {
    languageReads.push(data.id.toString());

    if (userLanguage instanceof Error) {
      throw userLanguage;
    }

    const user: User = new User();
    user.id = data.id;

    if (userLanguage) {
      user.language = userLanguage;
    }

    return user;
  }) as never);

  jest
    .spyOn(SmsService, "sendSms")
    .mockImplementation(
      async (
        sms: SMS,
        _options: SmsOptions,
      ): Promise<HTTPResponse<JSONObject>> => {
        sentMessages.push(sms.message);
        return SENT;
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
});

interface Sender {
  name: string;
  kind: VerificationCodeSmsKind;
  send: () => Promise<void>;
  english: string;
}

const SENDERS: Array<Sender> = [
  {
    name: "a number the person is paged on",
    kind: VerificationCodeSmsKind.NotificationMethod,
    send: (): Promise<void> => {
      return UserSmsService.sendVerificationCode(userSms(), CODE);
    },
    english:
      "This message is from OneUptime. Your verification code is " + CODE,
  },
  {
    name: "the number an incoming call policy rings them on",
    kind: VerificationCodeSmsKind.IncomingCallRouting,
    send: (): Promise<void> => {
      return UserIncomingCallNumberService.sendVerificationCode(
        incomingCallNumber(),
        CODE,
      );
    },
    english:
      "This message is from OneUptime. Your verification code for incoming call routing is " +
      CODE,
  },
];

describe.each(SENDERS)("the text that verifies $name", (sender: Sender) => {
  test("is in the language its owner reads OneUptime in", async () => {
    userLanguage = "de";

    await sender.send();

    expect(languageReads).toEqual([USER_ID.toString()]);
    expect(sentMessages).toEqual([
      getVerificationCodeSms({
        code: CODE,
        kind: sender.kind,
        translator: getCodeTextTranslator("de"),
      }),
    ]);
    expect(sentMessages[0]).toMatch(/^Diese Nachricht ist von OneUptime\. /);
    expect(sentMessages[0]!.endsWith(CODE)).toBe(true);
  });

  test("is in Japanese, kept as written, for a Japanese reader", async () => {
    userLanguage = "ja";

    await sender.send();

    expect(sentMessages).toHaveLength(1);
    expect(sentMessages[0]).toMatch(/^OneUptime からのメッセージです。/);
    expect(sentMessages[0]!.endsWith(`：${CODE}`)).toBe(true);
  });

  test("is English, byte for byte, for an English reader", async () => {
    userLanguage = "en";

    await sender.send();

    expect(sentMessages).toEqual([sender.english]);
  });

  test("is English for a person who picked no language", async () => {
    userLanguage = undefined;

    await sender.send();

    expect(sentMessages).toEqual([sender.english]);
  });

  test("is English, and still goes out, when the language cannot be read", async () => {
    userLanguage = new Error("the database is slow");

    await sender.send();

    expect(sentMessages).toEqual([sender.english]);
  });
});
