import Hostname from "./API/Hostname";
import Route from "./API/Route";
import URL from "./API/URL";
import EqualTo from "./BaseDatabase/EqualTo";
import EqualToOrNull from "./BaseDatabase/EqualToOrNull";
import GreaterThan from "./BaseDatabase/GreaterThan";
import GreaterThanOrEqual from "./BaseDatabase/GreaterThanOrEqual";
import InBetween from "./BaseDatabase/InBetween";
import Includes from "./BaseDatabase/Includes";
import IncludesAll from "./BaseDatabase/IncludesAll";
import IncludesAnyOfGroups from "./BaseDatabase/IncludesAnyOfGroups";
import IncludesNone from "./BaseDatabase/IncludesNone";
import IncludesNoneOrNull from "./BaseDatabase/IncludesNoneOrNull";
import StartsWith from "./BaseDatabase/StartsWith";
import EndsWith from "./BaseDatabase/EndsWith";
import NotContains from "./BaseDatabase/NotContains";
import Wildcard from "./BaseDatabase/Wildcard";
import NotWildcard from "./BaseDatabase/NotWildcard";
import OnWatchlist from "./BaseDatabase/OnWatchlist";
import NotOnWatchlist from "./BaseDatabase/NotOnWatchlist";
import LessThan from "./BaseDatabase/LessThan";
import LessThanOrEqual from "./BaseDatabase/LessThanOrEqual";
import NotEqual from "./BaseDatabase/NotEqual";
import NotNull from "./BaseDatabase/NotNull";
import Search from "./BaseDatabase/Search";
import MultiSearch from "./BaseDatabase/MultiSearch";
import CallRequest from "./Call/CallRequest";
import Color from "./Color";
import { CompareType } from "./Database/CompareBase";
import Domain from "./Domain";
import Email from "./Email";
import HashedString from "./HashedString";
import { CheckOn, FilterType } from "./Monitor/CriteriaFilter";
import Name from "./Name";
import ObjectID from "./ObjectID";
import Permission from "./Permission";
import Phone from "./Phone";
import Port from "./Port";
import PositiveNumber from "./PositiveNumber";
import StartAndEndTime from "./Time/StartAndEndTime";
import Version from "./Version";
import type DatabaseBaseModel from "../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DashboardViewConfig from "./Dashboard/DashboardViewConfig";
import LessThanOrNull from "./BaseDatabase/LessThanOrNull";
import GreaterThanOrNull from "./BaseDatabase/GreaterThanOrNull";

export enum ObjectType {
  ObjectID = "ObjectID",
  Decimal = "Decimal",
  Name = "Name",
  EqualTo = "EqualTo",
  EqualToOrNull = "EqualToOrNull",
  MonitorSteps = "MonitorSteps",
  MonitorStep = "MonitorStep",
  Recurring = "Recurring",
  RestrictionTimes = "RestrictionTimes",
  MonitorCriteria = "MonitorCriteria",
  PositiveNumber = "PositiveNumber",
  MonitorCriteriaInstance = "MonitorCriteriaInstance",
  NotEqual = "NotEqual",
  NotEqualOrNull = "NotEqualOrNull",
  Email = "Email",
  Phone = "Phone",
  Color = "Color",
  Domain = "Domain",
  Version = "Version",
  IP = "IP",
  Route = "Route",
  URL = "URL",
  Permission = "Permission",
  Search = "Search",
  MultiSearch = "MultiSearch",
  GreaterThan = "GreaterThan",
  GreaterThanOrEqual = "GreaterThanOrEqual",
  GreaterThanOrNull = "GreaterThanOrNull",
  LessThanOrNull = "LessThanOrNull",
  LessThan = "LessThan",
  LessThanOrEqual = "LessThanOrEqual",
  Port = "Port",
  Hostname = "Hostname",
  HashedString = "HashedString",
  DateTime = "DateTime",
  Buffer = "Buffer",
  InBetween = "InBetween",
  NotNull = "NotNull",
  IsNull = "IsNull",
  Includes = "Includes",
  IncludesAll = "IncludesAll",
  IncludesAnyOfGroups = "IncludesAnyOfGroups",
  IncludesNone = "IncludesNone",
  IncludesNoneOrNull = "IncludesNoneOrNull",
  StartsWith = "StartsWith",
  EndsWith = "EndsWith",
  NotContains = "NotContains",
  Wildcard = "Wildcard",
  NotWildcard = "NotWildcard",
  OnWatchlist = "OnWatchlist",
  NotOnWatchlist = "NotOnWatchlist",
  OwnedBy = "OwnedBy",
  LinkedTo = "LinkedTo",
  FilterGroups = "FilterGroups",
  DashboardComponent = "DashboardComponent",
  DashboardViewConfig = "DashboardViewConfig",
}

