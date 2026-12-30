import { JSONObject } from "../JSON";

const isPlainObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

/*
 * What is saved for `provider` in a column that keeps the settings of each
 * provider under its name (GlobalConfig.smsProviderConfig and
 * callProviderConfig), so that another one can be chosen for a while without
 * losing them. A column from before they were kept apart holds the settings
 * of its one provider alone, and those are answered.
 */
export default function getProviderBucket(
  saved: unknown,
  provider: string,
): JSONObject {
  if (!isPlainObject(saved)) {
    return {};
  }

  const ofProvider: unknown = saved[provider];

  if (isPlainObject(ofProvider)) {
    return { ...ofProvider };
  }

  // Settings of other providers, and none of this one.
  const values: Array<unknown> = Object.values(saved);

  if (values.length > 0 && values.every(isPlainObject)) {
    return {};
  }

  return { ...saved };
}
