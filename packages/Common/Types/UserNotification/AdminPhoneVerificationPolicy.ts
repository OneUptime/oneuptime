export const ADMIN_UNVERIFIED_PHONE_NOT_ON_CLOUD_MESSAGE: string =
  "Allowing SMS and call notifications to unverified admin-added phone numbers is only available on self-hosted installations.";

export interface PhoneNotificationMethodDeliveryCheck {
  isVerified?: boolean | undefined;
  isAddedByAdmin?: boolean | undefined;
  allowUnverifiedAdminPhoneNotifications: boolean;
}

/*
 * Whether an SMS or voice call notification method may receive on-call
 * notifications right now.
 *
 * A verified method is always usable. An unverified method is NEVER marked
 * verified; it is only usable when the installation explicitly opted into
 * paging admin-added phone numbers before verification (self-hosted only)
 * AND this row was actually added by an administrator rather than the user.
 */
export function isPhoneNotificationMethodUsableForDelivery(
  data: PhoneNotificationMethodDeliveryCheck,
): boolean {
  if (data.isVerified) {
    return true;
  }

  return Boolean(
    data.allowUnverifiedAdminPhoneNotifications && data.isAddedByAdmin,
  );
}
