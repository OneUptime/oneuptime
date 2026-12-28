use super::*;

// ============================================================================
// AI drafts: `IncidentAPI`, `IncidentEpisodeAPI`, `AlertAPI` generate-*-from-ai
// ============================================================================

/// `AIService.assertProjectAIEnabled`: a project that switched AI off, and one with no
/// project row, are both refused with `BadDataException`.
async fn ai_drafts_refuse_a_project_without_ai_with_bad_data() -> TestResult {
    let w = World::new().await?;
    let mut project = ProjectRecord::new(PROJ, "Acme");
    project.enable_ai = false;
    w.store.upsert_project(project).await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    let owner = w.owner()?;

    for uri in [
        format!("/incident/generate-postmortem-from-ai/{INC_1}"),
        format!("/incident/generate-note-from-ai/{INC_1}"),
        format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"),
        format!("/alert/generate-note-from-ai/{ALERT_1}"),
    ] {
        let answer = w.post(&uri, &owner, json!({})).await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, AI_DISABLED);
    }

    let mut bare = incident(INC_2);
    bare.project_id = BARE_PROJ.to_string();
    w.store.upsert_incident(bare).await?;
    let bare_owner = w.sign_in_to(OWNER, BARE_PROJ, allow(OWNER_PERMS), &[])?;
    let answer = w
        .post(
            &format!("/incident/generate-postmortem-from-ai/{INC_2}"),
            &bare_owner,
            json!({}),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "Project not found.");
    Ok(())
}

/// A server with no LLM provider to ask (#14087 brings them) refuses each draft, as Node
/// refuses them for a project with none (`AIService.executeWithLogging`): a 400 that says
/// where to add one. Nothing is made up.
async fn with_no_llm_provider_ai_drafts_are_refused_as_node_refuses_them() -> TestResult {
    let w = World::without_providers().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    let owner = w.owner()?;
    for uri in [
        format!("/incident/generate-postmortem-from-ai/{INC_1}"),
        format!("/incident/generate-note-from-ai/{INC_1}"),
        format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"),
        format!("/alert/generate-note-from-ai/{ALERT_1}"),
    ] {
        let answer = w.post(&uri, &owner, json!({})).await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, NO_LLM_PROVIDER_MESSAGE);
    }

    // A code task is not started: none is said to be (`CodeFixReadiness`).
    w.store
        .upsert_action_item(action_item(ACTION_1, INC_1, "Add alerts"))
        .await?;
    if let Some(pool) = w.store.pg_pool() {
        sqlx::query(
            r#"INSERT INTO "CodeRepository"
               ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
                "organizationName", "repositoryName", "gitHubAppInstallationId")
               VALUES ($1::uuid, 1, $2::uuid, 'Backend', 'backend-unconf', 'GitHub', 'acme', 'backend', '99999')"#,
        )
        .bind(REPO_1)
        .bind(PROJ)
        .execute(pool)
        .await?;
    }
    let editor = w.sign_in(
        MEMBER,
        &[
            "IncidentViewer",
            "EditIncidentPostmortemActionItem",
            "ReadCodeRepository",
            "EditCodeRepository",
        ],
    )?;
    let answer = w
        .post(
            "/incident-postmortem-action-item/start-code-task",
            &editor,
            json!({ "kind": "PullRequest", "actionItemId": ACTION_1, "repositoryId": REPO_1 }),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        CODE_TASK_NO_LLM_PROVIDER_MESSAGE,
    );
    Ok(())
}

/// With no LLM provider, a call's transcript is the call's still: its summary failed, as
/// `IncidentCallSummary` marks a summary it could not write, with nothing made up; and with
/// no meeting provider to ask, a transcript is not read from one - the person adds it.
async fn with_no_providers_a_call_keeps_its_transcript_and_its_summary_failed() -> TestResult {
    let w = World::without_providers().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_video_call(suggesting_call(CALL_1, INC_1))
        .await?;
    let caller = w.sign_in(
        MEMBER,
        &[
            "ReadProjectIncident",
            "CreateIncidentVideoCall",
            "ReadIncidentVideoCall",
        ],
    )?;

    let (status, body) = w
        .post(
            &format!("/incident-video-call/{CALL_1}/transcript"),
            &caller,
            json!({ "text": "Alice: it is the pool." }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["callSummaryStatus"], "Failed");
    let call = w.store.get_video_call(CALL_1).await?.ok_or("no call")?;
    assert_eq!(call.transcript.as_deref(), Some("Alice: it is the pool."));
    assert_eq!(call.call_summary_status, CallSummaryStatus::Failed);
    assert_eq!(call.call_summary_text, None);
    assert_eq!(call.suggested_root_cause, None);
    assert_eq!(call.root_cause_suggestion_status, None);

    let (status, body) = w
        .post(
            &format!("/incident-video-call/{CALL_1}/call-summary"),
            &caller,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "callSummaryStatus": "Failed" }));

    let (status, body) = w
        .post(
            &format!("/incident-video-call/{CALL_1}/transcript/from-provider"),
            &caller,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "added": false,
            "reason": "NotSupported",
            "message": "OneUptime cannot ask the provider for this call's transcript. Add the transcript yourself.",
        })
    );
    Ok(())
}

