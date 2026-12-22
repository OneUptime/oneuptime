//! Multi-step upstream/downstream lineage graph traversal (`Walk`).

use super::*;

pub(super) struct WalkStep<'a> {
    pub(super) direction: Direction,
    pub(super) frontier: Vec<Uuid>,
    pub(super) first_step: i64,
    pub(super) depth: i64,
    pub(super) placed_on_side: usize,
    pub(super) pins: &'a HashSet<Uuid>,
}

pub(super) struct WalkFinish<'a> {
    pub(super) focus_node_id: String,
    pub(super) depth: i64,
    pub(super) pins: &'a Pins,
    pub(super) focus_node: Option<LineageNode>,
    pub(super) focus_edges: Vec<LineageEdge>,
    pub(super) focus_pipeline_id: Option<Uuid>,
    pub(super) focus_hidden: Option<(HashSet<Uuid>, HashSet<Uuid>)>,
}

/// The walk, and what it builds.
pub(super) struct Walk<'r> {
    pub(super) reader: &'r dyn LineageReader,
    pub(super) now: DateTime<Utc>,
    pub(super) state: WalkState,
}

impl<'r> Walk<'r> {
    pub(super) fn new(reader: &'r dyn LineageReader, now: DateTime<Utc>) -> Self {
        Self {
            reader,
            now,
            state: WalkState::default(),
        }
    }

    pub(super) fn hidden_of(&self, id: &Uuid) -> (usize, usize) {
        (
            self.state.hidden_upstream.get(id).map_or(0, HashMap::len),
            self.state.hidden_downstream.get(id).map_or(0, HashMap::len),
        )
    }

    pub(super) async fn read_missing_tables(&mut self, ids: &[Uuid]) -> Result<(), DbError> {
        let missing: Vec<Uuid> = unique(ids.iter().copied())
            .into_iter()
            .filter(|id| !self.state.tables.contains_key(id))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        for table in self.reader.read_tables(&missing).await? {
            self.state.tables.insert(table.data_asset_id, table);
        }
        Ok(())
    }

    /// The pipelines of these ids, with the writers of the tables a step in.
    pub(super) async fn read_missing_pipelines(&mut self, ids: &[Uuid]) -> Result<(), DbError> {
        let writers = self
            .state
            .writers
            .values()
            .flat_map(|writers| writers.keys().copied());
        let missing: Vec<Uuid> = unique(ids.iter().copied().chain(writers))
            .into_iter()
            .filter(|id| !self.state.pipelines.contains_key(id))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        for pipeline in self.reader.read_pipelines(&missing).await? {
            self.state
                .pipelines
                .insert(pipeline.data_pipeline_id, pipeline);
        }
        Ok(())
    }

    /// A table's neighbours one way, the ones to draw first (`rankNeighbours`): a problem first -
    /// a late table, or an edge whose pipeline's latest run failed - then one still in its
    /// database, then the edge seen last, then by name. Only the tables the project still has.
    pub(super) fn rank<'e>(
        &self,
        edges: impl IntoIterator<Item = (Uuid, &'e BTreeSet<Uuid>, Option<DateTime<Utc>>)>,
    ) -> Vec<Uuid> {
        let mut ranked: Vec<Ranked> = Vec::new();
        for (id, pipeline_ids, last_seen_at) in edges {
            let Some(table) = self.state.tables.get(&id) else {
                continue;
            };
            let is_late = freshness_of(table, self.now).0 == Freshness::Late;
            let has_failed_pipeline = pipeline_ids.iter().any(|pipeline| {
                is_failed_run_state(
                    self.state
                        .pipelines
                        .get(pipeline)
                        .and_then(|pipeline| pipeline.last_run_state.as_deref()),
                )
            });
            ranked.push(Ranked {
                id,
                has_problem: (is_late && !table.is_dropped) || has_failed_pipeline,
                is_dropped: table.is_dropped,
                seen: to_time(last_seen_at),
                key: if table.asset_key.is_empty() {
                    id.to_string()
                } else {
                    table.asset_key.clone()
                },
            });
        }
        ranked.sort_by(|a, b| {
            b.has_problem
                .cmp(&a.has_problem)
                .then(a.is_dropped.cmp(&b.is_dropped))
                .then(b.seen.cmp(&a.seen))
                .then_with(|| compare_js(&a.key, &b.key))
                .then(a.id.cmp(&b.id))
        });
        ranked.into_iter().map(|entry| entry.id).collect()
    }

