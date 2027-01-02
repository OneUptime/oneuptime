//! Work on an incident's call - its transcript added, read from the provider or removed, its summary
//! written again, the root cause suggested from it dismissed, taken back or used - held to what the
//! incident's page says of the call and to what a new call of the incident answers (#18786).

use super::*;
use ou_db_pg::record_privacy::PRIVATE_WRITE_REASON;
use ou_db_pg::DbError;

/// What takes a permission to start calls of the incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Work {
    AddTranscript,
    ReadFromProvider,
    RemoveTranscript,
    WriteSummaryAgain,
    Dismiss,
    TakeBack,
}

impl Work {
    const ALL: [Self; 6] = [
        Self::AddTranscript,
        Self::ReadFromProvider,
        Self::RemoveTranscript,
        Self::WriteSummaryAgain,
        Self::Dismiss,
        Self::TakeBack,
    ];

    fn request(self, call: Uuid) -> (Method, String, Option<Value>) {
        let (method, path, body) = match self {
            Self::AddTranscript => (
                Method::POST,
                "transcript",
                Some(json!({ "text": "Ada: raising the limit" })),
            ),
            Self::ReadFromProvider => (Method::POST, "transcript/from-provider", None),
            Self::RemoveTranscript => (Method::DELETE, "transcript", None),
            Self::WriteSummaryAgain => (Method::POST, "call-summary", None),
            Self::Dismiss => (
                Method::POST,
                "root-cause-suggestion",
                Some(json!({ "decision": "Dismissed" })),
            ),
            Self::TakeBack => (
                Method::POST,
                "root-cause-suggestion",
                Some(json!({ "decision": "Suggested" })),
            ),
        };
        (method, format!("/incident-video-call/{call}/{path}"), body)
    }
}

