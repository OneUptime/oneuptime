import { JSONObject, JSONValue } from "../JSON";

/*
 * PURE HELPERS FOR ENCRYPTED MULTI-PROVIDER SECRET BLOBS AND PARTIAL MERGES.
 *
 * Provider secrets are stored in encrypted VeryLongText columns
 * (GlobalConfig.smsProviderSecrets, GlobalConfig.callProviderSecrets,
 * ProjectCallSMSConfig.providerSecrets) as a JSON string.
 *
 * - On GlobalConfig, the JSON object is keyed by provider type
 *   ({ "Telnyx": { apiKey: "..." }, "SMPP": { password: "..." } }) so
 *   switching between providers never loses saved credentials.
 * - On ProjectCallSMSConfig, the JSON object is flat for that row's
 *   providerType ({ apiKey: "..." }).
 *
 * When a user edits non-secret settings (for example changing a sender phone
 * number or SMPP port) without re-typing their API key or password, partial
 * updates merge into the existing decrypted object:
 * - Omitted keys or empty strings keep the previously stored secret.
 * - Non-empty strings replace the stored secret.
 * - An explicit `null` value clears that secret key.
 *
 * Pure, with no Node or browser APIs.
 */

const isPlainObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

export function parseProviderSecretsJSON(raw: unknown): JSONObject {
  if (isPlainObject(raw)) {
    return { ...raw };
  }

  if (typeof raw !== "string") {
    return {};
  }

  const trimmed: string = raw.trim();

  if (!trimmed) {
    return {};
  }

  try {
    const parsed: unknown = JSON.parse(trimmed);
    return isPlainObject(parsed) ? parsed : {};
  } catch {
    return {};
  }
}

export function stringifyProviderSecretsJSON(
  secrets: JSONObject | null | undefined,
): string | null {
  if (!secrets || !isPlainObject(secrets)) {
    return null;
  }

  const cleaned: JSONObject = {};

  for (const [key, value] of Object.entries(secrets)) {
    if (value === undefined || value === null) {
      continue;
    }

    if (typeof value === "string") {
      if (value.trim().length === 0) {
        continue;
      }

      cleaned[key] = value;
      continue;
    }

    if (isPlainObject(value)) {
      const nested: JSONObject = {};

      for (const [nestedKey, nestedVal] of Object.entries(value)) {
        if (
          nestedVal !== undefined &&
          nestedVal !== null &&
          (typeof nestedVal !== "string" || nestedVal.trim().length > 0)
        ) {
          nested[nestedKey] = nestedVal;
        }
      }

      if (Object.keys(nested).length > 0) {
        cleaned[key] = nested;
      }
      continue;
    }

    cleaned[key] = value;
  }

  return Object.keys(cleaned).length > 0 ? JSON.stringify(cleaned) : null;
}

/*
 * Merges an incoming flat secret object into an existing flat secret object.
 * - undefined or empty/whitespace string: preserves existing secret
 * - explicit null: removes the secret key
 * - non-empty string (or other value): overwrites with the new value
 */
export function mergeFlatProviderSecrets(
  existing: JSONObject | null | undefined,
  incoming: unknown,
): JSONObject {
  const result: JSONObject = isPlainObject(existing) ? { ...existing } : {};

  if (incoming === null) {
    return {};
  }

  const parsedIncoming: JSONObject = parseProviderSecretsJSON(incoming);

  for (const [key, value] of Object.entries(parsedIncoming)) {
    if (key === "__proto__" || key === "constructor" || key === "prototype") {
      continue;
    }

    if (value === null) {
      delete result[key];
      continue;
    }

    if (value === undefined) {
      continue;
    }

    if (typeof value === "string") {
      if (value.trim().length === 0) {
        continue;
      }

      result[key] = value;
      continue;
    }

    result[key] = value;
  }

  return result;
}

/*
 * Merges a provider-keyed secret map (as GlobalConfig holds) where each key is
 * a CallAndSmsProviderType holding a flat secret object.
 */