    /// One side of the drawing, a step at a time, from the tables a step in.
    pub(super) async fn walk(&mut self, step: WalkStep<'_>) -> Result<(), DbError> {
        let WalkStep {
            direction,
            frontier,
            first_step,
            depth,
            placed_on_side,
            pins,
        } = step;
        let is_upstream = direction == Direction::Upstream;
        let side = if is_upstream {
            Side::Upstream
        } else {
            Side::Downstream
        };
        let mut placed_on_side = placed_on_side;
        let mut frontier = frontier;
        let mut step = first_step;
        while !frontier.is_empty() {
            let is_beyond = step > depth;
            let in_frontier: HashSet<Uuid> = frontier.iter().copied().collect();
            let rows = self
                .reader
                .read_edges(direction, &frontier, MAX_DATA_LINEAGE_EDGE_ROWS)
                .await?;
            if rows.len() >= MAX_DATA_LINEAGE_EDGE_ROWS {
                self.state.is_truncated = true;
            }
            // By table one step in, its neighbours one step out, every row of each edge together.
            let mut neighbours: Ordered<Uuid, Ordered<Uuid, FeedsEdge>> = Ordered::default();
            for row in rows {
                let parent = if is_upstream {
                    Some(row.downstream_data_asset_id)
                } else {
                    row.upstream_data_asset_id
                };
                let Some(parent) = parent.filter(|parent| in_frontier.contains(parent)) else {
                    continue;
                };
                if is_upstream && row.upstream_data_asset_id.is_none() {
                    // A writes row: the pipeline writes this table, whatever it reads.
                    if let Some(pipeline) = row.data_pipeline_id {
                        let writers = self.state.writers.entry(parent).or_default();
                        let known = writers
                            .get(&pipeline)
                            .and_then(|writer| writer.last_seen_at);
                        writers.insert(
                            pipeline,
                            Writer {
                                data_pipeline_id: pipeline,
                                last_seen_at: later_of(known, row.last_seen_at),
                            },
                        );
                    }
                    continue;
                }
                let neighbour = if is_upstream {
                    row.upstream_data_asset_id
                } else {
                    Some(row.downstream_data_asset_id)
                };
                let Some(neighbour) = neighbour.filter(|neighbour| *neighbour != parent) else {
                    continue;
                };
                if let Some(pipeline) = row.data_pipeline_id {
                    self.state
                        .feeding_pipelines
                        .entry(row.downstream_data_asset_id)
                        .or_default()
                        .insert(pipeline);
                }
                let edge = neighbours
                    .get_or_insert_with(parent, Ordered::default)
                    .get_or_insert_with(neighbour, || FeedsEdge {
                        upstream: if is_upstream { neighbour } else { parent },
                        downstream: if is_upstream { parent } else { neighbour },
                        seen_in: BTreeSet::new(),
                        pipeline_ids: BTreeSet::new(),
                        last_seen_at: None,
                    });
                edge.seen_in
                    .insert(row.source.unwrap_or(LineageSource::Pipeline));
                if let Some(pipeline) = row.data_pipeline_id {
                    edge.pipeline_ids.insert(pipeline);
                }
                edge.last_seen_at = later_of(edge.last_seen_at, row.last_seen_at);
            }

            // The tables a step out that are not drawn yet, and the pipelines on their edges.
            let mut unplaced = Vec::new();
            let mut pipeline_ids = Vec::new();
            for (_, of_parent) in neighbours.iter() {
                for (neighbour, edge) in of_parent.iter() {
                    if !self.state.placed.contains(neighbour) {
                        unplaced.push(*neighbour);
                    }
                    pipeline_ids.extend(edge.pipeline_ids.iter().copied());
                }
            }
            self.read_missing_tables(&unplaced).await?;
            self.read_missing_pipelines(&pipeline_ids).await?;

            let mut chosen: Ordered<Uuid, ()> = Ordered::default();
            if !is_beyond {
                // The ways to an alert's cause and to the alerts it caused, first and past the
                // most per table.
                for parent in &frontier {
                    let Some(of_parent) = neighbours.get(parent) else {
                        continue;
                    };
                    for neighbour in of_parent.keys() {
                        if !pins.contains(neighbour)
                            || !self.state.tables.contains_key(neighbour)
                            || self.state.placed.contains(neighbour)
                            || chosen.contains(neighbour)
                        {
                            continue;
                        }
                        if placed_on_side + chosen.len() >= MAX_DATA_LINEAGE_TABLES_PER_SIDE {
                            self.state.is_truncated = true;
                            break;
                        }
                        chosen.insert(*neighbour, ());
                    }
                }
                for parent in &frontier {
                    let Some(of_parent) = neighbours.get(parent) else {
                        continue;
                    };
                    // The ways' tables take their places first: the rest fill what is left.
                    let mut drawn = of_parent
                        .keys()
                        .filter(|neighbour| pins.contains(neighbour) && chosen.contains(neighbour))
                        .count();
                    let ranked = self.rank(
                        of_parent
                            .iter()
                            .map(|(id, edge)| (*id, &edge.pipeline_ids, edge.last_seen_at)),
                    );
                    for neighbour in ranked {
                        if self.state.placed.contains(&neighbour) {
                            continue;
                        }
                        if chosen.contains(&neighbour) {
                            if !pins.contains(&neighbour) {
                                drawn += 1;
                            }
                            continue;
                        }
                        if drawn >= MAX_DATA_LINEAGE_NEIGHBORS {
                            break;
                        }
                        if placed_on_side + chosen.len() >= MAX_DATA_LINEAGE_TABLES_PER_SIDE {
                            self.state.is_truncated = true;
                            break;
                        }
                        chosen.insert(neighbour, ());
                        drawn += 1;
                    }
                }
            }

            // Every edge whose two tables are drawn is drawn; every other neighbour is counted.
            for (parent, of_parent) in neighbours.iter() {
                for (neighbour, edge) in of_parent.iter() {
                    if self.state.placed.contains(neighbour) || chosen.contains(neighbour) {
                        keep_edge(&mut self.state.edges, edge.clone());
                    } else if self.state.tables.contains_key(neighbour) {
                        let hidden = if is_upstream {
                            &mut self.state.hidden_upstream
                        } else {
                            &mut self.state.hidden_downstream
                        };
                        hidden
                            .entry(*parent)
                            .or_default()
                            .insert(*neighbour, edge.clone());
                    }
                }
            }
            let at = if is_upstream { -step } else { step };
            for id in chosen.keys() {
                self.state.placed.insert(*id, Placed { side, depth: at });
            }
            placed_on_side += chosen.len();
            frontier = chosen.keys().copied().collect();
            step += 1;
        }
        Ok(())
    }