/// `IncidentAPI.generateNoteFromAI` reads `noteType` as `(value as string) || "internal"`:
/// every value JavaScript counts as false asks for an internal note, and any other value
/// that is not "public" or "internal" (`true`, a number, an object) is refused.
async fn generated_incident_notes_read_the_note_type_as_javascript_does() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let owner = w.owner()?;
    let uri = format!("/incident/generate-note-from-ai/{INC_1}");

    for missing in [
        json!({}),
        json!({ "noteType": null }),
        json!({ "noteType": false }),
        json!({ "noteType": 0 }),
        json!({ "noteType": "" }),
    ] {
        let (status, body) = w.post(&uri, &owner, missing).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["note"],
            "AI internal note (Default) for Checkout is down."
        );
    }

    let (status, body) = w
        .post(
            &uri,
            &owner,
            json!({ "noteType": "public", "template": "Customer update" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["note"],
        "AI public note (Customer update) for Checkout is down."
    );

    for invalid in [
        json!({ "noteType": true }),
        json!({ "noteType": 1 }),
        json!({ "noteType": { "type": "public" } }),
        json!({ "noteType": "Public" }),
    ] {
        let answer = w.post(&uri, &owner, invalid).await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "Note type must be 'public' or 'internal'",
        );
    }
    Ok(())
}

// ============================================================================
// Attachments: `IncidentAPI` postmortem attachments and the note APIs' attachments
// ============================================================================

/// Node reads the incident (or note) an attachment hangs on with the caller's props
/// (`IncidentAPI.getPostmortemAttachment`, `IncidentPublicNoteAPI` and the other note
/// APIs): without credentials the answer is 401, and a caller who may not read the table
/// is refused as the database layer refuses a read.
async fn attachments_are_read_with_the_callers_permissions() -> TestResult {
    let w = World::new().await?;
    let mut inc = incident(INC_1);
    inc.postmortem_attachment_ids = vec![FILE_1.to_string()];
    w.store.upsert_incident(inc).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    w.store.upsert_file(file(FILE_1, PROJ)).await?;

    let anonymous = Caller::anonymous();
    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    let incident_viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;

    let uri = format!("/incident/postmortem/attachment/{PROJ}/{INC_1}/{FILE_1}");
    assert_eq!(w.get(&uri, &anonymous).await?.0, StatusCode::UNAUTHORIZED);
    let answer = w.get(&uri, &alert_viewer).await?;
    assert_refused(
        &answer,
        StatusCode::UNPROCESSABLE_ENTITY,
        READ_INCIDENTS_REFUSAL,
    );
    let (status, headers, bytes) = w.send(Method::GET, &uri, &incident_viewer, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, b"%PDF-1.7 timeline");
    assert_eq!(headers["content-type"], "application/pdf");
    assert_eq!(
        headers["cache-control"],
        "no-store, no-cache, must-revalidate"
    );
    assert_eq!(headers["pragma"], "no-cache");
    assert_eq!(headers["expires"], "0");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(
        headers["content-security-policy"],
        "sandbox; script-src 'none'; object-src 'none'; frame-ancestors 'none'"
    );
    assert_eq!(headers["x-frame-options"], "DENY");
    assert_eq!(
        headers["content-disposition"],
        "attachment; filename=\"timeline.pdf\"; filename*=UTF-8''timeline.pdf"
    );
    assert_eq!(headers["accept-ranges"], "bytes");

    let routes = [
        (
            "incident-public-note",
            NoteKind::IncidentPublicNote,
            INC_1,
            "incident public notes",
            "Incident Viewer, Read Incident Status Page Note",
            "IncidentViewer",
        ),
        (
            "incident-internal-note",
            NoteKind::IncidentInternalNote,
            INC_1,
            "incident internal notes",
            "Incident Viewer, Read Incident Internal Note",
            "IncidentViewer",
        ),
        (
            "incident-episode-public-note",
            NoteKind::IncidentEpisodePublicNote,
            EP_1,
            "incident episode public notes",
            "Incident Viewer, Read Incident Episode Public Note",
            "IncidentViewer",
        ),
        (
            "alert-internal-note",
            NoteKind::AlertInternalNote,
            ALERT_1,
            "alert internal notes",
            "Alert Viewer, Read Alert Internal Note",
            "AlertViewer",
        ),
    ];
    for (base, kind, parent, records, last_titles, reader_permission) in routes {
        let mut attached = note(NOTE_1, kind, parent);
        attached.attachment_ids = vec![FILE_1.to_string()];
        w.store.upsert_note(attached).await?;
        let uri = format!("/{base}/attachment/{PROJ}/{NOTE_1}/{FILE_1}");

        assert_eq!(w.get(&uri, &anonymous).await?.0, StatusCode::UNAUTHORIZED);
        let outsider = w.sign_in(LIMITED, &["ReadProjectMonitor"])?;
        let answer = w.get(&uri, &outsider).await?;
        let (admin_titles, member_titles) = if kind == NoteKind::AlertInternalNote {
            ("Alert Admin", "Alert Member")
        } else {
            ("Incident Admin", "Incident Member")
        };
        let titles = format!("Project Owner, Project Admin, Project Member, Viewer, {admin_titles}, {member_titles}, {last_titles}");
        assert_refused(
            &answer,
            StatusCode::UNPROCESSABLE_ENTITY,
            &refusal("read", records, &titles),
        );

        let reader = w.sign_in(MEMBER, &[reader_permission])?;
        let (status, _, bytes) = w.send(Method::GET, &uri, &reader, None).await?;
        assert_eq!(status, StatusCode::OK, "{base}");
        assert_eq!(bytes, b"%PDF-1.7 timeline");
    }
    Ok(())
}

