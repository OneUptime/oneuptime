//! Edit validation (`check_edit`) and policy feed wording for user overrides.

use super::*;

impl UserOverrideHooks {
    /// Holds an edit of `rows` to what may change, at the minute it is made (`checkEdit`): a
    /// time is moved, never taken away; nothing of one that has ended; no start that has
    /// passed; no time to the past; an end after the start; a cover who is not the person away;
    /// and no overlap from the time it adds. A time sent back as it is - to the minute, for
    /// every override the edit changes - is left as it was saved.
    pub(super) async fn check_edit(
        &self,
        update_by: &mut UpdateBy,
        rows: &[OverrideBefore],
        cover: Option<&str>,
    ) -> Result<(), DbError> {
        for key in ["startsAt", "endsAt"] {
            if update_by
                .data
                .get(key)
                .is_some_and(|value| ou_model_hooks::js::is_falsy(Some(value)))
            {
                return refuse(TIME_TAKEN_AWAY);
            }
        }
        let change = TimesChange::of(&update_by.data);
        let pressed_at = update_by.misc_data_props.get(END_NOW_PRESSED_AT);
        let now = pressed_at.and_then(moment_of).unwrap_or_else(Utc::now);
        for row in rows {
            if let Some(refusal) = edit_refusal((row.starts_at, row.ends_at), change, now) {
                return refuse(refusal);
            }
            let next = (
                change.starts_at.unwrap_or(row.starts_at),
                change.ends_at.unwrap_or(row.ends_at),
            );
            if next.0 >= next.1 {
                return refuse(END_AFTER_START);
            }
            if cover.is_some_and(|cover| cover.eq_ignore_ascii_case(&row.away_user_id)) {
                return refuse(COVERS_THEMSELVES);
            }
            if let (Some(pool), true) = (&self.pool, adds_time((row.starts_at, row.ends_at), next))
            {
                refuse_overlap(
                    pool,
                    &OverrideTimes {
                        id: Some(row.id),
                        project_id: row.project_id.clone(),
                        away_user_id: row.away_user_id.clone(),
                        policy_id: row.policy_id.clone(),
                        starts_at: next.0,
                        ends_at: next.1,
                    },
                    &update_by.props,
                )
                .await?;
            }
        }
        for (key, sent) in [("startsAt", change.starts_at), ("endsAt", change.ends_at)] {
            let Some(sent) = sent else {
                continue;
            };
            let unchanged = !rows.is_empty()
                && rows.iter().all(|row| {
                    let saved = if key == "startsAt" {
                        row.starts_at
                    } else {
                        row.ends_at
                    };
                    is_same_minute(sent, saved)
                });
            if unchanged {
                update_by.data.remove(key);
            }
        }
        Ok(())
    }

    /// The policy's feed and channels hear what an edit changed of an override
    /// (`addChangedFeedItem`).
    pub(super) async fn tell_changed(
        &self,
        service: &PgService,
        before: &OverrideBefore,
        after: &OverrideBefore,
        author: Option<&str>,
    ) {
        let Some(policy_id) = before.policy_id.as_deref() else {
            return;
        };
        let cover_changed = before.cover_user_id != after.cover_user_id;
        let start_changed = before.starts_at != after.starts_at;
        let end_changed = before.ends_at != after.ends_at;
        if !cover_changed && !start_changed && !end_changed {
            return;
        }
        let project_id = before.project_id.as_str();
        let (policy_name, policy_link) = self.policy_of(project_id, policy_id).await;
        let zones = self
            .timezones_of(
                &std::iter::once(before.away_user_id.as_str())
                    .chain(after.cover_user_id.as_deref())
                    .collect::<Vec<_>>(),
            )
            .await;
        let (from, until) = (
            Self::in_zones(after.starts_at, &zones),
            Self::in_zones(after.ends_at, &zones),
        );
        let away = self.person(service, &before.away_user_id, project_id).await;
        let cover = match &after.cover_user_id {
            Some(cover) => Some(self.person(service, cover, project_id).await),
            None => None,
        };
        let what = self
            .what_it_does(
                project_id,
                &away,
                after.cover_user_id.as_deref().zip(cover.as_ref()),
                (&from, &until),
                false,
            )
            .await;
        let mut changes: Vec<MarkdownText> = Vec::new();
        if cover_changed {
            changes.push(match &before.cover_user_id {
                Some(was) => {
                    let was = self.person(service, was, project_id).await;
                    md(&["who covers (it was **", "**)"], &[m(&was)])
                }
                None => md(
                    &["who covers (it was the next person in the rotation)"],
                    &[],
                ),
            });
        }
        if start_changed {
            let was = Self::in_zones(before.starts_at, &zones);
            changes.push(md(&["when it starts (it was **", "**)"], &[t(&was)]));
        }
        if end_changed {
            let was = Self::in_zones(before.ends_at, &zones);
            changes.push(md(&["when it ends (it was **", "**)"], &[t(&was)]));
        }
        let change_args: Vec<MarkdownArg<'_>> = changes.iter().map(MarkdownArg::Markdown).collect();
        let changed = FeedMarkdown::join(&change_args, "; ");
        let markdown = policy_sentence(
            "✏️ Changed a User Override Rule for user **",
            &away,
            (&policy_name, &policy_link),
            md(&["", " Changed: ", "."], &[m(&what), m(&changed)]),
        );
        self.write_feed(
            service,
            (project_id, policy_id),
            "UserOverrideChanged",
            markdown,
            author,
        )
        .await;
        // The channels hear the override as it is now; what it was stays in the feed.
        self.post_line(after, author, chat_text::override_changed)
            .await;
    }

