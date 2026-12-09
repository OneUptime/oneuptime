import MasterAdminAuthorization from "../Middleware/MasterAdminAuthorization";
import UserMiddleware from "../Middleware/UserAuthorization";
import ProductFeedbackService from "../Services/ProductFeedbackService";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import GiveFeedbackEmail, {
  GiveFeedbackDelivery,
} from "../Utils/GiveFeedbackEmail";
import ProductFeedbackRateLimit from "../Utils/ProductFeedbackRateLimit";
import Response from "../Utils/Response";
import CommonAPI from "./CommonAPI";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../Types/Exception/NotFoundException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import {
  FeedbackQuestionDecision,
  GiveFeedbackReceipt,
  PRODUCT_FEEDBACK_ADMIN_ANSWER_ROUTE,
  PRODUCT_FEEDBACK_ADMIN_LIST_ROUTE,
  PRODUCT_FEEDBACK_ADMIN_SUMMARY_ROUTE,
  PRODUCT_FEEDBACK_ASK_ROUTE,
  PRODUCT_FEEDBACK_DETAILS_ROUTE,
  PRODUCT_FEEDBACK_LIST_MAX_PAGE_SIZE,
  PRODUCT_FEEDBACK_LIST_PAGE_SIZE,
  PRODUCT_FEEDBACK_ROUTE,
  PRODUCT_FEEDBACK_SEARCH_MAX_LENGTH,
  PRODUCT_FEEDBACK_SETTINGS_ROUTE,
  PRODUCT_FEEDBACK_TOPIC_MAX_LENGTH,
  GIVE_FEEDBACK_NOT_TAKEN_MESSAGE,
  ProductFeedbackKind,
  ProductFeedbackSettings,
  ProductFeedbackSubmission,
  isProductFeedbackKind,
  readFeedbackQuestionKey,
  readProductFeedbackSubmission,
  toFeedbackDetails,
} from "../../Types/ProductFeedback/ProductFeedback";

/*
 * ASKING PEOPLE, OVER HTTP (issue #6832). The rules are in Types/
 * ProductFeedback/ProductFeedback; ProductFeedbackService keeps the
 * answers on this server.
 *
 * A bare router, as WelcomeChecklistAPI is: ProductFeedback has no CRUD
 * API, and the service reads and writes as root, so the checks here are
 * the whole gate.
 *
 * For a signed-in person (no session is a 401, so an expired one refreshes
 * and sends again):
 *
 *   GET  /product-feedback/settings  whether this server asks, whether it
 *                                    asks me, and where Give feedback goes
 *                                    (giveFeedbackGoesTo)
 *   POST /product-feedback/ask       { question }: may I ask this now?
 *                                    { ask, reason }. A yes is written down
 *                                    as asked. The project in `tenantid`,
 *                                    when the person is its member, is
 *                                    checked for an open incident or alert.
 *   POST /product-feedback           an answer: { kind, topic, score,
 *                                    isPositive, details, page, version } -
 *                                    only these are read; { answerId }.
 *                                    Give feedback is also emailed to the
 *                                    team that reads it, after the answer
 *                                    (GiveFeedbackEmail), with who sent it
 *                                    and the project in `tenantid` when
 *                                    they are its member; the answer says
 *                                    { isEmailed, copyTo }
 *   POST /product-feedback/details   { answerId, details }: the words written
 *                                    after a one-click answer; { added }
 *
 * The two that keep an answer refuse while a master admin has switched
 * feedback off for the server, and take at most
 * PRODUCT_FEEDBACK_ANSWERS_PER_HOUR answers an hour from one person.
 *
 * For master admins only (Admin Dashboard > Feedback):
 *
 *   GET    /product-feedback/admin/summary  the last 90 days by question,
 *                                           the docs pages, and Ask AI's
 *                                           thumbs
 *   GET    /product-feedback/admin/list     ?kind=&skip=&limit=: the
 *                                           answers, newest first
 *   DELETE /product-feedback/admin/answer/:answerId
 *                                           one answer, for good, at once
 *                                           (#7366); { deleted }
 */
