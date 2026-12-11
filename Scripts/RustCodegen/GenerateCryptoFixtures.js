#!/usr/bin/env node
"use strict";

/*
 * Exports golden encryption, password hash, legacy SHA-256 hash, and HMAC
 * derivation fixtures directly from OneUptime's Node crypto modules for
 * cross-language parity verification in `crates/ou-crypto`.
 */

const fs = require("fs");
const path = require("path");
const tsNode = require("ts-node");

const REPO_ROOT = path.resolve(__dirname, "../..");
const SECRET_CURRENT = "golden-test-encryption-secret-v2-abcdef0123456789";
const SECRET_PREVIOUS = "golden-test-encryption-secret-v1-fedcba9876543210";

process.env.ENCRYPTION_SECRET = SECRET_CURRENT;
process.env.ENCRYPTION_SECRET_PREVIOUS = SECRET_PREVIOUS;

tsNode.register({
  transpileOnly: true,
  project: path.join(REPO_ROOT, "packages/Common/tsconfig.json"),
});

const SaltedAES = require(
  path.join(REPO_ROOT, "packages/Common/Server/Utils/SaltedAES.ts"),
).default;
const PasswordHash = require(
  path.join(REPO_ROOT, "packages/Common/Server/Utils/PasswordHash.ts"),
).default;
const HashedString = require(
  path.join(REPO_ROOT, "packages/Common/Types/HashedString.ts"),
).default;
const ObjectID = require(
  path.join(REPO_ROOT, "packages/Common/Types/ObjectID.ts"),
).default;
const TokenSigningKey = require(
  path.join(REPO_ROOT, "packages/Common/Server/Utils/TokenSigningKey.ts"),
).default;

async function main() {
  const plaintexts = [
    "",
    "hello-oneuptime",
    "smtp://user:p@ss#123@mail.example.com:587",
    "unicode: 日本語 🚀 العربية فارسی",
    "A".repeat(257),
  ];

  const currentPassphrase = SaltedAES.passphraseOf(SECRET_CURRENT);
  const previousPassphrase = SaltedAES.passphraseOf(SECRET_PREVIOUS);

  const aesFixtures = plaintexts.map((pt) => {
    return {
      plaintext: pt,
      ciphertextCurrent:
        pt === "" ? "" : SaltedAES.encrypt(pt, currentPassphrase),
      ciphertextPrevious:
        pt === "" ? "" : SaltedAES.encrypt(pt, previousPassphrase),
    };
  });

  const salt =
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
  const secretObj = new ObjectID(SECRET_CURRENT);
  const prevSecretObj = new ObjectID(SECRET_PREVIOUS);

  const passwordPlain = "Correct-Horse-Battery-Staple!42";
  const scryptHashCurrent = await PasswordHash.hash({
    plainValue: passwordPlain,
    salt,
    secret: secretObj,
  });
  const scryptHashPrevious = await PasswordHash.hash({
    plainValue: passwordPlain,
    salt,
    secret: prevSecretObj,
  });

  const legacyV2Hash = await HashedString.hashValue(
    passwordPlain,
    secretObj,
    salt,
  );
  const legacyBareHash = await HashedString.hashValue(
    passwordPlain,
    secretObj,
    null,
  );

  const derivedLabel = "oneuptime-installation-test-label";
  const derivedKeyHex = TokenSigningKey.deriveKey(derivedLabel).toString("hex");

  const payload = {
    secretCurrent: SECRET_CURRENT,
    secretPrevious: SECRET_PREVIOUS,
    aes: aesFixtures,
    password: {
      plaintext: passwordPlain,
      salt,
      scryptHashCurrent,
      scryptHashPrevious,
      legacyV2Hash,
      legacyBareHash,
    },
    tokenSigning: {
      label: derivedLabel,
      derivedKeyHex,
    },
  };

  const outPath = path.join(
    REPO_ROOT,
    "rust/crates/ou-crypto/fixtures/golden_crypto.json",
  );
  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  fs.writeFileSync(outPath, `${JSON.stringify(payload, null, 2)}\n`, "utf8");
  process.stdout.write(`Wrote ${outPath}\n`);
}

main().catch((err) => {
  process.stderr.write(`${err.stack || err}\n`);
  process.exit(1);
});