    /// The pipelines on an edge, as the drawing names them: a failed run first, then by name.
    pub(super) fn edge_pipelines(&self, pipeline_ids: &BTreeSet<Uuid>) -> Vec<EdgePipeline> {
        let mut pipelines: Vec<EdgePipeline> = pipeline_ids
            .iter()
            .filter_map(|id| self.state.pipelines.get(id))
            .map(edge_pipeline)
            .collect();
        pipelines.sort_by(|a, b| {
            let a_failed = is_failed_run_state(a.last_run_state.as_deref());
            let b_failed = is_failed_run_state(b.last_run_state.as_deref());
            b_failed
                .cmp(&a_failed)
                .then_with(|| compare_js(&a.name, &b.name))
                .then_with(|| compare_js(&a.data_pipeline_id, &b.data_pipeline_id))
        });
        pipelines
    }

    /// An arrow between two tables, as a drawing draws it.
    pub(super) fn feeds_edge(&self, edge: &FeedsEdge) -> LineageEdge {
        let source = table_node_id(&edge.upstream.to_string());
        let target = table_node_id(&edge.downstream.to_string());
        LineageEdge {
            id: edge_id(EdgeKind::Feeds, &source, &target),
            source,
            target,
            kind: EdgeKind::Feeds,
            seen_in: edge.seen_in.iter().copied().collect(),
            pipelines: self.edge_pipelines(&edge.pipeline_ids),
            last_seen_at: edge.last_seen_at,
            column_mappings: None,
        }
    }

