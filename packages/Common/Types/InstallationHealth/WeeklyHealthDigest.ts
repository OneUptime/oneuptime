/*
 * WHETHER THE WEEKLY HEALTH DIGEST IS SENT (#12801): the week of OneUptime
 * Health, emailed to master admins on Monday mornings. The Workers sum it up
 * and send it (health_record.rs in ou-workers, which reads its switch by the
 * same two rules); the Outage Notifications card shows and sets the switch.
 */

// Whether the digest is sent until a master admin chooses: on a self-hosted server only.
export const isWeeklyHealthDigestOnByDefault: (
  isBillingEnabled: boolean,
) => boolean = (isBillingEnabled: boolean): boolean => {
  return !isBillingEnabled;
};

export const isWeeklyHealthDigestOn: (
  value: boolean | null | undefined,
  isBillingEnabled: boolean,
) => boolean = (
  value: boolean | null | undefined,
  isBillingEnabled: boolean,
): boolean => {
  return typeof value === "boolean"
    ? value
    : isWeeklyHealthDigestOnByDefault(isBillingEnabled);
};
