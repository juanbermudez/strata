//! Rollback-safe model coordination.
//!
//! The [`MindCoordinator`] runs at the authoritative frontier, once per tick
//! before [`World::step`]:
//!
//! 1. poll the provider and buffer responses by request id;
//! 2. settle pending requests in ascending id: a valid response becomes a
//!    model decision, an invalid one or a missed deadline becomes a utility
//!    fallback decision on exactly that tick;
//! 3. issue new requests for agents whose cooldown has elapsed, in ascending
//!    `agent_id` order.
//!
//! Every settled decision enters the world only as an [`ExternalEvent`] in
//! [`TickInputs::external`], so the input tape alone reproduces the run. In
//! [`ReplayMode::RecordedOnly`] the coordinator never touches a provider.

use alloc::{
    boxed::Box,
    collections::{BTreeMap, VecDeque},
    string::String,
    vec::Vec,
};
use strata_world::{ExternalEvent, TickInputs, World};

use crate::{
    decode_label, decode_proposal, extract_perception_with_events, validate_proposal_with,
    AllowAllLegalityGate, DecisionLimits, DecisionSource, LegalityRejectionRecord, MindAgentSpec,
    MindLegalityGate, MindRejectReason, PerceivedEvent, PerceptionPacket, SpecError,
    UtilityFallbackPolicy, ValidatedDecision,
};

/// Whether the coordinator may call models.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ReplayMode {
    /// Frontier play: issue requests and commit decisions.
    #[default]
    Live,
    /// Replay or rollback re-simulation: decisions come only from the tape.
    RecordedOnly,
}

/// One request handed to a provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInferenceRequest {
    pub request_id: u64,
    pub agent_id: String,
    pub model_tier: String,
    pub issued_tick: u64,
    pub due_tick: u64,
    pub context: String,
    pub context_hash: u64,
    pub allowed_actions: Vec<String>,
}

/// Raw provider output for one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelResponse {
    pub request_id: u64,
    pub body: String,
}

/// A local or hosted model backend. Implementations may answer on any
/// thread at any time; the coordinator only reads answers at tick
/// boundaries through [`ModelProvider::poll`].
pub trait ModelProvider {
    fn submit(&mut self, request: &ModelInferenceRequest);
    /// Appends every response available at `now_tick`.
    fn poll(&mut self, now_tick: u64, out: &mut Vec<ModelResponse>);
}

/// A provider that never answers; every request falls back at its deadline.
#[derive(Clone, Copy, Debug, Default)]
pub struct OfflineProvider {
    pub submitted: u64,
}

impl ModelProvider for OfflineProvider {
    fn submit(&mut self, _request: &ModelInferenceRequest) {
        self.submitted += 1;
    }
    fn poll(&mut self, _now_tick: u64, _out: &mut Vec<ModelResponse>) {}
}

type Responder = Box<dyn FnMut(&ModelInferenceRequest) -> Option<String>>;

/// Deterministic mock: answers with the responder's JSON after
/// `latency_ticks`, or never when the responder returns `None`.
pub struct ScriptedProvider {
    pub latency_ticks: u64,
    responder: Responder,
    /// `(ready_tick, request_id)` ordered.
    queue: BTreeMap<(u64, u64), String>,
    calls: u64,
}

impl ScriptedProvider {
    pub fn new(
        latency_ticks: u64,
        responder: impl FnMut(&ModelInferenceRequest) -> Option<String> + 'static,
    ) -> Self {
        Self {
            latency_ticks,
            responder: Box::new(responder),
            queue: BTreeMap::new(),
            calls: 0,
        }
    }

    /// Requests submitted so far.
    pub fn calls(&self) -> u64 {
        self.calls
    }
}

impl ModelProvider for ScriptedProvider {
    fn submit(&mut self, request: &ModelInferenceRequest) {
        self.calls += 1;
        if let Some(body) = (self.responder)(request) {
            let ready = request.issued_tick + self.latency_ticks;
            self.queue.insert((ready, request.request_id), body);
        }
    }

    fn poll(&mut self, now_tick: u64, out: &mut Vec<ModelResponse>) {
        while let Some(entry) = self.queue.first_entry() {
            if entry.key().0 > now_tick {
                break;
            }
            let ((_, request_id), body) = entry.remove_entry();
            out.push(ModelResponse { request_id, body });
        }
    }
}

#[cfg(feature = "std")]
pub use threaded::{ChannelProvider, ProviderWorker};

#[cfg(feature = "std")]
mod threaded {
    use super::{ModelInferenceRequest, ModelProvider, ModelResponse};
    use alloc::{string::String, vec::Vec};
    use std::sync::mpsc::{channel, Receiver, Sender};

