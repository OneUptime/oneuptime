use super::super::*;
use super::InMemoryCoreStore;

#[async_trait]
impl ChannelStore for InMemoryCoreStore {
    async fn get_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<Option<NotificationChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .notification_channels
            .get(&(kind, id.to_ascii_lowercase()))
            .cloned())
    }

    async fn list_notification_channels_for_user(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<NotificationChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .notification_channels
            .values()
            .filter(|c| {
                c.project_id.eq_ignore_ascii_case(project_id)
                    && c.user_id.eq_ignore_ascii_case(user_id)
            })
            .cloned()
            .collect())
    }

    async fn upsert_notification_channel(
        &self,
        record: NotificationChannelRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .notification_channels
            .insert((record.kind, record.id.to_ascii_lowercase()), record);
        Ok(())
    }

    async fn verify_notification_channel(
        &self,
        record: NotificationChannelRecord,
    ) -> Result<(), DomainError> {
        self.upsert_notification_channel(record).await
    }

    async fn delete_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .notification_channels
            .remove(&(kind, id.to_ascii_lowercase()))
            .is_some())
    }

    async fn atomic_record_failed_verification_attempt(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        max_attempts: u32,
    ) -> Result<FailedAttemptIncrement, DomainError> {
        let mut guard = self.inner.write();
        let entry = guard
            .notification_channels
            .get_mut(&(kind, id.to_ascii_lowercase()))
            .ok_or_else(|| DomainError::NotFound("Channel not found.".to_string()))?;
        entry.verification_failed_attempts = entry.verification_failed_attempts.saturating_add(1);
        let burned = entry.verification_failed_attempts >= max_attempts;
        if burned {
            entry.verification_code_digest = None;
            entry.verification_code_expires_at_ms = None;
        }
        Ok(FailedAttemptIncrement {
            failed_attempts: entry.verification_failed_attempts,
            challenge_burned: burned,
        })
    }

    async fn take_off_verification_code(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        digest: &str,
    ) -> Result<bool, DomainError> {
        let mut guard = self.inner.write();
        let Some(channel) = guard
            .notification_channels
            .get_mut(&(kind, id.to_ascii_lowercase()))
            .filter(|channel| channel.verification_code_digest.as_deref() == Some(digest))
        else {
            return Ok(false);
        };
        channel.verification_code_digest = None;
        channel.verification_code_expires_at_ms = None;
        Ok(true)
    }

    async fn get_telegram_channel(
        &self,
        id: &str,
    ) -> Result<Option<TelegramChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .telegram_channels
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn replace_telegram_verification_token(
        &self,
        id: &str,
        current: &str,
        new: &str,
    ) -> Result<bool, DomainError> {
        let mut guard = self.inner.write();
        let Some(row) = guard
            .telegram_channels
            .get_mut(&id.to_ascii_lowercase())
            .filter(|row| !row.is_verified && row.verification_token == current)
        else {
            return Ok(false);
        };
        row.verification_token = new.to_string();
        Ok(true)
    }

    async fn get_testable_channel(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<Option<TestableChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .testable_channels
            .get(&(kind.to_ascii_lowercase(), id.to_ascii_lowercase()))
            .cloned())
    }

    async fn get_push_device(&self, id: &str) -> Result<Option<PushDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .push_devices
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_push_devices_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<PushDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .push_devices
            .values()
            .filter(|d| d.user_id.eq_ignore_ascii_case(user_id))
            .cloned()
            .collect())
    }

    async fn upsert_push_device(&self, device: PushDeviceRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .push_devices
            .insert(device.id.to_ascii_lowercase(), device);
        Ok(())
    }

    async fn change_push_device(
        &self,
        id: &str,
        change: PushDeviceChange,
    ) -> Result<bool, DomainError> {
        let mut guard = self.inner.write();
        let Some(device) = guard
            .push_devices
            .get_mut(&id.to_ascii_lowercase())
            .filter(|device| {
                change
                    .only_with_token
                    .as_ref()
                    .is_none_or(|token| *token == device.device_token)
                    && change
                        .only_while_verified
                        .is_none_or(|verified| verified == device.is_verified)
            })
        else {
            return Ok(false);
        };
        if let Some(token) = change.device_token {
            device.device_token = token;
        }
        if let Some(platform) = change.platform {
            device.platform = platform;
        }
        if change.device_name.is_some() {
            device.device_name = change.device_name;
        }
        if let Some(is_verified) = change.is_verified {
            device.is_verified = is_verified;
        }
        if let Some(is_enabled) = change.critical_alerts_enabled {
            device.critical_alerts_enabled = is_enabled;
        }
        if let Some(sound) = change.critical_alert_sound {
            device.critical_alert_sound = sound;
        }
        if let Some(volume) = change.critical_alert_volume {
            device.critical_alert_volume = volume;
        }
        Ok(true)
    }

    async fn delete_push_device(&self, id: &str) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .push_devices
            .remove(&id.to_ascii_lowercase())
            .is_some())
    }

    async fn list_custom_notification_channels(
        &self,
    ) -> Result<Vec<CustomNotificationChannelRecord>, DomainError> {
        Ok(self.inner.read().custom_notification_channels.clone())
    }

    async fn create_default_notification_rules_for_channel(
        &self,
        project_id: &str,
        _user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
    ) -> Result<u32, DomainError> {
        if kind == VerificationChannelKind::IncomingCallNumber {
            return Ok(0);
        }
        // Shift rules (on-call + off-call) plus at least one severity rule per ladder step
        // (or 1 immediate step when no custom ladder is configured).
        let channel_name = match kind {
            VerificationChannelKind::Email => "Email",
            VerificationChannelKind::Sms => "SMS",
            VerificationChannelKind::Call => "Call",
            VerificationChannelKind::WhatsApp => "WhatsApp",
            VerificationChannelKind::IncomingCallNumber => return Ok(0),
        };
        let project = self.get_project(project_id).await?;
        let ladder = project.and_then(|project| project.default_paging_ladder);
        let steps =
            ou_notifications::user_notification_rule_defaults::default_ladder_steps_for_channel(
                ladder.as_ref(),
                channel_name,
            )
            .map_or(1u32, |steps| u32::try_from(steps.len()).unwrap_or(u32::MAX));
        let added = steps.saturating_add(2);
        let mut guard = self.inner.write();
        if let Some(ch) = guard
            .notification_channels
            .get_mut(&(kind, channel_id.to_ascii_lowercase()))
        {
            if ch.referenced_by_rules_count == 0 {
                ch.referenced_by_rules_count = added;
            }
        }
        Ok(added)
    }

    async fn verify_matching_call_numbers_for_sms(
        &self,
        project_id: &str,
        user_id: &str,
        phone: &str,
    ) -> Result<u32, DomainError> {
        let target_digits: String = phone.chars().filter(char::is_ascii_digit).collect();
        if target_digits.is_empty() {
            return Ok(0);
        }
        let matching_ids: Vec<String> = {
            let mut guard = self.inner.write();
            let mut verified_ids = Vec::new();
            for ((kind, _), ch) in guard.notification_channels.iter_mut() {
                if *kind != VerificationChannelKind::Call
                    || ch.is_verified
                    || ch.is_added_by_admin
                    || !ch.project_id.eq_ignore_ascii_case(project_id)
                    || !ch.user_id.eq_ignore_ascii_case(user_id)
                {
                    continue;
                }
                let digits: String = ch.address.chars().filter(char::is_ascii_digit).collect();
                if digits == target_digits {
                    ch.is_verified = true;
                    ch.verification_code_digest = None;
                    ch.verification_code_expires_at_ms = None;
                    ch.verification_failed_attempts = 0;
                    verified_ids.push(ch.id.clone());
                }
            }
            verified_ids
        };
        for id in &matching_ids {
            let _ = self
                .create_default_notification_rules_for_channel(
                    project_id,
                    user_id,
                    VerificationChannelKind::Call,
                    id,
                )
                .await?;
        }
        Ok(u32::try_from(matching_ids.len()).unwrap_or(u32::MAX))
    }

    async fn get_notification_method_deletion_impact(
        &self,
        project_id: &str,
        user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
    ) -> Result<NotificationDeletionImpact, DomainError> {
        let guard = self.inner.read();
        let target = guard
            .notification_channels
            .get(&(kind, channel_id.to_ascii_lowercase()))
            .filter(|c| {
                c.project_id.eq_ignore_ascii_case(project_id)
                    && c.user_id.eq_ignore_ascii_case(user_id)
            })
            .ok_or_else(|| DomainError::NotFound("Notification method not found.".to_string()))?;
        let rules_deleted_count = target.referenced_by_rules_count;
        let mut remaining_verified = 0u32;
        let mut remaining_free_verified = false;
        for ((k, _), ch) in &guard.notification_channels {
            if *k == VerificationChannelKind::IncomingCallNumber
                || (*k == kind && ch.id.eq_ignore_ascii_case(channel_id))
                || !ch.project_id.eq_ignore_ascii_case(project_id)
                || !ch.user_id.eq_ignore_ascii_case(user_id)
            {
                continue;
            }
            if ch.is_verified {
                remaining_verified = remaining_verified.saturating_add(1);
                if *k == VerificationChannelKind::Email {
                    remaining_free_verified = true;
                }
            }
        }
        for dev in guard.push_devices.values() {
            if dev.project_id.eq_ignore_ascii_case(project_id)
                && dev.user_id.eq_ignore_ascii_case(user_id)
                && dev.is_verified
            {
                remaining_verified = remaining_verified.saturating_add(1);
                remaining_free_verified = true;
            }
        }
        let reachability = if remaining_verified == 0 {
            "NotReachable"
        } else if remaining_free_verified {
            "Reachable"
        } else {
            "DependsOnProjectSettings"
        };
        let coverage_lost_count = if remaining_verified == 0 && rules_deleted_count > 0 {
            1
        } else {
            0
        };
        Ok(NotificationDeletionImpact {
            rules_deleted_count,
            coverage_lost_count,
            verified_method_count_after_deletion: remaining_verified,
            reachability: reachability.to_string(),
            is_fallback_enabled: true,
            is_truncated: false,
        })
    }
}
