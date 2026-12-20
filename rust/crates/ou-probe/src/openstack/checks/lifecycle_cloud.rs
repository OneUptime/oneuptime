//! OpenStack lifecycle check cloud client, owned-resource tracking, and janitor.

use super::*;

// =========================================================================
// Lifecycle Cloud & Owned Resource (`OpenStackLifecycleCloud.ts`)
// =========================================================================

pub(super) const MAX_FAULT_LENGTH: usize = 1000;
pub(super) const WRITE_TIMEOUT_IN_MS: u64 = 60_000;
pub(super) const READ_TIMEOUT_IN_MS: u64 = 30_000;
pub(super) const TOKEN_RENEWAL_MARGIN_IN_MS: i64 = 2 * 60_000;

pub fn bound_fault_message(msg: &str) -> String {
    let trimmed = msg.trim();
    if trimmed.chars().count() <= MAX_FAULT_LENGTH {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(MAX_FAULT_LENGTH - 1).collect();
        out.push('…');
        out
    }
}

#[derive(Debug, Clone)]
pub(super) enum LifecycleErr {
    Refused(String),
    Fault(OpenStackCheckFault),
}

pub(super) fn fault_err(
    source: &str,
    message: impl Into<String>,
    code: Option<u16>,
) -> LifecycleErr {
    LifecycleErr::Fault(OpenStackCheckFault {
        source: source.to_string(),
        code,
        message: bound_fault_message(&message.into()),
    })
}

pub(super) fn source_of_service(service: OpenStackServiceType) -> &'static str {
    match service {
        OpenStackServiceType::Identity => "keystone",
        OpenStackServiceType::Compute => "nova",
        OpenStackServiceType::Network => "neutron",
        OpenStackServiceType::Volume => "cinder",
        OpenStackServiceType::Image => "glance",
        _ => "probe",
    }
}

pub(super) fn transport_err_to_fault(
    err: &OpenStackTransportError,
    url: &str,
    source: &str,
) -> LifecycleErr {
    if let OpenStackTransportError::Api {
        status, message, ..
    } = err
    {
        return fault_err(source, message.clone(), Some(*status));
    }
    let (host, port) = host_port_of(url).unwrap_or_else(|| (url.to_string(), 443));
    let classified = classify_openstack_error(err, &host, port);
    fault_err("probe", classified.message, None)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckResourceKind {
    Server,
    Volume,
    FloatingIp,
    SecurityGroup,
}

impl CheckResourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Volume => "volume",
            Self::FloatingIp => "floating_ip",
            Self::SecurityGroup => "security_group",
        }
    }

    fn name_part(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Volume => "volume",
            Self::FloatingIp => "fip",
            Self::SecurityGroup => "sg",
        }
    }
}

#[derive(Debug, Clone)]
pub struct OpenStackOwnedResource {
    pub kind: CheckResourceKind,
    pub id: String,
    pub name: String,
    pub run_id: String,
    pub age_in_ms: i64,
    pub row: Value,
}

impl OpenStackOwnedResource {
    fn from_create(kind: CheckResourceKind, id: String, name: String, run_id: String) -> Self {
        Self {
            kind,
            id,
            name,
            run_id,
            age_in_ms: 0,
            row: json!({}),
        }
    }

    pub fn from_row(
        kind: CheckResourceKind,
        row: &Value,
        check_key: &str,
        project_id: &str,
        now_ms: i64,
    ) -> Option<Self> {
        let name = if kind == CheckResourceKind::FloatingIp {
            row.get("description")
        } else {
            row.get("name")
        }
        .and_then(Value::as_str)?;
        let parsed = parse_openstack_check_name(name)?;
        if parsed.check_key != check_key || parsed.part != kind.name_part() {
            return None;
        }
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?
            .to_string();

        for owner_key in ["tenant_id", "project_id", "os-vol-tenant-attr:tenant_id"] {
            if let Some(owner) = row
                .get(owner_key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if owner != project_id {
                    return None;
                }
            }
        }

        let created_at = parse_openstack_utc_ms(
            row.get("created")
                .or_else(|| row.get("created_at"))
                .and_then(Value::as_str),
        )
        .unwrap_or(0);
        let made_at = parsed.started_at_ms.max(created_at);

        Some(Self {
            kind,
            id,
            name: name.to_string(),
            run_id: parsed.run_id,
            age_in_ms: now_ms - made_at,
            row: row.clone(),
        })
    }
}