/// Every way an attachment is not there answers 404 "Attachment not found", as Node masks
/// them (`FileOwnership.findProjectAttachment`): a malformed id, a record of another
/// project or one the caller may not see, a file the record does not list, and a listed
/// file uploaded in another project.
async fn attachments_mask_everything_missing_as_not_found() -> TestResult {
    let w = World::new().await?;
    let mut inc = incident(INC_1);
    inc.postmortem_attachment_ids = vec![FILE_1.to_string(), FILE_2.to_string()];
    w.store.upsert_incident(inc.clone()).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    secret.postmortem_attachment_ids = vec![FILE_1.to_string()];
    w.store.upsert_incident(secret).await?;
    let mut elsewhere = incident("d3333333-3333-4333-8333-333333333333");
    elsewhere.project_id = OTHER_PROJ.to_string();
    elsewhere.postmortem_attachment_ids = vec![FILE_1.to_string()];
    w.store.upsert_incident(elsewhere).await?;
    let mut odd_type = file(FILE_1, PROJ);
    odd_type.file_type = "text/plain\nX-Injected: 1".to_string();
    w.store.upsert_file(odd_type).await?;
    w.store.upsert_file(file(FILE_2, OTHER_PROJ)).await?;
    let reader = w.sign_in(MEMBER, &["IncidentViewer"])?;
    let not_found = |answer: (StatusCode, Value)| {
        assert_refused(&answer, StatusCode::NOT_FOUND, "Attachment not found");
    };

    for uri in [
        format!("/incident/postmortem/attachment/not-a-project/{INC_1}/{FILE_1}"),
        format!("/incident/postmortem/attachment/{PROJ}/not-an-incident/{FILE_1}"),
        format!("/incident/postmortem/attachment/{PROJ}/{INC_1}/not-a-file"),
        format!(
            "/incident/postmortem/attachment/{PROJ}/d3333333-3333-4333-8333-333333333333/{FILE_1}"
        ),
        format!("/incident/postmortem/attachment/{PROJ}/{INC_2}/{FILE_1}"),
        format!("/incident/postmortem/attachment/{PROJ}/{INC_1}/{NOTE_1}"),
        format!("/incident/postmortem/attachment/{PROJ}/{INC_1}/{FILE_2}"),
    ] {
        not_found(w.get(&uri, &reader).await?);
    }

    // A file type that is no header value leaves the bytes' default type.
    let (status, headers, bytes) = w
        .send(
            Method::GET,
            &format!("/incident/postmortem/attachment/{PROJ}/{INC_1}/{FILE_1}"),
            &reader,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "application/octet-stream");
    assert_eq!(bytes, b"%PDF-1.7 timeline");

    // Notes: malformed ids, a missing note, and a note on a record the caller may not see.
    let mut private_alert = alert(ALERT_1);
    private_alert.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_alert(private_alert).await?;
    let mut on_private_incident = note(NOTE_1, NoteKind::IncidentInternalNote, INC_2);
    on_private_incident.attachment_ids = vec![FILE_1.to_string()];
    w.store.upsert_note(on_private_incident).await?;
    let mut on_private_alert = note(NOTE_1, NoteKind::AlertInternalNote, ALERT_1);
    on_private_alert.attachment_ids = vec![FILE_1.to_string()];
    w.store.upsert_note(on_private_alert).await?;
    let alert_reader = w.sign_in(LIMITED, &["AlertViewer", "IncidentViewer"])?;
    for uri in [
        format!("/incident-public-note/attachment/not-a-project/{NOTE_1}/{FILE_1}"),
        format!("/incident-public-note/attachment/{PROJ}/not-a-note/{FILE_1}"),
        format!("/incident-public-note/attachment/{PROJ}/{NOTE_1}/not-a-file"),
        format!("/incident-public-note/attachment/{PROJ}/{NOTE_1}/{FILE_1}"),
        format!("/incident-internal-note/attachment/{PROJ}/{NOTE_1}/{FILE_1}"),
        format!("/alert-internal-note/attachment/{PROJ}/{NOTE_1}/{FILE_1}"),
    ] {
        not_found(w.get(&uri, &alert_reader).await?);
    }

    // The owners of the private records do get the files.
    let owner = w.owner()?;
    for uri in [
        format!("/incident/postmortem/attachment/{PROJ}/{INC_2}/{FILE_1}"),
        format!("/incident-internal-note/attachment/{PROJ}/{NOTE_1}/{FILE_1}"),
        format!("/alert-internal-note/attachment/{PROJ}/{NOTE_1}/{FILE_1}"),
    ] {
        let (status, _, bytes) = w.send(Method::GET, &uri, &owner, None).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(bytes, b"%PDF-1.7 timeline");
    }
    Ok(())
}

