use super::*;

impl RealtimeServer {
    /// Whether the person of `socket_id`'s session may read the incident's postmortem now.
    pub(super) async fn may_read_postmortem(
        &self,
        socket_id: &str,
        tenant_id: &str,
        incident_id: &str,
    ) -> bool {
        let Some(session) = self.sessions.get_active_session(socket_id) else {
            return false;
        };
        let Ok(Some(reader)) = self
            .readers
            .get_reader(self.provider.as_ref(), &session.identity(), tenant_id)
            .await
        else {
            return false;
        };
        self.provider
            .check_postmortem_access(&reader, incident_id)
            .await
            .is_ok_and(|access| access != PostmortemAccess::Denied)
    }

    /// Applies an `AccessChange` locally immediately AND broadcasts it (chunked `<= 500`
    /// for `SessionsEnded`) over `oneuptime:realtime:access-changes` to sibling replicas.
    pub async fn announce_access_change(&self, change: AccessChange) {
        for part in change.split_for_publish() {
            self.apply_access_change(part.clone()).await;
            let _ = self.bus.publish_access_change(part).await;
        }
    }

    /// Applies a single `AccessChange` on this replica.
    pub async fn apply_access_change(&self, change: AccessChange) {
        match change {
            AccessChange::PermissionsChanged {
                user_id,
                project_id,
            } => {
                if let Some(uid) = user_id {
                    self.readers.forget_user(&uid, project_id.as_deref());
                } else if let Some(pid) = project_id {
                    self.readers.forget_project(&pid);
                }
            }
            AccessChange::AccountChanged { user_id } => {
                self.readers.forget_user(&user_id, None);
            }
            AccessChange::SessionsEnded {
                user_id,
                session_ids,
            } => {
                let ids = session_ids.unwrap_or_default();
                let evicted = self.sessions.end_where(user_id.as_deref(), &ids);
                for sid in evicted {
                    self.evict_socket_session(&sid, true);
                }
                if let Some(uid) = user_id {
                    self.readers.forget_user(&uid, None);
                }
            }
            AccessChange::SignInRulesChanged { project_id } => {
                self.recheck_project_access(project_id.as_deref()).await;
            }
            AccessChange::ProjectBlockChanged { project_id } => {
                self.readers.forget_project(&project_id);
                self.recheck_project_access(Some(&project_id)).await;
            }
            AccessChange::SessionLengthsChanged => {
                self.provider.forget_session_lengths();
                if let Ok(lengths) = self.provider.session_lengths().await {
                    let evicted = self.sessions.apply_session_lengths(lengths);
                    for sid in evicted {
                        self.evict_socket_session(&sid, true);
                    }
                }
            }
            AccessChange::ProjectUsageChanged { project_id } => {
                self.deliver_project_usage_locally(&project_id).await;
            }
            AccessChange::MasterApiKeyChanged => {
                self.master_api_key_invalidations
                    .fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    pub(super) async fn recheck_project_access(&self, project_id: Option<&str>) {
        let socket_ids = self.rooms.sockets_in_project(project_id);
        for sid in socket_ids {
            let Some(sock) = self.get_socket(&sid) else {
                continue;
            };
            let projects_to_check: Vec<String> = match project_id {
                Some(pid) => vec![pid.trim().to_ascii_lowercase()],
                None => self.rooms.projects_of_socket(&sid),
            };
            for pid in projects_to_check {
                match self
                    .provider
                    .authenticate_join(&sock.creds, &pid, None)
                    .await
                {
                    Ok(HandshakeAuthResult::Allowed { .. }) => {}
                    // The page is told which project's rooms it is no longer in, whatever it
                    // still held of them (#12589): it asks for a room only once.
                    Ok(HandshakeAuthResult::SsoRequired) => {
                        self.rooms.leave_project_rooms(&sid, &pid);
                        self.forget_postmortem_known_for_project(&sid, &pid);
                        sock.emit_event(
                            server_events::PROJECT_ROOMS_LEFT,
                            json!(ProjectTenantPayload {
                                tenant_id: pid.clone()
                            }),
                        );
                        sock.emit_event(
                            server_events::SSO_AUTHORIZATION_REQUIRED,
                            json!(ProjectTenantPayload { tenant_id: pid }),
                        );
                    }
                    Ok(HandshakeAuthResult::AuthenticationRequired) => {
                        let newly_ended = self.sessions.end_socket(&sid);
                        self.evict_socket_session(&sid, newly_ended);
                    }
                    Ok(HandshakeAuthResult::NotAuthorized) => {
                        self.rooms.leave_project_rooms(&sid, &pid);
                        self.forget_postmortem_known_for_project(&sid, &pid);
                        sock.emit_event(
                            server_events::PROJECT_ROOMS_LEFT,
                            json!(ProjectTenantPayload { tenant_id: pid }),
                        );
                    }
                    Err(_) => {}
                }
                // Ended while it was asked: it holds no rooms to ask about any more.
                if self.sessions.has_ended(&sid) {
                    break;
                }
            }
        }
    }

    pub(super) async fn handle_remote_cluster_message(self: &Arc<Self>, msg: ClusterMessage) {
        match msg {
            ClusterMessage::ModelEvents {
                tenant_id,
                model_name,
                event_type,
                model_ids,
                owner_ids,
                readers_before,
                ..
            } => {
                self.deliver_model_events_locally(
                    &tenant_id,
                    &model_name,
                    event_type,
                    (&model_ids, &owner_ids, readers_before.as_deref()),
                )
                .await;
            }
            ClusterMessage::ReadersBefore {
                origin,
                request_id,
                tenant_id,
                model_name,
                event_type,
                model_ids,
            } => {
                // Worked out on a task of its own: the write waits for it, the other messages
                // do not.
                let server = self.clone();
                tokio::spawn(async move {
                    server
                        .answer_readers_before(
                            &origin,
                            request_id,
                            (&tenant_id, &model_name, event_type),
                            &model_ids,
                        )
                        .await;
                });
            }
            ClusterMessage::ProjectUsage { tenant_id, .. } => {
                self.deliver_project_usage_locally(&tenant_id).await;
            }
            ClusterMessage::PostmortemEvent {
                tenant_id,
                incident_id,
                event,
                exclude_socket_id,
                ..
            } => {
                self.deliver_postmortem_event_locally(
                    &tenant_id,
                    &incident_id,
                    &event,
                    exclude_socket_id.as_deref(),
                )
                .await;
            }
            ClusterMessage::EngineRequest {
                origin,
                to,
                request_id,
                sid,
                body,
            } if to == self.bus.node_tag() => {
                // Answered as the request would be here; a poll waits as long as it would.
                let server = self.clone();
                tokio::spawn(async move {
                    let answer = match server.get_socket(&sid) {
                        Some(sock) => server.answer_locally(&sock, body).await,
                        None => unknown_session(),
                    };
                    let reply = ClusterMessage::EngineReply {
                        origin: server.bus.node_id().to_string(),
                        to: tag_of(&origin),
                        request_id,
                        answer,
                    };
                    let _ = server.bus.publish_cluster(&reply).await;
                });
            }
            ClusterMessage::EngineReply {
                to,
                request_id,
                answer,
                ..
            } if to == self.bus.node_tag() => {
                // A request given up meanwhile is answered no more.
                let waiting = self.relays.lock().remove(&request_id);
                if let Some(waiting) = waiting {
                    let _ = waiting.send(answer);
                }
            }
            // For another replica.
            ClusterMessage::EngineRequest { .. } | ClusterMessage::EngineReply { .. } => {}
        }
    }

    pub(super) fn forget_postmortem_known_for_socket(&self, socket_id: &str) {
        self.postmortem_known
            .lock()
            .retain(|(sid, _), _| sid != socket_id);
    }

    pub(super) fn forget_postmortem_known_for_project(&self, socket_id: &str, project_id: &str) {
        let project_lower = project_id.trim().to_ascii_lowercase();
        self.postmortem_known.lock().retain(|(sid, room), _| {
            sid != socket_id || room_tenant_id(room).as_deref() != Some(project_lower.as_str())
        });
    }

    /// Takes a socket whose session ended out of every room it joined (`RealtimeSessions.end`),
    /// telling it why if its session has `newly_ended`: one that had ended already was told then.
    pub(super) fn evict_socket_session(&self, socket_id: &str, newly_ended: bool) {
        self.rooms.leave_all(socket_id);
        self.forget_postmortem_known_for_socket(socket_id);
        if let (true, Some(sock)) = (newly_ended, self.get_socket(socket_id)) {
            sock.emit_event(server_events::AUTHENTICATION_REQUIRED, json!({}));
        }
    }

    pub(super) fn get_socket(&self, socket_id: &str) -> Option<Arc<ConnectedSocket>> {
        self.sockets.lock().get(socket_id).cloned()
    }

    /// A new session's socket, kept and pinged. Its id ends with this replica's tag, so any
    /// replica a request for it reaches knows which one holds it.
    pub(super) fn open_socket(
        self: &Arc<Self>,
        creds: HandshakeCredentials,
        sink: SocketSink,
    ) -> Arc<ConnectedSocket> {
        let socket_id = format!("{}{}", Uuid::new_v4().simple(), self.bus.node_tag());
        let sock = Arc::new(ConnectedSocket::new(socket_id, creds, sink));
        self.sockets
            .lock()
            .insert(sock.socket_id.clone(), sock.clone());
        self.start_heartbeat(sock.clone());
        sock
    }

    /// Pings the socket's page every ping interval, closing the socket when a ping goes
    /// unanswered for the ping timeout (engine.io's "ping timeout"): the page is gone.
    pub(super) fn start_heartbeat(self: &Arc<Self>, sock: Arc<ConnectedSocket>) {
        let server = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(server.timings.ping_interval).await;
                if sock.is_closed() {
                    return;
                }
                sock.send_engine(EnginePacket::Ping(None));
                let pong = tokio::time::timeout(server.timings.ping_timeout, sock.pong.notified());
                if pong.await.is_err() {
                    server.disconnect_socket(&sock.socket_id);
                    return;
                }
            }
        });
    }