    /// The pipelines that bring data into the upstream side from outside what OneUptime watches
    /// (`addWriters`): one whose writes rows name a drawn table (or the table itself) and that is
    /// on no edge into it from a watched table. One card per pipeline, a step before the first
    /// table it writes; a pinned one first, and never the pipeline the drawing is about. Drawing
    /// more of a drawing, only the tables drawn now (`table_ids`).
    pub(super) fn add_writers(
        &self,
        nodes: &mut Vec<LineageNode>,
        edges: &mut Vec<LineageEdge>,
        pins: &HashSet<Uuid>,
        focus_pipeline_id: Option<Uuid>,
        table_ids: Option<&HashSet<Uuid>>,
    ) {
        let mut cards: HashMap<Uuid, usize> = HashMap::new();
        let none = HashSet::new();
        for (table_id, placed) in self.state.placed.iter() {
            let Some(writers) = self.state.writers.get(table_id) else {
                continue;
            };
            if placed.side == Side::Downstream
                || table_ids.is_some_and(|ids| !ids.contains(table_id))
            {
                continue;
            }
            let feeding = self.state.feeding_pipelines.get(table_id).unwrap_or(&none);
            let mut outside: Vec<(&PipelineRow, &Writer)> = writers
                .values()
                .filter_map(|writer| {
                    let pipeline = self.state.pipelines.get(&writer.data_pipeline_id)?;
                    let is_outside = !feeding.contains(&writer.data_pipeline_id)
                        && Some(writer.data_pipeline_id) != focus_pipeline_id;
                    is_outside.then_some((pipeline, writer))
                })
                .collect();
            outside.sort_by(|(a, a_writer), (b, b_writer)| {
                let a_pinned = pins.contains(&a.data_pipeline_id);
                let b_pinned = pins.contains(&b.data_pipeline_id);
                let a_failed = is_failed_run_state(a.last_run_state.as_deref());
                let b_failed = is_failed_run_state(b.last_run_state.as_deref());
                b_pinned
                    .cmp(&a_pinned)
                    .then(b_failed.cmp(&a_failed))
                    .then(to_time(b_writer.last_seen_at).cmp(&to_time(a_writer.last_seen_at)))
                    .then_with(|| compare_js(&a.job_name, &b.job_name))
                    .then(a.data_pipeline_id.cmp(&b.data_pipeline_id))
            });
            for (pipeline, writer) in outside
                .into_iter()
                .take(MAX_DATA_LINEAGE_PIPELINES_PER_TABLE)
            {
                let depth = placed.depth - 1;
                let node_id = pipeline_node_id(&pipeline.data_pipeline_id.to_string());
                match cards.get(&pipeline.data_pipeline_id) {
                    Some(&index) => {
                        if let Some(card) = nodes.get_mut(index) {
                            card.depth = card.depth.min(depth);
                        }
                    }
                    None => {
                        cards.insert(pipeline.data_pipeline_id, nodes.len());
                        nodes.push(pipeline_node(pipeline, Side::Upstream, depth));
                    }
                }
                let target = table_node_id(&table_id.to_string());
                edges.push(LineageEdge {
                    id: edge_id(EdgeKind::Writes, &node_id, &target),
                    source: node_id,
                    target,
                    kind: EdgeKind::Writes,
                    seen_in: vec![LineageSource::Pipeline],
                    pipelines: vec![edge_pipeline(pipeline)],
                    last_seen_at: writer.last_seen_at,
                    column_mappings: None,
                });
            }
        }
    }