#[derive(Debug, Clone)]
pub(super) struct LifecycleEndpoints {
    pub(super) identity: String,
    pub(super) compute: String,
    pub(super) network: String,
    pub(super) volume: Option<String>,
    pub(super) image: Option<String>,
}

pub(super) type RefusalFn = Arc<dyn Fn(&OpenStackToken) -> Option<String> + Send + Sync>;

pub(super) struct OpenStackLifecycleCloud {
    pub(super) region_name: String,
    pub(super) transport: Arc<dyn OpenStackTransport>,
    pub(super) clock: Arc<dyn OpenStackClock>,
    pub(super) session: Arc<OpenStackKeystoneSession>,
    pub(super) endpoints: LifecycleEndpoints,
    pub(super) user_agent: String,
    pub(super) get_refusal: RefusalFn,
    pub(super) os_profiler_key: Option<String>,
    pub(super) random_uuid: Arc<dyn Fn() -> String + Send + Sync>,
    pub(super) hard_stop_at: i64,
    pub(super) clients: Mutex<HashMap<OpenStackServiceType, Arc<OpenStackServiceClient>>>,
    pub(super) writes: Mutex<Vec<(String, String)>>,
    pub(super) trace_base_id: Mutex<Option<String>>,
}

impl OpenStackLifecycleCloud {
    pub(super) fn has_volume_service(&self) -> bool {
        self.endpoints.volume.is_some()
    }

    pub(super) fn request_count(&self) -> usize {
        let reads: usize = self
            .clients
            .lock()
            .values()
            .map(|c| c.request_count())
            .sum();
        reads + self.writes.lock().len()
    }

    pub(super) fn write_count(&self) -> usize {
        self.writes.lock().len()
    }

    pub(super) fn begin_trace(&self) -> Option<String> {
        if self.os_profiler_key.is_none() {
            *self.trace_base_id.lock() = None;
            return None;
        }
        let base = (self.random_uuid)();
        let tid = read_openstack_trace_id(&base);
        *self.trace_base_id.lock() = Some(base);
        tid
    }

    pub(super) fn end_trace(&self) {
        *self.trace_base_id.lock() = None;
    }

    pub(super) fn base_url_of(&self, service: OpenStackServiceType) -> &str {
        match service {
            OpenStackServiceType::Identity => &self.endpoints.identity,
            OpenStackServiceType::Compute => &self.endpoints.compute,
            OpenStackServiceType::Network => &self.endpoints.network,
            OpenStackServiceType::Volume => self.endpoints.volume.as_deref().unwrap_or(""),
            OpenStackServiceType::Image => self.endpoints.image.as_deref().unwrap_or(""),
            _ => "",
        }
    }

    pub(super) fn client_of(&self, service: OpenStackServiceType) -> Arc<OpenStackServiceClient> {
        let mut guard = self.clients.lock();
        if let Some(existing) = guard.get(&service) {
            return Arc::clone(existing);
        }
        let mut headers = BTreeMap::new();
        if service == OpenStackServiceType::Volume {
            headers.insert(
                "OpenStack-API-Version".to_string(),
                format!("volume {CINDER_MICROVERSION}"),
            );
        }
        let client = Arc::new(OpenStackServiceClient::new(OpenStackServiceClientOptions {
            service,
            region_name: self.region_name.clone(),
            base_url: self.base_url_of(service).to_string(),
            transport: Arc::clone(&self.transport),
            clock: Arc::clone(&self.clock),
            deadline_at: self.hard_stop_at,
            session: Arc::clone(&self.session),
            user_agent: self.user_agent.clone(),
            request_timeout_in_ms: Some(READ_TIMEOUT_IN_MS),
            headers,
            page_size: None,
            usual_answer_in_ms: None,
        }));
        guard.insert(service, Arc::clone(&client));
        client
    }