    /// The OPEN packet of a session.
    pub(super) fn open_packet(&self, sid: &str, upgrades: Vec<String>) -> EnginePacket {
        let millis = |duration: Duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        EnginePacket::Open(EngineOpenPayload {
            sid: sid.to_string(),
            upgrades,
            ping_interval: millis(self.timings.ping_interval),
            ping_timeout: millis(self.timings.ping_timeout),
            max_payload: DEFAULT_MAX_PAYLOAD_BYTES,
        })
    }

    pub(super) fn disconnect_socket(&self, socket_id: &str) {
        let removed = self.sockets.lock().remove(socket_id);
        if let Some(sock) = removed {
            sock.close();
        }
        self.rooms.leave_all(socket_id);
        self.forget_postmortem_known_for_socket(socket_id);
        self.sessions.forget_socket(socket_id);
    }

    // ========================================================================
    // Inbound Engine.IO / Socket.IO Packet Dispatch
    // ========================================================================

    /// Takes one packet a client sent (one `read_client_packet` let through); `false` once
    /// the socket is closed.
    pub(super) async fn handle_engine_packet(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        packet: EnginePacket,
    ) -> bool {
        match packet {
            EnginePacket::Message(raw_sio) => match SocketPacket::decode(&raw_sio) {
                Ok(sio) => self.handle_socket_packet(sock, sio).await,
                // socket.io's Client.onerror: a packet it cannot read closes the connection.
                Err(_) => self.close_socket(sock),
            },
            // The answer to the last ping.
            EnginePacket::Pong(_) => {
                sock.pong.notify_one();
                true
            }
            // A noop, an upgrade or an OPEN: nothing to do.
            _ => true,
        }
    }