    /// Bridge to an asynchronous model running on another thread (a local
    /// runtime or a hosted API client). Answers are picked up at the next
    /// tick boundary after they arrive.
    pub struct ChannelProvider {
        requests: Sender<ModelInferenceRequest>,
        responses: Receiver<ModelResponse>,
    }

    /// The worker end owned by the model thread.
    pub struct ProviderWorker {
        requests: Receiver<ModelInferenceRequest>,
        responses: Sender<ModelResponse>,
    }

    impl ChannelProvider {
        pub fn pair() -> (ChannelProvider, ProviderWorker) {
            let (req_tx, req_rx) = channel();
            let (resp_tx, resp_rx) = channel();
            (
                ChannelProvider {
                    requests: req_tx,
                    responses: resp_rx,
                },
                ProviderWorker {
                    requests: req_rx,
                    responses: resp_tx,
                },
            )
        }
    }

    impl ProviderWorker {
        /// Answers requests until the provider is dropped. `None` skips one.
        pub fn serve(self, mut model: impl FnMut(&ModelInferenceRequest) -> Option<String>) {
            while let Ok(request) = self.requests.recv() {
                if let Some(body) = model(&request) {
                    let response = ModelResponse {
                        request_id: request.request_id,
                        body,
                    };
                    if self.responses.send(response).is_err() {
                        return;
                    }
                }
            }
        }
    }

    impl ModelProvider for ChannelProvider {
        fn submit(&mut self, request: &ModelInferenceRequest) {
            // A vanished worker is the same as an offline model: the
            // request falls back at its deadline.
            let _ = self.requests.send(request.clone());
        }

        fn poll(&mut self, _now_tick: u64, out: &mut Vec<ModelResponse>) {
            out.extend(self.responses.try_iter());
        }
    }
}

/// Why a decision fell back to the utility policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FallbackCause {
    Timeout,
    Offline,
    Rejected(MindRejectReason),
}