    pub(super) async fn list_of(
        &self,
        service: OpenStackServiceType,
        read: &str,
        path: &str,
        key: &str,
        paging: OpenStackPaging,
        query: OpenStackQuery,
    ) -> Result<Vec<Value>, LifecycleErr> {
        let client = self.client_of(service);
        client
            .list(OpenStackListOptions {
                read: read.to_string(),
                path: path.to_string(),
                key: key.to_string(),
                paging,
                query,
                id_field: None,
                url: None,
            })
            .await
            .map(|a| a.items)
            .map_err(|e| {
                transport_err_to_fault(&e, self.base_url_of(service), source_of_service(service))
            })
    }

    pub(super) async fn reads_rows(&self, read: &AdminOnlyRead) -> Result<bool, LifecycleErr> {
        let client = self.client_of(read.service);
        let query: OpenStackQuery = read
            .query
            .iter()
            .map(|(k, v)| ((*k).to_string(), OpenStackQueryValue::str(*v)))
            .collect();
        match client
            .get(OpenStackGetOptions {
                read: read.read.to_string(),
                path: Some(read.path.to_string()),
                query,
                ..Default::default()
            })
            .await
        {
            Ok(ans) => Ok(ans
                .body
                .get(read.key)
                .and_then(Value::as_array)
                .is_some_and(|rows| !rows.is_empty())),
            Err(OpenStackTransportError::Api {
                kind: OpenStackApiErrorKind::Refused | OpenStackApiErrorKind::Absent,
                ..
            }) => Ok(false),
            Err(err) => Err(transport_err_to_fault(
                &err,
                self.base_url_of(read.service),
                source_of_service(read.service),
            )),
        }
    }

