import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import URL from "../../Types/API/URL";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";

@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/short-link"))
@TableMetadata({
  tableName: "ShortLink",
  singularName: "Short Link",
  pluralName: "Short Links",
  icon: IconProp.Link,
  tableDescription:
    "Short links are used to redirect users to a specific long link in OneUptime.",
})
export default class ShortLink extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Short Link ID",
    description: "Random ID for the short link",
    canReadOnRelationQuery: false,
    example: "abc123xyz",
  })
  public shortId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongURL,
    title: "Long URL",
    description: "Long URL to redirect to",
    canReadOnRelationQuery: false,
    example: "https://example.com/redirect/to/this/long/url",
  })
  public link?: URL = undefined;
}
