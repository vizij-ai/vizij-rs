//! The speech skill: the say contract's re-export — identical across the
//! text-to-speech providers — and the fragment that implements the skill.
//!
//! A provider implements [`Say`] under its own module id: its `say` call is
//! re-invoked each tick while `Running` (the poll-on-tick contract) and
//! streams through its mutable parameters the viseme at the audio playhead
//! (`viseme`, one of the face standard's shapes) and the utterance while its
//! audio plays (`speech`: the text from the moment playback starts, whether
//! or not synthesis has finished, empty before and after). The skill's
//! fragment hosts that call on the run's own argument bundle, drives the
//! lips from the streamed viseme and writes the utterance as the face's
//! speech state; the device routes the call to the provider it registered
//! by the function id.

use arora_behavior::TaskId;
use arora_types::{
    data::{DataError, Key, StateChange},
    value::Value,
};
use std::collections::{HashMap, HashSet};
use vizij_arora_host::standard;
use vizij_graph_core::types::{GraphSpec, NodeType};

use uuid::Uuid;
use vizij_arora_host::skills;

use crate::TaskFragment;

/// The say contract, which lets a provider crate implement the call without
/// depending on the skill that hosts it.
pub use vizij_arora_host::skills::{say, Say, SILENCE_VISEME};

/// The parameter `id → name` map the fragment serves as `task/<name>`
/// inputs: the call's inputs, not its `viseme` and `speech` outputs.
pub fn say_parameters() -> HashMap<Uuid, String> {
    [say::ids::say::TEXT, say::ids::say::VOICE]
        .into_iter()
        .zip(skills::SAY_PARAMS)
        .map(|(id, name)| (id, name.to_string()))
        .collect()
}

/// The say task fragment, parsed from the shipped asset with the face's rig
/// prefix on the controls it writes — what the device's interpreter grafts
/// per run.
pub fn say_fragment(rig_prefix: &str) -> TaskFragment {
    let mut fragment =
        TaskFragment::parse_with_rig_prefix(skills::SAY_JSON, rig_prefix, say_parameters())
            .expect("the shipped say asset parses");
    fragment.speech_prefix = Some(rig_prefix.to_owned());
    fragment
}

/// The say fragment the device registers, honoring the face's pinned
/// override: a bundle-embedded `skill::say` fragment replaces the shipped
/// behavior. An embedded fragment that does not hold the task contract is
/// refused loudly and the built-in serves.
pub fn say_fragment_from(
    embedded: &[(String, serde_json::Value)],
    rig_prefix: &str,
) -> TaskFragment {
    if let Some((_, spec)) = embedded.iter().find(|(id, _)| id == say::NAME) {
        match TaskFragment::parse_with_rig_prefix(&spec.to_string(), rig_prefix, say_parameters()) {
            Ok(fragment) => {
                log::info!("say: the face's embedded skill fragment overrides the built-in");
                return fragment;
            }
            Err(e) => log::warn!("embedded say fragment refused ({e}); the built-in serves"),
        }
    }
    say_fragment(rig_prefix)
}

/// A speech task owns its playback until the interpreter retires the task.
/// A pending decode or unlock may outlive the last poll of the provider.
#[derive(Default)]
pub struct PlaybackOwner(std::sync::Mutex<Vec<std::task::Waker>>);

impl PlaybackOwner {
    /// Wake observers on retirement, without keeping the owner alive.
    pub async fn retired(owner: std::sync::Weak<Self>) {
        use std::task::Poll;
        std::future::poll_fn(move |cx| {
            let Some(live) = owner.upgrade() else {
                return Poll::Ready(());
            };
            let mut pending = live.0.lock().unwrap();
            if !pending.iter().any(|w| w.will_wake(cx.waker())) {
                pending.push(cx.waker().clone());
            }
            Poll::Pending
        })
        .await
    }
}