    pub(super) async fn get_one(
        &self,
        service: OpenStackServiceType,
        read: &str,
        path: &str,
        key: &str,
    ) -> Result<Option<Value>, OpenStackTransportError> {
        let client = self.client_of(service);
        match client
            .get(OpenStackGetOptions {
                read: read.to_string(),
                path: Some(path.to_string()),
                ..Default::default()
            })
            .await
        {
            Ok(ans) => match ans.body.get(key) {
                Some(v) if v.is_object() => Ok(Some(v.clone())),
                _ => Err(OpenStackTransportError::Api {
                    kind: OpenStackApiErrorKind::Malformed,
                    status: 200,
                    url: format!("{}{path}", self.base_url_of(service)),
                    message: format!("Asked for {read}, and the answer did not hold it."),
                }),
            },
            Err(OpenStackTransportError::Api {
                kind: OpenStackApiErrorKind::Absent,
                ..
            }) => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub(super) async fn list_servers(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Compute,
            "servers",
            "/servers/detail",
            "servers",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    pub(super) async fn list_volumes(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Volume,
            "volumes",
            "/volumes/detail",
            "volumes",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    pub(super) async fn list_floating_ips(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Network,
            "floating IPs",
            "/floatingips",
            "floatingips",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    pub(super) async fn list_security_groups(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Network,
            "security groups",
            "/security-groups",
            "security_groups",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    pub(super) async fn list_flavors(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Compute,
            "flavors",
            "/flavors/detail",
            "flavors",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    pub(super) async fn list_images(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Image,
            "images",
            "/images",
            "images",
            OpenStackPaging::Next,
            vec![("status".to_string(), OpenStackQueryValue::str("active"))],
        )
        .await
    }

    pub(super) async fn list_networks(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Network,
            "networks",
            "/networks",
            "networks",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    pub(super) async fn get_server(
        &self,
        id: &str,
    ) -> Result<Option<Value>, OpenStackTransportError> {
        self.get_one(
            OpenStackServiceType::Compute,
            "the server",
            &format!("/servers/{}", encode_uri_component(id)),
            "server",
        )
        .await
    }

    pub(super) async fn get_volume(
        &self,
        id: &str,
    ) -> Result<Option<Value>, OpenStackTransportError> {
        self.get_one(
            OpenStackServiceType::Volume,
            "the volume",
            &format!("/volumes/{}", encode_uri_component(id)),
            "volume",
        )
        .await
    }

    pub(super) async fn get_floating_ip(
        &self,
        id: &str,
    ) -> Result<Option<Value>, OpenStackTransportError> {
        self.get_one(
            OpenStackServiceType::Network,
            "the floating IP",
            &format!("/floatingips/{}", encode_uri_component(id)),
            "floatingip",
        )
        .await
    }

    pub(super) async fn get_port_of_server(
        &self,
        server_id: &str,
    ) -> Result<Option<Value>, LifecycleErr> {
        let ports = self
            .list_of(
                OpenStackServiceType::Network,
                "the server's port",
                "/ports",
                "ports",
                OpenStackPaging::Links,
                vec![("device_id".to_string(), OpenStackQueryValue::str(server_id))],
            )
            .await?;
        Ok(ports.into_iter().next())
    }

    pub(super) async fn get_volume_messages(
        &self,
        volume_id: &str,
    ) -> Result<Vec<String>, LifecycleErr> {
        let mut msgs = self
            .list_of(
                OpenStackServiceType::Volume,
                "what Cinder said about the volume",
                "/messages",
                "messages",
                OpenStackPaging::Links,
                vec![(
                    "resource_uuid".to_string(),
                    OpenStackQueryValue::str(volume_id),
                )],
            )
            .await?;
        msgs.sort_by(|a, b| {
            let ca = a.get("created_at").and_then(Value::as_str).unwrap_or("");
            let cb = b.get("created_at").and_then(Value::as_str).unwrap_or("");
            cb.cmp(ca)
        });
        Ok(msgs
            .into_iter()
            .filter_map(|m| {
                m.get("user_message")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .collect())
    }

    pub(super) async fn get_attach_action_message(
        &self,
        server_id: &str,
    ) -> Result<Option<String>, LifecycleErr> {
        let actions = self
            .list_of(
                OpenStackServiceType::Compute,
                "what Nova did to the server",
                &format!(
                    "/servers/{}/os-instance-actions",
                    encode_uri_component(server_id)
                ),
                "instanceActions",
                OpenStackPaging::Links,
                Vec::new(),
            )
            .await?;
        Ok(actions.into_iter().find_map(|a| {
            if a.get("action").and_then(Value::as_str) == Some("attach_volume") {
                a.get("message")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            } else {
                None
            }
        }))
    }

    pub(super) async fn token_for_write(&self) -> Result<OpenStackToken, LifecycleErr> {
        let mut token = self.session.get_token();
        if let Some(exp) = token.expires_at {
            if exp - self.clock.now_ms() < TOKEN_RENEWAL_MARGIN_IN_MS {
                let _ = self.session.renew(&token.id).await;
                token = self.session.get_token();
            }
        }
        if let Some(refusal) = (self.get_refusal)(&token) {
            return Err(LifecycleErr::Refused(refusal));
        }
        Ok(token)
    }

    pub(super) async fn write(
        &self,
        service: OpenStackServiceType,
        method: &str,
        path: &str,
        body: Option<Value>,
        also_fine: &[u16],
    ) -> Result<OpenStackHttpResponse, LifecycleErr> {
        let token = self.token_for_write().await?;
        let url = format!("{}{path}", self.base_url_of(service));
        self.writes.lock().push((method.to_string(), url.clone()));

        let mut headers = self.client_of(service).headers_snapshot();
        if body.is_some() {
            headers.insert("Content-Type".to_string(), "application/json".to_string());
        }
        headers.insert("Accept".to_string(), "application/json".to_string());
        headers.insert("User-Agent".to_string(), self.user_agent.clone());
        headers.insert("X-Auth-Token".to_string(), token.id);
        if let (Some(ref key), Some(ref trace_id)) =
            (&self.os_profiler_key, self.trace_base_id.lock().clone())
        {
            headers.extend(get_openstack_trace_headers(key, trace_id));
        }

        let remaining = (self.hard_stop_at - self.clock.now_ms()).max(1_000) as u64;
        let resp = self
            .transport
            .send(OpenStackHttpRequest {
                method: method.to_string(),
                url: url.clone(),
                headers,
                body: body.map(|v| v.to_string()),
                timeout_in_ms: WRITE_TIMEOUT_IN_MS.min(remaining),
            })
            .await
            .map_err(|e| transport_err_to_fault(&e, &url, source_of_service(service)))?;

        if (200..300).contains(&resp.status) || also_fine.contains(&resp.status) {
            return Ok(resp);
        }

        Err(fault_err(
            source_of_service(service),
            read_error_message(&resp.body).unwrap_or_else(|| format!("HTTP {}", resp.status)),
            Some(resp.status),
        ))
    }

    pub(super) fn read_created_body(
        resp: &OpenStackHttpResponse,
        key: &str,
        source: &str,
    ) -> Result<Value, LifecycleErr> {
        let parsed: Option<Value> = serde_json::from_str(&resp.body).ok();
        let item = parsed.as_ref().and_then(|v| v.get(key));
        if let Some(obj) =
            item.filter(|v| v.is_object() && v.get("id").and_then(Value::as_str).is_some())
        {
            return Ok(obj.clone());
        }
        Err(fault_err(
            source,
            "It accepted the request, and its answer does not say what was made.",
            Some(resp.status),
        ))
    }

    pub(super) async fn create_security_group(
        &self,
        name: String,
        run_id: String,
    ) -> Result<OpenStackOwnedResource, LifecycleErr> {
        let resp = self
            .write(
                OpenStackServiceType::Network,
                "POST",
                "/security-groups",
                Some(json!({
                    "security_group": {
                        "name": name,
                        "description": "Made by OneUptime's lifecycle check, and deleted when the run ends. Lets a ping in.",
                    }
                })),
                &[],
            )
            .await?;
        let row = Self::read_created_body(&resp, "security_group", "neutron")?;
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok(OpenStackOwnedResource::from_create(
            CheckResourceKind::SecurityGroup,
            id,
            name,
            run_id,
        ))
    }

    pub(super) async fn allow_ping(&self, sg: &OpenStackOwnedResource) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Network,
                "POST",
                "/security-group-rules",
                Some(json!({
                    "security_group_rule": {
                        "security_group_id": sg.id,
                        "direction": "ingress",
                        "ethertype": "IPv4",
                        "protocol": "icmp",
                        "remote_ip_prefix": "0.0.0.0/0",
                    }
                })),
                &[],
            )
            .await?;
        Ok(())
    }

    pub(super) async fn create_server(
        &self,
        name: String,
        run_id: String,
        flavor_id: &str,
        image_id: &str,
        network_id: &str,
        sg: Option<&OpenStackOwnedResource>,
    ) -> Result<OpenStackOwnedResource, LifecycleErr> {
        let mut server_obj = json!({
            "name": name,
            "flavorRef": flavor_id,
            "imageRef": image_id,
            "networks": [{ "uuid": network_id }],
            "metadata": { "oneuptime-lifecycle-check": run_id },
        });
        if let (Some(sg), Some(map)) = (sg, server_obj.as_object_mut()) {
            map.insert("security_groups".to_string(), json!([{ "name": sg.name }]));
        }
        let resp = self
            .write(
                OpenStackServiceType::Compute,
                "POST",
                "/servers",
                Some(json!({ "server": server_obj })),
                &[],
            )
            .await?;
        let row = Self::read_created_body(&resp, "server", "nova")?;
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok(OpenStackOwnedResource::from_create(
            CheckResourceKind::Server,
            id,
            name,
            run_id,
        ))
    }

    pub(super) async fn create_floating_ip(
        &self,
        name: String,
        run_id: String,
        network_id: &str,
        port_id: &str,
    ) -> Result<(OpenStackOwnedResource, String), LifecycleErr> {
        let resp = self
            .write(
                OpenStackServiceType::Network,
                "POST",
                "/floatingips",
                Some(json!({
                    "floatingip": {
                        "floating_network_id": network_id,
                        "port_id": port_id,
                        "description": name,
                    }
                })),
                &[],
            )
            .await?;
        let row = Self::read_created_body(&resp, "floatingip", "neutron")?;
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let addr = row
            .get("floating_ip_address")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok((
            OpenStackOwnedResource::from_create(CheckResourceKind::FloatingIp, id, name, run_id),
            addr,
        ))
    }

    pub(super) async fn create_volume(
        &self,
        name: String,
        run_id: String,
        size_in_gib: u64,
        volume_type: Option<&str>,
    ) -> Result<OpenStackOwnedResource, LifecycleErr> {
        let mut vol_obj = json!({
            "name": name,
            "size": size_in_gib,
            "description": "Made by OneUptime's lifecycle check.",
        });
        if let (Some(vt), Some(map)) = (volume_type, vol_obj.as_object_mut()) {
            if !vt.is_empty() {
                map.insert("volume_type".to_string(), Value::String(vt.to_string()));
            }
        }
        let resp = self
            .write(
                OpenStackServiceType::Volume,
                "POST",
                "/volumes",
                Some(json!({ "volume": vol_obj })),
                &[],
            )
            .await?;
        let row = Self::read_created_body(&resp, "volume", "cinder")?;
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok(OpenStackOwnedResource::from_create(
            CheckResourceKind::Volume,
            id,
            name,
            run_id,
        ))
    }

    pub(super) async fn attach_volume(
        &self,
        server: &OpenStackOwnedResource,
        volume: &OpenStackOwnedResource,
    ) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Compute,
                "POST",
                &format!(
                    "/servers/{}/os-volume_attachments",
                    encode_uri_component(&server.id)
                ),
                Some(json!({ "volumeAttachment": { "volumeId": volume.id } })),
                &[],
            )
            .await?;
        Ok(())
    }

    pub(super) async fn detach_volume(
        &self,
        server: &OpenStackOwnedResource,
        volume: &OpenStackOwnedResource,
    ) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Compute,
                "DELETE",
                &format!(
                    "/servers/{}/os-volume_attachments/{}",
                    encode_uri_component(&server.id),
                    encode_uri_component(&volume.id)
                ),
                None,
                &[404],
            )
            .await?;
        Ok(())
    }

    pub(super) async fn delete_volume(
        &self,
        volume: &OpenStackOwnedResource,
    ) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Volume,
                "DELETE",
                &format!("/volumes/{}", encode_uri_component(&volume.id)),
                None,
                &[404],
            )
            .await?;
        Ok(())
    }

    pub(super) async fn delete_floating_ip(
        &self,
        fip: &OpenStackOwnedResource,
    ) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Network,
                "DELETE",
                &format!("/floatingips/{}", encode_uri_component(&fip.id)),
                None,
                &[404],
            )
            .await?;
        Ok(())
    }

    pub(super) async fn delete_server(
        &self,
        server: &OpenStackOwnedResource,
    ) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Compute,
                "DELETE",
                &format!("/servers/{}", encode_uri_component(&server.id)),
                None,
                &[404],
            )
            .await?;
        Ok(())
    }

    pub(super) async fn delete_security_group(
        &self,
        sg: &OpenStackOwnedResource,
    ) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Network,
                "DELETE",
                &format!("/security-groups/{}", encode_uri_component(&sg.id)),
                None,
                &[404],
            )
            .await?;
        Ok(())
    }
}

