//! Category publication, filtering and subscriber trust boundaries on an isolated database.
mod common;

use axum::http::{Method, StatusCode};
use common::contents::{iso, new_id, page};
use common::{send, send_json, TestResult};
use ou_domain_platform::state::PlatformStore;
use ou_domain_platform::testing::postgres;
use serde_json::json;

#[tokio::test]
async fn categories_filter_standalone_advisories_and_keep_subscriber_choices_on_their_page(
) -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let project = new_id();
        let page_id = new_id();
        let other_page = new_id();
        store.seed_status_page(page(&page_id, &project, "Advisories")).await?;
        store.seed_status_page(page(&other_page, &project, "Other audience")).await?;
        let pool = store.pg_pool().ok_or("PostgreSQL required")?;
        sqlx::query(r#"UPDATE "StatusPage" SET "showIncidentsOnStatusPage" = TRUE, "showIncidentLabelsOnStatusPage" = TRUE, "allowSubscribersToChooseIncidentCategories" = TRUE WHERE "projectId" = $1::uuid"#)
            .bind(&project).execute(pool).await?;
        let label = new_id();
        let category = new_id();
        let incident_state = new_id();
        let severity = new_id();
        store.seed_row("Label", json!({"_id": label, "projectId": project, "name": "Private label wording", "color": "#123456"})).await?;
        store.seed_row("StatusPageIncidentCategory", json!({"_id": category, "projectId": project, "statusPageId": page_id, "labelId": label, "publicName": "Security advisories", "publicDescription": "Public security updates."})).await?;
        store.seed_row("IncidentState", json!({"_id": incident_state, "projectId": project, "name": "Investigating", "color": "#123456", "order": 1, "isCreatedState": true, "isResolvedState": false})).await?;
        store.seed_row("IncidentSeverity", json!({"_id": severity, "projectId": project, "name": "Major", "color": "#123456", "order": 1})).await?;
        let advisory = new_id();
        let uncategorized = new_id();
        for (incident, scoped, private) in [(&advisory, true, false), (&uncategorized, true, false), (&new_id(), false, false), (&new_id(), true, true)] {
            store.seed_row("Incident", json!({"_id": incident, "projectId": project, "title": "Notice", "incidentSeverityId": severity, "currentIncidentStateId": incident_state, "isVisibleOnStatusPage": true, "isPrivate": private, "isScopedToStatusPages": scoped, "declaredAt": iso(chrono::Utc::now())})).await?;
            sqlx::query(r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId") VALUES ($1::uuid, $2::uuid)"#)
                .bind(incident).bind(&page_id).execute(pool).await?;
        }
        sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1::uuid, $2::uuid)"#)
            .bind(&advisory).bind(&label).execute(pool).await?;
        let router = common::router(state);
        let master = send(&router, Method::GET, &format!("/api/status-page/master-page/{page_id}"), &[], None).await?;
        assert_eq!(master.status, StatusCode::OK);
        assert_eq!(master.json()?["incidentCategories"][0]["publicName"], "Security advisories");
        assert_eq!(master.json()?["statusPage"]["allowSubscribersToChooseIncidentCategories"], true);
        assert!(!String::from_utf8_lossy(&master.body).contains("Private label wording"));
        let all = send(&router, Method::GET, &format!("/api/status-page/incidents/{page_id}"), &[], None).await?;
        assert_eq!(all.status, StatusCode::OK);
        assert_eq!(all.json()?["incidents"].as_array().map(Vec::len), Some(2));
        assert!(!String::from_utf8_lossy(&all.body).contains("Private label wording"));
        assert!(!all.json()?["incidentCategories"][0].as_object().ok_or("category object")?.contains_key("labelId"));
        let filtered = send(&router, Method::GET, &format!("/api/status-page/incidents/{page_id}?category={category}"), &[], None).await?;
        assert_eq!(filtered.json()?["incidents"].as_array().map(Vec::len), Some(1));
        assert_eq!(filtered.json()?["incidents"][0]["_id"], advisory);
        assert_eq!(filtered.json()?["incidents"][0]["labels"][0]["description"], "Public security updates.");
        let etag = filtered.headers.get("etag").ok_or("public ETag")?.to_str()?.to_string();
        sqlx::query(r#"UPDATE "StatusPageIncidentCategory" SET "publicName" = 'Security notices' WHERE "_id" = $1::uuid"#)
            .bind(&category).execute(pool).await?;
        let refreshed = send(&router, Method::GET, &format!("/api/status-page/incidents/{page_id}?category={category}"), &[("if-none-match", &etag)], None).await?;
        assert_eq!(refreshed.status, StatusCode::OK);
        assert_eq!(refreshed.json()?["incidents"][0]["labels"][0]["name"], "Security notices");
        let overview = send(&router, Method::GET, &format!("/api/status-page/overview/{page_id}"), &[], None).await?;
        assert_eq!(overview.status, StatusCode::OK);
        assert_eq!(overview.json()?["activeIncidents"].as_array().map(Vec::len), Some(2));
        assert_eq!(overview.json()?["timelineIncidents"].as_array().map(Vec::len), Some(2));
        assert!(!String::from_utf8_lossy(&overview.body).contains("Private label wording"));
        let other = send(&router, Method::GET, &format!("/api/status-page/incidents/{other_page}?category={category}"), &[], None).await?;
        assert_eq!(other.status, StatusCode::BAD_REQUEST);
        let uncategorized_answer = send(&router, Method::GET, &format!("/api/status-page/incidents/{page_id}?category=uncategorized"), &[], None).await?;
        assert_eq!(uncategorized_answer.json()?["incidents"].as_array().map(Vec::len), Some(1));
        assert_eq!(uncategorized_answer.json()?["incidents"][0]["_id"], uncategorized);
        let invalid = send(&router, Method::GET, &format!("/api/status-page/incidents/{page_id}?category=invalid"), &[], None).await?;
        assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
        let chosen = send_json(&router, Method::POST, &format!("/api/status-page/subscribe/{page_id}"), &[], &json!({"data": {"subscriberEmail": "reader@example.com", "isSubscribedToAllIncidentCategories": false, "statusPageIncidentCategories": [{"_id": category}]}})).await?;
        assert_eq!(chosen.status, StatusCode::OK);
        let subscribers = store.list_subscribers_full(&page_id).await?;
        assert_eq!(subscribers.len(), 1);
        assert!(!subscribers[0].is_subscribed_to_all_incident_categories);
        assert_eq!(subscribers[0].status_page_incident_category_ids, vec![category.clone()]);
        let wrong_page = send_json(&router, Method::POST, &format!("/api/status-page/subscribe/{other_page}"), &[], &json!({"data": {"subscriberEmail": "other@example.com", "isSubscribedToAllIncidentCategories": false, "statusPageIncidentCategories": [category]}})).await?;
        assert_eq!(wrong_page.status, StatusCode::BAD_REQUEST);
        Ok(())
    }).await
}
