import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import ResellerService from "Common/Server/Services/ResellerService";
import IdentityRateLimit, {
  IdentityRateLimitBucket,
} from "Common/Server/Middleware/IdentityRateLimit";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import JSONWebToken from "Common/Server/Utils/JsonWebToken";
import Response from "Common/Server/Utils/Response";
import SecretKeyComparison from "Common/Server/Utils/SecretKeyComparison";
import Reseller from "Common/Models/DatabaseModels/Reseller";

const router: ExpressRouter = Express.getRouter();

const resellerAuthRateLimit: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = IdentityRateLimit.getMiddleware(
  IdentityRateLimitBucket.Login,
);

router.post(
  "/reseller/auth/:resellerid",
  resellerAuthRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const resellerId: string | undefined = req.params["resellerid"];

      if (!resellerId) {
        throw new BadDataException("Reseller ID not found");
      }

      const rawUsername: unknown = req.body?.["username"];
      const rawPassword: unknown = req.body?.["password"];

      /*
       * Require scalar strings so JSON arrays/objects cannot be expanded into
       * SQL IN (...) batch credential guesses by QueryUtil.
       */
      if (typeof rawUsername !== "string" || !rawUsername) {
        throw new BadDataException("Username not found");
      }

      if (typeof rawPassword !== "string" || !rawPassword) {
        throw new BadDataException("Password not found");
      }

      /*
       * Look up by resellerId + username only, then verify the password in
       * constant time so DB timing and query-operator injection cannot leak it.
       */
      const reseller: Reseller | null = await ResellerService.findOneBy({
        query: {
          resellerId: resellerId,
          username: rawUsername,
        },
        select: {
          _id: true,
          resellerId: true,
          password: true,
        },
        props: {
          isRoot: true,
        },
      });

      const storedPassword: string =
        typeof reseller?.password === "string" ? reseller.password : "";

      if (
        !reseller ||
        !storedPassword ||
        !SecretKeyComparison.timingSafeEqual(rawPassword, storedPassword)
      ) {
        throw new BadDataException(
          "Reseller not found or username and password is incorrect",
        );
      }

      // if found then generate a token and return it.

      const token: string = JSONWebToken.sign({
        data: { resellerId: resellerId },
        expiresInSeconds: OneUptimeDate.getDayInSeconds(365),
      });

      return Response.sendJsonObjectResponse(req, res, {
        access: token,
      });
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