export type JSONValue =
  | Array<string>
  | string
  | Array<number>
  | number
  | Array<boolean>
  | boolean
  | JSONObject
  | Uint8Array
  | JSONArray
  | Date
  | Array<Date>
  | ObjectID
  | Array<ObjectID>
  | DatabaseBaseModel
  | Array<DatabaseBaseModel>
  | Name
  | Array<Name>
  | Email
  | Array<Email>
  | Color
  | Array<Color>
  | Phone
  | Array<Phone>
  | Route
  | Array<Route>
  | URL
  | Array<URL>
  | Array<Version>
  | Version
  | Buffer
  | Permission
  | Array<Permission>
  | CheckOn
  | Array<CheckOn>
  | FilterType
  | Array<FilterType>
  | Search<string>
  | MultiSearch
  | Domain
  | Array<Domain>
  | Array<Search<string>>
  | EqualTo<CompareType>
  | Array<EqualTo<CompareType>>
  | EqualToOrNull<CompareType>
  | Array<EqualToOrNull<CompareType>>
  | NotEqual<CompareType>
  | Array<NotEqual<CompareType>>
  | GreaterThan<CompareType>
  | Array<GreaterThan<CompareType>>
  | GreaterThanOrEqual<CompareType>
  | Array<GreaterThanOrEqual<CompareType>>
  | LessThanOrNull<CompareType>
  | Array<LessThanOrNull<CompareType>>
  | GreaterThanOrNull<CompareType>
  | Array<GreaterThanOrNull<CompareType>>
  | PositiveNumber
  | Array<PositiveNumber>
  | LessThan<CompareType>
  | Array<LessThan<CompareType>>
  | InBetween<CompareType>
  | Array<InBetween<CompareType>>
  | NotNull
  | Array<NotNull>
  | LessThanOrEqual<CompareType>
  | Array<LessThanOrEqual<CompareType>>
  | Port
  | Array<Port>
  | HashedString
  | Array<HashedString>
  | Hostname
  | Array<Hostname>
  | Array<JSONValue>
  | Array<Permission>
  | Array<JSONValue>
  | Array<ObjectID>
  | CallRequest
  | undefined
  | null
  | StartAndEndTime
  | Array<StartAndEndTime>
  | Includes
  | Array<Includes>
  | IncludesAll
  | Array<IncludesAll>
  | IncludesAnyOfGroups
  | Array<IncludesAnyOfGroups>
  | IncludesNone
  | Array<IncludesNone>
  | IncludesNoneOrNull
  | Array<IncludesNoneOrNull>
  | StartsWith<string>
  | Array<StartsWith<string>>
  | EndsWith<string>
  | Array<EndsWith<string>>
  | NotContains<string>
  | Array<NotContains<string>>
  | Wildcard<string>
  | Array<Wildcard<string>>
  | NotWildcard<string>
  | Array<NotWildcard<string>>
  | OnWatchlist
  | Array<OnWatchlist>
  | NotOnWatchlist
  | Array<NotOnWatchlist>
  | DashboardViewConfig;

export interface JSONObject {
  [x: string]: JSONValue;
}

export type JSONArray = Array<JSONObject>;

export type JSONObjectOrArray = JSONObject | JSONArray;
