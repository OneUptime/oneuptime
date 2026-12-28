//! Where a repository's lessons are kept (Node's `CodeRepositoryLessonStore`): in the cache
//! OneUptime shares between its servers (Valkey), under one key per project and repository, with
//! a time to live - no table holds them - and read back validated, each lesson its own
//! repository's and project's.

use std::cmp::Ordering;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use serde_json::Value;

use super::model::{
    create_lesson, decayed_confidence, is_expired, merge_or_reinforce, parse_lesson,
    rank_lessons_for_files, Lesson, LessonCandidate, RankedLesson, CONFIRMED_LESSON_TTL_DAYS,
    DEFAULT_LESSON_TTL_DAYS, MAX_LESSONS_PER_REPOSITORY,
};

/// The namespace the lessons are kept under (`CODE_REPOSITORY_LESSON_CACHE_NAMESPACE`).
pub const CODE_REPOSITORY_LESSON_CACHE_NAMESPACE: &str = "code-repository-lessons";

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// What recording candidates did (`RecordLessonsResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecordedLessons {
    /// Each lesson as it was kept.
    pub recorded: Vec<Lesson>,
    /// How many were new.
    pub added_count: usize,
    /// How many reinforced one already known.
    pub reinforced_count: usize,
    /// How many were dropped to keep at most the most allowed.
    pub evicted_count: usize,
}

/// A project's or a repository's id as a key holds it: trimmed, lower-case.
fn normalize_id(id: &str) -> String {
    id.trim().to_lowercase()
}

/// The key a repository's lessons are kept under (`getStorageKey`, in `GlobalCache`'s
/// `<namespace>-<key>`); none without both ids.
pub fn storage_key(project_id: &str, code_repository_id: &str) -> Option<String> {
    let (project_id, code_repository_id) =
        (normalize_id(project_id), normalize_id(code_repository_id));
    (!project_id.is_empty() && !code_repository_id.is_empty()).then(|| {
        format!("{CODE_REPOSITORY_LESSON_CACHE_NAMESPACE}-{project_id}:{code_repository_id}")
    })
}

/// The repositories' lessons, in the shared cache (`CodeRepositoryLessonStore`).
#[derive(Clone)]
pub struct LessonStore {
    cache: Arc<dyn CacheBackend>,
}

impl std::fmt::Debug for LessonStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LessonStore")
    }
}

impl LessonStore {
    /// The lessons kept in `cache`.
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        Self { cache }
    }

    /// The lessons kept for a repository, validated, each its own repository's and project's, at
    /// most [`MAX_LESSONS_PER_REPOSITORY`] (`readRawLessons`); none when the cache cannot be read.
    pub async fn read(&self, project_id: &str, code_repository_id: &str) -> Vec<Lesson> {
        let Some(key) = storage_key(project_id, code_repository_id) else {
            return Vec::new();
        };
        let raw = match self.cache.get(&key).await {
            Ok(Some(raw)) => raw,
            Ok(None) => return Vec::new(),
            Err(error) => {
                tracing::debug!("Code repository lessons: could not read {key}: {error}");
                return Vec::new();
            }
        };
        let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(&raw) else {
            return Vec::new();
        };
        let (project_id, code_repository_id) =
            (normalize_id(project_id), normalize_id(code_repository_id));
        entries
            .iter()
            .filter_map(parse_lesson)
            .filter(|lesson| {
                lesson.project_id == project_id && lesson.code_repository_id == code_repository_id
            })
            .take(MAX_LESSONS_PER_REPOSITORY)
            .collect()
    }

    /// Keeps a repository's lessons, for as long as its confirmed ones last when it has any
    /// (`writeRawLessons`). A failure is logged: lessons are never worth failing work for.
    async fn write(&self, project_id: &str, code_repository_id: &str, lessons: &[Lesson]) {
        let Some(key) = storage_key(project_id, code_repository_id) else {
            return;
        };
        let days = if lessons.iter().any(|lesson| lesson.human_confirmed) {
            CONFIRMED_LESSON_TTL_DAYS
        } else {
            DEFAULT_LESSON_TTL_DAYS
        };
        let kept: Vec<&Lesson> = lessons.iter().take(MAX_LESSONS_PER_REPOSITORY).collect();
        let Ok(value) = serde_json::to_string(&kept) else {
            return;
        };
        let ttl = DAY.saturating_mul(u32::try_from(days).unwrap_or(u32::MAX));
        if let Err(error) = self.cache.set(&key, value, ttl).await {
            tracing::debug!("Code repository lessons: could not keep {key}: {error}");
        }
    }

    /// Records candidates into a repository's lessons (`recordLessons`): each made a lesson,
    /// reinforcing the one of its fingerprint or joining them, at most
    /// [`MAX_LESSONS_PER_REPOSITORY`] kept.
    pub async fn record(
        &self,
        project_id: &str,
        code_repository_id: &str,
        candidates: &[LessonCandidate],
        now: DateTime<Utc>,
    ) -> RecordedLessons {
        let mut outcome = RecordedLessons::default();
        if storage_key(project_id, code_repository_id).is_none() || candidates.is_empty() {
            return outcome;
        }
        let mut current = self.read(project_id, code_repository_id).await;
        for candidate in candidates {
            let Some(created) = create_lesson(project_id, code_repository_id, candidate, now, None)
            else {
                continue;
            };
            let merged = merge_or_reinforce(&current, created, now, MAX_LESSONS_PER_REPOSITORY);
            current = merged.lessons;
            outcome.evicted_count += merged.evicted_count;
            if merged.was_reinforced {
                outcome.reinforced_count += 1;
            } else {
                outcome.added_count += 1;
            }
            outcome.recorded.push(merged.merged);
        }
        if !outcome.recorded.is_empty() {
            self.write(project_id, code_repository_id, &current).await;
        }
        outcome
    }

    /// A repository's lessons that have not expired, confirmed ones first, then the most
    /// confident, then the most recently learned (`listLessons`).
    pub async fn list(
        &self,
        project_id: &str,
        code_repository_id: &str,
        now: DateTime<Utc>,
    ) -> Vec<Lesson> {
        let mut lessons: Vec<Lesson> = self
            .read(project_id, code_repository_id)
            .await
            .into_iter()
            .filter(|lesson| !is_expired(lesson, now))
            .collect();
        lessons.sort_by(|a, b| {
            if a.human_confirmed != b.human_confirmed {
                return if a.human_confirmed {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            let confidence = decayed_confidence(b, now) - decayed_confidence(a, now);
            if confidence.abs() > 0.0001 {
                return confidence.partial_cmp(&0.0).unwrap_or(Ordering::Equal);
            }
            match b.last_reinforced_at.cmp(&a.last_reinforced_at) {
                Ordering::Equal => a.fingerprint.cmp(&b.fingerprint),
                other => other,
            }
        });
        lessons
    }

    /// A repository's lessons ranked for the files a task touches, at most `limit`
    /// (`getTopLessonsForFiles`).
    pub async fn top_for_files(
        &self,
        project_id: &str,
        code_repository_id: &str,
        file_paths: &[String],
        limit: usize,
        include_unmatched_files: bool,
        now: DateTime<Utc>,
    ) -> Vec<RankedLesson> {
        let lessons = self.list(project_id, code_repository_id, now).await;
        if lessons.is_empty() {
            return Vec::new();
        }
        rank_lessons_for_files(
            &lessons,
            file_paths,
            now,
            Some(limit),
            include_unmatched_files,
        )
    }
}
