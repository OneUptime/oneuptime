//! What a connection says of itself to an identity provider that asks what it may send (RFC 7643,
//! sections 5 to 7): what OneUptime supports, how to sign in, and what a person and a group are
//! made of (`generateServiceProviderConfig`, `generateSchemasResponse` and
//! `generateResourceTypesResponse` in Node's `SCIMUtils.ts`).

use super::{
    ScimPage, MAX_PAGE_SIZE, SCIM_BULK_MAX_OPERATIONS, SCIM_GROUP_SCHEMA, SCIM_USER_SCHEMA,
};
use serde_json::{json, Value};

/// The guide of SCIM connections, which an identity provider may show its administrator.
const GUIDE: &str = "https://oneuptime.com/docs/identity/scim";

/// The kinds of an address, and of a phone number, that identity providers send.
const EMAIL_KINDS: [&str; 3] = ["work", "home", "other"];
const PHONE_KINDS: [&str; 6] = ["work", "home", "mobile", "fax", "pager", "other"];

/// What OneUptime supports, and the ways to sign in: with the connection's bearer token, or with
/// an access token for its client ID and client secret.
pub(crate) fn scim_service_provider_config_json(base_url: &str) -> Value {
    json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
        "documentationUri": GUIDE,
        "patch": { "supported": true },
        "bulk": {
            "supported": true,
            "maxOperations": SCIM_BULK_MAX_OPERATIONS,
            "maxPayloadSize": 1_048_576,
        },
        "filter": { "supported": true, "maxResults": MAX_PAGE_SIZE },
        "changePassword": { "supported": false },
        "sort": { "supported": false },
        "etag": { "supported": false },
        "authenticationSchemes": [
            {
                "type": "httpbearer",
                "name": "HTTP Bearer",
                "description": "Authentication scheme using HTTP Bearer Token",
                "primary": true,
            },
            {
                "type": "oauthbearertoken",
                "name": "OAuth Bearer Token",
                "description": "An OAuth 2.0 access token from the token endpoint, for the connection's client ID and client secret (client credentials grant).",
                "specUri": "https://www.rfc-editor.org/rfc/rfc6749",
                "documentationUri": GUIDE,
            },
        ],
        "meta": {
            "resourceType": "ServiceProviderConfig",
            "location": format!("{base_url}/ServiceProviderConfig"),
            "created": "2023-01-01T00:00:00Z",
            "lastModified": "2023-01-01T00:00:00Z",
        },
    })
}

/// An attribute: one text, which may be left out and changed, but for what `more` says of it.
fn attribute<const N: usize>(name: &str, description: &str, more: [(&str, Value); N]) -> Value {
    let mut attribute = json!({
        "name": name,
        "type": "string",
        "multiValued": false,
        "description": description,
        "required": false,
        "mutability": "readWrite",
        "returned": "default",
    });
    for (property, value) in more {
        attribute[property] = value;
    }
    attribute
}

/// A list of addresses or phone numbers, each with its kind.
fn entries(name: &str, description: &str, what: &str, kinds: &[&str]) -> Value {
    let kind = format!("Type of {what} ({})", kinds.join(", "));
    let primary = format!("Indicates if this is the primary {what}");
    let parts = json!([
        attribute("value", &format!("The {what} itself"), []),
        attribute("type", &kind, [("canonicalValues", json!(kinds))]),
        attribute("primary", &primary, [("type", json!("boolean"))]),
    ]);
    let more = [
        ("type", json!("complex")),
        ("multiValued", json!(true)),
        ("subAttributes", parts),
    ];
    attribute(name, description, more)
}

/// What a person is made of. A status page's user has no phone numbers.
fn person(is_status_page: bool) -> Vec<Value> {
    let name = json!([
        attribute("formatted", "The full name", []),
        attribute("familyName", "The family name or last name", []),
        attribute("givenName", "The given name or first name", []),
    ]);
    let mut attributes = vec![
        attribute(
            "userName",
            "Unique identifier for the User, typically email address",
            [
                ("required", json!(true)),
                ("caseExact", json!(false)),
                ("uniqueness", json!("server")),
            ],
        ),
        attribute(
            "name",
            "The components of the user's name",
            [("type", json!("complex")), ("subAttributes", name)],
        ),
        attribute(
            "displayName",
            "The name of the User suitable for display",
            [],
        ),
        entries(
            "emails",
            "Email addresses for the user",
            "email",
            &EMAIL_KINDS,
        ),
        attribute(
            "active",
            "Indicates whether the user is active",
            [("type", json!("boolean"))],
        ),
    ];
    if !is_status_page {
        attributes.push(entries(
            "phoneNumbers",
            "Phone numbers for the user",
            "phone number",
            &PHONE_KINDS,
        ));
    }
    attributes
}

/// What a group, a team in OneUptime, is made of. A member is added or removed, never changed.
fn group() -> Vec<Value> {
    let fixed = [("mutability", json!("immutable"))];
    let reference = [
        ("type", json!("reference")),
        ("referenceTypes", json!(["User"])),
        ("mutability", json!("immutable")),
    ];
    let member = json!([
        attribute("value", "Identifier of the member", fixed.clone()),
        attribute("$ref", "URI of the member resource", reference),
        attribute("display", "Display name of the member", fixed),
    ]);
    vec![
        attribute(
            "displayName",
            "Human-readable name for the Group/Team",
            [("required", json!(true)), ("uniqueness", json!("server"))],
        ),
        attribute(
            "members",
            "A list of members of the Group",
            [
                ("type", json!("complex")),
                ("multiValued", json!(true)),
                ("subAttributes", member),
            ],
        ),
    ]
}

/// The schemas of what a connection has: people, and the groups of a project's.
pub(crate) fn scim_schemas_json(base_url: &str, is_status_page: bool) -> Value {
    let schema = |id: &str, name: &str, description: &str, attributes: Vec<Value>| {
        json!({
            "id": id,
            "name": name,
            "description": description,
            "attributes": attributes,
            "meta": { "resourceType": "Schema", "location": format!("{base_url}/Schemas/{id}") },
        })
    };
    let people = schema(
        SCIM_USER_SCHEMA,
        "User",
        "User Schema",
        person(is_status_page),
    );
    let mut schemas = vec![people];
    if !is_status_page {
        let what = "Group Schema (Teams in OneUptime)";
        schemas.push(schema(SCIM_GROUP_SCHEMA, "Group", what, group()));
    }
    ScimPage::whole(schemas)
}

/// Where people are asked for, and the groups of a project's connection.
pub(crate) fn scim_resource_types_json(base_url: &str, is_status_page: bool) -> Value {
    let kind = |name: &str, description: &str, schema: &str| {
        json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"],
            "id": name,
            "name": name,
            "endpoint": format!("/{name}s"),
            "description": description,
            "schema": schema,
            "schemaExtensions": [],
            "meta": {
                "resourceType": "ResourceType",
                "location": format!("{base_url}/ResourceTypes/{name}"),
            },
        })
    };
    let mut kinds = vec![kind("User", "User Account", SCIM_USER_SCHEMA)];
    if !is_status_page {
        let what = "Group (Team in OneUptime)";
        kinds.push(kind("Group", what, SCIM_GROUP_SCHEMA));
    }
    ScimPage::whole(kinds)
}