const router: ExpressRouter = Express.getRouter();

export const PRODUCT_FEEDBACK_OFF_MESSAGE: string =
  "Feedback is turned off on this server. Ask your server's admin to turn it on in the Admin Dashboard, under Feedback.";

export const PRODUCT_FEEDBACK_TOO_MANY_MESSAGE: string =
  "You have sent a lot of feedback in the last hour. Thank you - please wait a while, then send it again.";

const readBody: (req: ExpressRequest) => JSONObject = (
  req: ExpressRequest,
): JSONObject => {
  const body: unknown = req.body;

  if (!body || typeof body !== "object" || Array.isArray(body)) {
    return {};
  }

  return body as JSONObject;
};

const readQueryString: (req: ExpressRequest, name: string) => string = (
  req: ExpressRequest,
  name: string,
): string => {
  const value: unknown = (req.query as Record<string, unknown>)[name];

  return typeof value === "string" ? value : "";
};

const WHOLE_NUMBER: RegExp = /^\d+$/;

const readWholeNumber: (
  req: ExpressRequest,
  name: string,
  fallback: number,
) => number = (req: ExpressRequest, name: string, fallback: number): number => {
  const raw: string = readQueryString(req, name);

  if (!raw) {
    return fallback;
  }

  if (!WHOLE_NUMBER.test(raw)) {
    throw new BadDataException(
      `Set ${name} to a whole number of 0 or more, then load the list again.`,
    );
  }

  return Number(raw);
};

// The signed-in person asking.
const readUserId: (req: ExpressRequest) => Promise<{
  userId: ObjectID;
  props: DatabaseCommonInteractionProps;
}> = async (
  req: ExpressRequest,
): Promise<{ userId: ObjectID; props: DatabaseCommonInteractionProps }> => {
  const props: DatabaseCommonInteractionProps =
    await CommonAPI.getDatabaseCommonInteractionProps(req);

  const userId: ObjectID = CommonAPI.assertAuthenticatedUser(
    props,
    "Sign in to OneUptime as yourself to give feedback: an API key cannot.",
  );

  return { userId, props };
};

/*
 * The project in `tenantid` when the person is its member: its incidents
 * and alerts are checked before a question is asked. Anything else asks
 * about no project.
 */
const readMemberProjectId: (
  props: DatabaseCommonInteractionProps,
) => ObjectID | null = (
  props: DatabaseCommonInteractionProps,
): ObjectID | null => {
  const projectId: ObjectID | undefined = props.tenantId;

  if (
    !projectId ||
    !props.userTenantAccessPermission ||
    !props.userTenantAccessPermission[projectId.toString()]
  ) {
    return null;
  }

  return projectId;
};

// An answer is kept only while the server asks, and not too many from one person.
const assertMayAnswer: (userId: ObjectID) => Promise<void> = async (
  userId: ObjectID,
): Promise<void> => {
  if (!(await ProductFeedbackService.isServerOn())) {
    throw new NotAuthorizedException(PRODUCT_FEEDBACK_OFF_MESSAGE);
  }

  if (!ProductFeedbackRateLimit.take(userId.toString(), Date.now())) {
    throw new BadDataException(PRODUCT_FEEDBACK_TOO_MANY_MESSAGE);
  }
};

router.get(
  PRODUCT_FEEDBACK_SETTINGS_ROUTE,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const { userId } = await readUserId(req);

      const settings: ProductFeedbackSettings =
        await ProductFeedbackService.getSettings(userId);

      return Response.sendJsonObjectResponse(req, res, {
        isOn: settings.isOn,
        isAskingMe: settings.isAskingMe,
        ...(settings.giveFeedbackGoesTo
          ? { giveFeedbackGoesTo: settings.giveFeedbackGoesTo }
          : {}),
        /*
         * Whether Give feedback is offered, and the address it goes to or
         * the page it opens where a master admin chose one (#10865).
         */
        ...(typeof settings.isGiveFeedbackOffered === "boolean"
          ? { isGiveFeedbackOffered: settings.isGiveFeedbackOffered }
          : {}),
        ...(settings.giveFeedbackTo
          ? { giveFeedbackTo: settings.giveFeedbackTo }
          : {}),
        ...(settings.giveFeedbackUrl
          ? { giveFeedbackUrl: settings.giveFeedbackUrl }
          : {}),
      });
    } catch (err) {
      next(err);
    }
  },
);