    /// The dashboards built on the table and on the drawn tables built from it, a step after the
    /// last of them each reads (`addDashboards`). Returns how many more there are than are drawn.
    pub(super) async fn add_dashboards(
        &self,
        nodes: &mut Vec<LineageNode>,
        edges: &mut Vec<LineageEdge>,
    ) -> Result<i64, DbError> {
        let read_ids: Vec<Uuid> = self
            .state
            .placed
            .iter()
            .filter(|(_, placed)| placed.side != Side::Upstream)
            .map(|(id, _)| *id)
            .collect();
        let (dashboards, total) = self
            .reader
            .read_dashboards(&read_ids, MAX_DATA_LINEAGE_DASHBOARDS, None)
            .await?;
        let mut drawn: i64 = 0;
        for dashboard in dashboards.iter().take(MAX_DATA_LINEAGE_DASHBOARDS) {
            let mut table_ids: Vec<Uuid> = unique(dashboard.data_asset_ids.iter().copied())
                .into_iter()
                .filter(|id| {
                    self.state
                        .placed
                        .get(id)
                        .is_some_and(|placed| placed.side != Side::Upstream)
                })
                .collect();
            let Some(depth) = table_ids
                .iter()
                .filter_map(|id| self.state.placed.get(id).map(|placed| placed.depth))
                .max()
            else {
                continue;
            };
            let dashboard_id = dashboard.data_dashboard_id.to_string();
            let node_id = dashboard_node_id(&dashboard_id);
            nodes.push(LineageNode {
                id: node_id.clone(),
                kind: NodeKind::Dashboard,
                side: Side::Downstream,
                depth: depth + 1,
                name: dashboard.name.clone(),
                detail: NodeDetail::Dashboard {
                    data_dashboard_id: dashboard_id,
                    tool: dashboard.tool.clone(),
                    url: dashboard.url.clone(),
                },
            });
            drawn += 1;
            table_ids.sort();
            for table_id in table_ids {
                edges.push(LineageEdge::dashboard_read(
                    table_node_id(&table_id.to_string()),
                    node_id.clone(),
                ));
            }
        }
        Ok((total - drawn).max(0))
    }

    /// Everything both kinds of drawing do once their walks are done.
    pub(super) async fn finish(&mut self, req: WalkFinish<'_>) -> Result<TableLineage, DbError> {
        let WalkFinish {
            focus_node_id,
            depth,
            pins,
            focus_node,
            focus_edges,
            focus_pipeline_id,
            focus_hidden,
        } = req;
        // A table one table did not draw - past its most neighbours - can be drawn all the same,
        // reached through another: its edge to the first is drawn then, and it is no longer
        // counted there.
        let state = &mut self.state;
        for hidden in [&mut state.hidden_upstream, &mut state.hidden_downstream] {
            for of_table in hidden.values_mut() {
                let drawn: Vec<Uuid> = of_table
                    .keys()
                    .copied()
                    .filter(|neighbour| state.placed.contains(neighbour))
                    .collect();
                for neighbour in drawn {
                    if let Some(edge) = of_table.remove(&neighbour) {
                        keep_edge(&mut state.edges, edge);
                    }
                }
            }
        }

        // Each side's tables not drawn, each once: counted as each card counts - upstream from
        // the cards that are not downstream, and the other way.
        let (mut hidden_upstream, mut hidden_downstream) = focus_hidden.unwrap_or_default();
        for (id, placed) in self.state.placed.iter() {
            if placed.side != Side::Downstream {
                if let Some(of_table) = self.state.hidden_upstream.get(id) {
                    hidden_upstream.extend(of_table.keys().copied());
                }
            }
            if placed.side != Side::Upstream {
                if let Some(of_table) = self.state.hidden_downstream.get(id) {
                    hidden_downstream.extend(of_table.keys().copied());
                }
            }
        }

        let placed_ids: Vec<Uuid> = self.state.placed.keys().copied().collect();
        let open_alerts = self.reader.read_open_alert_counts(&placed_ids).await?;
        let mut nodes: Vec<LineageNode> = focus_node.into_iter().collect();
        let mut edges: Vec<LineageEdge> = focus_edges;
        for (id, placed) in self.state.placed.iter() {
            let Some(table) = self.state.tables.get(id) else {
                continue;
            };
            nodes.push(table_node(
                table,
                *placed,
                self.now,
                open_alerts.get(id).copied().unwrap_or(0),
                self.hidden_of(id),
            ));
        }
        for edge in self.state.edges.values() {
            edges.push(self.feeds_edge(edge));
        }
        self.add_writers(
            &mut nodes,
            &mut edges,
            &pins.data_pipeline_ids,
            focus_pipeline_id,
            None,
        );
        let hidden_dashboard_count = self.add_dashboards(&mut nodes, &mut edges).await?;
        // One order whatever order the rows came in.
        sort_edges(&mut edges);
        Ok(TableLineage {
            focus_node_id,
            depth,
            nodes,
            edges,
            hidden_dashboard_count,
            hidden_upstream_total: Some(hidden_upstream.len()),
            hidden_downstream_total: Some(hidden_downstream.len()),
            is_truncated: self.state.is_truncated,
            highlight: None,
            column_order: None,
        })
    }

