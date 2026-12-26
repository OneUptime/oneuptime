//! The stacks of a window of profiles, read from ClickHouse: the heaviest of them with their
//! frames, and what all the window's samples hold together
//! (`ProfileAggregationService.buildHeaviestStacksSelect`, `buildWindowTotalQuery`).
//!
//! A busy service has far more different stacks in an hour than one read takes, so a share is
//! never one of the stacks read: [`WindowTotals`] and [`FunctionTotals`] are sums of every sample.

use crate::profile_frames::ProfileFrame;
use chrono::{DateTime, Utc};
use ou_db_ch::{
    de_u64_from_str_or_num, format_clickhouse_datetime64, ChParamType, ClickHouseClient,
    ClickHouseError, ParamOptions, QueryGuardrailTier, QuerySettings, SettingValue, Statement,
};
use serde::Deserialize;

/// The most different stacks of a window that are read, the heaviest of them.
const MAX_STACKS: usize = 10_000;

/// The most types of profiles that are told apart in a window, those with the most samples.
const MAX_TYPES: usize = 100;

/// One stack of a window, with what the window's samples of it hold together.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfileStack {
    /// Its frames as they are stored ([`ProfileFrame::read`]), the one that ran (the leaf) first.
    #[serde(rename = "stacktrace")]
    pub frames: Vec<String>,
    /// The type the profiler gave each frame.
    #[serde(rename = "frameTypes")]
    pub frame_types: Vec<String>,
    /// The time, the bytes or the number they measured.
    #[serde(rename = "totalValue", deserialize_with = "de_u64_from_str_or_num")]
    pub value: u64,
    /// How many samples there are of it.
    #[serde(rename = "sampleCount", deserialize_with = "de_u64_from_str_or_num")]
    pub samples: u64,
}

impl ProfileStack {
    /// Its frames and their types, the leaf first.
    pub fn frames(
        &self,
    ) -> impl DoubleEndedIterator<Item = (ProfileFrame<'_>, &str)> + ExactSizeIterator {
        self.frames.iter().enumerate().map(|(at, stored)| {
            let frame_type = self.frame_types.get(at).map_or("", String::as_str);
            (ProfileFrame::read(stored), frame_type)
        })
    }
}

/// What all the samples of a window hold together, however many different stacks they are of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowTotals {
    /// The sum of their values: what a share is a part of.
    pub value: u64,
    /// How many there are.
    pub samples: u64,
    /// Whether they are of more different stacks than are read.
    pub truncated: bool,
}

impl WindowTotals {
    /// What the `whole` window holds, of which these are the stacks that were read. The two are
    /// asked for at once and not at the same instant: samples that arrive between the two must
    /// not make a part larger than the whole.
    fn within(self, whole: Self) -> Self {
        Self {
            value: self.value.max(whole.value),
            samples: self.samples.max(whole.samples),
            truncated: self.truncated,
        }
    }
}

/// What all the samples of a window hold of one function.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FunctionTotals {
    /// The value of the samples it is in.
    pub total_value: u64,
    /// The value of the samples that were taken while it ran itself.
    pub self_value: u64,
    /// How many samples it is in.
    pub samples: u64,
}

/// A function, as whoever asks for it names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NamedFunction<'a> {
    /// Its name.
    pub name: &'a str,
    /// Its file, "" for one whose file the profiler did not know; or every function of that name
    /// when none is given.
    pub file: Option<&'a str>,
}