    pub(super) async fn handle_socket_packet(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        packet: SocketPacket,
    ) -> bool {
        // "/" is the only namespace there is.
        let in_namespace = |namespace: &str| namespace == "/" && *sock.connected_namespace.lock();
        match packet {
            SocketPacket::Connect { namespace, .. } if !in_namespace(&namespace) => {
                if namespace != "/" {
                    sock.send_socket_packet(&SocketPacket::ConnectError {
                        namespace,
                        data: json!({ "message": "Invalid namespace" }),
                    });
                    return true;
                }
                *sock.connected_namespace.lock() = true;
                // socket.io's `connection`: counted by the transport it is on now.
                if sock.is_polling() {
                    sock.connected_on_polling.store(true, Ordering::SeqCst);
                    self.count_connection(RealtimeTransport::Polling);
                } else {
                    self.count_connection(RealtimeTransport::WebSocket);
                }
                sock.send_socket_packet(&SocketPacket::Connect {
                    namespace: "/".to_string(),
                    data: Some(json!({ "sid": sock.socket_id })),
                });
                true
            }
            SocketPacket::Event {
                namespace,
                ack_id,
                event,
                args,
            } if in_namespace(&namespace) => {
                let first_arg = args.into_iter().next().unwrap_or(Value::Null);
                self.handle_client_event(sock, &event, first_arg, ack_id)
                    .await;
                true
            }
            // An answer to nothing this server asked: ignored, as socket.io ignores a bad ack.
            SocketPacket::Ack { namespace, .. } if in_namespace(&namespace) => true,
            // Leaving "/" leaves nothing to hear on the connection, which the page's client
            // closes then: it is closed here at once.
            SocketPacket::Disconnect { namespace } if in_namespace(&namespace) => {
                self.close_socket(sock)
            }
            // socket.io's Client.ondecoded: a packet for a namespace the socket is not in, a
            // second CONNECT, or a CONNECT_ERROR, is an invalid state that closes it.
            _ => self.close_socket(sock),
        }
    }

    /// Closes `sock`, returning `false` for what that leaves open. socket.io closes a
    /// long-polling socket once its next poll has heard so, where here it is closed at once
    /// and its next poll hears its session is unknown: its page reconnects either way.
    pub(super) fn close_socket(&self, sock: &ConnectedSocket) -> bool {
        self.disconnect_socket(&sock.socket_id);
        false
    }