    /// The policy's feed and channels hear of an override removed. When another override (such as
    /// a project-wide one) still covers the person for part of the time the removed override had
    /// left, both say who covers them now and until when.
    pub(super) async fn tell_removed(
        &self,
        service: &PgService,
        before: &OverrideBefore,
        author: Option<&str>,
    ) {
        let Some(policy_id) = before.policy_id.as_deref() else {
            return;
        };
        let project_id = before.project_id.as_str();
        let (policy_name, policy_link) = self.policy_of(project_id, policy_id).await;
        let away = self.person(service, &before.away_user_id, project_id).await;
        let still = match &self.pool {
            Some(pool) => still_covering_after_removal(pool, before, Utc::now()).await,
            None => None,
        };
        let rest = match &still {
            None => md(&["All alerts will be routed back to **", "**"], &[m(&away)]),
            Some(remaining) => {
                let cover_id = remaining.cover_user_id.map(|id| id.to_string());
                let zones = self
                    .timezones_of(
                        &std::iter::once(before.away_user_id.as_str())
                            .chain(cover_id.as_deref())
                            .collect::<Vec<_>>(),
                    )
                    .await;
                let until = Self::in_zones(remaining.ends_at, &zones);
                match cover_id.as_deref() {
                    Some(cover_id) => {
                        let cover = self.person(service, cover_id, project_id).await;
                        md(
                            &[
                                "Another override still routes alerts to **",
                                "** until **",
                                "**.",
                            ],
                            &[m(&cover), t(&until)],
                        )
                    }
                    None => md(
                        &[
                            "Another override still skips their turns until **",
                            "**, routing alerts to the next person in the rotation.",
                        ],
                        &[t(&until)],
                    ),
                }
            }
        };
        let markdown = policy_sentence(
            "❌ Removed a User Override Rule for user **",
            &away,
            (&policy_name, &policy_link),
            rest,
        );
        self.write_feed(
            service,
            (project_id, policy_id),
            "UserOverrideRemoved",
            markdown,
            author,
        )
        .await;
        match still {
            None => {
                self.post_line(before, author, |line, _| {
                    chat_text::override_removed(line.policy, line.person)
                })
                .await;
            }
            Some(remaining) => {
                let active = OverrideBefore {
                    cover_user_id: remaining.cover_user_id.map(|id| id.to_string()),
                    starts_at: remaining.starts_at,
                    ends_at: remaining.ends_at,
                    ..before.clone()
                };
                self.post_line(&active, author, chat_text::override_removed_still_covered)
                    .await;
            }
        }
    }
}

/// "<lead><person>** for the [On-Call Policy <name>](<link>). <rest>", as the policy's feed
/// writes each entry about an override.
pub(super) fn policy_sentence(
    lead: &str,
    person: &MarkdownText,
    (policy_name, policy_link): (&str, &str),
    rest: MarkdownText,
) -> MarkdownText {
    md(
        &[lead, "** for the [On-Call Policy ", "](", "). ", ""],
        &[m(person), t(policy_name), t(policy_link), m(&rest)],
    )
}
