import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import {
  DocsFeedbackReason,
  ProductFeedbackKind,
} from "../../Types/ProductFeedback/ProductFeedback";

/*
 * WHAT PEOPLE TOLD ONEUPTIME (issue #6832): one row per answer - "How easy
 * was that?" at the end of a guided setup, Give feedback, "Was this clear?"
 * under an explanation, the first-week check-in.
 *
 * Kept on this server, and read by its master admins only (Admin Dashboard
 * > Feedback, through the master-admin routes of ProductFeedbackAPI). It
 * has no CRUD API: ProductFeedbackService writes it as root, from the
 * routes' own checks, so every column's access is empty.
 *
 * A row names nobody: no person, no project, no address. It holds the
 * answer, the page as a route pattern with no ids and the product version
 * (Types/ProductFeedback/ProductFeedback, readProductFeedbackSubmission),
 * and when it was given (createdAt).
 *
 * "Was this page helpful?" on a docs page is kept here too, where a master
 * admin switched keeping it on (#7209): its kind docs_page, the docs page
 * as its topic, and for a no what went wrong (reason).
 *
 * Kept PRODUCT_FEEDBACK_RETENTION_IN_DAYS, then deleted by the daily purge
 * (ProductFeedbackService); a master admin may delete one sooner (#7366).
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "ProductFeedback",
  singularName: "Product Feedback",
  pluralName: "Product Feedback",
  icon: IconProp.Chat,
  tableDescription:
    "What people told OneUptime about how it went: the question at the end of a guided setup, Give feedback, Was this clear? and the first-week check-in.",
})
export default class ProductFeedback extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(ProductFeedbackKind),
    title: "Kind",
    description:
      "How the answer was given: setup_flow (the end of a guided setup), general (Give feedback), explanation (Was this clear?), check_in (the first-week check-in) or docs_page (Was this page helpful? on a docs page).",
  })
  public kind?: ProductFeedbackKind = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Topic",
    description:
      "What the answer is about, as the code names it: the guided setup (website_down), the explanation (how_oneuptime_works, term.criteria), first_week, help, or the docs page (monitor/website-monitor).",
  })
  public topic?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.SmallPositiveNumber,
    title: "Score",
    description:
      "How easy it was, from 1 (very hard) to 5 (very easy). Only for the question at the end of a guided setup.",
  })
  public score?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    title: "Is Positive",
    description:
      "Thumbs up on Was this clear?, or Yes to the first-week check-in; false for thumbs down or Not yet.",
  })
  public isPositive?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    title: "Details",
    description:
      "What the person wrote, if anything: what got in the way, or what they were trying to do and what happened.",
  })
  public details?: string = undefined;

  /*
   * One of four words the docs page offers after a no, never words anyone
   * wrote (Types/ProductFeedback/ProductFeedback's DocsFeedbackReason).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DocsFeedbackReason),
    title: "Reason",
    description:
      "What went wrong, for a no to Was this page helpful? on a docs page: unclear, missing, wrong or not_found.",
  })
  public reason?: DocsFeedbackReason = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Page",
    description:
      "The page the answer was given on, as a route with no ids: /dashboard/:projectId/monitors/:id.",
  })
  public page?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Product Version",
    description: "The OneUptime version the answer was given on.",
  })
  public productVersion?: string = undefined;
}