export function mergeKeyedProviderSecrets(
  existingRaw: unknown,
  incomingRaw: unknown,
  activeProvider?: string | undefined,
): JSONObject {
  const existing: JSONObject = parseProviderSecretsJSON(existingRaw);

  if (incomingRaw === null) {
    return {};
  }

  const incoming: JSONObject = parseProviderSecretsJSON(incomingRaw);
  const result: JSONObject = {};

  for (const [k, v] of Object.entries(existing)) {
    if (isPlainObject(v)) {
      result[k] = { ...v };
    }
  }

  // If incoming is already keyed by provider (values are objects), merge per provider.
  const incomingEntries: Array<[string, JSONValue]> = Object.entries(incoming);
  const looksKeyed: boolean =
    incomingEntries.length > 0 &&
    incomingEntries.every(([, val]: [string, JSONValue]) => {
      return isPlainObject(val) || val === null;
    });

  if (looksKeyed) {
    for (const [providerKey, providerSecrets] of incomingEntries) {
      if (
        providerKey === "__proto__" ||
        providerKey === "constructor" ||
        providerKey === "prototype"
      ) {
        continue;
      }

      if (providerSecrets === null) {
        delete result[providerKey];
      } else {
        const merged: JSONObject = mergeFlatProviderSecrets(
          isPlainObject(result[providerKey])
            ? (result[providerKey] as JSONObject)
            : undefined,
          providerSecrets,
        );

        if (Object.keys(merged).length > 0) {
          result[providerKey] = merged;
        } else {
          delete result[providerKey];
        }
      }
    }

    return result;
  }

  // Otherwise treat incoming as flat secrets for the activeProvider.
  if (activeProvider && incomingEntries.length > 0) {
    const merged: JSONObject = mergeFlatProviderSecrets(
      isPlainObject(result[activeProvider])
        ? (result[activeProvider] as JSONObject)
        : undefined,
      incoming,
    );

    if (Object.keys(merged).length > 0) {
      result[activeProvider] = merged;
    } else {
      delete result[activeProvider];
    }
  }

  return result;
}

/*
 * Merges a provider-keyed non-secret config object on GlobalConfig so editing
 * one provider preserves saved non-secret settings of other providers.
 */
export function mergeKeyedProviderConfig(
  existingRaw: unknown,
  incomingRaw: unknown,
  activeProvider?: string | undefined,
): JSONObject | null {
  const existing: JSONObject = isPlainObject(existingRaw)
    ? { ...existingRaw }
    : {};

  if (incomingRaw === null) {
    return null;
  }

  if (!isPlainObject(incomingRaw)) {
    return Object.keys(existing).length > 0 ? existing : null;
  }

  const incomingEntries: Array<[string, JSONValue]> =
    Object.entries(incomingRaw);

  if (incomingEntries.length === 0) {
    return Object.keys(existing).length > 0 ? existing : null;
  }

  const looksKeyed: boolean = incomingEntries.every(
    ([, val]: [string, JSONValue]) => {
      return isPlainObject(val) || val === null;
    },
  );

  const result: JSONObject = {};

  for (const [k, v] of Object.entries(existing)) {
    if (isPlainObject(v)) {
      result[k] = { ...v };
    }
  }

  if (looksKeyed) {
    for (const [providerKey, providerCfg] of incomingEntries) {
      if (
        providerKey === "__proto__" ||
        providerKey === "constructor" ||
        providerKey === "prototype"
      ) {
        continue;
      }

      if (providerCfg === null) {
        delete result[providerKey];
      } else {
        result[providerKey] = { ...(providerCfg as JSONObject) };
      }
    }
  } else if (activeProvider) {
    result[activeProvider] = { ...incomingRaw };
  }

  return Object.keys(result).length > 0 ? result : null;
}

/*
 * Extracts the settings object for `provider` from a container that may be
 * either provider-keyed (`{ [provider]: { ... } }`) or already flat (`{ ... }`).
 */
export function extractProviderBucket(
  raw: unknown,
  provider: string,
): JSONObject {
  const obj: JSONObject = parseProviderSecretsJSON(raw);

  if (isPlainObject(obj[provider])) {
    return { ...(obj[provider] as JSONObject) };
  }

  // Check if the object contains any known nested provider buckets; if so, this provider has no entry.
  const entries: Array<[string, JSONValue]> = Object.entries(obj);

  if (
    entries.length > 0 &&
    entries.every(([, v]: [string, JSONValue]) => {
      return isPlainObject(v);
    })
  ) {
    return {};
  }

  return obj;
}

/*
 * Collects all non-empty string values from a secrets object so HTTP clients
 * and error formatters can scrub them before logging or returning messages.
 */
export function collectSecretStrings(secrets: unknown): Array<string> {
  const found: Array<string> = [];
  const visit: (node: unknown) => void = (node: unknown): void => {
    if (typeof node === "string") {
      if (node.trim().length >= 4) {
        found.push(node);
      }

      return;
    }

    if (Array.isArray(node)) {
      for (const item of node) {
        visit(item);
      }

      return;
    }

    if (isPlainObject(node)) {
      for (const val of Object.values(node)) {
        visit(val);
      }
    }
  };

  visit(parseProviderSecretsJSON(secrets));
  return found;
}