    pub(super) async fn handle_client_event(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        event: &str,
        payload: Value,
        ack_id: Option<u64>,
    ) {
        match event {
            client_events::LISTEN_TO_MODEL_EVENT => {
                let Ok(req) = serde_json::from_value::<ListenToModelEventPayload>(payload.clone())
                else {
                    answer_join(sock, ack_id, JoinOutcome::InvalidRequest);
                    return;
                };
                let Some(room) = req.target_room_id() else {
                    answer_join(sock, ack_id, JoinOutcome::InvalidRequest);
                    return;
                };

                let outcome = self
                    .join_access
                    .authorize_join(
                        &sock.socket_id,
                        &sock.creds,
                        &req.tenant_id,
                        Some(&req.model_name),
                    )
                    .await;

                match outcome {
                    JoinOutcome::Joined => {
                        self.rooms.join(&sock.socket_id, &room);
                    }
                    JoinOutcome::AuthenticationRequired => {
                        sock.emit_event(server_events::AUTHENTICATION_REQUIRED, payload);
                    }
                    JoinOutcome::SsoRequired => {
                        sock.emit_event(server_events::SSO_AUTHORIZATION_REQUIRED, payload);
                    }
                    JoinOutcome::NotAuthorized
                    | JoinOutcome::InvalidRequest
                    | JoinOutcome::Failed => {}
                }

                answer_join(sock, ack_id, outcome);
            }

            client_events::STOP_LISTEN_TO_MODEL_EVENT => {
                if let Ok(req) = serde_json::from_value::<ListenToModelEventPayload>(payload) {
                    if let Some(room) = req.target_room_id() {
                        self.rooms.leave(&sock.socket_id, &room);
                    }
                }
            }

            client_events::LISTEN_TO_PROJECT_USAGE => {
                let Ok(req) =
                    serde_json::from_value::<ListenToProjectUsagePayload>(payload.clone())
                else {
                    answer_join(sock, ack_id, JoinOutcome::InvalidRequest);
                    return;
                };
                let Some(room) = req.target_room_id() else {
                    answer_join(sock, ack_id, JoinOutcome::InvalidRequest);
                    return;
                };

                let outcome = self
                    .join_access
                    .authorize_join(&sock.socket_id, &sock.creds, &req.tenant_id, None)
                    .await;

                match outcome {
                    JoinOutcome::Joined => {
                        self.rooms.join(&sock.socket_id, &room);
                    }
                    JoinOutcome::AuthenticationRequired => {
                        sock.emit_event(server_events::AUTHENTICATION_REQUIRED, payload);
                    }
                    JoinOutcome::SsoRequired => {
                        sock.emit_event(server_events::SSO_AUTHORIZATION_REQUIRED, payload);
                    }
                    JoinOutcome::NotAuthorized
                    | JoinOutcome::InvalidRequest
                    | JoinOutcome::Failed => {}
                }

                answer_join(sock, ack_id, outcome);
            }

            client_events::STOP_LISTEN_TO_PROJECT_USAGE => {
                if let Ok(req) = serde_json::from_value::<ListenToProjectUsagePayload>(payload) {
                    if let Some(room) = req.target_room_id() {
                        self.rooms.leave(&sock.socket_id, &room);
                    }
                }
            }

            client_events::JOIN_POSTMORTEM_DOCUMENT => {
                let answer = self.handle_join_postmortem(sock, payload).await;
                sock.send_ack(ack_id, json!(answer));
            }

            client_events::POSTMORTEM_DOCUMENT_UPDATE => {
                let answer = self.handle_postmortem_update(sock, payload).await;
                sock.send_ack(ack_id, json!(answer));
            }

            client_events::POSTMORTEM_DOCUMENT_AWARENESS => {
                self.handle_postmortem_awareness(sock, payload).await;
            }

            client_events::LEAVE_POSTMORTEM_DOCUMENT => {
                if let Ok(req) = serde_json::from_value::<PostmortemDocumentLeaveRequest>(payload) {
                    if let Some(room) = req.target_room_id() {
                        self.rooms.leave(&sock.socket_id, &room);
                        self.postmortem_known
                            .lock()
                            .remove(&(sock.socket_id.clone(), room));
                    }
                }
            }

            _ => {}
        }
    }