/// Every incident, alert, episode note and postmortem attachment route sends Node's sandbox
/// policy, `X-Frame-Options: DENY`, `nosniff`, safe MIME type, RFC 6266 `Content-Disposition`
/// carrying the file name (inline only for raster images and playable videos, attachment for
/// SVG/HTML/documents), and HTTP `Range` support (`206` / `416`).
async fn attachments_send_sandbox_headers_file_names_and_byte_ranges() -> TestResult {
    const EXPECTED_CSP: &str =
        "sandbox; script-src 'none'; object-src 'none'; frame-ancestors 'none'";
    const SVG_ID: &str = "a3111111-1111-4111-8111-111111111111";
    const HTML_ID: &str = "a3222222-2222-4222-8222-222222222222";
    const TXT_ID: &str = "a3333333-3333-4333-8333-333333333333";
    const PNG_ID: &str = "a3444444-4444-4444-8444-444444444444";
    const MP4_ID: &str = "a3555555-5555-4555-8555-555555555555";

    let w = World::new().await?;
    let all_file_ids = vec![
        SVG_ID.to_string(),
        HTML_ID.to_string(),
        TXT_ID.to_string(),
        PNG_ID.to_string(),
        MP4_ID.to_string(),
    ];
    for record in [
        FileRecord {
            id: SVG_ID.to_string(),
            project_id: PROJ.to_string(),
            name: "diagram 1 \u{fc}.svg".to_string(),
            file_type: "image/svg+xml".to_string(),
            bytes: b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec(),
        },
        FileRecord {
            id: HTML_ID.to_string(),
            project_id: PROJ.to_string(),
            name: "summary 1 \u{fc}.html".to_string(),
            file_type: "text/html".to_string(),
            bytes: b"<html><body>summary</body></html>".to_vec(),
        },
        FileRecord {
            id: TXT_ID.to_string(),
            project_id: PROJ.to_string(),
            name: "report 1 \u{fc}.txt".to_string(),
            file_type: "text/plain".to_string(),
            bytes: b"postmortem notes".to_vec(),
        },
        FileRecord {
            id: PNG_ID.to_string(),
            project_id: PROJ.to_string(),
            name: "shot 1 \u{fc}.png".to_string(),
            file_type: "image/png".to_string(),
            bytes: vec![0x89, b'P', b'N', b'G'],
        },
        FileRecord {
            id: MP4_ID.to_string(),
            project_id: PROJ.to_string(),
            name: "screen 1 \u{fc}.mp4".to_string(),
            file_type: "video/mp4".to_string(),
            bytes: b"0123456789".to_vec(),
        },
    ] {
        w.store.upsert_file(record).await?;
    }

    let mut inc = incident(INC_1);
    inc.postmortem_attachment_ids = all_file_ids.clone();
    w.store.upsert_incident(inc).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;

    let mut route_prefixes = vec![format!("/incident/postmortem/attachment/{PROJ}/{INC_1}")];
    for (base, kind, parent, note_id) in [
        (
            "incident-public-note",
            NoteKind::IncidentPublicNote,
            INC_1,
            NOTE_1,
        ),
        (
            "incident-internal-note",
            NoteKind::IncidentInternalNote,
            INC_1,
            NOTE_2,
        ),
        (
            "incident-episode-public-note",
            NoteKind::IncidentEpisodePublicNote,
            EP_1,
            NOTE_3,
        ),
        (
            "alert-internal-note",
            NoteKind::AlertInternalNote,
            ALERT_1,
            NOTE_4,
        ),
    ] {
        let mut attached = note(note_id, kind, parent);
        attached.attachment_ids = all_file_ids.clone();
        w.store.upsert_note(attached).await?;
        route_prefixes.push(format!("/{base}/attachment/{PROJ}/{note_id}"));
    }

    let reader = w.sign_in(MEMBER, &["IncidentViewer", "AlertViewer"])?;
    let assert_security_headers = |headers: &HeaderMap, ctx: &str| {
        assert_eq!(
            headers
                .get("content-security-policy")
                .and_then(|v| v.to_str().ok()),
            Some(EXPECTED_CSP),
            "{ctx}: CSP"
        );
        assert_eq!(
            headers
                .get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff"),
            "{ctx}: nosniff"
        );
        assert_eq!(
            headers.get("x-frame-options").and_then(|v| v.to_str().ok()),
            Some("DENY"),
            "{ctx}: X-Frame-Options"
        );
        assert_eq!(
            headers.get("cache-control").and_then(|v| v.to_str().ok()),
            Some("no-store, no-cache, must-revalidate"),
            "{ctx}: Cache-Control"
        );
        assert_eq!(
            headers.get("pragma").and_then(|v| v.to_str().ok()),
            Some("no-cache"),
            "{ctx}: Pragma"
        );
        assert_eq!(
            headers.get("expires").and_then(|v| v.to_str().ok()),
            Some("0"),
            "{ctx}: Expires"
        );
        assert_eq!(
            headers.get("accept-ranges").and_then(|v| v.to_str().ok()),
            Some("bytes"),
            "{ctx}: Accept-Ranges"
        );
    };

    for prefix in &route_prefixes {
        // SVG must be sandboxed and forced to download as attachment with its filename.
        let svg_uri = format!("{prefix}/{SVG_ID}");
        let (status, headers, bytes) = w.send(Method::GET, &svg_uri, &reader, None).await?;
        assert_eq!(status, StatusCode::OK, "{svg_uri}");
        assert_security_headers(&headers, &svg_uri);
        assert_eq!(headers["content-type"], "image/svg+xml", "{svg_uri}");
        assert_eq!(
            headers["content-disposition"],
            "attachment; filename=\"diagram_1__.svg\"; filename*=UTF-8''diagram%201%20%C3%BC.svg",
            "{svg_uri}"
        );
        assert_eq!(bytes, b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>");

        // Unknown/active document type is downgraded to application/octet-stream + attachment.
        let html_uri = format!("{prefix}/{HTML_ID}");
        let (status, headers, _) = w.send(Method::GET, &html_uri, &reader, None).await?;
        assert_eq!(status, StatusCode::OK, "{html_uri}");
        assert_security_headers(&headers, &html_uri);
        assert_eq!(
            headers["content-type"], "application/octet-stream",
            "{html_uri}"
        );
        assert_eq!(
            headers["content-disposition"],
            "attachment; filename=\"summary_1__.html\"; filename*=UTF-8''summary%201%20%C3%BC.html",
            "{html_uri}"
        );

        // Plain text with spaces and umlaut downloads with its filename.
        let txt_uri = format!("{prefix}/{TXT_ID}");
        let (status, headers, bytes) = w.send(Method::GET, &txt_uri, &reader, None).await?;
        assert_eq!(status, StatusCode::OK, "{txt_uri}");
        assert_security_headers(&headers, &txt_uri);
        assert_eq!(headers["content-type"], "text/plain", "{txt_uri}");
        assert_eq!(
            headers["content-disposition"],
            "attachment; filename=\"report_1__.txt\"; filename*=UTF-8''report%201%20%C3%BC.txt",
            "{txt_uri}"
        );
        assert_eq!(bytes, b"postmortem notes");

        // Raster image serves inline with sandbox headers and filename.
        let png_uri = format!("{prefix}/{PNG_ID}");
        let (status, headers, _) = w.send(Method::GET, &png_uri, &reader, None).await?;
        assert_eq!(status, StatusCode::OK, "{png_uri}");
        assert_security_headers(&headers, &png_uri);
        assert_eq!(headers["content-type"], "image/png", "{png_uri}");
        assert_eq!(
            headers["content-disposition"],
            "inline; filename=\"shot_1__.png\"; filename*=UTF-8''shot%201%20%C3%BC.png",
            "{png_uri}"
        );

        // Video serves inline and honors valid (206) and out-of-bounds (416) byte ranges.
        let mp4_uri = format!("{prefix}/{MP4_ID}");
        let (status, headers, bytes) = w.send(Method::GET, &mp4_uri, &reader, None).await?;
        assert_eq!(status, StatusCode::OK, "{mp4_uri}");
        assert_security_headers(&headers, &mp4_uri);
        assert_eq!(headers["content-type"], "video/mp4", "{mp4_uri}");
        assert_eq!(
            headers["content-disposition"],
            "inline; filename=\"screen_1__.mp4\"; filename*=UTF-8''screen%201%20%C3%BC.mp4",
            "{mp4_uri}"
        );
        assert_eq!(headers["content-length"], "10", "{mp4_uri}");
        assert_eq!(bytes, b"0123456789");

        let ranged_reader = reader.clone().with("range", "bytes=2-5");
        let (status, headers, bytes) = w.send(Method::GET, &mp4_uri, &ranged_reader, None).await?;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT, "{mp4_uri} 206");
        assert_security_headers(&headers, &format!("{mp4_uri} 206"));
        assert_eq!(headers["content-range"], "bytes 2-5/10", "{mp4_uri} 206");
        assert_eq!(headers["content-length"], "4", "{mp4_uri} 206");
        assert_eq!(bytes, b"2345");

        let oob_reader = reader.clone().with("range", "bytes=20-30");
        let (status, headers, bytes) = w.send(Method::GET, &mp4_uri, &oob_reader, None).await?;
        assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE, "{mp4_uri} 416");
        assert_security_headers(&headers, &format!("{mp4_uri} 416"));
        assert_eq!(headers["content-range"], "bytes */10", "{mp4_uri} 416");
        assert!(bytes.is_empty(), "{mp4_uri} 416 body");
    }
    Ok(())
}

