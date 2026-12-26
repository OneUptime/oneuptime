//! `PlatformStore` trait implementation for [`super::InMemoryPlatformStore`].

use super::*;

#[async_trait]
impl PlatformStore for InMemoryPlatformStore {
    async fn get_slo(&self, project_id: &str, slo_id: &str) -> StoreResult<Option<SloRecord>> {
        Ok(self
            .slos
            .read()
            .get(&(project_id.to_string(), slo_id.to_string()))
            .cloned())
    }

    async fn list_slos(&self, project_id: &str) -> StoreResult<Vec<SloRecord>> {
        Ok(self
            .slos
            .read()
            .values()
            .filter(|s| s.project_id == project_id)
            .cloned()
            .collect())
    }

    async fn list_burn_rate_rules(&self, slo_id: &str) -> StoreResult<Vec<SloBurnRateRuleRecord>> {
        Ok(self
            .burn_rate_rules
            .read()
            .get(slo_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn add_burn_rate_rules(&self, rules: Vec<SloBurnRateRuleRecord>) -> StoreResult<()> {
        let mut guard = self.burn_rate_rules.write();
        for rule in rules {
            guard.entry(rule.slo_id.clone()).or_default().push(rule);
        }
        Ok(())
    }

    async fn list_policy_tiers(
        &self,
        slo_id: &str,
    ) -> StoreResult<Vec<SloErrorBudgetPolicyTierRecord>> {
        Ok(self
            .policy_tiers
            .read()
            .get(slo_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn add_policy_tiers(
        &self,
        tiers: Vec<SloErrorBudgetPolicyTierRecord>,
    ) -> StoreResult<()> {
        let mut guard = self.policy_tiers.write();
        for tier in tiers {
            guard.entry(tier.slo_id.clone()).or_default().push(tier);
        }
        Ok(())
    }

    async fn find_status_page(&self, id_or_domain: &str) -> StoreResult<Option<StatusPageRecord>> {
        let needle = id_or_domain.trim();
        Ok(self
            .status_pages
            .read()
            .values()
            .find(|p| {
                p.id.eq_ignore_ascii_case(needle)
                    || p.domains
                        .iter()
                        .any(|d| d.full_domain.eq_ignore_ascii_case(needle))
            })
            .map(|page| StatusPageRecord {
                assets: BTreeMap::new(),
                asset_file_types: BTreeMap::new(),
                ..page.clone()
            }))
    }

    async fn status_page_content(&self, status_page_id: &str) -> StoreResult<StatusPageContent> {
        Ok(self
            .status_page_contents
            .read()
            .get(status_page_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn find_status_page_domains(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageDomainRecord>> {
        Ok(self
            .status_page_domains
            .read()
            .get(status_page_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn has_verified_status_page_custom_domain(
        &self,
        status_page_id: &str,
        normalized_host: &str,
    ) -> StoreResult<bool> {
        let key = status_page_id.to_ascii_lowercase();
        if let Some(entries) = self.status_page_verified_domains.read().get(&key) {
            return Ok(entries.iter().any(|(dom, cname, domain_ok)| {
                dom.eq_ignore_ascii_case(normalized_host) && *cname && *domain_ok
            }));
        }
        let domains_guard = self.status_page_domains.read();
        let matched = domains_guard
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(status_page_id))
            .flat_map(|(_, list)| list.iter())
            .any(|d| d.is_cname_verified && d.full_domain.eq_ignore_ascii_case(normalized_host));
        Ok(matched)
    }

    async fn get_status_page_master_page(
        &self,
        status_page_id: &str,
        include_customizations: bool,
        include_image_files: bool,
    ) -> StoreResult<Option<StatusPageMasterPageRecord>> {
        let key = status_page_id.to_ascii_lowercase();
        if let Some(mut record) = self.status_page_master_pages.read().get(&key).cloned() {
            if record.is_project_blocked {
                return Ok(None);
            }
            if !include_customizations {
                record.custom_css = None;
                record.custom_javascript = None;
                record.header_html = None;
                record.footer_html = None;
            }
            if !include_image_files {
                for img in [
                    &mut record.cover_image_file,
                    &mut record.logo_file,
                    &mut record.dark_theme_logo_file,
                    &mut record.favicon_file,
                ]
                .into_iter()
                .flatten()
                {
                    img.bytes = None;
                }
            }
            record.header_links.sort_by(|a, b| {
                (a.order.is_none(), a.order, &a.id).cmp(&(b.order.is_none(), b.order, &b.id))
            });
            record.footer_links.sort_by(|a, b| {
                (a.order.is_none(), a.order, &a.id).cmp(&(b.order.is_none(), b.order, &b.id))
            });
            return Ok(Some(record));
        }
        let page = self
            .status_pages
            .read()
            .values()
            .find(|p| p.id.eq_ignore_ascii_case(status_page_id))
            .cloned();
        let Some(page) = page else {
            return Ok(None);
        };
        let forms_guard = self.forms.read();
        let forms: Vec<StatusPageMasterPageForm> = page
            .embedded_form_ids
            .iter()
            .filter_map(|fid| {
                forms_guard
                    .values()
                    .find(|f| f.id.eq_ignore_ascii_case(fid))
                    .map(|f| StatusPageMasterPageForm {
                        id: f.id.clone(),
                        project_id: f.project_id.clone(),
                        is_enabled: f.is_enabled,
                        require_sign_in: f.require_sign_in,
                    })
            })
            .collect();
        let has_pw = page.master_password.is_some();
        Ok(Some(StatusPageMasterPageRecord {
            id: page.id,
            project_id: page.project_id,
            is_archived: page.is_archived,
            name: page.name,
            page_description: if page.description.is_empty() {
                None
            } else {
                Some(page.description)
            },
            is_public_status_page: page.is_public,
            enable_master_password: has_pw,
            has_master_password: has_pw,
            show_announcements_on_status_page: page.show_announcements,
            show_scheduled_maintenance_events_on_status_page: page
                .show_scheduled_maintenance_events,
            has_enabled_sso: u64::from(page.sso_enabled),
            forms,
            ..StatusPageMasterPageRecord::default()
        }))
    }

    async fn find_acme_challenge(&self, token: &str) -> StoreResult<Option<String>> {
        Ok(self.acme_challenges.read().get(token).cloned())
    }

    async fn find_status_page_badge(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageBadgeRecord>> {
        let pages = self.status_pages.read();
        let Some(page) = pages.get(status_page_id).filter(|page| !page.is_archived) else {
            return Ok(None);
        };
        Ok(self
            .badge_tokens
            .read()
            .get(status_page_id)
            .map(|token| StatusPageBadgeRecord {
                project_id: page.project_id.clone(),
                token: token.clone(),
            }))
    }

    async fn read_content(&self, _read: &ContentRead) -> StoreResult<Vec<NodeRow>> {
        Err(crate::PlatformError::ServiceUnavailable {
            message: CONTENTS_IN_POSTGRES_ONLY.to_string(),
            retry_after_secs: None,
        })
    }

    async fn get_subscriber(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberRecord>> {
        Ok(self.subscribers.read().get(subscriber_id).cloned())
    }

    async fn list_subscribers(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberRecord>> {
        Ok(self
            .subscribers
            .read()
            .values()
            .filter(|s| s.status_page_id == status_page_id)
            .cloned()
            .collect())
    }

    async fn upsert_subscriber(&self, subscriber: StatusPageSubscriberRecord) -> StoreResult<()> {
        let id = subscriber.id.clone();
        self.subscribers
            .write()
            .insert(id.clone(), subscriber.clone());
        let mut full_map = self.subscribers_full.write();
        if let Some(existing) = full_map.get_mut(&id) {
            existing.record = subscriber;
        } else {
            full_map.insert(id, StatusPageSubscriberFull::from_record(subscriber));
        }
        Ok(())
    }

    async fn get_subscriber_full(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberFull>> {
        if let Some(full) = self.subscribers_full.read().get(subscriber_id).cloned() {
            return Ok(Some(full));
        }
        Ok(self
            .subscribers
            .read()
            .get(subscriber_id)
            .cloned()
            .map(StatusPageSubscriberFull::from_record))
    }

    async fn list_subscribers_with(
        &self,
        status_page_id: &str,
        _column: &str,
        _contact: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberFull>> {
        let full_map = self.subscribers_full.read();
        let basic_map = self.subscribers.read();
        let mut out = Vec::new();
        for (id, rec) in basic_map.iter() {
            if rec.status_page_id == status_page_id {
                if let Some(full) = full_map.get(id) {
                    out.push(full.clone());
                } else {
                    out.push(StatusPageSubscriberFull::from_record(rec.clone()));
                }
            }
        }
        Ok(out)
    }

    async fn upsert_subscriber_full(
        &self,
        subscriber: StatusPageSubscriberFull,
    ) -> StoreResult<()> {
        self.subscribers
            .write()
            .insert(subscriber.record.id.clone(), subscriber.record.clone());
        self.subscribers_full
            .write()
            .insert(subscriber.record.id.clone(), subscriber);
        Ok(())
    }

    async fn soft_delete_subscriber(&self, subscriber_id: &str) -> StoreResult<()> {
        self.subscribers.write().remove(subscriber_id);
        self.subscribers_full.write().remove(subscriber_id);
        Ok(())
    }

    async fn atomic_unsubscribe_subscriber(
        &self,
        status_page_id: &str,
        subscriber_id: &str,
        unsubscribed_at: DateTime<Utc>,
    ) -> StoreResult<Option<UnsubscribedSubscriberOutcome>> {
        let mut basic = self.subscribers.write();
        let mut full = self.subscribers_full.write();
        let Some(rec) = basic.get_mut(subscriber_id) else {
            return Ok(None);
        };
        if !rec.status_page_id.eq_ignore_ascii_case(status_page_id) || rec.is_unsubscribed {
            return Ok(None);
        }
        rec.is_unsubscribed = true;
        if let Some(f) = full.get_mut(subscriber_id) {
            f.record.is_unsubscribed = true;
            f.unsubscribed_at = Some(unsubscribed_at);
        }
        Ok(Some(UnsubscribedSubscriberOutcome {
            subscriber_id: rec.id.clone(),
            project_id: rec.project_id.clone(),
            status_page_id: rec.status_page_id.clone(),
        }))
    }

    async fn get_subscriber_message_template(
        &self,
        status_page_id: &str,
        event_type: &str,
        method: &str,
    ) -> StoreResult<Option<SubscriberMessageTemplate>> {
        Ok(self
            .subscriber_message_templates
            .read()
            .get(&(
                status_page_id.to_string(),
                event_type.to_string(),
                method.to_string(),
            ))
            .filter(|template| !template.template_body.trim().is_empty())
            .cloned())
    }

    async fn get_status_page_subscriber_policy(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberPolicy>> {
        if let Some(mut policy) = self.subscriber_policies.read().get(status_page_id).cloned() {
            let count = self
                .subscribers
                .read()
                .values()
                .filter(|s| s.project_id == policy.project_id)
                .count() as u64;
            policy.project_subscriber_count = count;
            return Ok(Some(policy));
        }
        let Some(page) = self.status_pages.read().get(status_page_id).cloned() else {
            return Ok(None);
        };
        let count = self
            .subscribers
            .read()
            .values()
            .filter(|s| s.project_id == page.project_id)
            .count() as u64;
        Ok(Some(StatusPageSubscriberPolicy {
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            page_title: page
                .page_title
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| page.name.clone()),
            domains: page.domains.clone(),
            is_archived: page.is_archived,
            is_project_blocked: page.is_project_blocked,
            is_public_status_page: page.is_public,
            default_language: page.default_language.clone(),
            project_subscriber_count: count,
            ..StatusPageSubscriberPolicy::default()
        }))
    }

    async fn signed_in_status_page_reader(
        &self,
        status_page_id: &str,
        session_id: &str,
        private_user_id: &str,
    ) -> StoreResult<Option<String>> {
        Ok(self
            .status_page_private_sessions
            .read()
            .get(&(
                status_page_id.to_string(),
                session_id.to_string(),
                private_user_id.to_string(),
            ))
            .cloned())
    }

    async fn find_status_page_notice_recipients(
        &self,
        status_page_id: &str,
        _creator_user_id: Option<&str>,
    ) -> StoreResult<Vec<NoticeRecipient>> {
        Ok(self
            .status_page_notice_recipients
            .read()
            .get(status_page_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn find_status_page_name(&self, status_page_id: &str) -> StoreResult<Option<String>> {
        Ok(self
            .subscriber_policies
            .read()
            .get(status_page_id)
            .map(|policy| policy.page_title.clone()))
    }

    async fn get_scheduled_maintenance(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<ScheduledMaintenanceRecord>> {
        Ok(self
            .maintenances
            .read()
            .get(&(project_id.to_string(), id.to_string()))
            .cloned())
    }

    async fn list_scheduled_maintenances(
        &self,
        project_id: &str,
    ) -> StoreResult<Vec<ScheduledMaintenanceRecord>> {
        Ok(self
            .maintenances
            .read()
            .values()
            .filter(|m| m.project_id == project_id)
            .cloned()
            .collect())
    }

    async fn find_attachment_holder(
        &self,
        owner: AttachmentOwner,
        id: &str,
    ) -> StoreResult<Option<AttachmentHolder>> {
        Ok(self
            .attachment_holders
            .read()
            .get(&(owner, id.to_string()))
            .cloned())
    }

    async fn get_file(&self, file_id: &str) -> StoreResult<Option<StoredFile>> {
        Ok(self.files.read().get(file_id).cloned())
    }

    async fn images_of(
        &self,
        owner: ImageOwner,
        owner_id: &str,
        names: &[&str],
    ) -> StoreResult<BTreeMap<String, StoredFile>> {
        let kept = match owner {
            ImageOwner::StatusPage => {
                let pages = self.status_pages.read();
                let page = pages.get(owner_id);
                page.map(|page| (page.assets.clone(), page.asset_file_types.clone()))
            }
            ImageOwner::Dashboard => {
                let dashboards = self.dashboards.read();
                let dashboard = dashboards.get(owner_id);
                dashboard.map(|dash| (dash.assets.clone(), dash.asset_file_types.clone()))
            }
        };
        let (mut assets, mut file_types) = kept.unwrap_or_default();
        assets.retain(|name, _| names.contains(&name.as_str()));
        let mut images = BTreeMap::new();
        for (name, bytes) in assets {
            let image = StoredFile {
                name: name.clone(),
                file_type: file_types.remove(&name).unwrap_or_default(),
                bytes,
                ..StoredFile::default()
            };
            images.insert(name, image);
        }
        Ok(images)
    }

    async fn find_form_by_share_key(&self, share_key: &str) -> StoreResult<Option<FormRecord>> {
        Ok(self
            .forms
            .read()
            .values()
            .find(|f| f.share_key.eq_ignore_ascii_case(share_key))
            .cloned())
    }

    async fn find_form_by_custom_domain(&self, domain: &str) -> StoreResult<Option<FormRecord>> {
        let host = domain.split(':').next().unwrap_or(domain).trim();
        Ok(self
            .forms
            .read()
            .values()
            .find(|form| {
                let mut domains = form.domains.iter();
                domains.any(|domain| domain.full_domain.eq_ignore_ascii_case(host))
            })
            .cloned())
    }

    async fn get_form(&self, form_id: &str) -> StoreResult<Option<FormRecord>> {
        Ok(self.forms.read().get(form_id).cloned())
    }

    async fn get_follow_up(
        &self,
        record_type: &str,
        record_id: &str,
    ) -> StoreResult<Option<FormFollowUpRecord>> {
        Ok(self
            .follow_ups
            .read()
            .get(&(record_type.to_string(), record_id.to_string()))
            .cloned())
    }

    async fn create_follow_up(&self, record: FormFollowUpRecord) -> StoreResult<()> {
        let key = (record.record_type.clone(), record.record_id.clone());
        self.follow_up_created_at
            .write()
            .entry(key.clone())
            .or_insert_with(Utc::now);
        self.follow_ups.write().insert(key, record);
        Ok(())
    }

    async fn add_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        self.change_follow_up(detail, |record| {
            record
                .followers
                .insert(follower.id.clone(), follower.email.clone());
        });
        let token = follower.access_token.as_deref().unwrap_or_default();
        self.set_follow_up_follower_token(&follower.id, token).await
    }

    async fn remove_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        self.change_follow_up(detail, |record| {
            record.followers.remove(&follower.id);
        });
        Ok(())
    }

    async fn add_follow_up_message(
        &self,
        detail: &FormFollowUpDetail,
        message: &Value,
    ) -> StoreResult<()> {
        self.change_follow_up(detail, |record| record.replies.push(message.clone()));
        Ok(())
    }

    async fn set_follow_up_follower_token(
        &self,
        follower_id: &str,
        access_token: &str,
    ) -> StoreResult<()> {
        self.follower_tokens
            .write()
            .insert(follower_id.to_string(), access_token.to_string());
        Ok(())
    }

    async fn find_form_follow_up_by_id(
        &self,
        form_id: &str,
        submission_or_record_id: &str,
    ) -> StoreResult<Option<FormFollowUpDetail>> {
        let follow_ups = self.follow_ups.read();
        let tokens = self.follower_tokens.read();
        let created_map = self.follow_up_created_at.read();
        let found = follow_ups.values().find(|rec| {
            rec.form_id.eq_ignore_ascii_case(form_id)
                && rec.record_id.eq_ignore_ascii_case(submission_or_record_id)
        });
        Ok(found.map(|rec| {
            let created_at = created_map
                .get(&(rec.record_type.clone(), rec.record_id.clone()))
                .copied()
                .unwrap_or_else(Utc::now);
            in_memory_follow_up_detail(rec, &tokens, created_at)
        }))
    }

    async fn find_form_follow_up_by_follower(
        &self,
        form_id: &str,
        follower_id: &str,
    ) -> StoreResult<Option<(FormFollowUpDetail, FormFollowerRecord)>> {
        let follow_ups = self.follow_ups.read();
        let tokens = self.follower_tokens.read();
        let created_map = self.follow_up_created_at.read();
        for rec in follow_ups.values() {
            if !rec.form_id.eq_ignore_ascii_case(form_id) {
                continue;
            }
            if let Some((fid, _)) = rec
                .followers
                .iter()
                .find(|(fid, _)| fid.eq_ignore_ascii_case(follower_id))
            {
                let created_at = created_map
                    .get(&(rec.record_type.clone(), rec.record_id.clone()))
                    .copied()
                    .unwrap_or_else(Utc::now);
                let detail = in_memory_follow_up_detail(rec, &tokens, created_at);
                if let Some(follower) = detail
                    .followers
                    .iter()
                    .find(|f| f.id.eq_ignore_ascii_case(fid))
                    .cloned()
                {
                    return Ok(Some((detail, follower)));
                }
            }
        }
        Ok(None)
    }

    async fn list_requests_of_visitor(
        &self,
        form_id: &str,
        email: &str,
        all: bool,
    ) -> StoreResult<Vec<VisitorRequest>> {
        let created_map = self.follow_up_created_at.read();
        let mut listed = Vec::new();
        for rec in self.follow_ups.read().values() {
            let is_following = rec
                .followers
                .values()
                .any(|follower| follower.eq_ignore_ascii_case(email));
            if !rec.form_id.eq_ignore_ascii_case(form_id) || !(all || is_following) {
                continue;
            }
            let created_at = created_map
                .get(&(rec.record_type.clone(), rec.record_id.clone()))
                .copied()
                .unwrap_or_else(Utc::now);
            let last_message_at = rec
                .replies
                .last()
                .and_then(|reply| reply.get("createdAt").and_then(Value::as_str))
                .and_then(|at| at.parse().ok());
            listed.push(VisitorRequest {
                submission_id: rec.record_id.clone(),
                record_type: rec.record_type.clone(),
                record_id: rec.record_id.clone(),
                title: None,
                answers: rec.answers.clone(),
                created_at,
                last_activity_at: last_message_at.unwrap_or(created_at),
                is_following,
            });
        }
        listed.sort_by_key(|request| std::cmp::Reverse(request.created_at));
        listed.truncate(usize::from(VisitorRequest::LISTED));
        Ok(listed)
    }

    async fn get_form_security_settings(&self, form_id: &str) -> StoreResult<FormSecuritySettings> {
        Ok(self
            .form_settings
            .read()
            .get(form_id)
            .copied()
            .unwrap_or_default())
    }

    async fn find_active_form_private_user_session(
        &self,
        form_id: &str,
        session_id: &str,
        private_user_id: &str,
        require_sso_for_login: bool,
        now: DateTime<Utc>,
    ) -> StoreResult<Option<ActiveFormPrivateUserSession>> {
        let sessions = self.form_sessions.read();
        let found = sessions.values().find(|s| {
            s.session_id.eq_ignore_ascii_case(session_id)
                && s.form_id.eq_ignore_ascii_case(form_id)
                && s.private_user_id.eq_ignore_ascii_case(private_user_id)
                && !s.is_revoked
                && !s.is_login_code
                && s.refresh_token_expires_at > now
                && (!require_sso_for_login || s.is_sso_session)
        });
        Ok(found.map(|s| ActiveFormPrivateUserSession {
            session_id: s.session_id.clone(),
            private_user_id: s.private_user_id.clone(),
            email: s.email.trim().to_ascii_lowercase(),
        }))
    }

    async fn get_security_case(
        &self,
        project_id: &str,
        case_id: &str,
    ) -> StoreResult<Option<SecurityCaseRecord>> {
        Ok(self
            .security_cases
            .read()
            .get(&(project_id.to_string(), case_id.to_string()))
            .cloned())
    }

    async fn list_security_cases(&self, project_id: &str) -> StoreResult<Vec<SecurityCaseRecord>> {
        Ok(self
            .security_cases
            .read()
            .values()
            .filter(|c| c.project_id == project_id)
            .cloned()
            .collect())
    }

    async fn upsert_security_case(&self, record: SecurityCaseRecord) -> StoreResult<()> {
        self.security_cases
            .write()
            .insert((record.project_id.clone(), record.id.clone()), record);
        Ok(())
    }

    async fn get_playbook_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> StoreResult<Option<SecurityPlaybookRunRecord>> {
        Ok(self
            .playbook_runs
            .read()
            .get(&(project_id.to_string(), run_id.to_string()))
            .cloned())
    }

    async fn cas_playbook_run(
        &self,
        expected_version: u64,
        expected_status: PlaybookRunStatus,
        mut updated: SecurityPlaybookRunRecord,
    ) -> StoreResult<bool> {
        let mut guard = self.playbook_runs.write();
        let key = (updated.project_id.clone(), updated.id.clone());
        let Some(current) = guard.get(&key) else {
            return Ok(false);
        };
        if current.version != expected_version || current.status != expected_status {
            return Ok(false);
        }
        updated.version = expected_version.saturating_add(1);
        guard.insert(key, updated);
        Ok(true)
    }

    async fn upsert_playbook_run(&self, record: SecurityPlaybookRunRecord) -> StoreResult<()> {
        self.playbook_runs
            .write()
            .insert((record.project_id.clone(), record.id.clone()), record);
        Ok(())
    }

    async fn get_blocklist_feed(
        &self,
        feed_id: &str,
    ) -> StoreResult<Option<SecurityBlocklistFeedRecord>> {
        Ok(self.blocklist_feeds.read().get(feed_id).cloned())
    }

    async fn upsert_blocklist_feed(&self, record: SecurityBlocklistFeedRecord) -> StoreResult<()> {
        self.blocklist_feeds
            .write()
            .insert(record.id.clone(), record);
        Ok(())
    }

    async fn record_blocklist_feed_fetch(
        &self,
        feed_id: &str,
        fetched_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        if let Some(feed) = self.blocklist_feeds.write().get_mut(feed_id) {
            feed.fetch_count = feed.fetch_count.saturating_add(1);
            feed.last_fetched_at = Some(fetched_at);
        }
        Ok(())
    }

    async fn get_data_source(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<DataSourceRecord>> {
        Ok(self
            .data_sources
            .read()
            .get(&(project_id.to_string(), id.to_string()))
            .cloned())
    }

    async fn find_dashboard(&self, id_or_domain: &str) -> StoreResult<Option<DashboardRecord>> {
        let needle = id_or_domain.trim().to_ascii_lowercase();
        let guard = self.dashboards.read();
        let found = guard.get(id_or_domain).or_else(|| {
            guard.values().find(|d| {
                d.id.eq_ignore_ascii_case(&needle)
                    || d.custom_domain
                        .as_deref()
                        .is_some_and(|dom| dom.eq_ignore_ascii_case(&needle))
            })
        });
        Ok(found.map(|dashboard| DashboardRecord {
            assets: BTreeMap::new(),
            asset_file_types: BTreeMap::new(),
            ..dashboard.clone()
        }))
    }

    async fn update_status_page_master_password(
        &self,
        status_page_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        if let Some(page) = self.status_pages.write().get_mut(status_page_id) {
            page.master_password = Some(secret);
        }
        Ok(())
    }

    async fn update_dashboard_master_password(
        &self,
        dashboard_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        if let Some(dash) = self.dashboards.write().get_mut(dashboard_id) {
            dash.master_password = Some(secret);
        }
        Ok(())
    }

    async fn find_calendar_feed_by_token_hash(
        &self,
        kind: CalendarFeedKind,
        token_hash: &str,
    ) -> StoreResult<Option<(CalendarFeedRecord, bool)>> {
        let guard = self.calendar_feeds.read();
        for feed in guard.values().filter(|f| f.kind == kind) {
            if feed.token_hash == token_hash {
                return Ok(Some((feed.clone(), false)));
            }
            if feed.previous_token_hash.as_deref() == Some(token_hash) {
                return Ok(Some((feed.clone(), true)));
            }
        }
        Ok(None)
    }

    async fn find_calendar_feed_by_scope(
        &self,
        kind: CalendarFeedKind,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> StoreResult<Option<CalendarFeedRecord>> {
        Ok(self
            .calendar_feeds
            .read()
            .values()
            .find(|f| {
                f.kind == kind
                    && f.project_id == project_id
                    && (user_id.is_none() || f.user_id.as_deref() == user_id)
                    && (schedule_id.is_none() || f.schedule_id.as_deref() == schedule_id)
            })
            .cloned())
    }

    async fn upsert_calendar_feed(&self, feed: CalendarFeedRecord) -> StoreResult<()> {
        self.calendar_feeds.write().insert(feed.id.clone(), feed);
        Ok(())
    }

    async fn record_calendar_feed_fetch(&self, fetched: &CalendarFeedRecord) -> StoreResult<()> {
        if let Some(kept) = self.calendar_feeds.write().get_mut(&fetched.id) {
            kept.fetch_count = fetched.fetch_count;
            kept.last_fetched_at = fetched.last_fetched_at;
            kept.last_fetched_client = fetched.last_fetched_client.clone();
            kept.last_render_truncated = fetched.last_render_truncated;
        }
        Ok(())
    }

    /// In memory nobody is a member of a project: membership is kept in the database.
    async fn list_member_project_ids(&self, _user_id: &str) -> StoreResult<Vec<String>> {
        Ok(Vec::new())
    }

    /// In memory a person can hold a shift on the seeded schedules
    /// ([`InMemoryPlatformStore::seed_calendar_schedule`]) of `project_ids` they have a shift
    /// on, and every project is nameless.
    async fn list_user_shift_schedules(
        &self,
        user_id: &str,
        project_ids: &[String],
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
    ) -> StoreResult<Vec<UserShiftSchedule>> {
        let seeded = self.calendar_schedules.read();
        Ok(project_ids
            .iter()
            .flat_map(|project_id| {
                seeded
                    .get(project_id)
                    .into_iter()
                    .flatten()
                    .filter(|segments| {
                        segments
                            .shifts
                            .iter()
                            .any(|shift| shift.user_id.eq_ignore_ascii_case(user_id))
                    })
                    .map(|segments| UserShiftSchedule {
                        project_id: project_id.clone(),
                        project_name: None,
                        schedule: CalendarFeedSchedule {
                            id: segments.schedule_id.clone(),
                            shift_config_version: segments.shift_config_version,
                            name: segments.schedule_name.clone(),
                            timezone: segments.schedule_timezone.clone(),
                        },
                    })
            })
            .collect())
    }

    /// In memory every owner and project exists, and a schedule is one seeded
    /// ([`InMemoryPlatformStore::seed_calendar_schedule`]): a personal feed's are those its
    /// owner has a shift on, a project feed's every one, by name.
    async fn read_calendar_feed_facts(
        &self,
        feed: &CalendarFeedRecord,
        schedule_filter: Option<&str>,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
    ) -> StoreResult<CalendarFeedFacts> {
        let seeded = self
            .calendar_schedules
            .read()
            .get(&feed.project_id)
            .cloned()
            .unwrap_or_default();
        let info = |segments: &ScheduleSegments| CalendarFeedSchedule {
            id: segments.schedule_id.clone(),
            shift_config_version: segments.shift_config_version,
            name: segments.schedule_name.clone(),
            timezone: segments.schedule_timezone.clone(),
        };
        let mut schedules: Vec<CalendarFeedSchedule> = match feed.kind {
            CalendarFeedKind::ScheduledMaintenanceProject => Vec::new(),
            CalendarFeedKind::OnCallSchedule => seeded
                .iter()
                .filter(|segments| feed.schedule_id.as_deref() == Some(&segments.schedule_id))
                .map(info)
                .collect(),
            CalendarFeedKind::OnCallProject => seeded.iter().map(info).collect(),
            CalendarFeedKind::OnCallUser => {
                let owner = feed.user_id.as_deref().unwrap_or_default();
                seeded
                    .iter()
                    .filter(|segments| {
                        segments
                            .shifts
                            .iter()
                            .any(|shift| shift.user_id.eq_ignore_ascii_case(owner))
                    })
                    .filter(|segments| schedule_filter.is_none_or(|id| segments.schedule_id == id))
                    .map(info)
                    .collect()
            }
        };
        schedules.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        Ok(CalendarFeedFacts {
            owner_exists: true,
            owner_timezone: None,
            project_exists: true,
            project_name: None,
            filter_schedule_name: schedule_filter.and_then(|id| {
                seeded
                    .iter()
                    .find(|segments| segments.schedule_id == id)
                    .map(|segments| segments.schedule_name.clone())
            }),
            schedules,
        })
    }

    async fn materialize_calendar_schedules(
        &self,
        project_id: &str,
        schedules: &[CalendarFeedSchedule],
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<ScheduleSegments>> {
        self.calendar_materializations
            .fetch_add(1, Ordering::SeqCst);
        let seeded = self
            .calendar_schedules
            .read()
            .get(project_id)
            .cloned()
            .unwrap_or_default();
        Ok(schedules
            .iter()
            .map(|schedule| {
                seeded
                    .iter()
                    .find(|segments| segments.schedule_id == schedule.id)
                    .cloned()
                    .unwrap_or_else(|| ScheduleSegments {
                        schedule_id: schedule.id.clone(),
                        schedule_name: schedule.name.clone(),
                        schedule_timezone: schedule.timezone.clone(),
                        project_id: project_id.to_string(),
                        shift_config_version: schedule.shift_config_version,
                        last_modified_at: now,
                        truncated: false,
                        shifts: Vec::new(),
                        envelope: Vec::new(),
                        envelope_truncated: false,
                    })
            })
            .collect())
    }

    async fn read_project_name(&self, project_id: &str) -> StoreResult<Option<String>> {
        if let Some(name) = self.project_names.read().get(project_id).cloned() {
            return Ok((!name.is_empty()).then_some(name));
        }
        if let Some(cal) = self.team_maintenance_calendars.read().get(project_id) {
            if !cal.project_name.is_empty() {
                return Ok(Some(cal.project_name.clone()));
            }
        }
        Ok(None)
    }

    async fn read_team_maintenance_calendar(
        &self,
        project_id: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<TeamMaintenanceCalendarData> {
        let project_name = self
            .read_project_name(project_id)
            .await?
            .unwrap_or_default();
        if let Some(seeded) = self
            .team_maintenance_calendars
            .read()
            .get(project_id)
            .cloned()
        {
            let mut events: Vec<TeamMaintenanceCalendarEvent> = seeded
                .events
                .into_iter()
                .filter(|ev| {
                    let effective_end = ev.ends_at.unwrap_or(ev.starts_at);
                    ev.starts_at <= window_end && effective_end >= window_start
                })
                .collect();
            events.sort_by(|a, b| a.starts_at.cmp(&b.starts_at).then_with(|| a.id.cmp(&b.id)));
            let is_truncated =
                seeded.is_truncated || events.len() > MAINTENANCE_CALENDAR_MAX_EVENTS;
            events.truncate(MAINTENANCE_CALENDAR_MAX_EVENTS);
            return Ok(TeamMaintenanceCalendarData {
                project_name: if seeded.project_name.is_empty() {
                    project_name
                } else {
                    seeded.project_name
                },
                events,
                is_truncated,
            });
        }
        let status_pages = self.status_pages.read();
        let mut events: Vec<TeamMaintenanceCalendarEvent> = self
            .maintenances
            .read()
            .values()
            .filter(|m| {
                m.project_id == project_id && m.starts_at <= window_end && m.ends_at >= window_start
            })
            .map(|m| TeamMaintenanceCalendarEvent {
                id: m.id.clone(),
                title: m.title.clone(),
                description: (!m.description.is_empty()).then(|| m.description.clone()),
                starts_at: m.starts_at,
                ends_at: Some(m.ends_at),
                state_name: (!m.current_state_name.is_empty())
                    .then(|| m.current_state_name.clone()),
                is_called_off: false,
                created_at: Some(m.updated_at),
                updated_at: Some(m.updated_at),
                version: Some(1),
                monitors: Vec::new(),
                status_pages: m
                    .status_page_ids
                    .iter()
                    .filter_map(|id| status_pages.get(id).map(|sp| sp.name.clone()))
                    .collect(),
                labels: Vec::new(),
            })
            .collect();
        events.sort_by(|a, b| a.starts_at.cmp(&b.starts_at).then_with(|| a.id.cmp(&b.id)));
        let is_truncated = events.len() > MAINTENANCE_CALENDAR_MAX_EVENTS;
        events.truncate(MAINTENANCE_CALENDAR_MAX_EVENTS);
        Ok(TeamMaintenanceCalendarData {
            project_name,
            events,
            is_truncated,
        })
    }

    async fn find_short_link(&self, short_id: &str) -> StoreResult<Option<ShortLinkRecord>> {
        Ok(self.short_links.read().get(short_id).cloned())
    }

    async fn delete_short_link(&self, short_id: &str) -> StoreResult<()> {
        self.short_links.write().remove(short_id);
        Ok(())
    }

    async fn topology_service_map(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_service_map(
            &items,
            &rels,
            project_id,
            range_start,
            generated_at,
        ))
    }

    async fn topology_infrastructure(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_infrastructure(
            &items,
            &rels,
            project_id,
            range_start,
            generated_at,
        ))
    }

    async fn topology_collection_page(
        &self,
        project_id: &str,
        req: &TopologyCollectionRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        Ok(evaluate_collection_page(
            &items,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_collection_search(
        &self,
        project_id: &str,
        req: &TopologyCollectionSearchRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        Ok(evaluate_collection_search(
            &items,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity(
        &self,
        project_id: &str,
        req: &TopologyEntityRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity_connections(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity_all_time(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity_all_time(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity_all_time_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity_all_time_connections(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }
}