    pub(super) async fn handle_join_postmortem(
        &self,
        sock: &Arc<ConnectedSocket>,
        payload: Value,
    ) -> PostmortemDocumentJoinAnswer {
        let Ok(req) = serde_json::from_value::<PostmortemDocumentJoinRequest>(payload) else {
            return join_refused(PostmortemDocumentRefusal::InvalidRequest);
        };
        let (tenant_id, incident_id, state_vec) = match req.validate() {
            Ok(v) => v,
            Err(refusal) => return join_refused(refusal),
        };

        let session = match self
            .join_access
            .join(&sock.socket_id, &sock.creds, &tenant_id, None)
            .await
        {
            Ok(session) => session,
            Err(refusal) => return join_refused(postmortem_refusal(refusal)),
        };
        let Ok(Some(reader)) = self
            .readers
            .get_reader(self.provider.as_ref(), &session.identity(), &tenant_id)
            .await
        else {
            return join_refused(PostmortemDocumentRefusal::NotAuthorized);
        };
        let Ok(access) = self
            .provider
            .check_postmortem_access(&reader, &incident_id)
            .await
        else {
            return join_refused(PostmortemDocumentRefusal::Failed);
        };
        if access == PostmortemAccess::Denied {
            return join_refused(PostmortemDocumentRefusal::NotAuthorized);
        }

        match self
            .postmortem_store
            .open_document_for_page(&tenant_id, &incident_id, &state_vec)
            .await
        {
            // Ended while the document was read: never kept, and not handed the document.
            Ok(_) if self.sessions.has_ended(&sock.socket_id) => {
                join_refused(PostmortemDocumentRefusal::AuthenticationRequired)
            }
            Ok(opening) => {
                let room = postmortem_document_room_id(&tenant_id, &incident_id);
                self.rooms.join(&sock.socket_id, &room);
                if let Some(known) = opening.known {
                    self.postmortem_known
                        .lock()
                        .insert((sock.socket_id.clone(), room), known);
                } else {
                    self.postmortem_known
                        .lock()
                        .remove(&(sock.socket_id.clone(), room));
                }
                // Broadcast any external note merged during open to the other pages in the room.
                if let Some(merged_update) = opening.merged_update {
                    self.broadcast_postmortem_update(
                        &tenant_id,
                        &incident_id,
                        merged_update,
                        Some(&sock.socket_id),
                    )
                    .await;
                }
                PostmortemDocumentJoinAnswer::Joined {
                    is_joined: true,
                    can_edit: access == PostmortemAccess::ReadWrite,
                    update: opening.update,
                    state_vector: opening.state_vector,
                }
            }
            Err(refusal) => join_refused(refusal),
        }
    }

    pub(super) async fn handle_postmortem_update(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        payload: Value,
    ) -> PostmortemDocumentUpdateAnswer {
        let Ok(req) = serde_json::from_value::<PostmortemDocumentUpdateRequest>(payload) else {
            return update_refused(PostmortemDocumentRefusal::InvalidRequest);
        };
        let (tenant_id, incident_id, update) = match req.validate() {
            Ok(v) => v,
            Err(refusal) => return update_refused(refusal),
        };

        let room = postmortem_document_room_id(&tenant_id, &incident_id);
        if !self.rooms.is_in_room(&sock.socket_id, &room) {
            return update_refused(PostmortemDocumentRefusal::NotJoined);
        }

        let Some(session) = self.sessions.get_active_session(&sock.socket_id) else {
            return update_refused(PostmortemDocumentRefusal::AuthenticationRequired);
        };
        let Ok(Some(reader)) = self
            .readers
            .get_reader(self.provider.as_ref(), &session.identity(), &tenant_id)
            .await
        else {
            return update_refused(PostmortemDocumentRefusal::NotAuthorized);
        };
        match self
            .provider
            .check_postmortem_access(&reader, &incident_id)
            .await
        {
            Ok(PostmortemAccess::ReadWrite) => {}
            Ok(PostmortemAccess::ReadOnly) => {
                return update_refused(PostmortemDocumentRefusal::ReadOnly);
            }
            Ok(PostmortemAccess::Denied) => {
                return update_refused(PostmortemDocumentRefusal::NotAuthorized);
            }
            Err(_) => return update_refused(PostmortemDocumentRefusal::Failed),
        }

        let known_key = (sock.socket_id.clone(), room);
        let known = self.postmortem_known.lock().get(&known_key).cloned();
        let kept = self
            .postmortem_store
            .apply_update_with_known(
                &tenant_id,
                &incident_id,
                &update,
                Some(&session.user_id),
                known.as_ref(),
            )
            .await;
        match kept {
            Ok(changed) => {
                // The page's first edit since joining is done: subsequent edits are its own.
                self.postmortem_known.lock().remove(&known_key);
                if !changed {
                    // Nothing new: nothing to hand the others, nothing to write back.
                    return PostmortemDocumentUpdateAnswer::Saved { is_saved: true };
                }
            }
            Err(refusal) => return update_refused(refusal),
        }

        self.broadcast_postmortem_update(
            &tenant_id,
            &incident_id,
            req.update,
            Some(&sock.socket_id),
        )
        .await;
        self.schedule_postmortem_write_back(&incident_id);

        PostmortemDocumentUpdateAnswer::Saved { is_saved: true }
    }

    pub(super) async fn handle_postmortem_awareness(
        &self,
        sock: &Arc<ConnectedSocket>,
        payload: Value,
    ) {
        let Ok(req) = serde_json::from_value::<PostmortemDocumentAwarenessRequest>(payload) else {
            return;
        };
        let Ok((tenant_id, incident_id, _)) = req.validate() else {
            return;
        };
        let room = postmortem_document_room_id(&tenant_id, &incident_id);
        if !self.rooms.is_in_room(&sock.socket_id, &room) {
            return;
        }
        let evt = PostmortemDocumentEvent {
            kind: PostmortemDocumentEventKind::Awareness,
            update: req.update,
        };
        self.deliver_postmortem_event_locally(
            &tenant_id,
            &incident_id,
            &evt,
            Some(&sock.socket_id),
        )
        .await;
        let _ = self
            .bus
            .publish_cluster(&ClusterMessage::PostmortemEvent {
                origin: self.bus.node_id().to_string(),
                tenant_id,
                incident_id,
                event: evt,
                exclude_socket_id: Some(sock.socket_id.clone()),
            })
            .await;
    }
}