impl World {
    /// A call of the incident with a transcript, and a root cause OneUptime AI suggested from it.
    async fn call_of(&self, incident: Uuid) -> TestResult<Uuid> {
        let call = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId", "provider",
                   "joinUrl", "title", "transcript", "transcriptSource", "callSummaryStatus",
                   "callSummary", "rootCauseSuggestionStatus", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Zoom', 'https://zoom.example.com/j/1', 'Bridge',
                   'Ada: the pool is full', 'Upload', 'Ready', $4, 'Suggested', NOW(), NOW())"#,
        )
        .bind(call)
        .bind(self.project)
        .bind(incident)
        .bind(json!({
            "version": 1, "runId": call, "generatedAt": "2026-01-02T03:04:05.000Z",
            "rootCause": { "outcome": "Suggested", "summary": "The pool was full", "citations": [] },
            "findings": [], "stepsTried": [], "decisions": [], "actions": [], "openQuestions": [],
            "linesRead": 1, "partsRead": 1,
        }))
        .execute(&self.pool)
        .await?;
        Ok(call)
    }

    async fn stored_call(&self, call: Uuid) -> TestResult<Value> {
        let row = sqlx::query_scalar::<_, Value>(
            r#"SELECT to_jsonb(c) FROM "IncidentVideoCall" c WHERE "_id" = $1"#,
        );
        Ok(row.bind(call).fetch_one(&self.pool).await?)
    }

    async fn work(&self, work: Work, call: Uuid) -> TestResult<(StatusCode, Value)> {
        let (method, path, body) = work.request(call);
        let (status, _, answer) = self.send(method, &path, &self.headers(), body).await?;
        Ok((status, answer))
    }

    async fn use_as_root_cause(&self, call: Uuid) -> TestResult<(StatusCode, Value)> {
        let path = format!("/incident-video-call/{call}/root-cause-suggestion");
        let body = json!({ "decision": "Accepted", "rootCause": "The pool was full" });
        let (status, _, answer) = self
            .send(Method::POST, &path, &self.headers(), Some(body))
            .await?;
        Ok((status, answer))
    }

    /// The words in which a new call of the incident is refused to the reader, or `None` when it
    /// is made.
    async fn refusal_of_a_new_call(&self, incident: Uuid) -> TestResult<Option<String>> {
        let data = json!({
            "projectId": self.project.to_string(),
            "incidentId": incident.to_string(),
            "provider": "CustomLink",
            "joinUrl": "https://meet.example.com/bridge",
            "title": "Another bridge",
        });
        let table = find_table("IncidentVideoCall").ok_or("no table IncidentVideoCall")?;
        let props = self.props().await?;
        match self
            .service
            .create_with(table, CreateBy::new(object(data), props))
            .await
        {
            Ok(_) => Ok(None),
            Err(DbError::NotAuthorized(words)) => Ok(Some(words)),
            Err(other) => Err(other.into()),
        }
    }

    /// All work on a call of the incident is answered as the lock on the incident's page says
    /// (`refused_for`: why it is locked, none when it is not) and as a new call of the incident is:
    /// done, or refused in the same words with the call left as it was.
    async fn expect_work(&self, fixture: Fixture, refused_for: Option<&str>) -> TestResult {
        let answer = self.incident_answer(fixture).await?;
        let lock = &answer["tables"]["IncidentVideoCall"]["create"];
        assert_eq!(lock["isAllowed"], json!(refused_for.is_none()), "{lock}");
        assert_eq!(lock["refusal"]["reason"], json!(refused_for), "{lock}");
        let refusal = self.refusal_of_a_new_call(fixture.id).await?;
        assert_eq!(refusal.is_none(), refused_for.is_none(), "{refusal:?}");

        for work in Work::ALL {
            let call = self.call_of(fixture.id).await?;
            let before = self.stored_call(call).await?;
            let (status, body) = self.work(work, call).await?;
            let after = self.stored_call(call).await?;
            match &refusal {
                None => {
                    assert_eq!(status, StatusCode::OK, "{work:?}: {body}");
                    // The provider has no transcript here, so nothing is written for it.
                    let is_written = work != Work::ReadFromProvider;
                    assert_eq!(after != before, is_written, "{work:?}: {after}");
                }
                Some(words) => {
                    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{work:?}: {body}");
                    assert_eq!(body["message"], json!(words), "{work:?}");
                    assert_eq!(after, before, "{work:?}");
                }
            }
        }
        Ok(())
    }

    /// All work on a call of the incident, and using the root cause suggested from it, is answered
    /// as for a call that does not exist.
    async fn expect_no_call_found(&self, fixture: Fixture) -> TestResult {
        let call = self.call_of(fixture.id).await?;
        let before = self.stored_call(call).await?;
        let missing = Uuid::new_v4();
        for work in Work::ALL {
            let answer = self.work(work, call).await?;
            assert_eq!(answer.0, StatusCode::NOT_FOUND, "{work:?}: {}", answer.1);
            assert_eq!(answer, self.work(work, missing).await?, "{work:?}");
        }
        let answer = self.use_as_root_cause(call).await?;
        assert_eq!(answer.0, StatusCode::NOT_FOUND, "{}", answer.1);
        assert_eq!(answer, self.use_as_root_cause(missing).await?);
        assert_eq!(self.stored_call(call).await?, before);
        Ok(())
    }

    async fn root_cause_of(&self, fixture: Fixture) -> TestResult<Option<String>> {
        let row = sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "rootCause" FROM "Incident" WHERE "_id" = $1"#,
        );
        Ok(row.bind(fixture.id).fetch_one(&self.pool).await?)
    }

    /// Using the root cause suggested from a call of an incident of `kind` is refused in `words`,
    /// as the lock on the incident says (`refused_for`), and changes neither.
    async fn expect_root_cause_refused(
        &self,
        kind: Kind,
        refused_for: &str,
        words: &str,
    ) -> TestResult {
        let fixture = self.seed(kind).await?;
        let answer = self.incident_answer(fixture).await?;
        let lock = &answer["tables"]["Incident"]["update"];
        assert_eq!(lock["refusal"]["reason"], refused_for, "{lock}");
        let call = self.call_of(fixture.id).await?;
        let before = self.stored_call(call).await?;
        let (status, body) = self.use_as_root_cause(call).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["message"], words);
        assert_eq!(self.stored_call(call).await?, before);
        assert_eq!(self.root_cause_of(fixture).await?, None);
        Ok(())
    }

    async fn owned_by_another_team(&self, fixture: Fixture) -> TestResult {
        let team_c = Uuid::new_v4();
        exec(
            &self.pool,
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Team C', $1::text, NOW(), NOW())"#,
            &[team_c, self.project],
        )
        .await?;
        exec(
            &self.pool,
            r#"UPDATE "IncidentOwnerTeam" SET "teamId" = $1 WHERE "incidentId" = $2"#,
            &[team_c, fixture.id],
        )
        .await
    }
}

