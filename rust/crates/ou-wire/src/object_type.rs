//! Complete list of all 56 `ObjectType` variants from `packages/Common/Types/JSON.ts`.

use serde::{Deserialize, Serialize};

/// Exact tagged `_type` discriminator values in OneUptime's JSON wire protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ObjectType {
    /// UUID / database record identifier.
    ObjectID,
    /// Arbitrary-precision decimal encoded as string.
    Decimal,
    /// Person or resource name wrapper.
    Name,
    /// Email address wrapper.
    Email,
    /// Phone number wrapper.
    Phone,
    /// Hex color wrapper.
    Color,
    /// DNS domain wrapper.
    Domain,
    /// Semantic version wrapper.
    Version,
    /// IPv4/IPv6 address wrapper.
    IP,
    /// API/URL route wrapper.
    Route,
    /// Full URL wrapper.
    URL,
    /// Permission enum marker.
    Permission,
    /// TCP/UDP port wrapper (`0..=65535`).
    Port,
    /// Hostname wrapper.
    Hostname,
    /// Hashed string wrapper.
    HashedString,
    /// ISO-8601 UTC timestamp wrapper.
    DateTime,
    /// Node `Buffer` binary payload wrapper.
    Buffer,
    /// Non-negative integer wrapper.
    PositiveNumber,
    /// Recurring schedule interval.
    Recurring,
    /// On-call restriction window configuration.
    RestrictionTimes,
    /// Monitor steps container.
    MonitorSteps,
    /// Single monitor step.
    MonitorStep,
    /// Monitor criteria container.
    MonitorCriteria,
    /// Single monitor criteria instance.
    MonitorCriteriaInstance,
    /// Dashboard component descriptor.
    DashboardComponent,
    /// Dashboard view configuration.
    DashboardViewConfig,
    /// Query operator `=`.
    EqualTo,
    /// Query operator `= x OR IS NULL`.
    EqualToOrNull,
    /// Query operator `!=`.
    NotEqual,
    /// Query operator `!= x OR IS NULL`.
    NotEqualOrNull,
    /// Query operator `>`.
    GreaterThan,
    /// Query operator `>=`.
    GreaterThanOrEqual,
    /// Query operator `> x OR IS NULL`.
    GreaterThanOrNull,
    /// Query operator `<`.
    LessThan,
    /// Query operator `<=`.
    LessThanOrEqual,
    /// Query operator `< x OR IS NULL`.
    LessThanOrNull,
    /// Query operator `BETWEEN`.
    InBetween,
    /// Query operator `IS NOT NULL`.
    NotNull,
    /// Query operator `IS NULL`.
    IsNull,
    /// Substring search query operator.
    Search,
    /// Multi-column substring search query operator.
    MultiSearch,
    /// Collection membership query operator.
    Includes,
    /// Collection all-match query operator.
    IncludesAll,
    /// Disjunctive group membership query operator.
    IncludesAnyOfGroups,
    /// Collection exclusion query operator.
    IncludesNone,
    /// Collection exclusion or null query operator.
    IncludesNoneOrNull,
    /// Prefix match query operator.
    StartsWith,
    /// Suffix match query operator.
    EndsWith,
    /// Negated substring query operator.
    NotContains,
    /// Glob wildcard match query operator.
    Wildcard,
    /// Negated glob wildcard match query operator.
    NotWildcard,
    /// Watchlist inclusion query operator.
    OnWatchlist,
    /// Watchlist exclusion query operator.
    NotOnWatchlist,
    /// User/team ownership query operator.
    OwnedBy,
    /// Relation link query operator.
    LinkedTo,
    /// Grouped boolean filter query operator.
    FilterGroups,
}

