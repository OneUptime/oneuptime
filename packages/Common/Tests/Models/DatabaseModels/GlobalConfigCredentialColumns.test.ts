import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import ColumnLength from "../../../Types/Database/ColumnLength";
import ColumnType from "../../../Types/Database/ColumnType";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import HashedString from "../../../Types/HashedString";
import { ModelSchema } from "../../../Utils/Schema/ModelSchema";
import { describe, expect, test } from "@jest/globals";
import { getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";

/*
 * THE SERVER'S CREDENTIALS ARE STORED ENCRYPTED (#7739), OR HASHED (#7901).
 *
 * The server's own settings live in one GlobalConfig row. Every credential
 * column of it is declared `encrypted: true`, as its newer provider keys
 * (Amazon SES, Mailgun, Postmark, Resend) were from the start: DatabaseService
 * encrypts the value on every write and decrypts it on every read, so the
 * senders, the Admin Dashboard and every other reader get the value as it
 * was written. Each is text, with room for a ciphertext longer than the
 * value, and none is unique: each write stores a different ciphertext.
 *
 * A credential that is looked up by value cannot be encrypted - a ciphertext
 * differs on every write - so it is stored as its hash, and matched by hash:
 * the master API key, which a request names (HASHED). The columns that only
 * name an account, an app or a mailbox are not secrets, and are listed below
 * with why each stays as it is. Any other column of the row that holds a
 * secret fails here until it is encrypted, hashed or listed.
 */

const model: GlobalConfig = new GlobalConfig();

// Encrypted since they were added.
const ENCRYPTED_FROM_THE_START: ReadonlyArray<string> = [
  "amazonSesSecretAccessKey",
  "mailgunApiKey",
  "postmarkServerToken",
  "resendApiKey",
  "smsProviderSecrets",
  "callProviderSecrets",
  // What the mail service's events are signed with (#12950).
  "mailgunWebhookSigningKey",
  "postmarkWebhookPassword",
  "resendWebhookSigningSecret",
];

/*
 * Encrypted by #7739. The EncryptGlobalConfigCredentials data migration
 * encrypts the values stored before.
 */
const ENCRYPTED_BY_7739: ReadonlyArray<string> = [
  "smtpPassword",
  "smtpClientSecret",
  "twilioAuthToken",
  "callAndSmsGatewaySecret",
  "metaWhatsAppAccessToken",
  "metaWhatsAppAppSecret",
  "metaWhatsAppWebhookVerifyToken",
  "telegramBotToken",
  "telegramWebhookSecretToken",
  "sendgridApiKey",
  "enterpriseLicenseKey",
  "enterpriseLicenseToken",
];

/*
 * Encrypted since it was added (#12789): the Outage Notifications card's
 * alert destinations, with their webhook addresses, shared secrets and
 * integration and API keys.
 */
const ENCRYPTED_BY_12789: ReadonlyArray<string> = ["serverAlertDestinations"];

const ENCRYPTED: ReadonlyArray<string> = [
  ...ENCRYPTED_FROM_THE_START,
  ...ENCRYPTED_BY_7739,
  ...ENCRYPTED_BY_12789,
];

/*
 * Hashed by #7901: looked up by value, so stored as the hash a request's key
 * is matched by (ProjectAuthorization.isMasterApiKey, Utils/MasterApiKey).
 * The HashMasterApiKey data migration hashes the key stored before.
 */
const HASHED: ReadonlyArray<string> = ["masterApiKey"];

// The columns named like credentials left as they are, and why.
const LEFT_AS_THEY_ARE: Readonly<Record<string, string>> = {
  twilioAccountSID:
    "Names the Twilio account; the auth token that goes with it is the secret, and is encrypted.",
  smtpUsername:
    "Names the mailbox the server signs in as; the password or OAuth client secret is the secret, and is encrypted.",
  smtpClientId:
    "Names the OAuth app; its client secret is the secret, and is encrypted.",
  amazonSesAccessKeyId:
    "Names the AWS access key; the secret access key is the secret, and is encrypted.",
  metaWhatsAppPhoneNumberId:
    "Names the WhatsApp number messages go out from; the access token is the secret, and is encrypted.",
  metaWhatsAppBusinessAccountId:
    "Names the WhatsApp Business account; the access token is the secret, and is encrypted.",
  metaWhatsAppAppId:
    "Names the Meta app; its app secret is the secret, and is encrypted.",
  telegramBotUsername:
    "The bot's public username, shown to people in the deep links they open; the bot token is the secret, and is encrypted.",
  sendgridEventWebhookVerificationKey:
    "A public key: SendGrid signs its events with the private key that goes with it, which never leaves SendGrid.",
  postmarkWebhookUsername:
    "Names who Postmark's webhooks sign in as; the password that goes with it is the secret, and is encrypted.",
  amazonSesEventTopicArns:
    "Names the Amazon SNS topics; AWS signs each message, and the server checks that signature.",
};

function typeOrmColumn(column: string): ColumnMetadataArgs | undefined {
  return getMetadataArgsStorage().columns.find(
    (entry: ColumnMetadataArgs): boolean => {
      return entry.target === GlobalConfig && entry.propertyName === column;
    },
  );
}

function secretColumns(): Array<string> {
  return model.getTableColumns().columns.filter((column: string): boolean => {
    return ModelSchema.isSecretColumn(model.getTableColumnMetadata(column));
  });
}

describe("GlobalConfig's credential columns", () => {
  test("every credential column is declared encrypted, and no other column is", () => {
    expect([...model.getEncryptedColumns().columns].sort()).toEqual(
      [...ENCRYPTED].sort(),
    );
  });

  test.each(
    ENCRYPTED.map((column: string): [string] => {
      return [column];
    }),
  )(
    "%s is text with room for its ciphertext, nullable and not unique",
    (column: string) => {
      const metadata: TableColumnMetadata =
        model.getTableColumnMetadata(column);

      expect(metadata.encrypted).toBe(true);
      expect(metadata.type).toBe(TableColumnType.VeryLongText);
      // No unique check of the plaintext against the ciphertext stored.
      expect(metadata.unique).toBeFalsy();

      const stored: ColumnMetadataArgs | undefined = typeOrmColumn(column);

      expect(stored?.options.type).toBe("text");
      expect(stored?.options.length).toBeUndefined();
      expect(stored?.options.nullable).toBe(true);
      expect(stored?.options.unique).toBeFalsy();
    },
  );

  test("each is a secret to the API documentation and to the clients made from it", () => {
    for (const column of ENCRYPTED) {
      expect([
        column,
        ModelSchema.isSecretColumn(model.getTableColumnMetadata(column)),
      ]).toEqual([column, true]);
    }
  });

  test("no permission reads, writes or filters any of them: only the server and a master admin", () => {
    for (const column of ENCRYPTED) {
      expect([column, model.getColumnAccessControlFor(column)]).toEqual([
        column,
        { create: [], read: [], update: [] },
      ]);
    }
  });

  test("every secret of the row is encrypted or hashed: none is left as it is", () => {
    const leftSecrets: Array<string> = Object.keys(LEFT_AS_THEY_ARE).filter(
      (column: string): boolean => {
        return ModelSchema.isSecretColumn(model.getTableColumnMetadata(column));
      },
    );

    expect(leftSecrets).toEqual([]);
    expect(secretColumns().sort()).toEqual([...ENCRYPTED, ...HASHED].sort());
  });

  describe("the hashed columns", () => {
    test.each(
      HASHED.map((column: string): [string] => {
        return [column];
      }),
    )(
      "%s is a HashedString column, with room for its hash, nullable and still unique",
      (column: string) => {
        const metadata: TableColumnMetadata =
          model.getTableColumnMetadata(column);

        expect(metadata.type).toBe(TableColumnType.HashedString);
        expect(metadata.encrypted).toBeFalsy();
        // Made by OneUptime only (GlobalConfigService.createMasterApiKey).
        expect(metadata.computed).toBe(true);
        expect(metadata.hideColumnInDocumentation).toBe(true);
        expect(model.isHashedStringColumn(column)).toBe(true);

        const stored: ColumnMetadataArgs | undefined = typeOrmColumn(column);

        expect(stored?.options.type).toBe(ColumnType.HashedString);
        expect(stored?.options.length).toBe(ColumnLength.HashedString);
        expect(stored?.options.nullable).toBe(true);
        // A hash of a unique key is unique too.
        expect(stored?.options.unique).toBe(true);
        expect(typeof stored?.options.transformer).toBe("object");
      },
    );

    test("each is a secret to the API documentation and to the clients made from it", () => {
      for (const column of HASHED) {
        expect([
          column,
          ModelSchema.isSecretColumn(model.getTableColumnMetadata(column)),
        ]).toEqual([column, true]);
      }
    });

    test("no permission reads, writes or filters any of them", () => {
      for (const column of HASHED) {
        expect([column, model.getColumnAccessControlFor(column)]).toEqual([
          column,
          { create: [], read: [], update: [] },
        ]);
      }
    });

    test("the master API key is read back as its hash, never as a key", () => {
      const transformer: {
        from: (value: unknown) => unknown;
      } = typeOrmColumn("masterApiKey")!.options.transformer as {
        from: (value: unknown) => unknown;
      };
      const read: unknown = transformer.from("a".repeat(64));

      expect(read).toBeInstanceOf(HashedString);
      expect((read as HashedString).isValueHashed()).toBe(true);
    });
  });

  describe("the columns left as they are", () => {
    test.each(Object.entries(LEFT_AS_THEY_ARE))(
      "%s is not encrypted: %s",
      (column: string, reason: string) => {
        const metadata: TableColumnMetadata =
          model.getTableColumnMetadata(column);

        expect(metadata).toBeDefined();
        expect(metadata.encrypted).toBeFalsy();
        expect(reason.length).toBeGreaterThan(20);
      },
    );

    test("the identifiers are not secrets", () => {
      for (const column of Object.keys(LEFT_AS_THEY_ARE)) {
        expect([
          column,
          ModelSchema.isSecretColumn(model.getTableColumnMetadata(column)),
        ]).toEqual([column, false]);
      }
    });
  });
});