impl NamedFunction<'_> {
    /// Whether `frame` is one of it.
    pub fn is_in(&self, frame: &ProfileFrame<'_>) -> bool {
        frame.function == self.name && self.file.is_none_or(|file| file == frame.file)
    }

    /// [`Self::is_in`] of the frame that the SQL `frame` stands for.
    fn frame_is_it(&self, frame: &str) -> Statement {
        let mut test = Statement::from_sql(frame);
        match self.file {
            Some("") => {
                test.push_sql(" = ");
                test.push_text_param(self.name, ParamOptions::plain());
            }
            Some(file) => {
                let place = format!("{}@{file}", self.name);
                // A file such as `app:12` is one only where a line follows: without one, the
                // frame is line 12 of `app`.
                let line = match ProfileFrame::read(&place).place == place {
                    true => "^(:[0-9]{1,9})?$",
                    false => "^:[0-9]{1,9}$",
                };
                let rest = place.len() + 1;
                test = Statement::from_sql(format!("(startsWith({frame}, "));
                test.push_text_param(&place, ParamOptions::plain());
                test.push_sql(&format!(
                    ") AND match(substring({frame}, {rest}), '{line}'))"
                ));
            }
            None => {
                test = Statement::from_sql(format!("({frame} = "));
                test.push_text_param(self.name, ParamOptions::plain());
                test.push_sql(&format!(" OR startsWith({frame}, "));
                test.push_text_param(&format!("{}@", self.name), ParamOptions::plain());
                test.push_sql("))");
            }
        }
        test
    }

    /// Whether the stack in the column `stacktrace` goes through it.
    fn is_in_stack(&self) -> Statement {
        let mut test = Statement::from_sql("arrayExists(frame -> ");
        test.append(&self.frame_is_it("frame"));
        test.push_sql(", stacktrace)");
        test
    }
}

/// A window of a project's profiles: some of its samples.
#[derive(Debug, Clone)]
pub struct ProfileWindow<'a> {
    client: &'a ClickHouseClient,
    project_id: &'a str,
    /// Which samples it holds, as conditions on the rows of `ProfileSampleItemV3`: those of the
    /// project that are not past their retention. More conditions follow, each after an ` AND `.
    pub samples: Statement,
}

impl<'a> ProfileWindow<'a> {
    /// Every sample of the project `project_id`.
    pub fn new(client: &'a ClickHouseClient, project_id: &'a str) -> Self {
        let mut samples = Statement::from_sql("projectId = ");
        samples.push_param(ChParamType::String, project_id);
        samples.push_sql(" AND retentionDate >= now()");
        Self {
            client,
            project_id,
            samples,
        }
    }

    /// What a read of samples may cost: a limit of rows and bytes beside the time, since each
    /// holds a whole stack.
    pub fn settings() -> QuerySettings {
        QuerySettings::interactive().with_tier(QueryGuardrailTier::Interactive)
    }

    /// Leaves in it the samples taken from `start` to `end`, where they are given.
    pub fn taken_between(&mut self, start: Option<DateTime<Utc>>, end: Option<DateTime<Utc>>) {
        for (bound, time) in [(" AND time >= ", start), (" AND time <= ", end)] {
            if let Some(time) = time {
                self.samples.push_sql(bound);
                self.samples
                    .push_param(ChParamType::DateTime64, format_clickhouse_datetime64(time));
            }
        }
    }

    /// Leaves in it the samples of the `types` of profiles, where some are given.
    pub fn of_types(&mut self, types: &[String]) {
        if !types.is_empty() {
            self.samples.push_sql(" AND profileType IN ");
            self.samples
                .push_text_array_param(types, ParamOptions::plain());
        }
    }

    /// Reads its heaviest stacks, each handed to `each`, the heaviest first, and answers with
    /// what all its samples hold.
    pub async fn read(
        &self,
        each: impl FnMut(&ProfileStack) + Send,
    ) -> Result<WindowTotals, ClickHouseError> {
        let (stacks, totals) =
            tokio::try_join!(self.read_stacks(None, each), self.read_totals(None))?;
        Ok(stacks.within(totals.window()))
    }

    /// [`Self::read`], of the stacks that go through `function` only: the heaviest of those, and
    /// what all the samples hold of it.
    pub async fn read_function(
        &self,
        function: &NamedFunction<'_>,
        each: impl FnMut(&ProfileStack) + Send,
    ) -> Result<(WindowTotals, FunctionTotals), ClickHouseError> {
        let (stacks, totals) = tokio::try_join!(
            self.read_stacks(Some(function), each),
            self.read_totals(Some(function))
        )?;
        let mut of_function = totals.function();
        of_function.total_value = of_function.total_value.max(stacks.value);
        of_function.samples = of_function.samples.max(stacks.samples);
        Ok((stacks.within(totals.window()), of_function))
    }