router.post(
  PRODUCT_FEEDBACK_ASK_ROUTE,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const { userId, props } = await readUserId(req);
      const key: string | null = readFeedbackQuestionKey(
        readBody(req)["question"],
      );

      if (!key) {
        throw new BadDataException(
          "Name the question as setup_flow:<setup> or check_in:<project>, then ask again.",
        );
      }

      const decision: FeedbackQuestionDecision =
        await ProductFeedbackService.ask({
          userId: userId,
          projectId: readMemberProjectId(props),
          key: key,
          now: new Date(),
        });

      return Response.sendJsonObjectResponse(req, res, {
        ask: decision === FeedbackQuestionDecision.Ask,
        reason: decision,
      });
    } catch (err) {
      next(err);
    }
  },
);

router.post(
  PRODUCT_FEEDBACK_ROUTE,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const { userId, props } = await readUserId(req);

      const submission: ProductFeedbackSubmission | string =
        readProductFeedbackSubmission(readBody(req));

      if (typeof submission === "string") {
        throw new BadDataException(submission);
      }

      await assertMayAnswer(userId);

      /*
       * Give feedback where the server does not take it here - hidden, sent
       * to a page of the server's own, or to an address it cannot email
       * (#10865) - is refused, never kept and called sent: the person is
       * told to look in Help, which says where it goes.
       */
      if (
        submission.kind === ProductFeedbackKind.General &&
        !(await ProductFeedbackService.isGiveFeedbackTaken())
      ) {
        throw new BadDataException(GIVE_FEEDBACK_NOT_TAKEN_MESSAGE);
      }

      const answerId: ObjectID =
        await ProductFeedbackService.submit(submission);

      if (submission.kind !== ProductFeedbackKind.General) {
        return Response.sendJsonObjectResponse(req, res, {
          answerId: answerId.toString(),
        });
      }

      /*
       * Give feedback is a message, emailed to the team that reads it once
       * it is kept (GiveFeedbackEmail, #8893). What will be sent is decided
       * first, so the dialog says only what is true; it is sent after the
       * answer, so a slow or failing mail server never fails or slows
       * giving feedback.
       */
      const delivery: GiveFeedbackDelivery | null =
        await GiveFeedbackEmail.prepare({
          userId: userId,
          projectId: readMemberProjectId(props),
          submission: submission,
          nowMs: Date.now(),
        });

      const receipt: GiveFeedbackReceipt =
        GiveFeedbackEmail.getReceipt(delivery);

      Response.sendJsonObjectResponse(req, res, {
        answerId: answerId.toString(),
        isEmailed: receipt.isEmailed,
        copyTo: receipt.copyTo,
      });

      if (delivery) {
        void GiveFeedbackEmail.send(delivery);
      }

      return;
    } catch (err) {
      next(err);
    }
  },
);

router.post(
  PRODUCT_FEEDBACK_DETAILS_ROUTE,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const { userId } = await readUserId(req);
      const body: JSONObject = readBody(req);
      const answerId: unknown = body["answerId"];
      const details: string | null = toFeedbackDetails(body["details"]);

      if (typeof answerId !== "string" || !ObjectID.isValidUUID(answerId)) {
        throw new BadDataException(
          "Send the answerId the answer came back with, then send the words again.",
        );
      }

      if (!details) {
        throw new BadDataException(
          "Write what got in the way, then send it again.",
        );
      }

      await assertMayAnswer(userId);

      const added: boolean = await ProductFeedbackService.addDetails({
        answerId: new ObjectID(answerId),
        details: details,
        now: new Date(),
      });

      return Response.sendJsonObjectResponse(req, res, { added: added });
    } catch (err) {
      next(err);
    }
  },
);

