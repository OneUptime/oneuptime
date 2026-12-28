"use strict";

/**
 * A value encrypted as OneUptime stores a credential, for the tests of the
 * scripts that read one: OpenSSL's salted AES-256-CBC, with the passphrase
 * EncryptionKeyCheck.js makes of ENCRYPTION_SECRET.
 */

const crypto = require("crypto");
const { passphraseOf } = require("../../../Scripts/Install/EncryptionKeyCheck");

/** `text`, encrypted with the passphrase of `secret`. */
const encrypt = (text, secret) => {
  const passphrase = passphraseOf(secret);
  const salt = crypto.randomBytes(8);
  const md5 = (data) => {
    return crypto.createHash("md5").update(data).digest();
  };
  const first = md5(Buffer.concat([passphrase, salt]));
  const second = md5(Buffer.concat([first, passphrase, salt]));
  const third = md5(Buffer.concat([second, passphrase, salt]));
  const cipher = crypto.createCipheriv(
    "aes-256-cbc",
    Buffer.concat([first, second]),
    third,
  );

  return Buffer.concat([
    Buffer.from("Salted__", "latin1"),
    salt,
    cipher.update(text, "utf8"),
    cipher.final(),
  ]).toString("base64");
};

module.exports = { encrypt };
