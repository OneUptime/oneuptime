// The browser push key pair (VAPID) npm start gives config.env.

const crypto = require("crypto");

/*
 * WHY (#12843)
 *
 * Browser notifications for alerts and on-call need a VAPID key pair: a
 * browser subscribes with its public key, and its push service takes a push
 * only when it is signed with the private one. config.example.env ships
 * VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY empty, and nothing made a pair, so
 * every new server's setup checklist said browser notifications were not set
 * up until someone ran `npx web-push generate-vapid-keys` and pasted the
 * result.
 *
 * So npm start makes one - a P-256 pair from the CSPRNG, as web-push does -
 * while both are empty, and writes it into config.env. Never in place of a
 * key that is set: every browser that subscribed with a pair gets nothing
 * signed with another, so a pair, once made, is the install's for good. Not
 * while VAPID_PRIVATE_KEY_FILE is set either: OneUptime reads the private key
 * from that file (Common/Server/Utils/SecretFiles), and the public key has to
 * be that key's own. And not one key alone: the one that is set says the
 * operator meant to set both, and the app says which is missing.
 *
 * An install that runs OneUptime without npm start - the quick start, the
 * Helm chart - gets a pair the app makes for itself and keeps in its
 * database (Common/Server/Utils/VapidKeys).
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const VAPID_PUBLIC_KEY_SETTING = "VAPID_PUBLIC_KEY";
const VAPID_PRIVATE_KEY_SETTING = "VAPID_PRIVATE_KEY";
const VAPID_PRIVATE_KEY_FILE_SETTING = "VAPID_PRIVATE_KEY_FILE";

// prime256v1, the curve VAPID signs with (RFC 8292).
const CURVE = "prime256v1";
const PUBLIC_KEY_BYTES = 65;
const PRIVATE_KEY_BYTES = 32;
// An uncompressed point starts with 0x04 (SEC 1).
const UNCOMPRESSED_POINT_PREFIX = 0x04;
// URL-safe base64 without padding, as web-push takes a key.
const BASE64URL_PATTERN = /^[A-Za-z0-9_-]+$/;

const toBase64Url = (bytes) => {
  return bytes
    .toString("base64")
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");
};

const fromBase64Url = (text) => {
  if (typeof text !== "string" || !BASE64URL_PATTERN.test(text)) {
    return null;
  }

  return Buffer.from(text.replace(/-/g, "+").replace(/_/g, "/"), "base64");
};

// `bytes`, with zeros in front up to `length`: OpenSSL leaves leading zeros out.
const padded = (bytes, length) => {
  return bytes.length >= length
    ? bytes
    : Buffer.concat([Buffer.alloc(length - bytes.length), bytes]);
};

/*
 * A new P-256 pair, as `npx web-push generate-vapid-keys` makes one: the
 * uncompressed public point and the private scalar, padded to their full
 * lengths, in URL-safe base64 without padding.
 */
const generateVapidKeys = () => {
  const curve = crypto.createECDH(CURVE);

  curve.generateKeys();

  return {
    publicKey: toBase64Url(padded(curve.getPublicKey(), PUBLIC_KEY_BYTES)),
    privateKey: toBase64Url(padded(curve.getPrivateKey(), PRIVATE_KEY_BYTES)),
  };
};

/*
 * Whether `keyPair` is a pair web-push signs with: a 65-byte uncompressed
 * point and a 32-byte scalar, the point being the scalar's own.
 */
const isVapidKeyPair = (keyPair) => {
  if (!keyPair) {
    return false;
  }

  const publicBytes = fromBase64Url(keyPair.publicKey);
  const privateBytes = fromBase64Url(keyPair.privateKey);

  if (
    !publicBytes ||
    !privateBytes ||
    publicBytes.length !== PUBLIC_KEY_BYTES ||
    publicBytes[0] !== UNCOMPRESSED_POINT_PREFIX ||
    privateBytes.length !== PRIVATE_KEY_BYTES
  ) {
    return false;
  }

  try {
    const curve = crypto.createECDH(CURVE);

    curve.setPrivateKey(privateBytes);

    return padded(curve.getPublicKey(), PUBLIC_KEY_BYTES).equals(publicBytes);
  } catch (_error) {
    // Not a scalar of the curve: zero, or not below its order.
    return false;
  }
};

const settingOf = (settings, name) => {
  return String(settings.get(name) || "").trim();
};

/*
 * Whether npm start makes the pair, from config.env's settings (readSettings):
 * only while VAPID_PUBLIC_KEY, VAPID_PRIVATE_KEY and VAPID_PRIVATE_KEY_FILE
 * are all empty, or not there at all.
 */
const needsVapidKeys = (settings) => {
  return (
    settingOf(settings, VAPID_PUBLIC_KEY_SETTING) === "" &&
    settingOf(settings, VAPID_PRIVATE_KEY_SETTING) === "" &&
    settingOf(settings, VAPID_PRIVATE_KEY_FILE_SETTING) === ""
  );
};

module.exports = {
  VAPID_PUBLIC_KEY_SETTING,
  VAPID_PRIVATE_KEY_SETTING,
  VAPID_PRIVATE_KEY_FILE_SETTING,
  generateVapidKeys,
  isVapidKeyPair,
  needsVapidKeys,
};
