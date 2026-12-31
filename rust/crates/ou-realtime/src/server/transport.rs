use super::*;

/// Maximum remote polling session IDs tracked per replica to bound memory.
const MAX_REMOTE_POLLING_SESSIONS: usize = 100_000;

/// Maximum time to wait for an in-flight `PollingSessionOpened` announcement from a known peer
/// before rejecting an unknown polling session ID without touching cluster pub/sub.
const REMOTE_SESSION_INFLIGHT_WAIT: Duration = Duration::from_millis(50);

/// Maximum time to wait for a peer replica to acknowledge holding a relayed session before
/// failing fast instead of holding a long-poll request open for the full ping window.
const RELAY_ACK_TIMEOUT_CAP: Duration = Duration::from_millis(500);

/// The tables that say who owns an incident.
const INCIDENT_OWNER_TABLES: [&str; 2] = ["IncidentOwnerTeam", "IncidentOwnerUser"];

fn is_hex_32(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Returns `true` iff `sid` has the exact 64-lowercase-hex format emitted by `open_socket`
/// (32-char session UUID + 32-char owning replica tag).
pub(super) fn is_valid_session_id(sid: &str) -> bool {
    let halves = sid.split_at_checked(32);
    halves.is_some_and(|(session, replica)| is_hex_32(session) && is_hex_32(replica))
}

fn polling_sid_cache_key(sid: &str) -> String {
    format!("oneuptime:realtime:polling-sid:{sid}")
}

impl RealtimeServer {
    /// The person of `socket_id`'s session, as a reader of the project.
    async fn reader_of(&self, socket_id: &str, tenant_id: &str) -> Option<RealtimeReader> {
        let session = self.sessions.get_active_session(socket_id)?;
        let reader = self
            .readers
            .get_reader(self.provider.as_ref(), &session.identity(), tenant_id)
            .await;
        reader.ok().flatten()
    }

    /// Whether the person of `socket_id`'s session may read the incident's postmortem.
    pub(super) async fn may_read_postmortem(
        &self,
        socket_id: &str,
        tenant_id: &str,
        incident_id: &str,
    ) -> bool {
        let Some(reader) = self.reader_of(socket_id, tenant_id).await else {
            return false;
        };
        self.provider
            .may_read_postmortem(&reader, incident_id)
            .await
            .unwrap_or(false)
    }

    /// What the person of `socket_id`'s session may do with the incident's postmortem, asked
    /// again: nothing, when it cannot be found out.
    async fn postmortem_access_now(
        &self,
        socket_id: &str,
        tenant_id: &str,
        incident_id: &str,
    ) -> PostmortemAccess {
        let Some(reader) = self.reader_of(socket_id, tenant_id).await else {
            return PostmortemAccess::Denied;
        };
        self.provider
            .check_postmortem_access(&reader, incident_id)
            .await
            .unwrap_or(PostmortemAccess::Denied)
    }

    /// Forgets what is kept here of who may do what that `change` makes stale.
    fn forget_access(&self, change: &AccessChange) {
        self.provider.access_changed(change);
        match change {
            AccessChange::PermissionsChanged {
                user_id: Some(user_id),
                project_id,
            } => self.readers.forget_user(user_id, project_id.as_deref()),
            AccessChange::PermissionsChanged {
                user_id: None,
                project_id: Some(project_id),
            }
            | AccessChange::ProjectBlockChanged { project_id } => {
                self.readers.forget_project(project_id);
            }
            AccessChange::AccountChanged { user_id }
            | AccessChange::SessionsEnded {
                user_id: Some(user_id),
                ..
            } => self.readers.forget_user(user_id, None),
            AccessChange::AllAccessChanged => self.readers.clear(),
            _ => {}
        }
        self.access_changes.fetch_add(1, Ordering::SeqCst);
    }

    /// Applies a single `AccessChange` on this replica: everything it makes stale is forgotten
    /// first, then the pages it concerns are asked about again.
    pub async fn apply_access_change(&self, change: AccessChange) {
        self.forget_access(&change);
        match change {
            AccessChange::PermissionsChanged {
                user_id: None,
                project_id: None,
            } => {}
            AccessChange::PermissionsChanged {
                user_id,
                project_id,
            } => {
                self.evict_revoked_postmortem_rooms(user_id.as_deref(), project_id.as_deref())
                    .await;
            }
            AccessChange::AccountChanged { user_id } => {
                self.evict_revoked_postmortem_rooms(Some(&user_id), None)
                    .await;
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
            }
            AccessChange::SignInRulesChanged { project_id } => {
                self.recheck_project_access(project_id.as_deref()).await;
            }
            AccessChange::ProjectBlockChanged { project_id } => {
                self.recheck_project_access(Some(&project_id)).await;
            }
            AccessChange::SessionLengthsChanged => self.reread_session_lengths().await,
            AccessChange::ProjectUsageChanged { project_id } => {
                self.deliver_project_usage_locally(&project_id).await;
            }
            AccessChange::MasterApiKeyChanged => {
                self.master_api_key_invalidations
                    .fetch_add(1, Ordering::SeqCst);
            }
            AccessChange::AllAccessChanged => {
                self.reread_session_lengths().await;
                self.recheck_project_access(None).await;
                self.evict_revoked_postmortem_rooms(None, None).await;
            }
        }
    }

    /// Reads the server's session lengths again, and ends the sessions that are over by them.
    async fn reread_session_lengths(&self) {
        self.provider.forget_session_lengths();
        if let Ok(lengths) = self.provider.session_lengths().await {
            let evicted = self.sessions.apply_session_lengths(lengths);
            for sid in evicted {
                self.evict_socket_session(&sid, true);
            }
        }
    }

    /// Re-checks collaborative postmortem room memberships affected by a permissions or account
    /// change and immediately evicts sockets that can no longer read the incident's postmortem.
    pub(super) async fn evict_revoked_postmortem_rooms(
        &self,
        user_id: Option<&str>,
        project_id: Option<&str>,
    ) {
        let user_lower = user_id.map(|u| u.trim().to_ascii_lowercase());
        for (sid, room, tenant_id, incident_id) in
            self.rooms.postmortem_rooms_in_project(project_id)
        {
            if let Some(ref target_user) = user_lower {
                if let Some(session) = self.sessions.get_active_session(&sid) {
                    if session.user_id.trim().to_ascii_lowercase() != *target_user {
                        continue;
                    }
                }
            }
            self.recheck_postmortem_page(&sid, &room, &tenant_id, &incident_id)
                .await;
        }
    }

    /// Asks again about the pages in the postmortems that a change or a delete of `model_ids` of
    /// `model_name` may have taken from their readers: an incident's own, or each of the
    /// project's when an owner was taken off one. An incident made private, or without a label
    /// it had, may be out of a reader's reach too.
    pub(super) async fn recheck_changed_postmortems(
        &self,
        tenant_id: &str,
        model_name: &str,
        model_ids: &[String],
    ) {
        let is_incident = model_name == INCIDENT_TABLE;
        if !is_incident && !INCIDENT_OWNER_TABLES.contains(&model_name) {
            return;
        }
        self.incident_changes.fetch_add(1, Ordering::SeqCst);
        if !is_incident {
            // An owner's row says nothing of its incident here: each postmortem of the project.
            let pages = self.rooms.postmortem_rooms_in_project(Some(tenant_id));
            for (sid, room, tenant_id, incident_id) in pages {
                self.recheck_postmortem_page(&sid, &room, &tenant_id, &incident_id)
                    .await;
            }
            return;
        }
        for incident_id in model_ids {
            let room = postmortem_document_room_id(tenant_id, incident_id);
            for sid in self.rooms.sockets_in_room(&room) {
                self.recheck_postmortem_page(&sid, &room, tenant_id, incident_id)
                    .await;
            }
        }
    }

    /// Asks again whether a page's person may read the postmortem it is in, and puts the page
    /// out when not.
    async fn recheck_postmortem_page(
        &self,
        socket_id: &str,
        room: &str,
        tenant_id: &str,
        incident_id: &str,
    ) {
        let access = self
            .postmortem_access_now(socket_id, tenant_id, incident_id)
            .await;
        if access == PostmortemAccess::Denied {
            self.put_out_of_postmortem(socket_id, room).await;
        }
    }

    /// Takes a page out of a postmortem's room, and its cursor off the others' pages.
    async fn put_out_of_postmortem(&self, socket_id: &str, room: &str) {
        self.rooms.leave(socket_id, room);
        self.postmortem_known
            .lock()
            .remove(&(socket_id.to_string(), room.to_string()));
        let released = self.postmortem_awareness.release_room(socket_id, room);
        if let Some(released) = released {
            self.broadcast_released_awareness(socket_id, vec![released])
                .await;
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
                self.recheck_page(&sock, pid).await;
                // Ended while it was asked: it holds no rooms to ask about any more.
                if self.sessions.has_ended(&sid) {
                    break;
                }
            }
        }
    }

    /// Asks again whether `sock`'s person may be in the project's rooms, and puts the page out
    /// of them, or ends its session, when not.
    async fn recheck_page(&self, sock: &ConnectedSocket, pid: String) {
        let sid = &sock.socket_id;
        match self
            .provider
            .authenticate_join(&sock.creds, &pid, None)
            .await
        {
            Ok(HandshakeAuthResult::Allowed { .. }) => {}
            // The page is told which project's rooms it is no longer in, whatever it
            // still held of them (#12589): it asks for a room only once.
            Ok(HandshakeAuthResult::SsoRequired) => {
                self.leave_project(sock, &pid).await;
                sock.emit_event(
                    server_events::SSO_AUTHORIZATION_REQUIRED,
                    json!(ProjectTenantPayload { tenant_id: pid }),
                );
            }
            Ok(HandshakeAuthResult::AuthenticationRequired) => {
                let newly_ended = self.sessions.end_socket(sid);
                self.evict_socket_session(sid, newly_ended);
            }
            Ok(HandshakeAuthResult::NotAuthorized) => self.leave_project(sock, &pid).await,
            Err(_) => {}
        }
    }

    /// Asks again about a page just let into a room of the project, when access changed since
    /// `heard` was read, before the join was decided: it may have been decided from what was
    /// before, and the pages in the rooms been asked about when it was not one of them.
    async fn recheck_joined_page(&self, sock: &ConnectedSocket, tenant_id: &str, heard: u64) {
        if self.access_changes.load(Ordering::SeqCst) != heard {
            self.recheck_page(sock, tenant_id.trim().to_ascii_lowercase())
                .await;
        }
    }

    /// Puts a page out of a project's rooms, and tells it.
    async fn leave_project(&self, sock: &ConnectedSocket, pid: &str) {
        let sid = &sock.socket_id;
        self.rooms.leave_project_rooms(sid, pid);
        self.forget_postmortem_known_for_project(sid, pid);
        let released = self.postmortem_awareness.release_project(sid, pid);
        self.broadcast_released_awareness(sid, released).await;
        sock.emit_event(
            server_events::PROJECT_ROOMS_LEFT,
            json!(ProjectTenantPayload {
                tenant_id: pid.to_string()
            }),
        );
    }

    pub(super) fn record_known_peer(&self, node_tag: &str) {
        if is_hex_32(node_tag) && node_tag != self.bus.node_tag() {
            let inserted = self.known_peers.lock().insert(node_tag.to_string());
            if inserted {
                self.peers_notify.notify_waiters();
            }
        }
    }

    pub(super) fn record_remote_polling_session(&self, sid: String) {
        if !is_valid_session_id(&sid) {
            return;
        }
        let owner = &sid[32..64];
        if owner == self.bus.node_tag() {
            return;
        }
        self.record_known_peer(owner);
        {
            let mut sessions = self.remote_polling_sessions.lock();
            if sessions.len() >= MAX_REMOTE_POLLING_SESSIONS && !sessions.contains_key(&sid) {
                if let Some(oldest) = sessions
                    .iter()
                    .min_by_key(|(_, seen_at)| *seen_at)
                    .map(|(key, _)| key.clone())
                {
                    sessions.remove(&oldest);
                }
            }
            sessions.insert(sid, Instant::now());
        }
        self.polling_sessions_notify.notify_waiters();
    }

    pub(super) fn forget_remote_polling_session(&self, sid: &str) {
        self.remote_polling_sessions.lock().remove(sid);
    }

    fn polling_sid_cache_ttl(&self) -> Duration {
        self.timings.ping_interval + self.timings.ping_timeout + Duration::from_secs(60)
    }

    fn local_polling_session_ids(&self) -> Vec<String> {
        self.sockets
            .lock()
            .iter()
            .filter(|(_, sock)| sock.is_polling() && !sock.is_closed())
            .map(|(sid, _)| sid.clone())
            .collect()
    }

    pub(super) async fn announce_polling_session_opened(&self, sid: &str) {
        if let Some(cache) = &self.session_cache {
            let _ = cache
                .0
                .set(
                    &polling_sid_cache_key(sid),
                    "1".to_string(),
                    self.polling_sid_cache_ttl(),
                )
                .await;
        }
        let _ = self
            .bus
            .publish_cluster(&ClusterMessage::PollingSessionOpened {
                origin: self.bus.node_id().to_string(),
                sid: sid.to_string(),
            })
            .await;
    }

    pub(super) fn announce_polling_session_closed(&self, sid: &str) {
        let bus = self.bus.clone();
        let cache = self.session_cache.clone();
        let sid = sid.to_string();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Some(cache) = cache {
                    let _ = cache.0.delete(&polling_sid_cache_key(&sid)).await;
                }
                let _ = bus
                    .publish_cluster(&ClusterMessage::PollingSessionClosed {
                        origin: bus.node_id().to_string(),
                        sid,
                    })
                    .await;
            });
        }
    }

    pub(super) async fn handle_remote_cluster_message(self: &Arc<Self>, msg: ClusterMessage) {
        self.record_known_peer(&tag_of(msg.origin()));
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
                self.enqueue_remote_model_events(
                    tenant_id,
                    model_name,
                    event_type,
                    model_ids,
                    owner_ids,
                    readers_before,
                );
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
            ClusterMessage::PostmortemEvent {
                tenant_id,
                incident_id,
                event,
                exclude_socket_id,
                ..
            } => {
                self.enqueue_remote_postmortem_event(
                    tenant_id,
                    incident_id,
                    event,
                    exclude_socket_id,
                );
            }
            ClusterMessage::PeerHello { node_tag, .. } => {
                self.record_known_peer(&node_tag);
                let welcome = ClusterMessage::PeerWelcome {
                    origin: self.bus.node_id().to_string(),
                    to: node_tag,
                    node_tag: self.bus.node_tag(),
                    polling_sids: self.local_polling_session_ids(),
                };
                let bus = self.bus.clone();
                tokio::spawn(async move {
                    let _ = bus.publish_cluster(&welcome).await;
                });
            }
            ClusterMessage::PeerWelcome {
                to,
                node_tag,
                polling_sids,
                ..
            } if to == self.bus.node_tag() => {
                self.record_known_peer(&node_tag);
                for sid in polling_sids {
                    self.record_remote_polling_session(sid);
                }
                self.peers_notify.notify_waiters();
            }
            ClusterMessage::PollingSessionOpened { sid, .. } => {
                self.record_remote_polling_session(sid);
            }
            ClusterMessage::PollingSessionClosed { sid, .. } => {
                self.forget_remote_polling_session(&sid);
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
                    let reply_to = tag_of(&origin);
                    let answer = match server.get_socket(&sid) {
                        Some(sock) => {
                            let accepted = ClusterMessage::EngineRelayAccepted {
                                origin: server.bus.node_id().to_string(),
                                to: reply_to.clone(),
                                request_id: request_id.clone(),
                            };
                            let _ = server.bus.publish_cluster(&accepted).await;
                            server.answer_locally(&sock, body).await
                        }
                        None => unknown_session(),
                    };
                    let reply = ClusterMessage::EngineReply {
                        origin: server.bus.node_id().to_string(),
                        to: reply_to,
                        request_id,
                        answer,
                    };
                    let _ = server.bus.publish_cluster(&reply).await;
                });
            }
            ClusterMessage::EngineRelayAccepted { to, request_id, .. }
                if to == self.bus.node_tag() =>
            {
                if let Some(waiter) = self.relays.lock().get_mut(&request_id) {
                    if let Some(accepted) = waiter.accepted.take() {
                        let _ = accepted.send(());
                    }
                }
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
                    let _ = waiting.answered.send(answer);
                }
            }
            // For another replica.
            ClusterMessage::EngineRequest { .. }
            | ClusterMessage::EngineRelayAccepted { .. }
            | ClusterMessage::EngineReply { .. }
            | ClusterMessage::PeerWelcome { .. } => {}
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
        let released = self.postmortem_awareness.release_socket(socket_id);
        self.broadcast_released_awareness_sync(socket_id, released);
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
        let sock = Arc::new(ConnectedSocket::new(
            socket_id,
            creds,
            sink,
            self.limits.max_outbound_queue_len,
        ));
        self.sockets
            .lock()
            .insert(sock.socket_id.clone(), sock.clone());
        self.start_heartbeat(sock.clone());
        self.close_oldest_without_room(sock.socket_id.clone());
        sock
    }

    /// Closes the session that now has too many newer ones behind it, when it is in no room.
    fn close_oldest_without_room(&self, opened: String) {
        let oldest = {
            let mut newest = self.newest_sessions.lock();
            newest.push_back(opened);
            if newest.len() <= self.limits.max_sessions_without_room {
                return;
            }
            newest.pop_front()
        };
        if let Some(sock) = oldest.and_then(|sid| self.get_socket(&sid)) {
            if self.rooms.socket_room_count(&sock.socket_id) == 0 {
                self.close_socket(&sock);
            }
        }
    }

    /// Pings the socket's page every ping interval, closing the socket when a ping goes
    /// unanswered for the ping timeout (engine.io's "ping timeout"): the page is gone.
    pub(super) fn start_heartbeat(self: &Arc<Self>, sock: Arc<ConnectedSocket>) {
        let server = self.clone();
        tokio::spawn(async move {
            loop {
                let closing = sock.closing.notified();
                tokio::pin!(closing);
                closing.as_mut().enable();
                if sock.is_closed() {
                    server.disconnect_socket(&sock.socket_id);
                    return;
                }
                tokio::select! {
                    () = tokio::time::sleep(server.timings.ping_interval) => {}
                    () = &mut closing => {
                        server.disconnect_socket(&sock.socket_id);
                        return;
                    }
                }
                if sock.is_closed() {
                    server.disconnect_socket(&sock.socket_id);
                    return;
                }
                sock.send_engine(EnginePacket::Ping(None));
                if sock.is_closed() {
                    server.disconnect_socket(&sock.socket_id);
                    return;
                }
                let closing_pong = sock.closing.notified();
                tokio::pin!(closing_pong);
                closing_pong.as_mut().enable();
                let pong_ok = tokio::select! {
                    res = tokio::time::timeout(server.timings.ping_timeout, sock.pong.notified()) => res.is_ok(),
                    () = &mut closing_pong => false,
                };
                if !pong_ok {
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
            max_payload: self.limits.max_payload_bytes,
        })
    }

    pub(super) fn disconnect_socket(&self, socket_id: &str) {
        let removed = self.sockets.lock().remove(socket_id);
        if let Some(sock) = removed {
            let was_polling = sock.is_polling();
            sock.close();
            if was_polling {
                self.announce_polling_session_closed(socket_id);
            }
        }
        self.rooms.leave_all(socket_id);
        self.forget_postmortem_known_for_socket(socket_id);
        let released = self.postmortem_awareness.release_socket(socket_id);
        self.broadcast_released_awareness_sync(socket_id, released);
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

                let heard = self.access_changes.load(Ordering::SeqCst);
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
                        if !self.rooms.try_join(
                            &sock.socket_id,
                            &room,
                            self.limits.max_rooms_per_socket,
                        ) {
                            answer_join(sock, ack_id, JoinOutcome::Failed);
                            return;
                        }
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
                if outcome == JoinOutcome::Joined {
                    self.recheck_joined_page(sock, &req.tenant_id, heard).await;
                }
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

                let heard = self.access_changes.load(Ordering::SeqCst);
                let outcome = self
                    .join_access
                    .authorize_join(&sock.socket_id, &sock.creds, &req.tenant_id, None)
                    .await;

                match outcome {
                    JoinOutcome::Joined => {
                        if !self.rooms.try_join(
                            &sock.socket_id,
                            &room,
                            self.limits.max_rooms_per_socket,
                        ) {
                            answer_join(sock, ack_id, JoinOutcome::Failed);
                            return;
                        }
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
                if outcome == JoinOutcome::Joined {
                    self.recheck_joined_page(sock, &req.tenant_id, heard).await;
                }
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
                            .remove(&(sock.socket_id.clone(), room.clone()));
                        let released = self
                            .postmortem_awareness
                            .release_room(&sock.socket_id, &room);
                        if let Some(released) = released {
                            self.broadcast_released_awareness(&sock.socket_id, vec![released])
                                .await;
                        }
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

        let heard = self.access_changes.load(Ordering::SeqCst);
        let incidents_heard = self.incident_changes.load(Ordering::SeqCst);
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

        // Ended while the join was decided: never let in.
        if self.sessions.has_ended(&sock.socket_id) {
            return join_refused(PostmortemDocumentRefusal::AuthenticationRequired);
        }

        // In the room before the document is read (#12169): an edit kept after the read reaches
        // the page as it is delivered, and one kept before is in what it reads. Read first, an
        // edit kept in between reached the page neither way.
        let room = postmortem_document_room_id(&tenant_id, &incident_id);
        let was_in_room = self.rooms.is_in_room(&sock.socket_id, &room);
        if !self
            .rooms
            .try_join(&sock.socket_id, &room, self.limits.max_rooms_per_socket)
        {
            return join_refused(PostmortemDocumentRefusal::Failed);
        }
        let opened = self
            .postmortem_store
            .open_document_for_page(&tenant_id, &incident_id, &state_vec)
            .await;

        // Asked again when access or an incident changed while the join was decided: what
        // changes from here on puts the page out of the room itself.
        self.recheck_joined_page(sock, &tenant_id, heard).await;
        let is_as_heard = self.access_changes.load(Ordering::SeqCst) == heard
            && self.incident_changes.load(Ordering::SeqCst) == incidents_heard;
        let access = if is_as_heard {
            access
        } else {
            self.postmortem_access_now(&sock.socket_id, &tenant_id, &incident_id)
                .await
        };
        let may_read = access != PostmortemAccess::Denied;

        // A join that is not kept leaves the room as it found it, and one whose session ended
        // meanwhile, or whose person may read the postmortem no more, leaves it whatever it was
        // there for: none is handed the document.
        let has_ended = self.sessions.has_ended(&sock.socket_id);
        let is_in_room = may_read && self.rooms.is_in_room(&sock.socket_id, &room);
        let opening = match opened {
            Ok(opening) if !has_ended && is_in_room => opening,
            not_kept => {
                if !was_in_room || has_ended || !may_read {
                    self.rooms.leave(&sock.socket_id, &room);
                }
                return join_refused(match not_kept {
                    _ if has_ended => PostmortemDocumentRefusal::AuthenticationRequired,
                    Err(refusal) => refusal,
                    // Put out of the room meanwhile: its person may read the postmortem no more.
                    Ok(_) => PostmortemDocumentRefusal::NotAuthorized,
                });
            }
        };

        let known_key = (sock.socket_id.clone(), room);
        {
            let mut known = self.postmortem_known.lock();
            match opening.known {
                Some(state) => known.insert(known_key.clone(), state),
                None => known.remove(&known_key),
            };
        }
        // Its connection closed while the document was read: nothing is kept of it.
        if self.get_socket(&sock.socket_id).is_none() {
            self.rooms.leave(&sock.socket_id, &known_key.1);
            self.postmortem_known.lock().remove(&known_key);
            return join_refused(PostmortemDocumentRefusal::Failed);
        }

        // The pages already in the room hear what a note written elsewhere changed.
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
        let Ok((tenant_id, incident_id, raw_bytes)) = req.validate() else {
            return;
        };
        let room = postmortem_document_room_id(&tenant_id, &incident_id);
        if !self.rooms.is_in_room(&sock.socket_id, &room) {
            return;
        }
        let active_user = self
            .sessions
            .get_active_session(&sock.socket_id)
            .map(|session| session.user_id);
        let may_read = match active_user.as_deref() {
            Some(_) => {
                self.may_read_postmortem(&sock.socket_id, &tenant_id, &incident_id)
                    .await
            }
            None => false,
        };
        let Some(user_id) = active_user.filter(|_| may_read) else {
            self.put_out_of_postmortem(&sock.socket_id, &room).await;
            return;
        };
        let Some(decoded) = read_awareness_update(&raw_bytes) else {
            return;
        };
        if decoded.is_empty() {
            return;
        }
        // Only the clients this page speaks for: never those of another page, on any replica.
        let kept = self
            .postmortem_awareness
            .claim(&room, &tenant_id, &incident_id, &sock.socket_id, &decoded)
            .await;
        // The page was put out, or went away, while Valkey was asked: what it just claimed is let
        // go of. The others heard its cursors go as it did.
        if !self.rooms.is_in_room(&sock.socket_id, &room) {
            self.postmortem_awareness
                .release_room(&sock.socket_id, &room);
            return;
        }
        if kept.is_empty() {
            return;
        }
        // Stamp the authenticated person server-side so no client can spoof another user's cursor.
        let person = self.provider.describe_person(&user_id).await;
        let stamped = with_awareness_person(&kept, &person);
        let encoded = BASE64_STANDARD.encode(write_awareness_update(&stamped));
        self.broadcast_postmortem_awareness(
            &tenant_id,
            &incident_id,
            encoded,
            Some(&sock.socket_id),
        )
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

/// Rejects Cross-Site WebSocket Hijacking (CSWSH) on cookie-authenticated browser upgrades.
///
/// Browsers do not enforce CORS on WebSocket upgrades and attach `SameSite=Lax` cookies to
/// same-site sibling-origin upgrades. When a WebSocket upgrade carries session cookies, require
/// `Sec-Fetch-Site` (if present) to be `same-origin`/`none`, require `Origin` (if present) to
/// match the target `Host` hostname, and reject HTTP -> HTTPS scheme downgrades.
///
/// Decodes raw `Cookie` header bytes as Latin-1 (matching `crate::access::parse_cookies`) so a
/// non-ASCII byte (`>= 0x80`) in another cookie on the same header line can never bypass CSWSH.
fn is_foreign_cookie_websocket_upgrade(headers: &HeaderMap, uri: &http::Uri) -> bool {
    let has_cookie = headers.get_all(http::header::COOKIE).iter().any(|raw| {
        let text: String = raw.as_bytes().iter().copied().map(char::from).collect();
        text.split(';').any(|pair| {
            pair.split_once('=').is_some_and(|(name, val)| {
                let name = name.trim();
                let val = val.trim();
                !val.is_empty()
                    && (name == "user-token"
                        || name == "user-refresh-token"
                        || name == "global-sso-token"
                        || name == "oneuptime-passkey-login"
                        || name.starts_with("sso-")
                        || name.starts_with("user-token-")
                        || name.starts_with("user-refresh-token-")
                        || name.starts_with("status-page-master-password-")
                        || name.starts_with("dashboard-private-user-token-")
                        || name.starts_with("dashboard-private-user-refresh-token-")
                        || name.starts_with("form-private-user-token-")
                        || name.starts_with("form-private-user-refresh-token-")
                        || name.starts_with("status-page-user-token-")
                        || name.starts_with("public-dashboard-user-token-")
                        || name.starts_with("form-user-token-"))
            })
        })
    });
    if !has_cookie {
        return false;
    }

    let joined = |name: &str| -> String {
        let mut out = String::new();
        for val in headers.get_all(name) {
            if !out.is_empty() {
                out.push(',');
            }
            out.push_str(val.to_str().unwrap_or("<non-utf8>"));
        }
        out.trim().to_string()
    };

    let fetch_site = joined("sec-fetch-site").to_ascii_lowercase();
    if !fetch_site.is_empty() && fetch_site != "same-origin" && fetch_site != "none" {
        return true;
    }

    let origin = joined("origin");
    if origin.is_empty() {
        return false;
    }
    if origin == "null" {
        return true;
    }
    let Ok(origin_uri) = origin.parse::<http::Uri>() else {
        return true;
    };
    let Some(scheme) = origin_uri.scheme_str() else {
        return true;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return true;
    }
    let Some(origin_host) = origin_uri.host() else {
        return true;
    };
    let forwarded_https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https"));
    if forwarded_https && scheme.eq_ignore_ascii_case("http") {
        return true;
    }

    let target_host = headers
        .get(http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|authority| format!("http://{authority}").parse::<http::Uri>().ok())
        .and_then(|parsed| parsed.host().map(str::to_string))
        .or_else(|| uri.host().map(str::to_string));

    let Some(target_host) = target_host else {
        return true;
    };
    !origin_host
        .trim_end_matches('.')
        .eq_ignore_ascii_case(target_host.trim_end_matches('.'))
}

pub(super) async fn handle_get(
    State(server): State<Arc<RealtimeServer>>,
    uri: http::Uri,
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
            if is_foreign_cookie_websocket_upgrade(&headers, &uri) {
                server.count_refusal(RealtimeConnectionErrorKind::Other);
                return (
                    StatusCode::FORBIDDEN,
                    "Cross-origin WebSocket upgrade rejected",
                )
                    .into_response();
            }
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
            let max_payload = server.limits.max_payload_bytes;
            upgrade
                .max_frame_size(max_payload)
                .max_message_size(max_payload)
                .on_upgrade(move |socket| run_websocket_session(server, socket, creds, upgrading))
        }
        Some("polling") => match query.sid {
            Some(sid) => server.answer_counted(&sid, None).await.into_response(),
            None => {
                let creds = HandshakeCredentials::from_headers(&headers);
                let sock = server.open_socket(creds, SocketSink::Polling(VecDeque::new()));
                server
                    .announce_polling_session_opened(&sock.socket_id)
                    .await;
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
    let Ok(bytes) = axum::body::to_bytes(body, server.limits.max_payload_bytes).await else {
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
        if sock.is_polling() {
            if let Some(cache) = &self.session_cache {
                let _ = cache
                    .0
                    .set(
                        &polling_sid_cache_key(&sock.socket_id),
                        "1".to_string(),
                        self.polling_sid_cache_ttl(),
                    )
                    .await;
            }
        }
        match body {
            None => poll(sock).await,
            Some(body) => self.take_posted(sock, &body).await,
        }
    }

    /// Takes the packets a page posted. A packet that ends the connection ends it before any
    /// message of the body is dispatched, as socket.io dispatches them a tick later. Batches
    /// exceeding [`MAX_PACKETS_PER_POLLING_BATCH`] close the socket rather than amplifying
    /// per-packet dispatch work.
    pub(super) async fn take_posted(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        raw: &str,
    ) -> EngineAnswer {
        match read_polling_batch_bounded(raw, MAX_PACKETS_PER_POLLING_BATCH) {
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

    /// Verifies that `sid` belongs to a live polling session on peer replica `owner` before
    /// publishing any cluster relay message.
    async fn has_known_remote_session(&self, sid: &str, owner: &str) -> bool {
        if let Some(cache) = &self.session_cache {
            return cache
                .0
                .get(&polling_sid_cache_key(sid))
                .await
                .ok()
                .flatten()
                .is_some();
        }
        if !self.known_peers.lock().contains(owner) {
            return false;
        }
        if self.remote_polling_sessions.lock().contains_key(sid) {
            return true;
        }
        // Handle the brief race where a sibling replica just opened `sid` and its
        // `PollingSessionOpened` announcement is still in flight on the cluster bus.
        let deadline = tokio::time::Instant::now() + REMOTE_SESSION_INFLIGHT_WAIT;
        loop {
            let notified = self.polling_sessions_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.remote_polling_sessions.lock().contains_key(sid) {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.remote_polling_sessions.lock().contains_key(sid);
            }
        }
    }

    /// Asks the replica whose tag ends `sid` for the answer, waiting as long as a poll waits
    /// there, and a while more; a session no replica answers for is unknown.
    pub(super) async fn relay(&self, sid: &str, body: Option<String>) -> EngineAnswer {
        if !is_valid_session_id(sid) || !self.cluster_listening.load(Ordering::Acquire) {
            return unknown_session();
        }
        let own = self.bus.node_tag();
        let owner = &sid[32..64];
        if owner == own {
            return unknown_session();
        }
        if !self.has_known_remote_session(sid, owner).await {
            return unknown_session();
        }
        let request_id = Uuid::new_v4().to_string();
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let (answered_tx, mut answer_rx) = oneshot::channel();
        let Some(_pending) = PendingRelay::try_new(
            &self.relays,
            MAX_PENDING_RELAYS,
            request_id.clone(),
            accepted_tx,
            answered_tx,
        ) else {
            return EngineAnswer {
                status: StatusCode::SERVICE_UNAVAILABLE.as_u16(),
                content_type: "text/plain; charset=UTF-8".to_string(),
                body: "Too many relayed polling requests".to_string(),
            };
        };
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
        match self.bus.publish_cluster_counted(&request).await {
            Ok(Some(reached)) if reached <= 1 => {
                self.forget_remote_polling_session(sid);
                return unknown_session();
            }
            Err(_) => return unknown_session(),
            Ok(_) => {}
        }

        // Phase 1: wait briefly for the target replica to confirm it holds `sid` (or answer
        // directly), so crashed peers never hold an HTTP request open for the full ping window.
        let ack_wait = self.timings.relay_timeout.min(RELAY_ACK_TIMEOUT_CAP);
        let confirmed = tokio::select! {
            res = &mut answer_rx => {
                let ans = res.unwrap_or_else(|_| unknown_session());
                if is_unknown_session(&ans) {
                    self.forget_remote_polling_session(sid);
                }
                return ans;
            }
            ack = accepted_rx => ack.is_ok(),
            () = tokio::time::sleep(ack_wait) => false,
        };
        if !confirmed {
            self.forget_remote_polling_session(sid);
            return unknown_session();
        }

        // Phase 2: target replica confirmed ownership of `sid`; wait up to the poll/POST limit.
        let answer = tokio::time::timeout(waits, answer_rx)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_else(unknown_session);
        if is_unknown_session(&answer) {
            self.forget_remote_polling_session(sid);
        }
        answer
    }
}

/// What a poll is answered: what waits for it, or once something comes. The server pings every
/// ping interval, so a poll never waits longer; one waiting when the socket moves to a
/// WebSocket is let go with a noop, one superseded by a newer poll on the same session is let
/// go with a noop without consuming queued packets, and one waiting when it closes hears so.
pub(super) async fn poll(sock: &ConnectedSocket) -> EngineAnswer {
    let generation = sock.begin_poll();
    loop {
        let more = sock.wakeup.notified();
        tokio::pin!(more);
        more.as_mut().enable();
        if !sock.is_current_poll(generation) {
            return polling_answer(&[EnginePacket::Noop]);
        }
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

/// Parses a `\x1e`-separated polling POST batch up to `max_packets` entries, returning `None`
/// on any malformed/closing packet or when the batch exceeds `max_packets`.
pub(super) fn read_polling_batch_bounded(
    raw: &str,
    max_packets: usize,
) -> Option<Vec<EnginePacket>> {
    let mut packets = Vec::new();
    for piece in raw.split(ENGINE_IO_POLLING_SEPARATOR) {
        if packets.len() >= max_packets {
            return None;
        }
        packets.push(read_client_packet(piece)?);
    }
    Some(packets)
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
    let (out_tx, out_rx) =
        mpsc::channel::<EnginePacket>(server.limits.max_outbound_queue_len.max(1));
    let mut probing = upgrading.is_some();
    let sock = match upgrading {
        Some(sock) => sock,
        None => {
            let sock = server.open_socket(creds, SocketSink::WebSocket(out_tx.clone()));
            let _ = out_tx.try_send(server.open_packet(&sock.socket_id, Vec::new()));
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
                    if out_tx
                        .try_send(EnginePacket::Pong(Some("probe".to_string())))
                        .is_err()
                    {
                        break;
                    }
                    sock.send_engine(EnginePacket::Noop);
                }
                "5" => {
                    sock.move_to_websocket(out_tx.clone());
                    server.announce_polling_session_closed(&sock.socket_id);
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

#[cfg(test)]
mod tests {
    use super::super::{
        keep_readers_before, ConnectedSocket, EnginePacket, HandshakeCredentials, PendingRelay,
        SocketSink, MAX_PACKETS_PER_POLLING_BATCH,
    };
    use super::{is_valid_session_id, poll, read_polling_batch_bounded};
    use crate::protocol::ENGINE_IO_POLLING_SEPARATOR;
    use parking_lot::Mutex;
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::sync::oneshot;

    #[test]
    fn a_session_id_is_sixty_four_lower_case_hex_digits() {
        assert!(is_valid_session_id(&"0a".repeat(32)));
        for sid in [
            String::new(),
            "0a".repeat(31),
            "0A".repeat(32),
            "0a".repeat(33),
            format!("{}é{}", "a".repeat(31), "a".repeat(31)),
        ] {
            assert!(!is_valid_session_id(&sid), "{sid}");
        }
    }

    #[tokio::test]
    async fn concurrent_long_poll_supersedes_earlier_waiter_without_stealing_packets(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let sock = Arc::new(ConnectedSocket::new(
            "0a".repeat(32),
            HandshakeCredentials::default(),
            SocketSink::Polling(VecDeque::new()),
            16,
        ));
        let first_sock = Arc::clone(&sock);
        let first = tokio::spawn(async move { poll(&first_sock).await });
        // Yield until the first poll registers its wakeup and sleeps.
        tokio::task::yield_now().await;

        let second_sock = Arc::clone(&sock);
        let second = tokio::spawn(async move { poll(&second_sock).await });

        // Earlier poll must immediately release with a single Noop packet ("6").
        let first_answer = tokio::time::timeout(Duration::from_secs(2), first).await??;
        assert_eq!(first_answer.body, "6");

        // Queued packet is delivered to the newer active poll, never stolen by the superseded one.
        sock.send_engine(EnginePacket::Message("40".to_string()));
        let second_answer = tokio::time::timeout(Duration::from_secs(2), second).await??;
        assert_eq!(second_answer.body, "440");
        Ok(())
    }

    #[test]
    fn polling_batch_rejects_batches_above_packet_cap() {
        let sep = ENGINE_IO_POLLING_SEPARATOR.to_string();
        let at_limit = vec!["6"; MAX_PACKETS_PER_POLLING_BATCH].join(&sep);
        assert_eq!(
            read_polling_batch_bounded(&at_limit, MAX_PACKETS_PER_POLLING_BATCH).map(|v| v.len()),
            Some(MAX_PACKETS_PER_POLLING_BATCH)
        );
        let over_limit = vec!["6"; MAX_PACKETS_PER_POLLING_BATCH + 1].join(&sep);
        assert!(read_polling_batch_bounded(&over_limit, MAX_PACKETS_PER_POLLING_BATCH).is_none());
    }

    #[test]
    fn pending_relay_enforces_cap_and_releases_slot_on_drop() {
        let relays = Mutex::new(HashMap::new());
        let (a1, _) = oneshot::channel();
        let (r1, _) = oneshot::channel();
        let first = PendingRelay::try_new(&relays, 1, "req-1".to_string(), a1, r1);
        assert!(first.is_some());

        let (a2, _) = oneshot::channel();
        let (r2, _) = oneshot::channel();
        assert!(PendingRelay::try_new(&relays, 1, "req-2".to_string(), a2, r2).is_none());

        drop(first);
        let (a3, _) = oneshot::channel();
        let (r3, _) = oneshot::channel();
        assert!(PendingRelay::try_new(&relays, 1, "req-3".to_string(), a3, r3).is_some());
    }

    #[test]
    fn readers_before_evicts_oldest_when_at_capacity() {
        let mut kept = HashMap::new();
        let t0 = Instant::now();
        let entry = || {
            let mut m = HashMap::new();
            m.insert("r1".to_string(), HashSet::from(["id1".to_string()]));
            m
        };
        keep_readers_before(&mut kept, "old".to_string(), entry(), t0, 2);
        keep_readers_before(
            &mut kept,
            "mid".to_string(),
            entry(),
            t0 + Duration::from_secs(1),
            2,
        );
        keep_readers_before(
            &mut kept,
            "new".to_string(),
            entry(),
            t0 + Duration::from_secs(2),
            2,
        );
        assert_eq!(kept.len(), 2);
        assert!(!kept.contains_key("old"));
        assert!(kept.contains_key("mid"));
        assert!(kept.contains_key("new"));
    }

    #[test]
    fn foreign_cookie_websocket_upgrades_are_rejected_while_same_origin_and_cookieless_pass() {
        use super::is_foreign_cookie_websocket_upgrade;
        use http::{HeaderMap, HeaderValue, Uri};

        let uri = Uri::from_static("/realtime/socket?EIO=4&transport=websocket");

        // Same-site sibling subdomain (e.g. status.example.com -> app.example.com) with session cookie: rejected.
        let mut sibling = HeaderMap::new();
        sibling.insert("host", HeaderValue::from_static("app.example.com"));
        sibling.insert(
            "origin",
            HeaderValue::from_static("https://status.example.com"),
        );
        sibling.insert("sec-fetch-site", HeaderValue::from_static("same-site"));
        sibling.insert("cookie", HeaderValue::from_static("user-token=jwt-value"));
        assert!(is_foreign_cookie_websocket_upgrade(&sibling, &uri));

        // Null origin with cookie: rejected.
        let mut null_origin = HeaderMap::new();
        null_origin.insert("host", HeaderValue::from_static("app.example.com"));
        null_origin.insert("origin", HeaderValue::from_static("null"));
        null_origin.insert("cookie", HeaderValue::from_static("user-token=jwt-value"));
        assert!(is_foreign_cookie_websocket_upgrade(&null_origin, &uri));

        // HTTP -> HTTPS downgrade with cookie: rejected.
        let mut downgrade = HeaderMap::new();
        downgrade.insert("host", HeaderValue::from_static("app.example.com"));
        downgrade.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        downgrade.insert("origin", HeaderValue::from_static("http://app.example.com"));
        downgrade.insert("cookie", HeaderValue::from_static("user-token=jwt-value"));
        assert!(is_foreign_cookie_websocket_upgrade(&downgrade, &uri));

        // Same-origin HTTPS browser with cookie: allowed.
        let mut same = HeaderMap::new();
        same.insert("host", HeaderValue::from_static("app.example.com"));
        same.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        same.insert(
            "origin",
            HeaderValue::from_static("https://app.example.com"),
        );
        same.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        same.insert("cookie", HeaderValue::from_static("user-token=jwt-value"));
        assert!(!is_foreign_cookie_websocket_upgrade(&same, &uri));

        // Cookie-less / non-browser client: allowed.
        let mut cookieless = HeaderMap::new();
        cookieless.insert("host", HeaderValue::from_static("app.example.com"));
        cookieless.insert(
            "origin",
            HeaderValue::from_static("https://status.example.com"),
        );
        assert!(!is_foreign_cookie_websocket_upgrade(&cookieless, &uri));

        // Non-ASCII byte in a sibling cookie on the same Cookie header must not bypass CSWSH.
        let mut non_ascii = HeaderMap::new();
        non_ascii.insert("host", HeaderValue::from_static("app.example.com"));
        non_ascii.insert(
            "origin",
            HeaderValue::from_static("https://status.example.com"),
        );
        non_ascii.insert("sec-fetch-site", HeaderValue::from_static("same-site"));
        if let Ok(raw) = HeaderValue::from_bytes(b"pref=\xc3\xa9; user-token=jwt-value") {
            non_ascii.insert("cookie", raw);
            assert!(is_foreign_cookie_websocket_upgrade(&non_ascii, &uri));
        }
    }
}
