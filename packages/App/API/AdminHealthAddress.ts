import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import AddressCheck from "Common/Server/Utils/Network/AddressCheck";
import AddressCheckStore from "Common/Server/Utils/Network/AddressCheckStore";
import Response from "Common/Server/Utils/Response";
import { getServerInstallKind } from "Common/Server/Utils/ServerSetup/ServerInstallKind";
import { AddressCheckResult } from "Common/Types/InstallationHealth/AddressCheck";
import AddressCheckFindings from "Common/Types/InstallationHealth/AddressCheckFindings";
import { InstallationHealthFinding } from "Common/Types/InstallationHealth/InstallationHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";

/*
 * THE ADDRESS CHECK, ASKED FOR (#12976).
 *
 * POST /admin/health/address-check, with the cluster key: `npm run doctor`
 * and diagnose.sh ask the server to open HTTP_PROTOCOL://HOST as a visitor
 * does - through the proxy, the load balancer or the CDN in front of it -
 * and to say what did not get through (Server/Utils/Network/AddressCheck),
 * kept for a day (AddressCheckStore). The answer carries what the check
 * found, and its findings as OneUptime Health words them, with the fix of
 * the proxy it named (AddressCheckFindings): each caller prints them as
 * they are, so all say the same thing in the same words.
 */

// An address check now, kept for a day; one under way on this App server is joined.
export const runAddressCheck: () => Promise<AddressCheckResult> =
  async (): Promise<AddressCheckResult> => {
    return await AddressCheckStore.run((): Promise<AddressCheckResult> => {
      return AddressCheck.run();
    });
  };

// { result, findings }: what the check found, and what it found wrong.
export const getAddressCheckAnswer: (
  result: AddressCheckResult | null,
) => JSONObject = (result: AddressCheckResult | null): JSONObject => {
  const findings: Array<InstallationHealthFinding> =
    AddressCheckFindings.getFindings(result, getServerInstallKind(process.env));

  return {
    result: result ? (JSON.parse(JSON.stringify(result)) as JSONObject) : null,
    findings: JSON.parse(JSON.stringify(findings)) as JSONArray,
  };
};

export const answerAddressCheck: () => (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = (): ((
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void>) => {
  return async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        getAddressCheckAnswer(await runAddressCheck()),
      );
    } catch (err) {
      return next(err);
    }
  };
};
