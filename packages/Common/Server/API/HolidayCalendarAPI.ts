import UserMiddleware from "../Middleware/UserAuthorization";
import HolidayCalendarService, {
  Service as HolidayCalendarServiceType,
} from "../Services/HolidayCalendarService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import HolidayCalendarRefresher from "../Utils/OnCall/HolidayCalendarRefresher";
import Response from "../Utils/Response";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import BaseAPI from "./BaseAPI";
import CommonAPI from "./CommonAPI";
import HolidayCalendar from "../../Models/DatabaseModels/HolidayCalendar";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../Types/Exception/BadDataException";
import NotFoundException from "../../Types/Exception/NotFoundException";
import ObjectID from "../../Types/ObjectID";
import ProductKey from "../../Types/Product/ProductKey";

export const HOLIDAY_CALENDAR_NOT_FOUND_MESSAGE: string =
  "Holiday calendar not found, or you do not have access to it.";

/*
 * The holiday calendars (#12639): the CRUD routes, and Read now.
 *
 *   POST /holiday-calendar/:id/read-now
 *
 * reads the calendar's link at once instead of at its next daily read, and
 * answers with what the read found (the calendar's status columns). For
 * whoever may update the calendar - asked as an update asks it
 * (findOneUpdatableById); a calendar the caller may not read is answered as
 * missing. The read runs as OneUptime, through the same egress guard and
 * worker thread as the daily one (HolidayCalendarRefresher), and is refused
 * for a calendar with no link, or within half a minute of its last read.
 */
export default class HolidayCalendarAPI extends BaseAPI<
  HolidayCalendar,
  HolidayCalendarServiceType
> {
  public constructor() {
    super(HolidayCalendar, HolidayCalendarService);

    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/:id/read-now`,
      UserMiddleware.getUserMiddleware,
      ServerProductRoutes.refuseWhileOff(ProductKey.OnCall),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          CommonAPI.assertAuthenticatedProjectPrincipal(props);

          const idParam: string | undefined = req.params["id"];

          // A malformed id would otherwise reach Postgres as a syntax error.
          if (!idParam || !ObjectID.isValidUUID(idParam)) {
            throw new BadDataException(HOLIDAY_CALENDAR_NOT_FOUND_MESSAGE);
          }

          const id: ObjectID = new ObjectID(idParam);

          const calendar: HolidayCalendar | null =
            await HolidayCalendarService.findOneUpdatableById({
              id: id,
              select: {
                _id: true,
              },
              props: props,
            });

          if (!calendar) {
            throw new NotFoundException(HOLIDAY_CALENDAR_NOT_FOUND_MESSAGE);
          }

          await HolidayCalendarRefresher.readNow(id);

          // What the read found, read as the caller reads the calendar.
          const status: HolidayCalendar | null =
            await HolidayCalendarService.findOneById({
              id: id,
              select: {
                _id: true,
                name: true,
                calendarHost: true,
                lastReadAt: true,
                lastReadAttemptAt: true,
                lastReadError: true,
                lastReadHttpStatus: true,
                nextReadAt: true,
              },
              props: props,
            });

          if (!status) {
            throw new NotFoundException(HOLIDAY_CALENDAR_NOT_FOUND_MESSAGE);
          }

          return Response.sendEntityResponse(
            req,
            res,
            status,
            HolidayCalendar,
          );
        } catch (err) {
          next(err);
        }
      },
    );
  }
}