impl ObjectType {
    /// All 56 `ObjectType` variants in declaration order.
    pub const ALL: [Self; 56] = [
        Self::ObjectID,
        Self::Decimal,
        Self::Name,
        Self::Email,
        Self::Phone,
        Self::Color,
        Self::Domain,
        Self::Version,
        Self::IP,
        Self::Route,
        Self::URL,
        Self::Permission,
        Self::Port,
        Self::Hostname,
        Self::HashedString,
        Self::DateTime,
        Self::Buffer,
        Self::PositiveNumber,
        Self::Recurring,
        Self::RestrictionTimes,
        Self::MonitorSteps,
        Self::MonitorStep,
        Self::MonitorCriteria,
        Self::MonitorCriteriaInstance,
        Self::DashboardComponent,
        Self::DashboardViewConfig,
        Self::EqualTo,
        Self::EqualToOrNull,
        Self::NotEqual,
        Self::NotEqualOrNull,
        Self::GreaterThan,
        Self::GreaterThanOrEqual,
        Self::GreaterThanOrNull,
        Self::LessThan,
        Self::LessThanOrEqual,
        Self::LessThanOrNull,
        Self::InBetween,
        Self::NotNull,
        Self::IsNull,
        Self::Search,
        Self::MultiSearch,
        Self::Includes,
        Self::IncludesAll,
        Self::IncludesAnyOfGroups,
        Self::IncludesNone,
        Self::IncludesNoneOrNull,
        Self::StartsWith,
        Self::EndsWith,
        Self::NotContains,
        Self::Wildcard,
        Self::NotWildcard,
        Self::OnWatchlist,
        Self::NotOnWatchlist,
        Self::OwnedBy,
        Self::LinkedTo,
        Self::FilterGroups,
    ];