#[tokio::test]
async fn work_on_a_call_keeps_to_the_labels_its_permission_is_limited_to() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    w.set_permissions(vec![
        grant("Viewer", w.team_a, "Team A"),
        grant("CreateIncidentVideoCall", w.team_a, "Team A")
            .with_labels(vec![w.payments.to_string()]),
    ]);
    w.expect_work(w.seed(Kind::Payments).await?, None).await?;
    w.expect_work(w.seed(Kind::Search).await?, Some("Labels"))
        .await?;

    // A team's block on one label takes it away on the incidents that carry it.
    let block = UserPermission::block("CreateIncidentVideoCall")
        .with_labels(vec![w.payments.to_string()])
        .with_team(w.team_a.to_string(), Some("Team A"));
    w.set_permissions(vec![grant("ProjectMember", w.team_a, "Team A"), block]);
    w.expect_work(w.seed(Kind::Payments).await?, Some("BlockedLabels"))
        .await?;
    w.expect_work(w.seed(Kind::Search).await?, None).await
}

#[tokio::test]
async fn work_on_a_call_keeps_to_the_owned_incidents_its_permission_is_limited_to() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    w.set_permissions(vec![
        grant("Viewer", w.team_a, "Team A"),
        grant("CreateIncidentVideoCall", w.team_a, "Team A").with_scope(PermissionScope::Owned),
    ]);
    w.expect_work(w.seed(Kind::Owned).await?, None).await?;
    w.expect_work(w.seed(Kind::TeamOwned).await?, None).await?;
    w.expect_work(w.seed(Kind::Search).await?, Some("Owned"))
        .await
}

#[tokio::test]
async fn work_on_a_call_of_a_private_incident_takes_the_permission_of_its_owners() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    // Team B owns the private incident and only views; Team A may start calls of every incident.
    w.set_permissions(vec![
        grant("ProjectMember", w.team_a, "Team A"),
        grant("Viewer", w.team_b, "Team B"),
    ]);
    w.expect_work(w.seed(Kind::Private).await?, Some("Private"))
        .await?;

    // Named as an owner, the reader works on it with what any team of theirs gives them.
    let named = w.seed(Kind::Private).await?;
    exec(
        &w.pool,
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId",
               "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, TRUE, NOW(), NOW(), 1)"#,
        &[w.project, named.id, w.reader],
    )
    .await?;
    w.expect_work(named, None).await?;

    // The team that owns it may start its calls.
    w.set_permissions(vec![
        grant("Viewer", w.team_a, "Team A"),
        grant("ProjectMember", w.team_b, "Team B"),
    ]);
    w.expect_work(w.seed(Kind::Private).await?, None).await?;

    // Neither an owner nor on a team that is one: the incident is not there, nor is its call.
    let elsewhere = w.seed(Kind::Private).await?;
    w.owned_by_another_team(elsewhere).await?;
    let path = format!("/incident/record-access/{}", elsewhere.id);
    let (status, _, _) = w.send(Method::GET, &path, &w.headers(), None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    w.expect_no_call_found(elsewhere).await?;

    // A Project Owner sees and works on every incident.
    w.set_permissions(vec![grant("ProjectOwner", w.team_a, "Team A")]);
    w.expect_work(elsewhere, None).await
}

/// Before the call is read, and so whether there is one or not, somebody who may start no call is
/// told what it takes; after it, somebody who may not read the incident finds no call.
#[tokio::test]
async fn who_may_not_work_on_a_call_is_not_told_whether_there_is_one() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let fixture = w.seed(Kind::Search).await?;
    let call = w.call_of(fixture.id).await?;
    w.set_permissions(vec![grant("Viewer", w.team_a, "Team A")]);
    let answer = w.incident_answer(fixture).await?;
    assert_eq!(
        answer["tables"]["IncidentVideoCall"]["create"],
        refused("Permission", &[], &[])
    );
    for work in Work::ALL {
        let answer = w.work(work, call).await?;
        assert_eq!(
            (answer.0, answer.1["message"].as_str()),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Some("You do not have permission to work on this incident's calls. Ask for the Incident Member role, or the Create Incident Video Call permission.")
            ),
            "{work:?}"
        );
        assert_eq!(answer, w.work(work, Uuid::new_v4()).await?, "{work:?}");
    }

    // They read the incidents labelled Payments, and may start calls of any they read.
    let payments = vec![w.payments.to_string()];
    w.set_permissions(vec![
        grant("ReadProjectIncident", w.team_a, "Team A").with_labels(payments),
        grant("ReadIncidentVideoCall", w.team_a, "Team A"),
        grant("CreateIncidentVideoCall", w.team_a, "Team A"),
    ]);
    w.expect_no_call_found(fixture).await?;
    w.expect_work(w.seed(Kind::Payments).await?, None).await
}