router.get(
  PRODUCT_FEEDBACK_ADMIN_SUMMARY_ROUTE,
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        (await ProductFeedbackService.getAdminSummary(
          new Date(),
        )) as unknown as JSONObject,
      );
    } catch (err) {
      next(err);
    }
  },
);

const readOptionalBoolean: (req: ExpressRequest, name: string) => boolean = (
  req: ExpressRequest,
  name: string,
): boolean => {
  const raw: string = readQueryString(req, name).trim().toLowerCase();

  if (!raw || raw === "false") {
    return false;
  }

  if (raw === "true") {
    return true;
  }

  throw new BadDataException(
    `Set ${name} to true or false, or leave it out, then load the list again.`,
  );
};

router.get(
  PRODUCT_FEEDBACK_ADMIN_LIST_ROUTE,
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const kind: string = readQueryString(req, "kind");

      if (kind && !isProductFeedbackKind(kind)) {
        throw new BadDataException(
          "Set kind to setup_flow, general, explanation, check_in or docs_page, or leave it out for every kind, then load the list again.",
        );
      }

      const limit: number = Math.min(
        Math.max(
          readWholeNumber(req, "limit", PRODUCT_FEEDBACK_LIST_PAGE_SIZE),
          1,
        ),
        PRODUCT_FEEDBACK_LIST_MAX_PAGE_SIZE,
      );

      const topic: string = readQueryString(req, "topic")
        .trim()
        .slice(0, PRODUCT_FEEDBACK_TOPIC_MAX_LENGTH);
      const onlyWithDetails: boolean = readOptionalBoolean(req, "withDetails");
      const onlyNeedsAttention: boolean = readOptionalBoolean(
        req,
        "needsAttention",
      );
      const search: string = readQueryString(req, "search")
        .trim()
        .slice(0, PRODUCT_FEEDBACK_SEARCH_MAX_LENGTH);

      return Response.sendJsonObjectResponse(
        req,
        res,
        (await ProductFeedbackService.getAdminList({
          kind: kind ? (kind as ProductFeedbackKind) : null,
          skip: readWholeNumber(req, "skip", 0),
          limit: limit,
          ...(topic ? { topic } : {}),
          ...(onlyWithDetails ? { onlyWithDetails } : {}),
          ...(onlyNeedsAttention ? { onlyNeedsAttention } : {}),
          ...(search ? { search } : {}),
        })) as unknown as JSONObject,
      );
    } catch (err) {
      next(err);
    }
  },
);

/*
 * A master admin deletes one answer, for good and at once (#7366): what a
 * person wrote may hold more than they meant to say. Every answer is kept
 * PRODUCT_FEEDBACK_RETENTION_IN_DAYS anyway, and deleted by the daily
 * purge after. An answer that is not there (deleted already, or never
 * one) is a 404, so a second press says so rather than pretending.
 */
export const PRODUCT_FEEDBACK_ANSWER_NOT_FOUND_MESSAGE: string =
  "This answer is not on this server any more: it was deleted already, or it was kept longer than answers are. Load the list again.";

router.delete(
  `${PRODUCT_FEEDBACK_ADMIN_ANSWER_ROUTE}/:answerId`,
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const answerId: unknown = req.params?.["answerId"];

      if (typeof answerId !== "string" || !ObjectID.isValidUUID(answerId)) {
        throw new BadDataException(
          "Name the answer by the id it is listed with, then delete it again.",
        );
      }

      const isDeleted: boolean = await ProductFeedbackService.deleteAnswer(
        new ObjectID(answerId),
      );

      if (!isDeleted) {
        throw new NotFoundException(PRODUCT_FEEDBACK_ANSWER_NOT_FOUND_MESSAGE);
      }

      return Response.sendJsonObjectResponse(req, res, { deleted: true });
    } catch (err) {
      next(err);
    }
  },
);

export default router;