    /// Exact `_type` wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ObjectID => "ObjectID",
            Self::Decimal => "Decimal",
            Self::Name => "Name",
            Self::Email => "Email",
            Self::Phone => "Phone",
            Self::Color => "Color",
            Self::Domain => "Domain",
            Self::Version => "Version",
            Self::IP => "IP",
            Self::Route => "Route",
            Self::URL => "URL",
            Self::Permission => "Permission",
            Self::Port => "Port",
            Self::Hostname => "Hostname",
            Self::HashedString => "HashedString",
            Self::DateTime => "DateTime",
            Self::Buffer => "Buffer",
            Self::PositiveNumber => "PositiveNumber",
            Self::Recurring => "Recurring",
            Self::RestrictionTimes => "RestrictionTimes",
            Self::MonitorSteps => "MonitorSteps",
            Self::MonitorStep => "MonitorStep",
            Self::MonitorCriteria => "MonitorCriteria",
            Self::MonitorCriteriaInstance => "MonitorCriteriaInstance",
            Self::DashboardComponent => "DashboardComponent",
            Self::DashboardViewConfig => "DashboardViewConfig",
            Self::EqualTo => "EqualTo",
            Self::EqualToOrNull => "EqualToOrNull",
            Self::NotEqual => "NotEqual",
            Self::NotEqualOrNull => "NotEqualOrNull",
            Self::GreaterThan => "GreaterThan",
            Self::GreaterThanOrEqual => "GreaterThanOrEqual",
            Self::GreaterThanOrNull => "GreaterThanOrNull",
            Self::LessThan => "LessThan",
            Self::LessThanOrEqual => "LessThanOrEqual",
            Self::LessThanOrNull => "LessThanOrNull",
            Self::InBetween => "InBetween",
            Self::NotNull => "NotNull",
            Self::IsNull => "IsNull",
            Self::Search => "Search",
            Self::MultiSearch => "MultiSearch",
            Self::Includes => "Includes",
            Self::IncludesAll => "IncludesAll",
            Self::IncludesAnyOfGroups => "IncludesAnyOfGroups",
            Self::IncludesNone => "IncludesNone",
            Self::IncludesNoneOrNull => "IncludesNoneOrNull",
            Self::StartsWith => "StartsWith",
            Self::EndsWith => "EndsWith",
            Self::NotContains => "NotContains",
            Self::Wildcard => "Wildcard",
            Self::NotWildcard => "NotWildcard",
            Self::OnWatchlist => "OnWatchlist",
            Self::NotOnWatchlist => "NotOnWatchlist",
            Self::OwnedBy => "OwnedBy",
            Self::LinkedTo => "LinkedTo",
            Self::FilterGroups => "FilterGroups",
        }
    }

    /// Parses an exact `_type` string into an `ObjectType`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ObjectID" => Some(Self::ObjectID),
            "Decimal" => Some(Self::Decimal),
            "Name" => Some(Self::Name),
            "Email" => Some(Self::Email),
            "Phone" => Some(Self::Phone),
            "Color" => Some(Self::Color),
            "Domain" => Some(Self::Domain),
            "Version" => Some(Self::Version),
            "IP" => Some(Self::IP),
            "Route" => Some(Self::Route),
            "URL" => Some(Self::URL),
            "Permission" => Some(Self::Permission),
            "Port" => Some(Self::Port),
            "Hostname" => Some(Self::Hostname),
            "HashedString" => Some(Self::HashedString),
            "DateTime" => Some(Self::DateTime),
            "Buffer" => Some(Self::Buffer),
            "PositiveNumber" => Some(Self::PositiveNumber),
            "Recurring" => Some(Self::Recurring),
            "RestrictionTimes" => Some(Self::RestrictionTimes),
            "MonitorSteps" => Some(Self::MonitorSteps),
            "MonitorStep" => Some(Self::MonitorStep),
            "MonitorCriteria" => Some(Self::MonitorCriteria),
            "MonitorCriteriaInstance" => Some(Self::MonitorCriteriaInstance),
            "DashboardComponent" => Some(Self::DashboardComponent),
            "DashboardViewConfig" => Some(Self::DashboardViewConfig),
            "EqualTo" => Some(Self::EqualTo),
            "EqualToOrNull" => Some(Self::EqualToOrNull),
            "NotEqual" => Some(Self::NotEqual),
            "NotEqualOrNull" => Some(Self::NotEqualOrNull),
            "GreaterThan" => Some(Self::GreaterThan),
            "GreaterThanOrEqual" => Some(Self::GreaterThanOrEqual),
            "GreaterThanOrNull" => Some(Self::GreaterThanOrNull),
            "LessThan" => Some(Self::LessThan),
            "LessThanOrEqual" => Some(Self::LessThanOrEqual),
            "LessThanOrNull" => Some(Self::LessThanOrNull),
            "InBetween" => Some(Self::InBetween),
            "NotNull" => Some(Self::NotNull),
            "IsNull" => Some(Self::IsNull),
            "Search" => Some(Self::Search),
            "MultiSearch" => Some(Self::MultiSearch),
            "Includes" => Some(Self::Includes),
            "IncludesAll" => Some(Self::IncludesAll),
            "IncludesAnyOfGroups" => Some(Self::IncludesAnyOfGroups),
            "IncludesNone" => Some(Self::IncludesNone),
            "IncludesNoneOrNull" => Some(Self::IncludesNoneOrNull),
            "StartsWith" => Some(Self::StartsWith),
            "EndsWith" => Some(Self::EndsWith),
            "NotContains" => Some(Self::NotContains),
            "Wildcard" => Some(Self::Wildcard),
            "NotWildcard" => Some(Self::NotWildcard),
            "OnWatchlist" => Some(Self::OnWatchlist),
            "NotOnWatchlist" => Some(Self::NotOnWatchlist),
            "OwnedBy" => Some(Self::OwnedBy),
            "LinkedTo" => Some(Self::LinkedTo),
            "FilterGroups" => Some(Self::FilterGroups),
            _ => None,
        }
    }

    /// Returns `true` for the exact 49 variants registered in Node's
    /// `SerializableObjectDictionary` (including the 4 joined monitor types).
    pub const fn is_in_serializable_dictionary(self) -> bool {
        !matches!(
            self,
            Self::Buffer
                | Self::Decimal
                | Self::RestrictionTimes
                | Self::PositiveNumber
                | Self::Permission
                | Self::DashboardComponent
                | Self::DashboardViewConfig
        )
    }
}