impl Drop for PlaybackOwner {
    fn drop(&mut self) {
        for pending in self.0.get_mut().unwrap().drain(..) {
            pending.wake();
        }
    }
}

#[derive(Default)]
struct PlaybackState {
    tasks: Option<Vec<std::sync::Weak<()>>>,
    evaluating: bool,
    tick: u64,
    claims: HashMap<u64, (std::sync::Arc<PlaybackOwner>, bool)>,
}

/// A device-local record of the built-in speech calls in one graph.
/// Concurrent tasks sharing a provider slot keep it while any caller polls.
#[derive(Default, Clone)]
pub struct PlaybackScope(std::sync::Arc<std::sync::Mutex<PlaybackState>>);

impl PlaybackScope {
    /// Update the known callers on graph changes. Reusing the same text
    /// after all previous tasks retired is always a new utterance.
    pub(super) fn refresh(&self, tasks: Option<Vec<std::sync::Weak<()>>>) {
        let mut state = self.0.lock().unwrap();
        if state
            .tasks
            .as_ref()
            .is_some_and(|old| old.iter().all(|task| task.upgrade().is_none()))
        {
            state.claims.clear();
        }
        state.tasks = tasks;
    }

    pub(super) fn begin(&self) {
        let mut state = self.0.lock().unwrap();
        state.evaluating = state.tasks.is_some();
        state.tick = state.tick.wrapping_add(1);
    }

    /// Simultaneous built-in tasks sharing one utterance must see the same
    /// playhead sample, including completion, in this evaluation only.
    pub fn shared_tick(&self) -> Option<u64> {
        let state = self.0.lock().unwrap();
        (state.evaluating && state.tasks.as_ref().is_some_and(|tasks| tasks.len() > 1))
            .then_some(state.tick)
    }

    /// The provider calls this once per poll with its own content key.
    /// A graph with custom speech writers retains its normal timeout.
    pub fn claim(&self, key: u64) -> Option<std::sync::Weak<PlaybackOwner>> {
        let mut state = self.0.lock().unwrap();
        if !state.evaluating {
            return None;
        }
        let (owner, seen) = state.claims.entry(key).or_default();
        *seen = true;
        Some(std::sync::Arc::downgrade(owner))
    }

    pub(super) fn finish(&self, complete: bool) {
        let mut state = self.0.lock().unwrap();
        if state.evaluating {
            state
                .claims
                .retain(|_, (_, seen)| std::mem::take(seen) || !complete);
        }
        state.evaluating = false;
    }
}

pub(super) type ReleaseFn = dyn Fn(&Key, StateChange) -> Result<(), DataError> + Send + Sync;