pub(super) fn join_refused(refusal: PostmortemDocumentRefusal) -> PostmortemDocumentJoinAnswer {
    PostmortemDocumentJoinAnswer::Refused {
        is_joined: false,
        refusal,
    }
}

pub(super) fn update_refused(refusal: PostmortemDocumentRefusal) -> PostmortemDocumentUpdateAnswer {
    PostmortemDocumentUpdateAnswer::Refused {
        is_saved: false,
        refusal,
    }
}

pub(super) fn postmortem_refusal(refusal: JoinRefusal) -> PostmortemDocumentRefusal {
    match refusal {
        JoinRefusal::AuthenticationRequired => PostmortemDocumentRefusal::AuthenticationRequired,
        JoinRefusal::SsoRequired => PostmortemDocumentRefusal::SsoRequired,
        JoinRefusal::NotAuthorized => PostmortemDocumentRefusal::NotAuthorized,
        JoinRefusal::Failed => PostmortemDocumentRefusal::Failed,
    }
}

// ============================================================================
// Axum Engine.IO v4 Transport Handlers (WebSocket + HTTP Long-Polling)
// ============================================================================

#[derive(Debug, Deserialize)]
pub(super) struct EngineQuery {
    #[serde(rename = "EIO")]
    pub(super) eio: Option<u8>,
    pub(super) transport: Option<String>,
    pub(super) sid: Option<String>,
}

pub(super) async fn handle_get(
    State(server): State<Arc<RealtimeServer>>,
    Query(query): Query<EngineQuery>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if query.eio != Some(ENGINE_IO_VERSION) {
        server.count_refusal(RealtimeConnectionErrorKind::Other);
        return (StatusCode::BAD_REQUEST, "Unsupported protocol version").into_response();
    }

    match query.transport.as_deref() {
        Some("websocket") => {
            // A WebSocket request without its Upgrade header - a proxy in front dropped it - is
            // answered as engine.io answers it (`Server.errors.BAD_REQUEST`): the address check
            // reads that as the proxy's doing, not OneUptime's (#15383).
            let Ok(upgrade) = ws else {
                // engine.io's TRANSPORT_HANDSHAKE_ERROR: a proxy dropped the Upgrade header.
                server.count_refusal(RealtimeConnectionErrorKind::UpgradeNotForwarded);
                return engine_io_bad_request().into_response();
            };
            // A long-polling session moves to a WebSocket only on the replica holding it, and
            // only once, one probe at a time: one held elsewhere is not relayed, and its page
            // goes on polling.
            let upgrading = match query.sid {
                Some(sid) => match server.get_socket(&sid) {
                    Some(sock) if sock.claim_upgrade() => Some(sock),
                    // Already upgrading or upgraded: engine.io closes the probe, unsaid.
                    Some(_) => return unknown_session().into_response(),
                    None => {
                        server.count_refusal(RealtimeConnectionErrorKind::UnknownSession);
                        return unknown_session().into_response();
                    }
                },
                None => None,
            };
            let creds = HandshakeCredentials::from_headers(&headers);
            upgrade
                .on_upgrade(move |socket| run_websocket_session(server, socket, creds, upgrading))
        }
        Some("polling") => match query.sid {
            Some(sid) => server.answer_counted(&sid, None).await.into_response(),
            None => {
                let creds = HandshakeCredentials::from_headers(&headers);
                let sock = server.open_socket(creds, SocketSink::Polling(VecDeque::new()));
                let open = server.open_packet(&sock.socket_id, vec!["websocket".to_string()]);
                polling_answer(&[open]).into_response()
            }
        },
        _ => {
            server.count_refusal(RealtimeConnectionErrorKind::UnknownTransport);
            (StatusCode::BAD_REQUEST, "Transport unknown").into_response()
        }
    }
}

/// engine.io's answer to a request it cannot take: 400, `{"code": 3, "message": "Bad request"}`.
pub(super) fn engine_io_bad_request() -> impl IntoResponse {
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "application/json")],
        json!({ "code": 3, "message": "Bad request" }).to_string(),
    )
}

