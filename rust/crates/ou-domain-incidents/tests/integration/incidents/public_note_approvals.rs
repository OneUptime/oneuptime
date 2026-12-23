use super::*;

// ============================================================================
// `PublicNoteApprovalRoutes`
// ============================================================================

const NOT_A_PERSON: &str =
    "Only a signed-in person can approve or reject a public note: approvers are people.";

/// `PublicNoteApprovalRoutes.register`: `ServerProductRoutes.refuseWhileOff` runs once the
/// caller is read, then the route asks who the caller is, and only then reads the note ID
/// (`readNoteId`), the comment or reason (`readText`) and the note IDs (`readNoteIds`).
async fn approval_routes_check_the_caller_before_reading_the_request() -> TestResult {
    let w = World::new().await?;
    let anonymous = Caller::anonymous();
    let key = w.api_key(KEY_1, &["ProjectOwner"], false)?;
    let owner = w.owner()?;

    for uri in [
        "/incident-public-note/not-a-note/approve",
        "/incident-public-note/not-a-note/reject",
        "/incident-public-note/not-a-note/resubmit",
        "/incident-public-note/not-a-note/discard-edit",
    ] {
        assert_eq!(
            w.post(uri, &anonymous, json!({})).await?.0,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
    }
    let answer = w
        .post(
            "/incident-public-note/approval/notes",
            &anonymous,
            json!({ "noteIds": "all" }),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::UNAUTHORIZED);

    for (uri, body) in [
        ("/incident-public-note/not-a-note/approve", json!({})),
        (
            &*format!("/incident-public-note/{NOTE_1}/reject"),
            json!({ "reason": 5 }),
        ),
    ] {
        assert_refused(
            &w.post(uri, &key, body).await?,
            StatusCode::UNPROCESSABLE_ENTITY,
            NOT_A_PERSON,
        );
    }

    let answer = w
        .post(
            "/incident-public-note/not-a-note/approve",
            &owner,
            json!({}),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "A valid note ID is required.",
    );
    let answer = w
        .post(
            &format!("/incident-public-note/{NOTE_1}/approve"),
            &owner,
            json!({ "comment": ["ok"] }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "comment must be text.");
    let answer = w
        .post(
            "/incident-public-note/not-a-note/resubmit",
            &owner,
            json!({}),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "A valid note ID is required.",
    );
    Ok(())
}

/// A decision, a resubmission and a withdrawn edit are refused while the server has the
/// notes' product off (`ServerProductRoutes.refuseWhileOff`): Incidents for incident and
/// episode notes, Scheduled Maintenance for maintenance notes. Before anything else, so an
/// API key is told the product is off, not that it is not a person.
async fn approval_decisions_wait_while_the_product_is_off() -> TestResult {
    let w = World::new().await?;
    let key = w.api_key(KEY_1, &["ProjectOwner"], false)?;
    w.state
        .server_disabled_products
        .write()
        .insert("ScheduledMaintenance".to_string());
    for action in ["approve", "reject", "resubmit", "discard-edit"] {
        let (status, body) = w
            .post(
                &format!("/scheduled-maintenance-public-note/{NOTE_1}/{action}"),
                &key,
                json!({}),
            )
            .await?;
        assert!(
            status.is_client_error() && status != StatusCode::UNPROCESSABLE_ENTITY,
            "{action}: {status} {body}"
        );
        assert_ne!(body["message"], NOT_A_PERSON);
    }
    let answer = w
        .post(
            &format!("/incident-public-note/{NOTE_1}/approve"),
            &key,
            json!({}),
        )
        .await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, NOT_A_PERSON);

    w.state
        .server_disabled_products
        .write()
        .insert("Incidents".to_string());
    for base in ["/incident-public-note", "/incident-episode-public-note"] {
        let (status, body) = w
            .post(&format!("{base}/{NOTE_1}/approve"), &key, json!({}))
            .await?;
        assert!(
            status.is_client_error() && status != StatusCode::UNPROCESSABLE_ENTITY,
            "{base}: {status} {body}"
        );
    }
    // Where each note stands, and who approves, are reads: asked while the product is off.
    let owner = w.owner()?;
    let (status, body) = w
        .post(
            "/incident-public-note/approval/notes",
            &owner,
            json!({ "noteIds": [] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "notes": [] }));
    Ok(())
}

/// Each action answers `PublicNoteApprovalOutcome`: the note, where it stands
/// (`PublicNoteApprovalState`) and whether it is on status pages.
async fn approval_actions_answer_where_the_note_stands() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_approval_policy(
            kind,
            approval_steps(&[(1, "Comms", &[OWNER], &[]), (2, "Legal", &[MEMBER], &[])]),
        )
        .await?;
    let mut draft = note(NOTE_1, kind, INC_1);
    draft.is_published = false;
    w.store.upsert_note(draft).await?;
    w.store
        .upsert_approval_request(waiting_request(NOTE_1, kind, 1))
        .await?;
    let mut edited = note(NOTE_2, kind, INC_1);
    edited.pending_edit_note = Some("We fixed it.".to_string());
    w.store.upsert_note(edited).await?;
    w.store
        .upsert_approval_request(waiting_request(NOTE_2, kind, 1))
        .await?;
    let owner = w.owner()?;
    let legal = w.sign_in(MEMBER, &["ProjectMember"])?;
    let stands = |note_id: &str, state: &str, is_published: bool| {
        (
            StatusCode::OK,
            json!({ "noteId": note_id, "state": state, "isPublished": is_published }),
        )
    };

    let draft_uri = |action: &str| format!("/incident-public-note/{NOTE_1}/{action}");
    assert_eq!(
        w.post(&draft_uri("approve"), &owner, json!({})).await?,
        stands(NOTE_1, "WaitingForApproval", false)
    );
    assert_eq!(
        w.post(
            &draft_uri("reject"),
            &legal,
            json!({ "reason": "Too vague" })
        )
        .await?,
        stands(NOTE_1, "Rejected", false)
    );
    // Sent again by an editor who approves no step of it.
    let editor = w.sign_in(LIMITED, &["ProjectMember"])?;
    assert_eq!(
        w.post(&draft_uri("resubmit"), &editor, json!({})).await?,
        stands(NOTE_1, "WaitingForApproval", false)
    );
    assert_eq!(
        w.post(&draft_uri("approve"), &owner, json!({})).await?,
        stands(NOTE_1, "WaitingForApproval", false)
    );
    assert_eq!(
        w.post(&draft_uri("approve"), &legal, json!({})).await?,
        stands(NOTE_1, "Published", true)
    );

    let edit_uri = |action: &str| format!("/incident-public-note/{NOTE_2}/{action}");
    assert_eq!(
        w.post(&edit_uri("approve"), &owner, json!({})).await?,
        stands(NOTE_2, "EditWaitingForApproval", true)
    );
    assert_eq!(
        w.post(&edit_uri("reject"), &legal, json!({ "reason": "Not yet" }))
            .await?,
        stands(NOTE_2, "EditRejected", true)
    );
    assert_eq!(
        w.post(&edit_uri("resubmit"), &owner, json!({})).await?,
        stands(NOTE_2, "EditWaitingForApproval", true)
    );
    assert_eq!(
        w.post(&edit_uri("discard-edit"), &owner, json!({})).await?,
        stands(NOTE_2, "Published", true)
    );
    let kept = w.store.get_note(kind, NOTE_2).await?.ok_or("note")?;
    assert_eq!(
        (kept.note.as_str(), kept.pending_edit_note),
        ("We are investigating.", None)
    );
    Ok(())
}