// ============================================================================
// `POST /incident/subscriber-audience`
// ============================================================================

/// `IncidentAPI.getSubscriberAudience`: only a caller holding one of
/// `IncidentSubscriberAudienceBuilder.PERMISSIONS` sees the audience; an incident is read
/// with the caller's props, so a private one they may not see is not found; and a draft's
/// monitors and status pages all have to be the project's.
async fn subscriber_audience_is_for_callers_who_may_post_about_the_incident() -> TestResult {
    let w = World::new().await?;
    w.put_status_page(status_page(SP_1, PROJ, (3, 2, 1)))
        .await?;
    w.put_status_page(status_page(SP_2, OTHER_PROJ, (9, 9, 9)))
        .await?;
    w.store
        .upsert_monitor(monitor(MON_1, PROJ, &[SP_1]))
        .await?;
    w.store
        .upsert_monitor(monitor(MON_2, OTHER_PROJ, &[SP_2]))
        .await?;
    let mut secret = incident(INC_1);
    secret.privacy = private_to(&[OWNER], &[]);
    secret.monitor_ids = vec![MON_1.to_string()];
    w.store.upsert_incident(secret).await?;
    let uri = "/incident/subscriber-audience";

    let viewer = w.sign_in(LIMITED, &["IncidentViewer"])?;
    let answer = w
        .post(uri, &viewer, json!({ "monitorIds": [MON_1] }))
        .await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, "You do not have permission to see who this incident's status page notifications would reach. You need one of these permissions: Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Incident, Edit Incident, Create Incident Public Note.");

    // A caller with CreateIncidentPublicNote + ReadProjectIncident cannot see a private incident
    // they do not own (404), and cannot read StatusPage (hiddenStatusPageCount counts it).
    let poster = w.sign_in(MEMBER, &["CreateIncidentPublicNote", "ReadProjectIncident"])?;
    let answer = w.post(uri, &poster, json!({ "incidentId": INC_1 })).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Incident not found");
    let answer = w
        .post(uri, &poster, json!({ "monitorIds": [MON_1, MON_2] }))
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "One or more of these monitors were not found in this project.",
    );
    let answer = w
        .post(uri, &poster, json!({ "statusPageIds": [SP_1, SP_2] }))
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "One or more of these status pages were not found in this project.",
    );

    // Without StatusPage read permission, the page is counted in hiddenStatusPageCount, never named.
    let (status, body) = w
        .post(uri, &poster, json!({ "monitorIds": [MON_1] }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hasMonitors"], true);
    assert_eq!(body["isScoped"], false);
    assert_eq!(body["isHiddenFromStatusPages"], false);
    assert_eq!(body["statusPages"], json!([]));
    assert_eq!(body["hiddenStatusPageCount"], 1);

    // ProjectOwner sees the private incident's audience with isHiddenFromStatusPages = true and
    // per-channel subscriberCounts.
    let (status, body) = w
        .post(uri, &w.owner()?, json!({ "incidentId": INC_1 }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hasMonitors"], true);
    assert_eq!(body["isScoped"], false);
    assert_eq!(body["isHiddenFromStatusPages"], true);
    assert_eq!(body["hiddenStatusPageCount"], 0);
    assert_eq!(body["statusPages"][0]["statusPageId"], SP_1);
    assert_eq!(
        body["statusPages"][0]["subscriberCounts"],
        json!({ "email": 3, "sms": 2, "slack": 0, "microsoftTeams": 0, "webhook": 1 })
    );
    Ok(())
}

// ============================================================================
// `POST /incident/public-note-reach`, `POST /incident-episode/public-note-reach`
// ============================================================================

/// What a public note reaches is read from PostgreSQL alone.
fn reach_status(w: &World) -> StatusCode {
    match w.store.pg_pool() {
        Some(_) => StatusCode::OK,
        None => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// `PublicNoteReachRoute`: only a caller who may post or edit the event's public notes asks
/// (`PublicNoteReachBuilder.assertCallerMayAsk`), the event is named by `eventId`
/// (`parseEventId`), and it is read with the caller's props.
async fn public_note_reach_names_the_event_as_event_id_for_note_writers() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    const NO_EVENT: &str = "This request names no event. Send the ID of the incident, episode or maintenance event as eventId.";

    let viewer = w.sign_in(LIMITED, &["IncidentViewer"])?;
    let editor = w.sign_in(
        MEMBER,
        &[
            "ReadProjectIncident",
            "ReadIncidentEpisode",
            "EditIncidentPublicNote",
            "CreateIncidentEpisodePublicNote",
        ],
    )?;
    for (uri, event) in [
        ("/incident/public-note-reach", "incident"),
        ("/incident-episode/public-note-reach", "episode"),
    ] {
        let answer = w.post(uri, &viewer, json!({ "eventId": INC_1 })).await?;
        assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, &format!("You do not have permission to see where this {event}'s public notes are shown. You need a permission that lets you post or edit them."));
        for unnamed in [
            json!({ "incidentId": INC_1 }),
            json!({ "incidentEpisodeId": EP_1 }),
            json!({ "eventId": 7 }),
            json!({ "eventId": "INC-1" }),
        ] {
            let answer = w.post(uri, &editor, unnamed).await?;
            assert_refused(&answer, StatusCode::BAD_REQUEST, NO_EVENT);
        }
    }

    let uri = "/incident/public-note-reach";
    let answer = w.post(uri, &editor, json!({ "eventId": INC_2 })).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Incident not found.");
    let answer = w.post(uri, &editor, json!({ "eventId": EP_1 })).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Incident not found.");
    let (status, body) = w
        .post(
            uri,
            &editor,
            json!({ "eventId": format!(" {} ", INC_1.to_uppercase()) }),
        )
        .await?;
    assert_eq!(status, reach_status(&w));
    if status == StatusCode::OK {
        assert_eq!(body, json!({ "nothingSentReason": "NoMonitors" }));
    }

    let uri = "/incident-episode/public-note-reach";
    let answer = w.post(uri, &editor, json!({ "eventId": INC_1 })).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Episode not found.");
    let (status, body) = w.post(uri, &editor, json!({ "eventId": EP_1 })).await?;
    assert_eq!(status, reach_status(&w));
    if status == StatusCode::OK {
        assert_eq!(body, json!({ "nothingSentReason": "NoMonitors" }));
    }
    Ok(())
}

/// An incident episode can be private, as an incident can (`IncidentEpisodePrivacyFilter`):
/// to everybody but its owners - users, and members of its teams - and those who see every
/// private record, it is not there, through any route that reads it. (Its notes:
/// `public_note_approvals`.)
async fn a_private_episode_is_there_only_for_those_it_is_private_to() -> TestResult {
    let w = World::new().await?;
    w.store
        .upsert_project(ProjectRecord::new(PROJ, "Acme"))
        .await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = episode(EP_1, EpisodeKind::Incident);
    secret.privacy = private_to(&[OWNER], &[TEAM_1]);
    w.store.upsert_episode(secret).await?;
    let perms = &["ProjectMember", "EditIncidentEpisode"];
    let member = w.sign_in(MEMBER, perms)?;
    let teammate = w.sign_in_to(LIMITED, PROJ, allow(perms), &[TEAM_1])?;
    if let Some(pool) = w.store.pg_pool() {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                 "hasAcceptedInvitation", "createdAt", "updatedAt")
               VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, TRUE, now(), now())"#,
        )
        .bind(uuid::Uuid::new_v4())
        .bind(PROJ)
        .bind(TEAM_1)
        .bind(LIMITED)
        .execute(pool)
        .await?;
    }

    let postmortem = format!("/incident-episode/generate-postmortem-from-ai/{EP_1}");
    let reach = "/incident-episode/public-note-reach";
    let add = "/incident-episode-member/add-incidents";
    let answer = w.post(&postmortem, &member, json!({})).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Episode not found");
    let answer = w.post(reach, &member, json!({ "eventId": EP_1 })).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Episode not found.");
    let answer = w
        .post(
            add,
            &member,
            json!({ "incidentEpisodeId": EP_1, "incidentIds": [INC_1] }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "The episode to add the incidents to does not exist in this project, or you do not have access to it.");
    assert!(w
        .store
        .episode_in_the_way(EpisodeKind::Incident, PROJ, INC_1, EP_1)
        .await?
        .is_none());

    // A member of a team it is private to sees it.
    assert_eq!(
        w.post(&postmortem, &teammate, json!({})).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        w.post(reach, &teammate, json!({ "eventId": EP_1 }))
            .await?
            .0,
        reach_status(&w)
    );
    let (status, body) = w
        .post(
            add,
            &teammate,
            json!({ "incidentEpisodeId": EP_1, "incidentIds": [INC_1] }),
        )
        .await?;
    assert_eq!(
        (status, body["added"].clone()),
        (StatusCode::OK, json!([INC_1]))
    );
    Ok(())
}

// ============================================================================
// `POST /incident/active/get-list`, `POST /incident/active/count`
// ============================================================================

/// The active incidents are read as get-list and count read (`IncidentAPI` with
/// `ActiveIncidentsQuery`): credentials first (401), a project's incidents only for a
/// caller who may read them (the database layer's refusal), and across projects only
/// the projects where the caller may read incidents.
async fn active_incidents_are_read_with_the_callers_permissions() -> TestResult {
    let w = World::new().await?;
    let created = incident_states(&w, PROJ).await?;
    let mut open = incident(INC_1);
    open.current_incident_state_id = created.clone();
    w.store.upsert_incident(open).await?;
    let mut elsewhere = incident(INC_2);
    elsewhere.project_id = OTHER_PROJ.to_string();
    elsewhere.current_incident_state_id = incident_states(&w, OTHER_PROJ).await?;
    w.store.upsert_incident(elsewhere).await?;

    for uri in ["/incident/active/get-list", "/incident/active/count"] {
        let answer = w
            .post(uri, &Caller::anonymous().multi_tenant(), json!({}))
            .await?;
        assert_eq!(answer.0, StatusCode::UNAUTHORIZED, "{uri}");
        let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
        let answer = w.post(uri, &alert_viewer, json!({})).await?;
        assert_refused(
            &answer,
            StatusCode::UNPROCESSABLE_ENTITY,
            READ_INCIDENTS_REFUSAL,
        );
    }

    w.sign_in_to(
        MEMBER,
        OTHER_PROJ,
        allow(&["ProjectUser", "AlertViewer"]),
        &[],
    )?;
    let across = w
        .sign_in_to(MEMBER, PROJ, allow(&["ProjectUser", "IncidentViewer"]), &[])?
        .multi_tenant();
    let (status, body) = w
        .post("/incident/active/get-list", &across, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["count"], 1);
    assert_eq!(body["data"][0]["_id"], INC_1);
    let (status, body) = w.post("/incident/active/count", &across, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["count"], 1);
    Ok(())
}

// ============================================================================
// `POST /incident-episode-member/add-incidents`, `POST /alert-episode-member/add-alerts`
// ============================================================================

/// `EpisodeMembersAdd.parseEpisodeId` and `parseIds` read the body before the project is
/// asked for ("A project is required to add incidents to an episode.").
async fn episode_member_adds_read_the_body_as_node_does() -> TestResult {
    let w = World::new().await?;
    let owner = w.owner()?;
    for (uri, episode_key, ids_key, singular, plural) in [
        (
            "/incident-episode-member/add-incidents",
            "incidentEpisodeId",
            "incidentIds",
            "incident",
            "incidents",
        ),
        (
            "/alert-episode-member/add-alerts",
            "alertEpisodeId",
            "alertIds",
            "alert",
            "alerts",
        ),
    ] {
        let not_an_episode = format!("{episode_key} must be the ID of the episode to add to.");
        for body in [
            json!({ ids_key: [INC_1] }),
            json!({ episode_key: "IE-1", ids_key: [INC_1] }),
        ] {
            assert_refused(
                &w.post(uri, &owner, body).await?,
                StatusCode::BAD_REQUEST,
                &not_an_episode,
            );
        }
        let not_a_list = format!("{ids_key} must be an array of {singular} IDs.");
        for body in [
            json!({ episode_key: EP_1 }),
            json!({ episode_key: EP_1, ids_key: INC_1 }),
        ] {
            assert_refused(
                &w.post(uri, &owner, body).await?,
                StatusCode::BAD_REQUEST,
                &not_a_list,
            );
        }
        let not_ids = format!("{ids_key} must only contain {singular} IDs.");
        for ids in [
            json!([{ "value": INC_1 }]),
            json!([INC_1, ""]),
            json!(["INC-1"]),
        ] {
            let answer = w
                .post(uri, &owner, json!({ episode_key: EP_1, ids_key: ids }))
                .await?;
            assert_refused(&answer, StatusCode::BAD_REQUEST, &not_ids);
        }
        let answer = w
            .post(uri, &owner, json!({ episode_key: EP_1, ids_key: [] }))
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            &format!("Please select at least one {singular} to add to the episode."),
        );
        let too_many: Vec<String> = (0..101)
            .map(|n| format!("00000000-0000-4000-8000-{n:012}"))
            .collect();
        let answer = w
            .post(uri, &owner, json!({ episode_key: EP_1, ids_key: too_many }))
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            &format!(
                "You can add at most 100 {plural} to an episode at a time. 101 were selected."
            ),
        );
        let answer = w
            .post(
                uri,
                &owner.clone().without(HEADER_PROJECT_ID),
                json!({ episode_key: EP_1, ids_key: [INC_1, INC_1] }),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            &format!("A project is required to add {plural} to an episode."),
        );
    }
    Ok(())
}