/// Using the suggested root cause is a change of the incident, and takes what that takes.
#[tokio::test]
async fn a_suggested_root_cause_is_used_by_who_may_change_the_incident() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    w.set_permissions(vec![
        grant("Viewer", w.team_a, "Team A"),
        grant("EditProjectIncident", w.team_a, "Team A").with_labels(vec![w.payments.to_string()]),
    ]);
    let fixture = w.seed(Kind::Payments).await?;
    let call = w.call_of(fixture.id).await?;
    let (status, body) = w.use_as_root_cause(call).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let used = w.stored_call(call).await?;
    assert_eq!(used["rootCauseSuggestionStatus"], "Accepted");
    assert_eq!(
        w.root_cause_of(fixture).await?.as_deref(),
        Some("The pool was full")
    );

    // One they read and may not change is refused as that, not answered as missing.
    let refused = "You do not have permission to update this incident.";
    w.expect_root_cause_refused(Kind::Search, "Labels", refused)
        .await?;
    w.set_permissions(vec![
        grant("ProjectMember", w.team_a, "Team A"),
        grant("Viewer", w.team_b, "Team B"),
    ]);
    let refused = format!("{refused} {PRIVATE_WRITE_REASON}");
    w.expect_root_cause_refused(Kind::Private, "Private", &refused)
        .await
}

/// Waits until a statement in the database waits for a row that another one holds.
async fn waits_for_a_row(pool: &PgPool) -> TestResult {
    let waiting = async {
        loop {
            let held: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(pool)
            .await?;
            if held > 0 {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), waiting)
        .await
        .map_err(|_| "nothing waited for the incident")??;
    Ok(())
}

/// A root cause is used while somebody else's change of the incident is being saved: it is held to
/// the incident as that change leaves it, and writes nothing besides the root cause. It wrote the
/// whole incident back as it had been read, which made one public again that its owner had just
/// made private.
#[tokio::test]
async fn a_root_cause_used_while_the_incident_is_changed_leaves_that_change() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    for (role, is_used) in [("ProjectMember", false), ("ProjectOwner", true)] {
        w.set_permissions(vec![grant(role, w.team_a, "Team A")]);
        let fixture = w.seed(Kind::Search).await?;
        let call = w.call_of(fixture.id).await?;
        let before = w.stored_call(call).await?;

        let mut owners_change = w.pool.begin().await?;
        sqlx::query(
            r#"UPDATE "Incident" SET "isPrivate" = TRUE, "isVisibleOnStatusPage" = FALSE,
                   "title" = 'Customer data was read' WHERE "_id" = $1"#,
        )
        .bind(fixture.id)
        .execute(&mut *owners_change)
        .await?;
        let saves = async {
            waits_for_a_row(&w.pool).await?;
            owners_change.commit().await?;
            TestResult::Ok(())
        };
        let (answer, saved) = tokio::join!(w.use_as_root_cause(call), saves);
        saved?;
        let (status, body) = answer?;
        // Somebody who no longer reads the incident finds none.
        let (expected, root_cause) = match is_used {
            false => (StatusCode::NOT_FOUND, None),
            true => (StatusCode::OK, Some("The pool was full")),
        };
        assert_eq!(status, expected, "{role}: {body}");
        let incident: (bool, bool, String) = sqlx::query_as(
            r#"SELECT "isPrivate", "isVisibleOnStatusPage", "title" FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(fixture.id)
        .fetch_one(&w.pool)
        .await?;
        let changed = (true, false, "Customer data was read".to_string());
        assert_eq!(incident, changed, "{role}");
        assert_eq!(
            w.root_cause_of(fixture).await?.as_deref(),
            root_cause,
            "{role}"
        );
        let after = w.stored_call(call).await?;
        assert_eq!(after != before, is_used, "{role}: {after}");
    }
    Ok(())
}

/// A deleted incident leaves its calls to who sees every record of the project: they may still
/// remove a transcript.
#[tokio::test]
async fn the_transcript_of_a_deleted_incidents_call_can_still_be_removed() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let fixture = w.seed(Kind::Payments).await?;
    exec(
        &w.pool,
        r#"UPDATE "Incident" SET "deletedAt" = NOW() WHERE "_id" = $1"#,
        &[fixture.id],
    )
    .await?;
    w.set_permissions(vec![grant("ProjectMember", w.team_a, "Team A")]);
    w.expect_no_call_found(fixture).await?;

    w.set_permissions(vec![grant("ProjectOwner", w.team_a, "Team A")]);
    let call = w.call_of(fixture.id).await?;
    let (status, body) = w.work(Work::RemoveTranscript, call).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(w.stored_call(call).await?["transcript"], Value::Null);
    Ok(())
}