// =========================================================================
// Lifecycle Janitor (`OpenStackCheckJanitor.ts`)
// =========================================================================

pub(super) const JANITOR_SERVER_GONE_WAIT_IN_MS: i64 = 60_000;
pub(super) const JANITOR_VOLUME_FREE_WAIT_IN_MS: i64 = 60_000;
pub(super) const JANITOR_SWEEP_POLL_IN_MS: u64 = 5_000;
pub(super) const VOLUME_IN_USE_STATUSES: [&str; 4] =
    ["in-use", "attaching", "detaching", "reserved"];

pub(super) struct OwnedListing {
    pub(super) owned: Vec<OpenStackOwnedResource>,
    pub(super) other_server_count: usize,
    pub(super) other_volume_count: usize,
}

pub(super) async fn list_owned_resources(
    cloud: &OpenStackLifecycleCloud,
    check_key: &str,
    project_id: &str,
    clock: &dyn OpenStackClock,
) -> Result<OwnedListing, LifecycleErr> {
    let servers: Vec<Value> = cloud
        .list_servers()
        .await?
        .into_iter()
        .filter(|r| r.get("status").and_then(Value::as_str) != Some("DELETED"))
        .collect();
    let volumes = if cloud.has_volume_service() {
        cloud.list_volumes().await?
    } else {
        Vec::new()
    };
    let fips = cloud.list_floating_ips().await?;
    let sgs = cloud.list_security_groups().await?;
    let now = clock.now_ms();

    let owned_of = |kind: CheckResourceKind, rows: &[Value]| -> Vec<OpenStackOwnedResource> {
        rows.iter()
            .filter_map(|r| OpenStackOwnedResource::from_row(kind, r, check_key, project_id, now))
            .collect()
    };

    let owned_fips = owned_of(CheckResourceKind::FloatingIp, &fips);
    let owned_servers = owned_of(CheckResourceKind::Server, &servers);
    let owned_volumes = owned_of(CheckResourceKind::Volume, &volumes);
    let owned_sgs = owned_of(CheckResourceKind::SecurityGroup, &sgs);

    let other_server_count = servers.len().saturating_sub(owned_servers.len());
    let other_volume_count = volumes.len().saturating_sub(owned_volumes.len());

    let mut owned = Vec::new();
    owned.extend(owned_fips);
    owned.extend(owned_servers);
    owned.extend(owned_volumes);
    owned.extend(owned_sgs);

    Ok(OwnedListing {
        owned,
        other_server_count,
        other_volume_count,
    })
}