    /// The tables a pipeline reads, or writes, that its drawing draws (`choosePipelineTables`):
    /// the pinned first, then its nearest as a table's are chosen, at most the most next to one
    /// card, or the room `most` leaves. The rest are counted on its card.
    pub(super) fn choose_pipeline_tables(
        &self,
        seen: &Ordered<Uuid, Option<DateTime<Utc>>>,
        pins: &HashSet<Uuid>,
        most: Option<usize>,
    ) -> (Vec<Uuid>, usize) {
        let none = BTreeSet::new();
        let ranked = self.rank(seen.iter().map(|(id, at)| (*id, &none, *at)));
        let mut chosen: Vec<Uuid> = ranked
            .iter()
            .copied()
            .filter(|id| pins.contains(id))
            .collect();
        let most = MAX_DATA_LINEAGE_NEIGHBORS.min(most.unwrap_or(MAX_DATA_LINEAGE_NEIGHBORS));
        for id in &ranked {
            if chosen.len() >= most {
                break;
            }
            if !chosen.contains(id) {
                chosen.push(*id);
            }
        }
        let hidden = ranked.len().saturating_sub(chosen.len());
        (chosen, hidden)
    }

    /// The arrows the walk does not read, from the tables drawn now (`keepEdgesBack`): the other
    /// way from them, to the tables drawn whose own way they are. An arrow from a table upstream
    /// to one downstream is left out, as a drawing read whole leaves it out. Nothing is counted
    /// this way.
    pub(super) async fn keep_edges_back(
        &mut self,
        direction: Direction,
        data_asset_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if data_asset_ids.is_empty() {
            return Ok(());
        }
        let is_upstream = direction == Direction::Upstream;
        let ids: HashSet<Uuid> = data_asset_ids.iter().copied().collect();
        let rows = self
            .reader
            .read_edges(direction, data_asset_ids, MAX_DATA_LINEAGE_EDGE_ROWS)
            .await?;
        if rows.len() >= MAX_DATA_LINEAGE_EDGE_ROWS {
            self.state.is_truncated = true;
        }
        let mut pipeline_ids = Vec::new();
        for row in rows {
            // A writes row: no table at its other end.
            let Some(upstream) = row.upstream_data_asset_id else {
                continue;
            };
            let (own, other) = if is_upstream {
                (row.downstream_data_asset_id, upstream)
            } else {
                (upstream, row.downstream_data_asset_id)
            };
            if !ids.contains(&own) || other == own {
                continue;
            }
            let own_way = if is_upstream {
                Side::Upstream
            } else {
                Side::Downstream
            };
            // Not drawn, or drawn where this arrow is not its own way.
            let is_its_way = self
                .state
                .placed
                .get(&other)
                .is_some_and(|placed| placed.side != own_way);
            if !is_its_way {
                continue;
            }
            pipeline_ids.extend(row.data_pipeline_id);
            keep_edge(
                &mut self.state.edges,
                FeedsEdge {
                    upstream,
                    downstream: row.downstream_data_asset_id,
                    seen_in: BTreeSet::from([row.source.unwrap_or(LineageSource::Pipeline)]),
                    pipeline_ids: row.data_pipeline_id.into_iter().collect(),
                    last_seen_at: row.last_seen_at,
                },
            );
        }
        self.read_missing_pipelines(&pipeline_ids).await
    }