    /// What all its samples hold, and what they hold of `function`.
    pub async fn totals_of(
        &self,
        function: &NamedFunction<'_>,
    ) -> Result<(WindowTotals, FunctionTotals), ClickHouseError> {
        let totals = self.read_totals(Some(function)).await?;
        Ok((totals.window(), totals.function()))
    }

    /// The types of the profiles its samples are of, each with how many samples there are of it,
    /// the most first.
    pub async fn types(&self) -> Result<Vec<(String, u64)>, ClickHouseError> {
        let mut statement = Statement::from_sql("SELECT profileType, count() AS sampleCount");
        statement.append(&self.samples_clause());
        statement.push_sql(&format!(
            " GROUP BY profileType ORDER BY sampleCount DESC, profileType LIMIT {MAX_TYPES}"
        ));
        let rows: Vec<TypeRow> = self
            .client
            .query_statement_rows(&statement, &Self::settings())
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| (row.profile_type, row.sample_count))
            .collect())
    }

    /// Reads the heaviest stacks, of those through `function` when one is given, and answers with
    /// what they hold together, and whether there are more.
    async fn read_stacks(
        &self,
        function: Option<&NamedFunction<'_>>,
        mut each: impl FnMut(&ProfileStack) + Send,
    ) -> Result<WindowTotals, ClickHouseError> {
        // The rows are the frames of thousands of stacks, already in order: written by several
        // threads they take more memory there and no less time.
        let settings = Self::settings()
            .with_bound_scan_memory(true)
            .with_additional("output_format_parallel_formatting", SettingValue::Int(0));
        let statement = self.heaviest_stacks(function);
        let mut rows = self
            .client
            .stream_statement_json_rows(&statement, &settings)
            .await?;
        let mut read = WindowTotals::default();
        let mut stacks = 0;
        while let Some(row) = rows.next_row().await? {
            if stacks == MAX_STACKS {
                read.truncated = true;
                break;
            }
            stacks += 1;
            let stack: ProfileStack = serde_json::from_value(row)
                .map_err(|error| ClickHouseError::Protocol(error.to_string()))?;
            read.value = read.value.saturating_add(stack.value);
            read.samples = read.samples.saturating_add(stack.samples);
            each(&stack);
        }
        Ok(read)
    }

    async fn read_totals(
        &self,
        function: Option<&NamedFunction<'_>>,
    ) -> Result<TotalsRow, ClickHouseError> {
        let settings = Self::settings().with_bound_scan_memory(true);
        let rows: Vec<TotalsRow> = self
            .client
            .query_statement_rows(&self.totals(function), &settings)
            .await?;
        rows.into_iter().next().ok_or_else(|| {
            ClickHouseError::Protocol("no totals of a window of profiles".to_owned())
        })
    }

    /// The heaviest stacks and one more, the heaviest first, in two passes: which they are is
    /// told by their hashes, so that only the frames of those are ever held. A sample carries its
    /// frames, or nothing but their hash once its stack is stored in `ProfileStackV1`.
    fn heaviest_stacks(&self, function: Option<&NamedFunction<'_>>) -> Statement {
        let limit = MAX_STACKS + 1;
        let mut statement = Statement::from_sql(
            "WITH (SELECT groupArray(stacktraceHash) FROM (SELECT stacktraceHash",
        );
        statement.append(&self.samples_clause());
        if let Some(function) = function {
            statement.push_sql(" AND ");
            statement.append(&self.stack_meets(&function.is_in_stack()));
        }
        statement.push_sql(&format!(
            " GROUP BY stacktraceHash ORDER BY sum(value) DESC, stacktraceHash LIMIT {limit})) \
             AS heaviest \
             SELECT if(empty(sampled.frames), stored.frames, sampled.frames) AS stacktrace, \
             frameTypes, totalValue, sampleCount \
             FROM (SELECT stacktraceHash, anyIf(stacktrace, notEmpty(stacktrace)) AS frames, \
             frameTypes, sum(value) AS totalValue, count() AS sampleCount"
        ));
        statement.append(&self.samples_clause());
        statement.push_sql(
            " AND stacktraceHash GLOBAL IN (SELECT arrayJoin(heaviest)) \
             GROUP BY stacktraceHash, frameTypes) AS sampled \
             LEFT JOIN (SELECT stacktraceHash, any(stacktrace) AS frames",
        );
        statement.append(&self.stored_stacks_clause());
        statement.push_sql(&format!(
            " AND stacktraceHash GLOBAL IN (SELECT arrayJoin(heaviest)) \
             GROUP BY stacktraceHash) AS stored USING (stacktraceHash) \
             ORDER BY totalValue DESC, stacktraceHash, frameTypes LIMIT {limit}"
        ));
        statement
    }

    /// The sums of every sample, and of every sample of `function` when one is given.
    fn totals(&self, function: Option<&NamedFunction<'_>>) -> Statement {
        let Some(function) = function else {
            let mut statement =
                Statement::from_sql("SELECT sum(value) AS windowTotal, count() AS windowSamples");
            statement.append(&self.samples_clause());
            return statement;
        };
        let mut statement = Statement::from_sql(
            "SELECT sum(value) AS windowTotal, count() AS windowSamples, \
             sumIf(value, isInStack) AS functionTotal, sumIf(value, isLeaf) AS functionSelf, \
             countIf(isInStack) AS functionSamples FROM (SELECT value, ",
        );
        statement.append(&self.stack_meets(&function.is_in_stack()));
        statement.push_sql(" AS isInStack, ");
        statement.append(&self.stack_meets(&function.frame_is_it("stacktrace[1]")));
        statement.push_sql(" AS isLeaf");
        statement.append(&self.samples_clause());
        statement.push_sql(")");
        statement
    }

    /// Whether the stack of a sample meets `condition`, one on the column `stacktrace`: the frames
    /// the sample carries do, or, when it carries none, those stored for its stack.
    fn stack_meets(&self, condition: &Statement) -> Statement {
        let mut test = Statement::from_sql("(");
        test.append(condition);
        test.push_sql(" OR (empty(stacktrace) AND stacktraceHash GLOBAL IN (SELECT stacktraceHash");
        test.append(&self.stored_stacks_clause());
        test.push_sql(" AND stacktraceHash GLOBAL IN (SELECT stacktraceHash");
        test.append(&self.samples_clause());
        test.push_sql(" AND empty(stacktrace) GROUP BY stacktraceHash) AND ");
        test.append(condition);
        test.push_sql(" GROUP BY stacktraceHash)))");
        test
    }

    fn samples_clause(&self) -> Statement {
        let mut from = Statement::from_sql(" FROM ");
        from.push_identifier(self.client.database());
        from.push_sql(".ProfileSampleItemV3 WHERE ");
        from.append(&self.samples);
        from
    }

    fn stored_stacks_clause(&self) -> Statement {
        let mut from = Statement::from_sql(" FROM ");
        from.push_identifier(self.client.database());
        from.push_sql(".ProfileStackV1 WHERE projectId = ");
        from.push_param(ChParamType::String, self.project_id);
        from
    }
}

/// The one row that [`ProfileWindow::totals`] answers with.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TotalsRow {
    window_total: u64,
    window_samples: u64,
    #[serde(default)]
    function_total: u64,
    #[serde(default)]
    function_self: u64,
    #[serde(default)]
    function_samples: u64,
}

impl TotalsRow {
    const fn window(&self) -> WindowTotals {
        WindowTotals {
            value: self.window_total,
            samples: self.window_samples,
            truncated: false,
        }
    }

    const fn function(&self) -> FunctionTotals {
        FunctionTotals {
            total_value: self.function_total,
            self_value: self.function_self,
            samples: self.function_samples,
        }
    }
}

/// A row that [`ProfileWindow::types`] reads.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TypeRow {
    profile_type: String,
    sample_count: u64,
}