pub(super) fn attached_server_ids(row: &Value) -> Vec<String> {
    row.get("attachments")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    a.get("server_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn err_msg(err: &LifecycleErr) -> &str {
    match err {
        LifecycleErr::Refused(m) => m,
        LifecycleErr::Fault(f) => &f.message,
    }
}

pub(super) async fn remove_owned_resources(
    cloud: &OpenStackLifecycleCloud,
    clock: &dyn OpenStackClock,
    resources: &[OpenStackOwnedResource],
    all_owned: &[OpenStackOwnedResource],
) -> OpenStackLifecycleJanitorResult {
    let mut removed = Vec::new();
    let mut errors = Vec::new();
    let mut remaining_count = 0usize;

    let note = |removed: &mut Vec<OpenStackCheckRemovedResource>, res: &OpenStackOwnedResource| {
        removed.push(OpenStackCheckRemovedResource {
            kind: res.kind.as_str().to_string(),
            id: res.id.clone(),
            name: res.name.clone(),
            age_in_minutes: (res.age_in_ms.max(0) as f64 / 60_000.0).round() as u64,
        });
    };

    for fip in resources
        .iter()
        .filter(|r| r.kind == CheckResourceKind::FloatingIp)
    {
        match cloud.delete_floating_ip(fip).await {
            Ok(()) => note(&mut removed, fip),
            Err(err) => {
                remaining_count += 1;
                errors.push(format!("Could not delete {}: {}", fip.name, err_msg(&err)));
            }
        }
    }

    let mut deleted_servers = Vec::new();
    for srv in resources
        .iter()
        .filter(|r| r.kind == CheckResourceKind::Server)
    {
        match cloud.delete_server(srv).await {
            Ok(()) => {
                deleted_servers.push(srv);
                note(&mut removed, srv);
            }
            Err(err) => {
                remaining_count += 1;
                errors.push(format!("Could not delete {}: {}", srv.name, err_msg(&err)));
            }
        }
    }

    let servers_gone_by = clock.now_ms() + JANITOR_SERVER_GONE_WAIT_IN_MS;
    for srv in deleted_servers {
        while clock.now_ms() < servers_gone_by {
            match cloud.get_server(&srv.id).await {
                Ok(None) => break,
                Ok(Some(row)) if row.get("status").and_then(Value::as_str) == Some("DELETED") => {
                    break;
                }
                Ok(_) => clock.sleep(JANITOR_SWEEP_POLL_IN_MS).await,
                Err(_) => break,
            }
        }
    }

    let owned_server_ids: HashSet<&str> = all_owned
        .iter()
        .filter(|r| r.kind == CheckResourceKind::Server)
        .map(|r| r.id.as_str())
        .collect();

    for vol in resources
        .iter()
        .filter(|r| r.kind == CheckResourceKind::Volume)
    {
        if let Some(stranger) = attached_server_ids(&vol.row)
            .into_iter()
            .find(|sid| !owned_server_ids.contains(sid.as_str()))
        {
            remaining_count += 1;
            errors.push(format!(
                "{} is attached to server {stranger}, which this check did not make, so it was left as it is.",
                vol.name
            ));
            continue;
        }

        let free_by = clock.now_ms() + JANITOR_VOLUME_FREE_WAIT_IN_MS;
        let mut row: Option<Value> = Some(vol.row.clone());
        let mut poll_err: Option<String> = None;

        while let Some(ref cur) = row {
            let st = cur.get("status").and_then(Value::as_str).unwrap_or("");
            if !VOLUME_IN_USE_STATUSES.contains(&st) || clock.now_ms() >= free_by {
                break;
            }
            clock.sleep(JANITOR_SWEEP_POLL_IN_MS).await;
            match cloud.get_volume(&vol.id).await {
                Ok(next) => row = next,
                Err(e) => {
                    poll_err = Some(e.to_string());
                    break;
                }
            }
        }

        if let Some(msg) = poll_err {
            remaining_count += 1;
            errors.push(format!("Could not delete {}: {msg}", vol.name));
            continue;
        }
        let Some(ref cur) = row else {
            note(&mut removed, vol);
            continue;
        };
        let st = cur.get("status").and_then(Value::as_str).unwrap_or("");
        if VOLUME_IN_USE_STATUSES.contains(&st) {
            remaining_count += 1;
            continue;
        }
        match cloud.delete_volume(vol).await {
            Ok(()) => note(&mut removed, vol),
            Err(err) => {
                remaining_count += 1;
                errors.push(format!("Could not delete {}: {}", vol.name, err_msg(&err)));
            }
        }
    }

    for sg in resources
        .iter()
        .filter(|r| r.kind == CheckResourceKind::SecurityGroup)
    {
        match cloud.delete_security_group(sg).await {
            Ok(()) => note(&mut removed, sg),
            Err(LifecycleErr::Fault(ref f)) if f.code == Some(409) => {
                remaining_count += 1;
            }
            Err(err) => {
                remaining_count += 1;
                errors.push(format!("Could not delete {}: {}", sg.name, err_msg(&err)));
            }
        }
    }

    OpenStackLifecycleJanitorResult {
        removed,
        remaining_count,
        errors,
    }
}