    /// The dashboards built on the tables drawn now downstream (`addExpansionDashboards`): an
    /// arrow from each such table to each dashboard drawn already that reads it, and the
    /// dashboards not drawn yet, first by name while the drawing has room for them. Returns how
    /// many dashboards built on the drawn tables are then not drawn, all told; none when no table
    /// was drawn downstream.
    pub(super) async fn add_expansion_dashboards(
        &self,
        new_ids: &[Uuid],
        drawn_dashboard_ids: &[Uuid],
        nodes: &mut Vec<LineageNode>,
        edges: &mut Vec<LineageEdge>,
    ) -> Result<Option<i64>, DbError> {
        // A dashboard is drawn after the table itself and the tables built from it, never
        // upstream.
        let is_read = |id: &Uuid| {
            self.state
                .placed
                .get(id)
                .is_some_and(|placed| placed.side != Side::Upstream)
        };
        let new_read_ids: Vec<Uuid> = new_ids.iter().copied().filter(|id| is_read(id)).collect();
        if new_read_ids.is_empty() {
            return Ok(None);
        }
        let is_new: HashSet<Uuid> = new_read_ids.iter().copied().collect();
        let drawn_read_ids: Vec<Uuid> = self
            .state
            .placed
            .keys()
            .copied()
            .filter(|id| is_read(id) && !is_new.contains(id))
            .collect();
        let drawn_dashboards: HashSet<Uuid> = drawn_dashboard_ids.iter().copied().collect();
        let (found, _) = self
            .reader
            .read_dashboards(
                &new_read_ids,
                MAX_DATA_LINEAGE_DASHBOARDS + drawn_dashboards.len(),
                Some(&drawn_read_ids),
            )
            .await?;
        let mut drawn = i64::try_from(drawn_dashboards.len()).unwrap_or(i64::MAX);
        for dashboard in found {
            let mut table_ids: Vec<Uuid> = unique(dashboard.data_asset_ids.iter().copied())
                .into_iter()
                .filter(|id| is_read(id))
                .collect();
            table_ids.sort();
            let is_drawn = drawn_dashboards.contains(&dashboard.data_dashboard_id);
            if !table_ids.iter().any(|id| is_new.contains(id)) {
                continue;
            }
            let dashboard_id = dashboard.data_dashboard_id.to_string();
            let node_id = dashboard_node_id(&dashboard_id);
            if !is_drawn {
                if drawn >= MAX_DATA_LINEAGE_DASHBOARDS as i64 {
                    continue;
                }
                let depth = table_ids
                    .iter()
                    .filter_map(|id| self.state.placed.get(id).map(|placed| placed.depth))
                    .max()
                    .unwrap_or(0);
                nodes.push(LineageNode {
                    id: node_id.clone(),
                    kind: NodeKind::Dashboard,
                    side: Side::Downstream,
                    depth: depth + 1,
                    name: dashboard.name.clone(),
                    detail: NodeDetail::Dashboard {
                        data_dashboard_id: dashboard_id,
                        tool: dashboard.tool.clone(),
                        url: dashboard.url.clone(),
                    },
                });
                drawn += 1;
            }
            for table_id in table_ids {
                // A dashboard drawn already has its arrows from the tables drawn before.
                if is_drawn && !is_new.contains(&table_id) {
                    continue;
                }
                edges.push(LineageEdge::dashboard_read(
                    table_node_id(&table_id.to_string()),
                    node_id.clone(),
                ));
            }
        }
        // All told: the dashboards on every drawn table, less those drawn.
        let every: Vec<Uuid> = drawn_read_ids
            .iter()
            .chain(new_read_ids.iter())
            .copied()
            .collect();
        let (_, total) = self.reader.read_dashboards(&every, 1, None).await?;
        Ok(Some((total - drawn).max(0)))
    }
}