/// One committed (or replayed) decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionRecord {
    /// Tick whose inputs carry the event.
    pub tick: u64,
    pub agent_id: String,
    pub issued_tick: u64,
    pub due_tick: u64,
    pub decision: ValidatedDecision,
    pub fallback: Option<FallbackCause>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MindStats {
    pub requests_issued: u64,
    pub model_calls: u64,
    pub model_decisions: u64,
    pub fallback_timeouts: u64,
    pub fallback_offline: u64,
    pub fallback_rejects: u64,
    /// Decisions rejected by the caller-supplied [`MindLegalityGate`].
    pub legality_rejections: u64,
    /// Responses for unknown or already settled requests.
    pub stale_responses: u64,
    /// Mind events read back from a recorded tape.
    pub replayed_events: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MindError {
    Spec(SpecError),
    DuplicateAgent,
}

struct Agent {
    spec: MindAgentSpec,
    fallback: UtilityFallbackPolicy,
    next_issue_tick: u64,
    in_flight: Option<u64>,
}

struct Pending {
    agent_id: String,
    issued_tick: u64,
    due_tick: u64,
    packet: PerceptionPacket,
}

/// Recent mind events shown to every agent.
const RECENT_EVENTS: usize = 16;

/// Buffers model traffic and commits decisions at tick boundaries.
pub struct MindCoordinator {
    mode: ReplayMode,
    limits: DecisionLimits,
    agents: BTreeMap<String, Agent>,
    pending: BTreeMap<u64, Pending>,
    inbox: BTreeMap<u64, String>,
    scratch: Vec<ModelResponse>,
    recent: VecDeque<PerceivedEvent>,
    next_request_id: u64,
    stats: MindStats,
    log: Vec<DecisionRecord>,
    rejections: Vec<LegalityRejectionRecord>,
    committed_events: Vec<(u64, ExternalEvent)>,
}

impl MindCoordinator {
    pub fn new(mode: ReplayMode) -> Self {
        Self {
            mode,
            limits: DecisionLimits::default(),
            agents: BTreeMap::new(),
            pending: BTreeMap::new(),
            inbox: BTreeMap::new(),
            scratch: Vec::new(),
            recent: VecDeque::new(),
            next_request_id: 1,
            stats: MindStats::default(),
            log: Vec::new(),
            rejections: Vec::new(),
            committed_events: Vec::new(),
        }
    }

    pub fn with_limits(mut self, limits: DecisionLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn add_agent(
        &mut self,
        spec: MindAgentSpec,
        fallback: UtilityFallbackPolicy,
    ) -> Result<(), MindError> {
        spec.validate().map_err(MindError::Spec)?;
        if self.agents.contains_key(&spec.agent_id) {
            return Err(MindError::DuplicateAgent);
        }
        self.agents.insert(
            spec.agent_id.clone(),
            Agent {
                spec,
                fallback,
                next_issue_tick: 0,
                in_flight: None,
            },
        );
        Ok(())
    }

    pub fn mode(&self) -> ReplayMode {
        self.mode
    }

    /// Switches mode, for example to `RecordedOnly` while re-simulating a
    /// rollback window. Pending requests stay pending.
    pub fn set_mode(&mut self, mode: ReplayMode) {
        self.mode = mode;
    }

    pub fn stats(&self) -> MindStats {
        self.stats
    }

    pub fn log(&self) -> &[DecisionRecord] {
        &self.log
    }

    pub fn legality_rejections(&self) -> &[LegalityRejectionRecord] {
        &self.rejections
    }

    pub fn committed_events(&self) -> &[(u64, ExternalEvent)] {
        &self.committed_events
    }

    pub fn pending_requests(&self) -> impl Iterator<Item = (u64, u64, u64)> + '_ {
        self.pending
            .iter()
            .map(|(id, p)| (*id, p.issued_tick, p.due_tick))
    }

    /// Runs one tick boundary using [`AllowAllLegalityGate`].
    pub fn prepare_tick(
        &mut self,
        world: &World,
        provider: Option<&mut dyn ModelProvider>,
        inputs: &mut TickInputs,
    ) -> usize {
        self.prepare_tick_with_legality(world, provider, &AllowAllLegalityGate, inputs)
    }

    /// Runs one tick boundary with a caller-supplied [`MindLegalityGate`].
    ///
    /// In `Live` mode accepted decisions are stamped with their `8..=16 B`
    /// compact payload and appended to `inputs.external` (ascending by channel,
    /// capture order within a channel). Rejected decisions are recorded in
    /// [`Self::legality_rejections`] and never emitted.
    ///
    /// In `RecordedOnly` mode neither `provider` nor `gate` is called; mind
    /// events already in `inputs` are read back intact and `0` is returned.
    pub fn prepare_tick_with_legality(
        &mut self,
        world: &World,
        provider: Option<&mut dyn ModelProvider>,
        gate: &dyn MindLegalityGate,
        inputs: &mut TickInputs,
    ) -> usize {
        let tick = world.tick();
        if self.mode == ReplayMode::RecordedOnly {
            self.read_recorded(tick, inputs);
            return 0;
        }
        let mut provider = provider;
        let mut events = Vec::new();
        if let Some(p) = provider.as_deref_mut() {
            self.scratch.clear();
            p.poll(tick, &mut self.scratch);
            for response in self.scratch.drain(..) {
                if self.pending.contains_key(&response.request_id)
                    && !self.inbox.contains_key(&response.request_id)
                {
                    self.inbox.insert(response.request_id, response.body);
                } else {
                    self.stats.stale_responses += 1;
                }
            }
        }

        let ids: Vec<u64> = self.pending.keys().copied().collect();
        for id in ids {
            if let Some(body) = self.inbox.remove(&id) {
                let pending = self.pending.remove(&id).expect("pending id");
                let agent = &self.agents[&pending.agent_id];
                let checked = decode_proposal(&body).and_then(|proposal| {
                    if proposal.request_id != id {
                        return Err(MindRejectReason::UnknownRequest);
                    }
                    validate_proposal_with(
                        &proposal,
                        &agent.spec,
                        Some(&pending.packet),
                        &self.limits,
                    )
                });
                let (decision, cause) = match checked {
                    Ok(decision) => (Some(decision), None),
                    Err(reason) => (None, Some(FallbackCause::Rejected(reason))),
                };
                events.extend(self.settle(world, tick, id, pending, decision, cause, gate));
            } else if self.pending[&id].due_tick <= tick {
                let pending = self.pending.remove(&id).expect("pending id");
                events.extend(self.settle(
                    world,
                    tick,
                    id,
                    pending,
                    None,
                    Some(FallbackCause::Timeout),
                    gate,
                ));
            }
        }

        let ready: Vec<String> = self
            .agents
            .iter()
            .filter(|(_, a)| a.in_flight.is_none() && a.next_issue_tick <= tick)
            .map(|(id, _)| id.clone())
            .collect();
        for agent_id in ready {
            let recent: Vec<PerceivedEvent> = self.recent.iter().cloned().collect();
            let agent = self.agents.get_mut(&agent_id).expect("agent");
            let packet = extract_perception_with_events(world, &agent.spec, &recent);
            let id = self.next_request_id;
            self.next_request_id += 1;
            agent.in_flight = Some(id);
            let request = ModelInferenceRequest {
                request_id: id,
                agent_id: agent_id.clone(),
                model_tier: agent.spec.model_tier.clone(),
                issued_tick: tick,
                due_tick: tick + u64::from(agent.spec.deadline_ticks),
                context: packet.context.clone(),
                context_hash: packet.context_hash,
                allowed_actions: agent.spec.allowed_actions.clone(),
            };
            self.stats.requests_issued += 1;
            let pending = Pending {
                agent_id,
                issued_tick: tick,
                due_tick: request.due_tick,
                packet,
            };
            match provider.as_deref_mut() {
                Some(p) => {
                    p.submit(&request);
                    self.stats.model_calls += 1;
                    self.pending.insert(id, pending);
                }
                None => events.extend(self.settle(
                    world,
                    tick,
                    id,
                    pending,
                    None,
                    Some(FallbackCause::Offline),
                    gate,
                )),
            }
        }

        events.sort_by(|a, b| a.0.channel.cmp(&b.0.channel));
        let n = events.len();
        for (event, record) in events {
            self.remember(tick, &event);
            self.committed_events.push((tick, event.clone()));
            self.log.push(record);
            inputs.external.push(event);
        }
        inputs.external.sort_by(|a, b| a.channel.cmp(&b.channel));
        n
    }

    #[allow(clippy::too_many_arguments)]
    fn settle(
        &mut self,
        world: &World,
        tick: u64,
        id: u64,
        pending: Pending,
        decision: Option<ValidatedDecision>,
        cause: Option<FallbackCause>,
        gate: &dyn MindLegalityGate,
    ) -> Option<(ExternalEvent, DecisionRecord)> {
        let (decision, event_base) = {
            let agent = self.agents.get_mut(&pending.agent_id)?;
            agent.in_flight = None;
            agent.next_issue_tick = tick + u64::from(agent.spec.cooldown_ticks);
            let decision = match decision {
                Some(decision) => decision,
                None => agent
                    .fallback
                    .decide(id, &agent.spec, &pending.packet)
                    .ok()?,
            };
            let event = decision.to_external_event(&agent.spec);
            (decision, event)
        };
        let payload = match gate.check(world, &pending.agent_id, &decision) {
            Ok(payload) => payload,
            Err(reject) => {
                self.stats.legality_rejections += 1;
                self.rejections.push(LegalityRejectionRecord {
                    tick,
                    agent_id: pending.agent_id,
                    action: decision.action,
                    code: reject.code,
                    reason: reject.reason,
                });
                return None;
            }
        };
        match cause {
            None => self.stats.model_decisions += 1,
            Some(FallbackCause::Timeout) => self.stats.fallback_timeouts += 1,
            Some(FallbackCause::Offline) => self.stats.fallback_offline += 1,
            Some(FallbackCause::Rejected(_)) => self.stats.fallback_rejects += 1,
        }
        let event = event_base
            .with_compact_payload(payload.as_slice())
            .expect("compact payload is 8..=16 bytes");
        let record = DecisionRecord {
            tick,
            agent_id: pending.agent_id,
            issued_tick: pending.issued_tick,
            due_tick: pending.due_tick,
            decision,
            fallback: cause,
        };
        Some((event, record))
    }

    fn remember(&mut self, tick: u64, event: &ExternalEvent) {
        if self.recent.len() == RECENT_EVENTS {
            self.recent.pop_front();
        }
        self.recent.push_back(PerceivedEvent {
            tick,
            channel: event.channel.clone(),
            source: event.target.clone(),
            payload: event.payload_i64,
        });
    }

    fn read_recorded(&mut self, tick: u64, inputs: &TickInputs) {
        for event in &inputs.external {
            let Some(label) = decode_label(event) else {
                continue;
            };
            if !self.agents.contains_key(&label.agent) {
                continue;
            }
            self.stats.replayed_events += 1;
            self.remember(tick, event);
            self.committed_events.push((tick, event.clone()));
            self.log.push(DecisionRecord {
                tick,
                agent_id: label.agent,
                issued_tick: tick,
                due_tick: tick,
                decision: ValidatedDecision {
                    request_id: label.request_id,
                    action: event.channel.clone(),
                    target: label.target,
                    value_i64: event.payload_i64,
                    utterance: label.say,
                    source: label.src.unwrap_or(DecisionSource::Model),
                    clamped: false,
                },
                fallback: None,
            });
        }
    }
}