pub(super) async fn handle_post(
    State(server): State<Arc<RealtimeServer>>,
    Query(query): Query<EngineQuery>,
    body: Body,
) -> Response {
    if query.eio != Some(ENGINE_IO_VERSION) || query.transport.as_deref() != Some("polling") {
        // As engine.io tells them apart: a transport it does not offer, one that is not the
        // session's, or a handshake that is not a GET or speaks another version.
        server.count_refusal(match (query.transport.as_deref(), &query.sid) {
            (Some("polling"), _) => RealtimeConnectionErrorKind::Other,
            (Some("websocket"), Some(_)) => RealtimeConnectionErrorKind::BadRequest,
            (Some("websocket"), None) => RealtimeConnectionErrorKind::Other,
            _ => RealtimeConnectionErrorKind::UnknownTransport,
        });
        return (StatusCode::BAD_REQUEST, "Unsupported protocol or transport").into_response();
    }
    let Some(sid) = query.sid else {
        // engine.io's BAD_HANDSHAKE_METHOD: a handshake is a GET.
        server.count_refusal(RealtimeConnectionErrorKind::Other);
        return (StatusCode::BAD_REQUEST, "Session ID required").into_response();
    };
    let Ok(bytes) = axum::body::to_bytes(body, DEFAULT_MAX_PAYLOAD_BYTES).await else {
        return (StatusCode::PAYLOAD_TOO_LARGE, "Payload too large").into_response();
    };
    // Read as engine.io reads a body: as UTF-8, a byte that is not as U+FFFD.
    let raw = String::from_utf8_lossy(&bytes).into_owned();
    server.answer_counted(&sid, Some(raw)).await.into_response()
}

impl RealtimeServer {
    /// [`Self::answer`], with a session no replica holds counted as refused (engine.io's
    /// UNKNOWN_SID).
    pub(super) async fn answer_counted(
        self: &Arc<Self>,
        sid: &str,
        body: Option<String>,
    ) -> EngineAnswer {
        let answer = self.answer(sid, body).await;
        if is_unknown_session(&answer) {
            self.count_refusal(RealtimeConnectionErrorKind::UnknownSession);
        }
        answer
    }

    /// The answer to a long-polling request for session `sid`: a poll (`body` `None`) or a
    /// POST. A session another replica holds is asked of that replica, over the bus: polling
    /// works whichever replica a request reaches, sticky routing or not.
    pub(super) async fn answer(self: &Arc<Self>, sid: &str, body: Option<String>) -> EngineAnswer {
        match self.get_socket(sid) {
            Some(sock) => self.answer_locally(&sock, body).await,
            None => self.relay(sid, body).await,
        }
    }

    pub(super) async fn answer_locally(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        body: Option<String>,
    ) -> EngineAnswer {
        match body {
            None => poll(sock).await,
            Some(body) => self.take_posted(sock, &body).await,
        }
    }

    /// Takes the packets a page posted. A packet that ends the connection ends it before any
    /// message of the body is dispatched, as socket.io dispatches them a tick later.
    pub(super) async fn take_posted(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        raw: &str,
    ) -> EngineAnswer {
        let packets: Option<Vec<EnginePacket>> = raw
            .split(ENGINE_IO_POLLING_SEPARATOR)
            .map(read_client_packet)
            .collect();
        match packets {
            Some(packets) => {
                for packet in packets {
                    if !self.handle_engine_packet(sock, packet).await {
                        break;
                    }
                }
            }
            None => self.disconnect_socket(&sock.socket_id),
        }
        // "ok", whatever came of it, as engine.io answers.
        EngineAnswer {
            status: StatusCode::OK.as_u16(),
            content_type: "text/html".to_string(),
            body: "ok".to_string(),
        }
    }

    /// Asks the replica whose tag ends `sid` for the answer, waiting as long as a poll waits
    /// there, and a while more; a session no replica answers for is unknown.
    pub(super) async fn relay(&self, sid: &str, body: Option<String>) -> EngineAnswer {
        let own = self.bus.node_tag();
        let Some(owner) = sid.get(32..).filter(|owner| *owner != own) else {
            return unknown_session();
        };
        let request_id = Uuid::new_v4().to_string();
        let (answered, answer) = oneshot::channel();
        let _pending = PendingRelay::new(&self.relays, request_id.clone(), answered);
        let mut waits = self.timings.relay_timeout;
        if body.is_none() {
            waits += self.timings.ping_interval + self.timings.ping_timeout;
        }
        let request = ClusterMessage::EngineRequest {
            origin: self.bus.node_id().to_string(),
            to: owner.to_string(),
            request_id,
            sid: sid.to_string(),
            body,
        };
        if self.bus.publish_cluster(&request).await.is_err() {
            return unknown_session();
        }
        let answer = tokio::time::timeout(waits, answer).await;
        answer
            .ok()
            .and_then(Result::ok)
            .unwrap_or_else(unknown_session)
    }
}

/// What a poll is answered: what waits for it, or once something comes. The server pings every
/// ping interval, so a poll never waits longer; one waiting when the socket moves to a
/// WebSocket is let go with a noop, and one waiting when it closes hears so.
pub(super) async fn poll(sock: &ConnectedSocket) -> EngineAnswer {
    loop {
        let more = sock.wakeup.notified();
        tokio::pin!(more);
        more.as_mut().enable();
        let packets = match sock.take_waiting() {
            Waiting::Packets(packets) => packets,
            Waiting::Moved => vec![EnginePacket::Noop],
            Waiting::Closed => vec![EnginePacket::Close],
        };
        if !packets.is_empty() {
            return polling_answer(&packets);
        }
        more.await;
    }
}

