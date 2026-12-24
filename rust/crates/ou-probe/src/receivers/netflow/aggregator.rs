//! Sums the flows of one conversation that arrive close together (`FlowAggregator.ts`), so that
//! the probe sends, and the server stores, one row where a device sent many.

use crate::wire::{NetworkFlowFormat, NetworkFlowRecord};
use ou_config::oldest_key_map::OldestKeyMap;
use std::time::Duration;
use tokio::time::Instant;

/// What the flows of one conversation have in common (`FlowAggregator.getKey`): who told of
/// them, how it sampled, between whom they went, and through which interfaces.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Conversation {
    exporter: String,
    format: Option<NetworkFlowFormat>,
    sampling_rate: u32,
    source: String,
    destination: String,
    protocol: u8,
    source_port: u16,
    destination_port: u16,
    input_interface: u32,
    output_interface: u32,
}

impl Conversation {
    fn of(flow: &NetworkFlowRecord) -> Self {
        Self {
            exporter: flow.exporter_ip_address.clone(),
            format: flow.flow_format,
            sampling_rate: flow.sampling_rate.unwrap_or(1),
            source: flow.source_ip_address.clone(),
            destination: flow.destination_ip_address.clone(),
            protocol: flow.protocol_number,
            source_port: flow.source_port,
            destination_port: flow.destination_port,
            input_interface: flow.input_interface_index.unwrap_or(0),
            output_interface: flow.output_interface_index.unwrap_or(0),
        }
    }
}

/// The conversations heard since the last flush, at most `limit`: past it the oldest go.
#[derive(Debug)]
pub(super) struct FlowAggregator {
    limit: usize,
    conversations: OldestKeyMap<Conversation, NetworkFlowRecord>,
    /// Conversations let go since [`Self::take_shed_count`] was last asked.
    shed: usize,
    /// When the first flow came since the last flush.
    opened_at: Option<Instant>,
}

impl FlowAggregator {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            conversations: OldestKeyMap::default(),
            shed: 0,
            opened_at: None,
        }
    }

    /// How many conversations wait to be sent.
    pub(super) fn len(&self) -> usize {
        self.conversations.len()
    }

    /// How long ago the first of them began to wait.
    pub(super) fn age(&self) -> Duration {
        self.opened_at.map_or(Duration::ZERO, |at| at.elapsed())
    }

    /// Adds a flow to its conversation.
    pub(super) fn add(&mut self, flow: NetworkFlowRecord) {
        self.opened_at.get_or_insert_with(Instant::now);
        let conversation = Conversation::of(&flow);
        let Some(sum) = self.conversations.get_mut(&conversation) else {
            self.conversations.insert(conversation, flow);
            if self.conversations.len() > self.limit && self.conversations.pop_oldest().is_some() {
                self.shed += 1;
            }
            return;
        };
        let flows = |record: &NetworkFlowRecord| record.flow_count.unwrap_or(1);
        sum.octets = sum.octets.saturating_add(flow.octets);
        sum.packets = sum.packets.saturating_add(flow.packets);
        sum.flow_count = Some(flows(sum).saturating_add(flows(&flow)));
        sum.flow_start_at = sum.flow_start_at.min(flow.flow_start_at);
        sum.flow_end_at = sum.flow_end_at.max(flow.flow_end_at);
        if let Some(flags) = flow.tcp_flags {
            sum.tcp_flags = Some(sum.tcp_flags.unwrap_or(0) | flags);
        }
    }

    /// How many conversations were let go to make room since this was last asked.
    pub(super) fn take_shed_count(&mut self) -> usize {
        std::mem::take(&mut self.shed)
    }

    /// Takes up to `limit` conversations out, the oldest first.
    pub(super) fn drain(&mut self, limit: usize) -> Vec<NetworkFlowRecord> {
        let drained = std::iter::from_fn(|| self.conversations.pop_oldest())
            .take(limit)
            .map(|(_, flow)| flow)
            .collect();
        if self.conversations.is_empty() {
            self.opened_at = None;
        }
        drained
    }
}
