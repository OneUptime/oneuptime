import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { isPhoneNotificationMethodUsableForDelivery } from "Common/Types/UserNotification/AdminPhoneVerificationPolicy";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * YOUR OWN NUMBERS AN ADMINISTRATOR ADDED, NOT VERIFIED YET (#12627).
 *
 * A self-hosted server may page a number an administrator added before its
 * owner verifies it (#11265, AdminPhoneVerificationPolicy). How to Reach Me
 * names such a number in a step exactly when a page would reach it. On a
 * member's page On-Call Readiness says so (isUsableUnverified); on your own
 * page your SMS and call rows say whether an administrator added each
 * number, and your own Notification Methods read
 * (GET /user-notification-method-admin/user/:you) says whether the server
 * pages it - asked only when one of your numbers is both.
 */

// What a phone row of yours says of itself.
export interface OwnPhoneRow {
  isVerified?: boolean | undefined;
  isAddedByAdmin?: boolean | undefined;
}

// Whether any row is a number an administrator added that waits for its code.
export const hasUnverifiedAdminAddedPhone: (
  rows: ReadonlyArray<OwnPhoneRow>,
) => boolean = (rows: ReadonlyArray<OwnPhoneRow>): boolean => {
  return rows.some((row: OwnPhoneRow): boolean => {
    return !row.isVerified && Boolean(row.isAddedByAdmin);
  });
};

/*
 * Whether a page reaches the number while it waits for its code: added by
 * an administrator, on a server that pages such numbers. Never for a
 * verified one: that is reached as verified.
 */
export const isOwnPhoneUsableUnverified: (data: {
  row: OwnPhoneRow;
  allowUnverifiedAdminPhoneNotifications: boolean;
}) => boolean = (data: {
  row: OwnPhoneRow;
  allowUnverifiedAdminPhoneNotifications: boolean;
}): boolean => {
  return (
    !data.row.isVerified &&
    isPhoneNotificationMethodUsableForDelivery({
      isVerified: data.row.isVerified,
      isAddedByAdmin: data.row.isAddedByAdmin,
      allowUnverifiedAdminPhoneNotifications:
        data.allowUnverifiedAdminPhoneNotifications,
    })
  );
};

// Whether a page reaches the number at all: verified, or as above.
export const isOwnPhonePaged: (data: {
  row: OwnPhoneRow;
  allowUnverifiedAdminPhoneNotifications: boolean;
}) => boolean = (data: {
  row: OwnPhoneRow;
  allowUnverifiedAdminPhoneNotifications: boolean;
}): boolean => {
  return Boolean(data.row.isVerified) || isOwnPhoneUsableUnverified(data);
};

/*
 * Whether this server pages numbers administrators added before they are
 * verified, as your own Notification Methods read says. A read that fails
 * is a no: a number that might not be called is not offered.
 */
export const readAllowUnverifiedAdminPhoneNotifications: (
  userId: ObjectID,
) => Promise<boolean> = async (userId: ObjectID): Promise<boolean> => {
  try {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          `/user-notification-method-admin/user/${userId.toString()}`,
        ),
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      return false;
    }

    return response.data["allowUnverifiedAdminPhoneNotifications"] === true;
  } catch {
    return false;
  }
};

/*
 * The same, asked only when one of your phone rows is a number an
 * administrator added that waits for its code: with none, nothing would
 * change, so no request is made and the answer is no.
 */
export const readAllowUnverifiedAdminPhoneNotificationsFor: (data: {
  userId: ObjectID;
  rows: ReadonlyArray<OwnPhoneRow>;
}) => Promise<boolean> = async (data: {
  userId: ObjectID;
  rows: ReadonlyArray<OwnPhoneRow>;
}): Promise<boolean> => {
  if (!hasUnverifiedAdminAddedPhone(data.rows)) {
    return false;
  }

  return readAllowUnverifiedAdminPhoneNotifications(data.userId);
};