/// A long-polling answer carrying `packets`.
pub(super) fn polling_answer(packets: &[EnginePacket]) -> EngineAnswer {
    EngineAnswer {
        status: StatusCode::OK.as_u16(),
        content_type: "text/plain; charset=UTF-8".to_string(),
        body: EnginePacket::encode_polling_batch(packets),
    }
}

/// Whether `answer` is engine.io's to a request for a session it does not hold.
pub(super) fn is_unknown_session(answer: &EngineAnswer) -> bool {
    let unknown = unknown_session();
    answer.status == unknown.status && answer.body == unknown.body
}

/// engine.io's answer to a request for a session it does not hold.
pub(super) fn unknown_session() -> EngineAnswer {
    EngineAnswer {
        status: StatusCode::BAD_REQUEST.as_u16(),
        content_type: "text/plain; charset=UTF-8".to_string(),
        body: "Session ID unknown".to_string(),
    }
}

impl IntoResponse for EngineAnswer {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::BAD_GATEWAY);
        (
            status,
            [(header::CONTENT_TYPE, self.content_type)],
            self.body,
        )
            .into_response()
    }
}

/// A packet a client sent, as engine.io takes it: `None` for one that ends the connection, a
/// close, a ping (in Engine.IO 4 the server pings: "invalid heartbeat direction") or one it
/// cannot read ("parse error"). engine.io does not read what an OPEN carries, and ignores one
/// from a client.
pub(super) fn read_client_packet(raw: &str) -> Option<EnginePacket> {
    match EnginePacket::decode(raw) {
        Ok(EnginePacket::Close | EnginePacket::Ping(_)) => None,
        Ok(packet) => Some(packet),
        Err(_) if raw.starts_with('0') => Some(EnginePacket::Noop),
        Err(_) => None,
    }
}

/// Runs a WebSocket: a session's from the start, or `upgrading` a long-polling session's
/// (engine.io's `maybeUpgrade`): its probe answered on the WebSocket and the page's waiting
/// poll let go, it carries the session once the page says so (`5`). Anything else first, or
/// nothing within the upgrade timeout, ends the probe and leaves the session polling.
pub(super) async fn run_websocket_session(
    server: Arc<RealtimeServer>,
    ws: WebSocket,
    creds: HandshakeCredentials,
    upgrading: Option<Arc<ConnectedSocket>>,
) {
    let (ws_tx, mut ws_rx) = ws.split();
    let (out_tx, out_rx) = mpsc::unbounded_channel::<EnginePacket>();
    let mut probing = upgrading.is_some();
    let sock = match upgrading {
        Some(sock) => sock,
        None => {
            let sock = server.open_socket(creds, SocketSink::WebSocket(out_tx.clone()));
            let _ = out_tx.send(server.open_packet(&sock.socket_id, Vec::new()));
            sock
        }
    };

    // What the socket sends goes out on the WebSocket until a send fails.
    let outgoing = futures::stream::unfold(out_rx, |mut out_rx| async move {
        let pkt = out_rx.recv().await?;
        Some((Ok(WsMessage::Text(pkt.encode().into())), out_rx))
    });
    let writer_task = tokio::spawn(outgoing.forward(ws_tx));

    let closing = sock.closing.notified();
    tokio::pin!(closing);
    closing.as_mut().enable();
    let probe_ends = tokio::time::Instant::now() + server.timings.upgrade_timeout;
    while !sock.is_closed() {
        let frame = tokio::select! {
            frame = ws_rx.next() => frame,
            () = &mut closing => None,
            () = tokio::time::sleep_until(probe_ends), if probing => None,
        };
        let text = match frame {
            Some(Ok(WsMessage::Text(text))) => text,
            Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => continue,
            // socket.io takes a binary frame only as an attachment of a binary packet, which
            // are not ported (OneUptime's pages send none): it cannot read one.
            _ => break,
        };
        if probing {
            match text.as_str() {
                "2probe" => {
                    let _ = out_tx.send(EnginePacket::Pong(Some("probe".to_string())));
                    sock.send_engine(EnginePacket::Noop);
                }
                "5" => {
                    sock.move_to_websocket(out_tx.clone());
                    probing = false;
                    if sock.connected_on_polling.load(Ordering::SeqCst) {
                        server.count_connection(RealtimeTransport::Upgraded);
                    }
                }
                _ => break,
            }
            continue;
        }
        let Some(packet) = read_client_packet(&text) else {
            break;
        };
        if !server.handle_engine_packet(&sock, packet).await {
            break;
        }
    }

    // A probe that never carried the session leaves it polling, for another probe to try.
    if probing {
        sock.upgrading.store(false, Ordering::SeqCst);
    } else {
        server.disconnect_socket(&sock.socket_id);
    }
    writer_task.abort();
}