/// Adding members checks the caller may create them (`checkCallerMayAddMembers`, a
/// read-only credential included), refuses an episode the caller cannot reach, and
/// answers each record as `added`, `alreadyInEpisode` or `notAdded` with Node's reason.
async fn episode_member_adds_need_create_permission_and_say_why_a_record_is_not_added() -> TestResult
{
    let w = World::new().await?;
    let mut project = ProjectRecord::new(PROJ, "Acme");
    project.limit_incidents_to_one_episode = true;
    project.limit_alerts_to_one_episode = true;
    w.store.upsert_project(project).await?;
    const INC_3: &str = "d3333333-3333-4333-8333-333333333333";
    const INC_4: &str = "d4444444-4444-4444-8444-444444444444";
    const ALERT_2: &str = "e2222222-2222-4222-8222-222222222222";
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store.upsert_incident(incident(INC_3)).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    w.store.upsert_alert(alert(ALERT_2)).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    w.store
        .upsert_episode(episode(EP_2, EpisodeKind::Incident))
        .await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Alert))
        .await?;
    w.store
        .upsert_episode(episode(EP_2, EpisodeKind::Alert))
        .await?;
    for (kind, record_id) in [
        (EpisodeKind::Incident, INC_3),
        (EpisodeKind::Alert, ALERT_2),
    ] {
        w.store
            .add_episode_member(EpisodeMemberRecord {
                id: uuid::Uuid::new_v4().to_string(),
                project_id: PROJ.to_string(),
                kind,
                episode_id: EP_2.to_string(),
                record_id: record_id.to_string(),
                added_at: t0(),
            })
            .await?;
    }

    let uri = "/incident-episode-member/add-incidents";
    let body = json!({ "incidentEpisodeId": EP_1, "incidentIds": [INC_1, INC_2, INC_3, INC_4] });
    let viewer = w.sign_in(LIMITED, &["IncidentViewer"])?;
    assert_refused(&w.post(uri, &viewer, body.clone()).await?, StatusCode::UNPROCESSABLE_ENTITY, &refusal("create", "incident episode members", "Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Incident Episode Member"));
    let read_only = w.api_key(KEY_1, &["ProjectOwner"], true)?;
    assert_eq!(
        w.post(uri, &read_only, body.clone()).await?.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let adder = w.sign_in(
        MEMBER,
        &[
            "CreateIncidentEpisodeMember",
            "ReadIncidentEpisode",
            "ReadProjectIncident",
        ],
    )?;
    let answer = w
        .post(
            uri,
            &adder,
            json!({ "incidentEpisodeId": INC_1, "incidentIds": [INC_1] }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "The episode to add the incidents to does not exist in this project, or you do not have access to it.");

    let (status, result) = w.post(uri, &adder, body.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    let not_found =
        "This incident does not exist in this project, or you do not have access to it.";
    assert_eq!(
        result,
        json!({
            "added": [INC_1],
            "alreadyInEpisode": [],
            "notAdded": [
                { "id": INC_2, "reason": not_found },
                { "id": INC_3, "reason": "Already in another episode. An incident can be in only one episode in this project." },
                { "id": INC_4, "reason": not_found },
            ],
        })
    );
    let (_, again) = w
        .post(
            uri,
            &adder,
            json!({ "incidentEpisodeId": EP_1, "incidentIds": [INC_1] }),
        )
        .await?;
    assert_eq!(again["alreadyInEpisode"], json!([INC_1]));

    let uri = "/alert-episode-member/add-alerts";
    let viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    let body = json!({ "alertEpisodeId": EP_1, "alertIds": [ALERT_1, ALERT_2, INC_1] });
    assert_refused(&w.post(uri, &viewer, body.clone()).await?, StatusCode::UNPROCESSABLE_ENTITY, &refusal("create", "alert episode members", "Project Owner, Project Admin, Project Member, Alert Admin, Alert Member, Create Alert Episode Member"));
    let answer = w
        .post(
            uri,
            &adder,
            json!({ "alertEpisodeId": EP_1, "alertIds": [ALERT_1] }),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY);
    let adder = w.sign_in(
        MEMBER,
        &["CreateAlertEpisodeMember", "ReadAlertEpisode", "ReadAlert"],
    )?;
    let answer = w
        .post(
            uri,
            &adder,
            json!({ "alertEpisodeId": INC_1, "alertIds": [ALERT_1] }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "The episode to add the alerts to does not exist in this project, or you do not have access to it.");
    let (status, result) = w.post(uri, &adder, body).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        result,
        json!({
            "added": [ALERT_1],
            "alreadyInEpisode": [],
            "notAdded": [
                { "id": ALERT_2, "reason": "Already in another episode. An alert can be in only one episode in this project." },
                { "id": INC_1, "reason": "This alert does not exist in this project, or you do not have access to it." },
            ],
        })
    );
    Ok(())
}

ou_domain_incidents::twin_tests!(
    ai_drafts_refuse_a_project_without_ai_with_bad_data,
    with_no_llm_provider_ai_drafts_are_refused_as_node_refuses_them,
    with_no_providers_a_call_keeps_its_transcript_and_its_summary_failed,
    generated_incident_notes_read_the_note_type_as_javascript_does,
    attachments_are_read_with_the_callers_permissions,
    attachments_mask_everything_missing_as_not_found,
    attachments_send_sandbox_headers_file_names_and_byte_ranges,
    subscriber_audience_is_for_callers_who_may_post_about_the_incident,
    public_note_reach_names_the_event_as_event_id_for_note_writers,
    a_private_episode_is_there_only_for_those_it_is_private_to,
    active_incidents_are_read_with_the_callers_permissions,
    episode_member_adds_read_the_body_as_node_does,
    episode_member_adds_need_create_permission_and_say_why_a_record_is_not_added,
);