const NOT_WAITING: &str = "This public note is not waiting for approval.";
const NO_STEPS: &str = "Nobody can approve this public note: no approvers are set up. A Project Admin can add them in Settings > Public Note Approval.";
const APPROVED_EARLIER_STEP: &str =
    "You approved an earlier step of this public note, so someone else has to approve this one.";
const REASON_REQUIRED: &str = "Say why the public note is rejected: its author sees the reason.";

fn not_an_approver(step_label: &str) -> String {
    format!("You are not an approver of {step_label}, which this public note is waiting for.")
}

/// `PublicNoteApprovalEngine.readNoteAsReader`: the note is read with the caller's props, so
/// a caller who may not read the kind of note is refused as the database layer refuses the
/// read, and a note they cannot see - another project's, missing, or of an incident private
/// to others - is "Public note not found.".
async fn deciding_reads_the_note_with_the_callers_permissions() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    let everyone: &[&str] = &[OWNER, MEMBER, LIMITED];
    for kind in [
        kind,
        NoteKind::IncidentEpisodePublicNote,
        NoteKind::ScheduledMaintenancePublicNote,
    ] {
        w.store
            .upsert_approval_policy(kind, approval_steps(&[(1, "Comms", everyone, &[])]))
            .await?;
    }
    for (note_id, parent) in [(NOTE_1, INC_1), (NOTE_2, INC_2)] {
        let mut draft = note(note_id, kind, parent);
        draft.is_published = false;
        w.store.upsert_note(draft).await?;
        w.store
            .upsert_approval_request(waiting_request(note_id, kind, 1))
            .await?;
    }
    let mut elsewhere = note(NOTE_3, kind, INC_1);
    elsewhere.project_id = OTHER_PROJ.to_string();
    elsewhere.is_published = false;
    w.store.upsert_note(elsewhere).await?;

    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    for (base, records, titles) in [
        ("/incident-public-note", "incident public notes", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident Status Page Note"),
        ("/incident-episode-public-note", "incident episode public notes", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident Episode Public Note"),
        ("/scheduled-maintenance-public-note", "maintenance event public notes", "Project Owner, Project Admin, Project Member, Viewer, Scheduled Maintenance Admin, Scheduled Maintenance Member, Scheduled Maintenance Viewer, Read Scheduled Maintenance Status Page Note"),
    ] {
        let answer = w.post(&format!("{base}/{NOTE_1}/approve"), &alert_viewer, json!({})).await?;
        assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, &refusal("read", records, titles));
    }

    let viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    for hidden in [NOTE_2, NOTE_3, "b9999999-9999-4999-8999-999999999999"] {
        let answer = w
            .post(
                &format!("/incident-public-note/{hidden}/approve"),
                &viewer,
                json!({}),
            )
            .await?;
        assert_refused(&answer, StatusCode::NOT_FOUND, "Public note not found.");
    }
    let (status, body) = w
        .post(
            &format!("/incident-public-note/{NOTE_1}/approve"),
            &viewer,
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    let owner = w.owner()?;
    let (status, body) = w
        .post(
            &format!("/incident-public-note/{NOTE_2}/approve"),
            &owner,
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    Ok(())
}

const SENT_BY_YOU: &str =
    "You sent this public note for approval, so someone else has to approve or reject it.";

/// `PublicNoteApproval.getDecisionRefusal` (`sentByYou`): whoever sent a note for approval -
/// its author, or who sent it again after a rejection - may not approve or reject it, even
/// when they are an approver, so no note reaches status pages on its sender's word alone.
async fn nobody_decides_a_public_note_they_sent_for_approval() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_approval_policy(kind, approval_steps(&[(1, "Comms", &[OWNER, MEMBER], &[])]))
        .await?;
    let owner = w.owner()?;
    let member = w.sign_in(MEMBER, &["ProjectMember"])?;
    // The owner wrote the note; it waits, never asked about yet.
    let mut draft = note(NOTE_1, kind, INC_1);
    draft.is_published = false;
    w.store.upsert_note(draft).await?;
    let uri = |action: &str| format!("/incident-public-note/{NOTE_1}/{action}");

    for (action, body) in [
        ("approve", json!({})),
        ("reject", json!({ "reason": "No." })),
    ] {
        assert_refused(
            &w.post(&uri(action), &owner, body).await?,
            StatusCode::BAD_REQUEST,
            SENT_BY_YOU,
        );
    }
    assert!(w.store.get_approval_request(kind, NOTE_1).await?.is_none());
    let summary = |caller| {
        let w = &w;
        async move {
            let (_, body) = w
                .post(
                    "/incident-public-note/approval/notes",
                    caller,
                    json!({ "noteIds": [NOTE_1] }),
                )
                .await?;
            Ok::<_, Box<dyn Error>>(body["notes"][0]["canCallerDecide"].clone())
        }
    };
    assert_eq!(summary(&owner).await?, json!(false));
    assert_eq!(summary(&member).await?, json!(true));

    // Another approver rejects it; the request keeps who sent it.
    let (status, body) = w
        .post(&uri("reject"), &member, json!({ "reason": "Say when." }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let request = w
        .store
        .get_approval_request(kind, NOTE_1)
        .await?
        .ok_or("request")?;
    assert_eq!(request.submitted_by_user_id.as_deref(), Some(OWNER));

    // Sent again by the member, it is the member's to wait on: the owner decides it now.
    let (status, body) = w.post(&uri("resubmit"), &member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_refused(
        &w.post(&uri("approve"), &member, json!({})).await?,
        StatusCode::BAD_REQUEST,
        SENT_BY_YOU,
    );
    let (status, body) = w.post(&uri("approve"), &owner, json!({})).await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    Ok(())
}

/// `PublicNoteApproval.getDecisionRefusal` and `PublicNoteApprovalEngine.decide`: a note
/// that waits is decided by someone named on the step it waits for - themselves or through a
/// team, a master admin no different - and an approval takes someone who did not approve an
/// earlier step in this round; rejecting takes a reason. The steps are the project's steps as
/// they are now, whether approval is switched on or not.
async fn deciding_takes_an_approver_of_the_step_the_note_waits_for() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_approval_policy(
            kind,
            approval_steps(&[(2, "  ", &[], &[TEAM_1]), (1, "Comms", &[OWNER], &[])]),
        )
        .await?;
    let mut draft = note(NOTE_1, kind, INC_1);
    draft.is_published = false;
    w.store.upsert_note(draft).await?;
    w.store
        .upsert_approval_request(waiting_request(NOTE_1, kind, 1))
        .await?;
    let owner = w.sign_in_to(OWNER, PROJ, allow(OWNER_PERMS), &[TEAM_1])?;
    let member = w.sign_in(MEMBER, &["ProjectMember"])?;
    let teammate = w.sign_in_to(LIMITED, PROJ, allow(&["ProjectMember"]), &[TEAM_1])?;
    let master_admin = w.master_admin()?;
    let uri = |action: &str| format!("/incident-public-note/{NOTE_1}/{action}");

    let comms = not_an_approver("step 1 (\"Comms\")");
    assert_refused(
        &w.post(&uri("approve"), &member, json!({})).await?,
        StatusCode::BAD_REQUEST,
        &comms,
    );
    assert_refused(
        &w.post(&uri("approve"), &master_admin, json!({})).await?,
        StatusCode::BAD_REQUEST,
        &comms,
    );
    for reason in [json!({}), json!({ "reason": "   " })] {
        assert_refused(
            &w.post(&uri("reject"), &owner, reason).await?,
            StatusCode::BAD_REQUEST,
            REASON_REQUIRED,
        );
    }
    let (status, _) = w
        .post(
            &uri("approve"),
            &owner,
            json!({ "comment": "  Looks right  " }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let request = w
        .store
        .get_approval_request(kind, NOTE_1)
        .await?
        .ok_or("request")?;
    assert_eq!(request.current_step_order, 2);
    let approval = request.step_records.last().ok_or("approval")?;
    assert_eq!(
        (
            approval.order,
            approval.status.as_str(),
            approval.decided_by_user_id.as_deref(),
            approval.text.as_deref(),
            approval.decided_at
        ),
        (1, "Approved", Some(OWNER), Some("Looks right"), Some(t0()))
    );

    // The owner is in the team step 2 names, but approved step 1.
    assert_refused(
        &w.post(&uri("approve"), &owner, json!({})).await?,
        StatusCode::BAD_REQUEST,
        APPROVED_EARLIER_STEP,
    );
    assert_refused(
        &w.post(&uri("approve"), &member, json!({})).await?,
        StatusCode::BAD_REQUEST,
        &not_an_approver("step 2"),
    );
    let notes = w
        .post(
            "/incident-public-note/approval/notes",
            &owner,
            json!({ "noteIds": [NOTE_1] }),
        )
        .await?;
    assert_eq!(notes.1["notes"][0]["canCallerDecide"], json!(false));
    let notes = w
        .post(
            "/incident-public-note/approval/notes",
            &teammate,
            json!({ "noteIds": [NOTE_1] }),
        )
        .await?;
    assert_eq!(notes.1["notes"][0]["canCallerDecide"], json!(true));
    let notes = w
        .post(
            "/incident-public-note/approval/notes",
            &master_admin,
            json!({ "noteIds": [NOTE_1] }),
        )
        .await?;
    assert_eq!(notes.1["notes"][0]["canCallerDecide"], json!(false));

    // An earlier approver may still reject. The reason is kept to 2000 JavaScript
    // characters: the emoji JavaScript would cut in half is left out.
    let long_reason = format!("{}\u{1F600}", "x".repeat(1999));
    let (status, _) = w
        .post(&uri("reject"), &owner, json!({ "reason": long_reason }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    let request = w
        .store
        .get_approval_request(kind, NOTE_1)
        .await?
        .ok_or("request")?;
    let rejection = request.step_records.last().ok_or("rejection")?;
    assert_eq!(
        (rejection.order, rejection.status.as_str()),
        (2, "Rejected")
    );
    assert_eq!(rejection.text.as_deref(), Some("x".repeat(1999).as_str()));
    assert_refused(
        &w.post(&uri("approve"), &owner, json!({})).await?,
        StatusCode::BAD_REQUEST,
        NOT_WAITING,
    );

    // Sent again - by the member, who decides none of it - it is a new round: the owner
    // approves step 1 again.
    assert_eq!(
        w.post(&uri("resubmit"), &member, json!({})).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        w.post(&uri("approve"), &owner, json!({})).await?.0,
        StatusCode::OK
    );
    let (status, body) = w.post(&uri("approve"), &teammate, json!({})).await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    assert!(
        w.store
            .get_note(kind, NOTE_1)
            .await?
            .ok_or("note")?
            .is_published
    );
    assert_refused(
        &w.post(&uri("approve"), &owner, json!({})).await?,
        StatusCode::BAD_REQUEST,
        NOT_WAITING,
    );

    Ok(())
}

/// A step's approval of a note in its round.
fn approved_by(order: u32, user_id: &str) -> PublicNoteApprovalStepRecord {
    PublicNoteApprovalStepRecord {
        step_id: None,
        order,
        status: "Approved".to_string(),
        decided_by_user_id: Some(user_id.to_string()),
        text: None,
        decided_at: Some(Utc::now()),
    }
}

/// Every step there is approved the edit, and the one it waited for was taken out: it waits for
/// the last step, asked again, and its approval publishes the edit.
#[tokio::test]
async fn an_edit_waiting_past_the_last_step_is_asked_the_last_step_again() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_approval_policy(
            kind,
            approval_steps(&[(2, "  ", &[], &[TEAM_1]), (1, "Comms", &[OWNER], &[])]),
        )
        .await?;
    let member = w.sign_in(MEMBER, &["ProjectMember"])?;
    let teammate = w.sign_in_to(LIMITED, PROJ, allow(&["ProjectMember"]), &[TEAM_1])?;
    let mut edited = note(NOTE_2, kind, INC_1);
    edited.pending_edit_note = Some("Fixed.".to_string());
    w.store.upsert_note(edited).await?;
    let mut waiting = waiting_request(NOTE_2, kind, 7);
    waiting.step_records = vec![approved_by(1, OWNER), approved_by(2, ADMIN)];
    w.store.upsert_approval_request(waiting).await?;
    let answer = w
        .post(
            &format!("/incident-public-note/{NOTE_2}/approve"),
            &member,
            json!({}),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, &not_an_approver("step 2"));
    let (status, body) = w
        .post(
            &format!("/incident-public-note/{NOTE_2}/approve"),
            &teammate,
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    let published = w.store.get_note(kind, NOTE_2).await?.ok_or("note")?;
    assert_eq!(
        (published.note.as_str(), published.pending_edit_note),
        ("Fixed.", None)
    );
    Ok(())
}

/// A kind of note with no steps waits for nobody; a single step is "the approval step", by
/// its name when it has one; a note never asked about waits for the first step; and the
/// steps decide even once approval is switched off.
// In memory only: Node keeps no switch for approval apart from its steps, so a policy
// switched off is one with no steps, which nobody approves by.
#[tokio::test]
async fn deciding_names_the_step_as_node_does() -> TestResult {
    let w = World::new().await?;
    let owner = w.owner()?;
    let member = w.sign_in(MEMBER, &["ProjectMember"])?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    for kind in [
        NoteKind::IncidentEpisodePublicNote,
        NoteKind::ScheduledMaintenancePublicNote,
    ] {
        // The member wrote it: the owner, who did not, decides it.
        let mut draft = note(NOTE_1, kind, EP_1);
        draft.is_published = false;
        draft.created_by_user_id = Some(MEMBER.to_string());
        w.store.upsert_note(draft).await?;
    }
    let episode_note = format!("/incident-episode-public-note/{NOTE_1}/approve");
    let maintenance_note = format!("/scheduled-maintenance-public-note/{NOTE_1}/approve");
    assert_refused(
        &w.post(&episode_note, &owner, json!({})).await?,
        StatusCode::BAD_REQUEST,
        NO_STEPS,
    );

    let mut switched_off = approval_steps(&[(1, "", &[OWNER], &[])]);
    switched_off.is_enabled = false;
    w.store
        .upsert_approval_policy(NoteKind::IncidentEpisodePublicNote, switched_off)
        .await?;
    w.store
        .upsert_approval_policy(
            NoteKind::ScheduledMaintenancePublicNote,
            approval_steps(&[(1, "Sign-off", &[OWNER], &[])]),
        )
        .await?;
    assert_refused(
        &w.post(&episode_note, &member, json!({})).await?,
        StatusCode::BAD_REQUEST,
        &not_an_approver("the approval step"),
    );
    assert_refused(
        &w.post(&maintenance_note, &member, json!({})).await?,
        StatusCode::BAD_REQUEST,
        &not_an_approver("the approval step \"Sign-off\""),
    );

    for (uri, kind) in [
        (&episode_note, NoteKind::IncidentEpisodePublicNote),
        (&maintenance_note, NoteKind::ScheduledMaintenancePublicNote),
    ] {
        let (status, body) = w.post(uri, &owner, json!({})).await?;
        assert_eq!(
            (status, body["state"].clone()),
            (StatusCode::OK, json!("Published"))
        );
        let request = w
            .store
            .get_approval_request(kind, NOTE_1)
            .await?
            .ok_or("request")?;
        assert_eq!(request.status, PublicNoteApprovalStatus::Approved);
        assert_eq!(request.step_records.len(), 1);
    }
    Ok(())
}

const STILL_WAITING: &str = "This public note is already waiting for approval.";
const NO_EDIT_WAITING: &str = "This public note has no edit waiting for approval.";

/// `PublicNoteApprovalEngine.resubmit` and `discardEdit` read the note as its editor
/// (`readNoteAsEditor`): a read-only credential, then a caller without an update permission
/// on the kind of note, are refused as an update is; a note they cannot see is
/// `getUnwrittenByIdError`'s "Incident Public Note not found.".
async fn sending_again_and_withdrawing_take_who_may_edit_the_note() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store
        .upsert_approval_policy(kind, approval_steps(&[(1, "Comms", &[OWNER], &[])]))
        .await?;
    for (note_id, parent) in [(NOTE_1, INC_1), (NOTE_2, INC_2)] {
        let mut rejected = note(note_id, kind, parent);
        rejected.is_published = false;
        w.store.upsert_note(rejected).await?;
        let mut request = waiting_request(note_id, kind, 1);
        request.status = PublicNoteApprovalStatus::Rejected;
        w.store.upsert_approval_request(request).await?;
    }
    let viewer = w.sign_in(MEMBER, &["IncidentViewer", "ScheduledMaintenanceViewer"])?;
    let read_only = w.api_key(KEY_1, &["ProjectOwner"], true)?;
    for (base, records, titles) in [
        ("/incident-public-note", "incident public notes", "Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Edit Incident Status Page Note"),
        ("/incident-episode-public-note", "incident episode public notes", "Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Edit Incident Episode Public Note"),
        ("/scheduled-maintenance-public-note", "maintenance event public notes", "Project Owner, Project Admin, Project Member, Scheduled Maintenance Admin, Scheduled Maintenance Member, Edit Scheduled Maintenance Status Page Note"),
    ] {
        for action in ["resubmit", "discard-edit"] {
            let uri = format!("{base}/{NOTE_1}/{action}");
            assert_refused(&w.post(&uri, &viewer, json!({})).await?, StatusCode::UNPROCESSABLE_ENTITY, &refusal("update", records, titles));
            assert_eq!(w.post(&uri, &read_only, json!({})).await?.0, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        }
    }

    let editor = w.sign_in(MEMBER, &["EditIncidentPublicNote"])?;
    let owner = w.owner()?;
    for (base, name) in [
        ("/incident-public-note", "Incident Public Note"),
        (
            "/incident-episode-public-note",
            "Incident Episode Public Note",
        ),
        (
            "/scheduled-maintenance-public-note",
            "Maintenance Event Public Note",
        ),
    ] {
        let answer = w
            .post(
                &format!("{base}/b9999999-9999-4999-8999-999999999999/resubmit"),
                &owner,
                json!({}),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::NOT_FOUND,
            &format!("{name} not found."),
        );
    }
    let answer = w
        .post(
            &format!("/incident-public-note/{NOTE_2}/resubmit"),
            &editor,
            json!({}),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::NOT_FOUND,
        "Incident Public Note not found.",
    );
    assert_eq!(
        w.store
            .get_approval_request(kind, NOTE_2)
            .await?
            .ok_or("request")?
            .status,
        PublicNoteApprovalStatus::Rejected
    );

    let (status, body) = w
        .post(
            &format!("/incident-public-note/{NOTE_1}/resubmit"),
            &editor,
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("WaitingForApproval"))
    );
    Ok(())
}

/// What may be sent again or withdrawn (`PublicNoteApprovalEngine.resubmit`,
/// `discardEdit`): a published note is "not waiting"; only a rejected note (or edit) is sent
/// again, one that waits "is already waiting"; only a published note's waiting or rejected
/// edit is withdrawn, which leaves the note as it was approved.
async fn sending_again_and_withdrawing_follow_where_the_note_stands() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_approval_policy(
            kind,
            approval_steps(&[(3, "Comms", &[OWNER], &[]), (5, "Legal", &[OWNER], &[])]),
        )
        .await?;
    // NOTE_1: a new note that waits; NOTE_2: a published note whose edit was rejected after
    // step 3 approved it; NOTE_3: a published note; NOTE_4: a rejected new note.
    let mut waiting = note(NOTE_1, kind, INC_1);
    waiting.is_published = false;
    w.store.upsert_note(waiting).await?;
    w.store
        .upsert_approval_request(waiting_request(NOTE_1, kind, 3))
        .await?;
    let mut edited = note(NOTE_2, kind, INC_1);
    edited.pending_edit_note = Some("We fixed it.".to_string());
    w.store.upsert_note(edited).await?;
    let mut edit_rejected = waiting_request(NOTE_2, kind, 5);
    edit_rejected.status = PublicNoteApprovalStatus::Rejected;
    w.store.upsert_approval_request(edit_rejected).await?;
    w.store.upsert_note(note(NOTE_3, kind, INC_1)).await?;
    let mut rejected = note(NOTE_4, kind, INC_1);
    rejected.is_published = false;
    w.store.upsert_note(rejected).await?;
    let mut rejection = waiting_request(NOTE_4, kind, 5);
    rejection.status = PublicNoteApprovalStatus::Rejected;
    w.store.upsert_approval_request(rejection).await?;
    let editor = w.sign_in(MEMBER, &["EditIncidentPublicNote"])?;
    let uri = |note_id: &str, action: &str| format!("/incident-public-note/{note_id}/{action}");

    assert_refused(
        &w.post(&uri(NOTE_3, "resubmit"), &editor, json!({})).await?,
        StatusCode::BAD_REQUEST,
        NOT_WAITING,
    );
    assert_refused(
        &w.post(&uri(NOTE_1, "resubmit"), &editor, json!({})).await?,
        StatusCode::BAD_REQUEST,
        STILL_WAITING,
    );
    for note_id in [NOTE_1, NOTE_3, NOTE_4] {
        assert_refused(
            &w.post(&uri(note_id, "discard-edit"), &editor, json!({}))
                .await?,
            StatusCode::BAD_REQUEST,
            NO_EDIT_WAITING,
        );
    }

    // Sent again, the edit waits for the first step.
    let (status, body) = w.post(&uri(NOTE_2, "resubmit"), &editor, json!({})).await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("EditWaitingForApproval"))
    );
    let request = w
        .store
        .get_approval_request(kind, NOTE_2)
        .await?
        .ok_or("request")?;
    assert_eq!(
        (request.status, request.current_step_order),
        (PublicNoteApprovalStatus::PendingApproval, 3)
    );
    let (status, body) = w
        .post(&uri(NOTE_2, "discard-edit"), &editor, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "noteId": NOTE_2, "state": "Published", "isPublished": true })
    );
    let kept = w.store.get_note(kind, NOTE_2).await?.ok_or("note")?;
    assert_eq!(
        (
            kept.note.as_str(),
            kept.pending_edit_note,
            kept.is_published
        ),
        ("We are investigating.", None, true)
    );
    assert_eq!(
        w.store
            .get_approval_request(kind, NOTE_2)
            .await?
            .ok_or("request")?
            .status,
        PublicNoteApprovalStatus::Approved
    );

    // Node publishes a note sent again once approval is switched off; this port refuses it
    // and changes nothing.
    let mut switched_off = approval_steps(&[(3, "Comms", &[OWNER], &[])]);
    switched_off.is_enabled = false;
    w.store.upsert_approval_policy(kind, switched_off).await?;
    assert_eq!(
        w.post(&uri(NOTE_4, "resubmit"), &editor, json!({}))
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        w.store
            .get_approval_request(kind, NOTE_4)
            .await?
            .ok_or("request")?
            .status,
        PublicNoteApprovalStatus::Rejected
    );
    assert!(
        !w.store
            .get_note(kind, NOTE_4)
            .await?
            .ok_or("note")?
            .is_published
    );
    Ok(())
}

/// The two reads take a reader of the notes: who approves (`approval/policy`,
/// `CommonAPI.assertPermittedInProject` with the model's read permissions), and where each
/// note stands (`approval/notes`, `describeNotes` reading the notes with the caller's props:
/// none asked about is no read, and only notes they may read are told).
async fn approval_reads_take_the_permission_to_read_the_notes() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store.upsert_note(note(NOTE_1, kind, INC_1)).await?;
    w.store.upsert_note(note(NOTE_2, kind, INC_2)).await?;
    let mut elsewhere = note(NOTE_3, kind, INC_1);
    elsewhere.project_id = OTHER_PROJ.to_string();
    w.store.upsert_note(elsewhere).await?;
    let cannot_read = "Reading who approves public notes takes a role that can read them.";

    let incident_viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    let incident_reader = w.sign_in(LIMITED, &["ReadProjectIncident"])?;
    for base in ["/incident-public-note", "/incident-episode-public-note"] {
        let (status, body) = w
            .post(
                &format!("{base}/approval/policy"),
                &incident_viewer,
                json!({}),
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({ "projectId": PROJ, "isEnabled": false, "steps": [] })
        );
        let answer = w
            .post(
                &format!("{base}/approval/policy"),
                &incident_reader,
                json!({}),
            )
            .await?;
        assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, cannot_read);
    }
    let answer = w
        .post(
            "/scheduled-maintenance-public-note/approval/policy",
            &incident_viewer,
            json!({}),
        )
        .await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, cannot_read);
    let maintenance_viewer = w.sign_in(MEMBER, &["ScheduledMaintenanceViewer"])?;
    let answer = w
        .post(
            "/scheduled-maintenance-public-note/approval/policy",
            &maintenance_viewer,
            json!({}),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::OK);

    let asked = json!({ "noteIds": [NOTE_1, NOTE_2, NOTE_3] });
    let answer = w
        .post(
            "/incident-public-note/approval/notes",
            &incident_reader,
            asked.clone(),
        )
        .await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, &refusal("read", "incident public notes", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident Status Page Note"));
    let answer = w
        .post(
            "/incident-public-note/approval/notes",
            &incident_reader,
            json!({ "noteIds": [] }),
        )
        .await?;
    assert_eq!(answer, (StatusCode::OK, json!({ "notes": [] })));
    let incident_viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    let (status, body) = w
        .post(
            "/incident-public-note/approval/notes",
            &incident_viewer,
            asked.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "notes": [{ "noteId": NOTE_1, "status": null, "currentStepOrder": null, "isPublished": true, "hasPendingEdit": false, "canCallerDecide": false }] })
    );
    let (_, body) = w
        .post("/incident-public-note/approval/notes", &w.owner()?, asked)
        .await?;
    assert_eq!(ids_of_notes(&body), vec![NOTE_1, NOTE_2]);
    Ok(())
}

ou_domain_incidents::twin_tests!(
    approval_routes_check_the_caller_before_reading_the_request,
    approval_decisions_wait_while_the_product_is_off,
    approval_actions_answer_where_the_note_stands,
    deciding_reads_the_note_with_the_callers_permissions,
    nobody_decides_a_public_note_they_sent_for_approval,
    deciding_takes_an_approver_of_the_step_the_note_waits_for,
    sending_again_and_withdrawing_take_who_may_edit_the_note,
    sending_again_and_withdrawing_follow_where_the_note_stands,
    approval_reads_take_the_permission_to_read_the_notes,
);