/// Only the built-in say fragment opts in. Preserve any output shared
/// with another writer in the graph, even if both wrote on this tick.
pub(super) fn release(rig: &str, task: TaskId, spec: &GraphSpec) -> StateChange {
    let prefix = format!("{}/", super::run_node_prefix(task));
    let mut ours = HashSet::new();
    let mut others = HashSet::new();
    for node in &spec.nodes {
        if !matches!(node.kind, NodeType::Output) {
            continue;
        }
        let Some(path) = &node.params.path else {
            continue;
        };
        if node.id.starts_with(&prefix) {
            ours.insert(path.to_string());
        } else {
            others.insert(path.to_string());
        }
    }
    let mut change = StateChange::new();

    let paths = [standard::SPEECH.to_string(), standard::VISEME.to_string()]
        .into_iter()
        .chain(standard::VISEME_SHAPES.map(standard::viseme_path));
    for path in paths {
        let key = Key::from(format!("{rig}{path}"));
        if !ours.contains(&key.path) || others.contains(&key.path) {
            continue;
        }
        let rest = if key.path.ends_with(standard::SPEECH) {
            Value::String(String::new())
        } else if key.path.ends_with(standard::VISEME) {
            Value::String(SILENCE_VISEME.into())
        } else {
            Value::F32(0.0)
        };
        change.set.insert(key, Some(rest));
    }
    change
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_speech_slot_lives_through_shared_polls_and_stops_after_the_last() {
        use std::sync::Arc;
        let a = Arc::new(());
        let b = Arc::new(());
        let scope = super::PlaybackScope::default();
        scope.refresh(Some(vec![Arc::downgrade(&a), Arc::downgrade(&b)]));
        scope.begin();
        let tick = scope.shared_tick().unwrap();
        assert_eq!(Some(tick), scope.shared_tick());
        let shared = scope.claim(1).unwrap();
        assert!(scope.claim(1).unwrap().ptr_eq(&shared));
        let other = scope.claim(2).unwrap();
        scope.finish(true);
        assert_eq!(None, scope.shared_tick());
        scope.begin();
        assert_ne!(tick, scope.shared_tick().unwrap());
        scope.finish(false);
        drop(a);
        scope.refresh(Some(vec![Arc::downgrade(&b)]));
        scope.begin();
        assert_eq!(None, scope.shared_tick());
        assert!(scope.claim(1).unwrap().ptr_eq(&shared));
        scope.finish(true);
        assert!(other.upgrade().is_none());
        assert!(shared.upgrade().is_some());
        scope.begin();
        scope.finish(false);
        assert!(
            shared.upgrade().is_some(),
            "an aborted evaluation proves nothing"
        );
        drop(b);
        let next = Arc::new(());
        scope.refresh(Some(vec![Arc::downgrade(&next)]));
        assert!(shared.upgrade().is_none());
        scope.begin();
        assert!(!scope.claim(1).unwrap().ptr_eq(&shared));
        scope.finish(true);
        scope.refresh(None);
        scope.begin();
        assert!(scope.claim(1).is_none(), "custom writers do not opt in");
        scope.finish(true);
    }

    #[test]
    fn a_retired_speech_slot_wakes_its_player_once() {
        use std::future::Future;
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use std::task::{Context, Wake};
        #[derive(Default)]
        struct Player(AtomicUsize);
        impl Wake for Player {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let slot = Arc::new(super::PlaybackOwner::default());
        let player = Arc::new(Player::default());
        let waker = player.clone().into();
        let mut context = Context::from_waker(&waker);
        let mut wait = std::pin::pin!(super::PlaybackOwner::retired(Arc::downgrade(&slot)));
        for _ in 0..2 {
            assert!(wait.as_mut().poll(&mut context).is_pending());
        }
        drop(slot);
        assert_eq!(player.0.load(Ordering::Relaxed), 1);
        assert!(wait.as_mut().poll(&mut context).is_ready());
    }

    #[test]
    fn the_fragment_hosts_the_say_call_and_writes_the_lips() {
        let fragment = say_fragment("rig/f/");
        let spec = serde_json::to_value(&fragment.spec).unwrap();
        let nodes = spec["nodes"].as_array().unwrap();
        assert!(nodes
            .iter()
            .any(|n| n["params"]["function"] == say::ids::say::FUNCTION.to_string()));
        let outputs: Vec<&str> = nodes
            .iter()
            .filter(|n| n["kind"] == "output" || n["type"] == "output")
            .filter_map(|n| n["params"]["path"].as_str())
            .collect();
        assert!(outputs.contains(&"rig/f/standard/vizij/viseme/PP"));
        assert!(outputs.contains(&"rig/f/standard/vizij/viseme"));
        assert!(outputs.contains(&"rig/f/standard/vizij/speech"));
        assert!(outputs.contains(&"task/status"));
        assert!(outputs.contains(&"task/feedback"));
    }

    #[test]
    fn the_fragment_serves_the_call_s_inputs_by_their_contract_ids() {
        assert_eq!(
            say_parameters(),
            HashMap::from([
                (say::ids::say::TEXT, "text".to_string()),
                (say::ids::say::VOICE, "voice".to_string()),
            ])
        );
    }
}
