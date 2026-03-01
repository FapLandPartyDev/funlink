// SPDX-License-Identifier: LGPL-3.0-or-later

//! Live scripts: generated while the app runs, kept in memory, and sent to players as appends
//! (`funscript_append`) or, to players without that feature, as throttled full resends.

use std::collections::VecDeque;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{event, Inner, OfsServer, Script, State, MAX_MESSAGE};
use crate::{lock, Error, ErrorCode};

/// How long pushes are collected before they go out.
pub(super) const BATCH: Duration = Duration::from_millis(50);
/// Players without `funscript_append` get the whole script at most this often.
const FULL_INTERVAL: Duration = Duration::from_millis(250);
/// Most actions in one `funscript_append`.
const MAX_APPEND: usize = 1000;
const DEFAULT_MAX_ACTIONS: usize = 8_000;
/// The feature a player lists in `device_hello` to accept appends.
pub(super) const APPEND_FEATURE: &str = "funscript_append";

/// A live script's kept state, stored among the server's scripts.
pub(super) struct LiveState {
    /// Tells this script apart from an earlier one of the same name.
    pub id: u64,
    actions: VecDeque<(u64, f64)>,
    /// The latest pushed `at`, also after trimming.
    last_at: Option<u64>,
    max_actions: usize,
    /// Some player still lacks the latest actions.
    dirty: bool,
    last_full: Option<Instant>,
}

impl LiveState {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            actions: VecDeque::new(),
            last_at: None,
            max_actions: DEFAULT_MAX_ACTIONS,
            dirty: false,
            last_full: None,
        }
    }

    /// The kept script in the usual funscript shape, for a `funscript_change` named `name`.
    /// When the whole message would exceed 256 KiB, only the newest actions that fit.
    pub fn funscript(&self, name: &str) -> Value {
        let shape = |actions: Vec<Value>| json!({ "version": "1.0", "inverted": false, "range": 100, "actions": actions });
        let empty = json!({
            "type": "event",
            "name": "funscript_change",
            "data": { "name": name, "funscript": shape(Vec::new()) },
        });
        let mut budget = MAX_MESSAGE.saturating_sub(empty.to_string().len());
        let mut start = self.actions.len();
        for (index, &(at, pos)) in self.actions.iter().enumerate().rev() {
            // The action and its separating comma.
            let size = json!({ "at": at, "pos": pos }).to_string().len() + 1;
            if size > budget {
                break;
            }
            budget -= size;
            start = index;
        }
        shape(actions(self.actions.range(start..)))
    }

    /// The latest kept `at`, which a player that got [`Self::funscript`] has.
    pub fn latest(&self) -> Option<u64> {
        self.actions.back().map(|&(at, _)| at)
    }

    fn trim(&mut self) {
        while self.actions.len() > self.max_actions {
            self.actions.pop_front();
        }
    }
}

fn actions<'a>(actions: impl Iterator<Item = &'a (u64, f64)>) -> Vec<Value> {
    actions
        .map(|&(at, pos)| json!({ "at": at, "pos": pos }))
        .collect()
}

fn full_frame(name: &str, live: &LiveState) -> Arc<[u8]> {
    event(
        "funscript_change",
        json!({ "name": name, "funscript": live.funscript(name) }),
    )
}

/// Sends what players of one live script lack. Returns whether something still waits for
/// the full-resend throttle.
fn flush_one(state: &mut State, index: usize, now: Instant) -> bool {
    let State {
        scripts, players, ..
    } = state;
    let (name, Script::Live(live)) = &mut scripts[index] else {
        return false;
    };
    if !live.dirty {
        return false;
    }
    let Some(latest) = live.latest() else {
        live.dirty = false;
        return false;
    };
    let mut waiting = false;
    let mut full: Option<Arc<[u8]>> = None;
    let throttle_open = live
        .last_full
        .map_or(true, |last| now.duration_since(last) >= FULL_INTERVAL);
    for connection in players.iter_mut() {
        let have = connection.sent.get(&live.id).copied();
        if have.is_some_and(|have| have >= latest) {
            continue;
        }
        if connection.appends() {
            let start = have.map_or(0, |have| {
                live.actions.partition_point(|&(at, _)| at <= have)
            });
            let new: Vec<_> = live.actions.range(start..).collect();
            for chunk in new.chunks(MAX_APPEND) {
                let data = json!({ "name": name, "actions": actions(chunk.iter().copied()) });
                connection.outbox.push(event("funscript_append", data));
            }
            connection.sent.insert(live.id, latest);
        } else if throttle_open {
            let frame = full.get_or_insert_with(|| full_frame(name, live));
            connection.outbox.push(frame.clone());
            connection.sent.insert(live.id, latest);
        } else {
            waiting = true;
        }
    }
    if full.is_some() {
        live.last_full = Some(now);
    }
    live.dirty = waiting;
    waiting
}

/// Flushes every live script. Returns whether some still wait for the throttle.
pub(super) fn flush_all(state: &mut State) -> bool {
    let now = Instant::now();
    let mut waiting = false;
    for index in 0..state.scripts.len() {
        waiting |= flush_one(state, index, now);
    }
    waiting
}

/// Sends batched pushes every 50 ms while there are any.
pub(super) fn flusher(inner: &Inner) {
    let mut state = lock(&inner.state);
    loop {
        while !state.closed && !state.live_pending {
            state = inner
                .wake
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let deadline = Instant::now() + BATCH;
        while !state.closed {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            state = inner
                .wake
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        if state.closed {
            return;
        }
        state.live_pending = flush_all(&mut state);
    }
}

/// A script the app generates while it runs, from [`OfsServer::live_script`].
///
/// Push actions a little ahead of the media time, about 100 to 250 ms, so players can
/// interpolate towards them. Pushes go out in batches every 50 ms: as `funscript_append` to
/// players that list that feature, and as the whole script, at most every 250 ms, to the rest.
/// Dropping the handle, or calling [`LiveScript::remove`], removes the script from players.
///
/// ```no_run
/// use funlink::ofs::OfsServer;
/// let ofs = OfsServer::builder("My Game").id("my-game").start(|_| {})?;
/// let live = ofs.live_script("live.funscript")?;
/// live.push(12_500, 80.0)?;
/// live.push_all([(12_750, 20.0), (13_000, 90.0)])?;
/// # Ok::<(), funlink::Error>(())
/// ```
pub struct LiveScript {
    inner: Arc<Inner>,
    name: String,
    id: u64,
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

impl OfsServer {
    /// Starts a live script named like a file, such as `live.funscript`: an empty script that
    /// grows with [`LiveScript::push`]. It replaces any script of that name, and players get it
    /// at once as an empty `funscript_change`. Fails with `invalid_argument` when the name is
    /// empty.
    pub fn live_script(&self, name: impl Into<String>) -> Result<LiveScript, Error> {
        let name = name.into();
        if name.is_empty() {
            return Err(invalid("the script name must not be empty"));
        }
        let mut state = lock(&self.inner.state);
        let id = state.next_live;
        state.next_live += 1;
        let live = LiveState::new(id);
        state.broadcast(
            "funscript_change",
            json!({ "name": name, "funscript": live.funscript(&name) }),
        );
        state.put_script(&name, Script::Live(live));
        Ok(LiveScript {
            inner: self.inner.clone(),
            name,
            id,
        })
    }
}

impl LiveScript {
    /// The script name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Runs `change` on this script's state, or fails when the script ended: removed, or
    /// replaced through [`OfsServer::set_script`], [`OfsServer::remove_script`],
    /// [`OfsServer::clear_scripts`] or another [`OfsServer::live_script`] of the same name.
    fn with<T>(
        &self,
        change: impl FnOnce(&mut State, usize) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut state = lock(&self.inner.state);
        let index = state
            .scripts
            .iter()
            .position(|(_, script)| matches!(script, Script::Live(live) if live.id == self.id))
            .ok_or_else(|| invalid("the live script was removed or replaced"))?;
        change(&mut state, index)
    }

    fn live(state: &mut State, index: usize) -> &mut LiveState {
        match &mut state.scripts[index].1 {
            Script::Live(live) => live,
            Script::Fixed(_) => unreachable!("checked by with()"),
        }
    }

    /// Adds one action: `at_ms` in media time, later than the last pushed action, and `pos`
    /// from 0 to 100. Fails with `invalid_argument` otherwise or when the script ended.
    pub fn push(&self, at_ms: u64, pos: f64) -> Result<(), Error> {
        self.push_all([(at_ms, pos)])
    }

    /// Adds several actions as `(at_ms, pos)`, with the same rules as [`LiveScript::push`].
    /// Either all of them are added or, on an error, none.
    pub fn push_all(&self, actions: impl IntoIterator<Item = (u64, f64)>) -> Result<(), Error> {
        let actions: Vec<_> = actions.into_iter().collect();
        let woke = self.with(|state, index| {
            let live = Self::live(state, index);
            let mut last = live.last_at;
            for &(at, pos) in &actions {
                if !(0.0..=100.0).contains(&pos) {
                    return Err(invalid("pos must be a number from 0 to 100"));
                }
                if last.is_some_and(|last| at <= last) {
                    return Err(invalid(
                        "each action must be later than the last pushed one",
                    ));
                }
                last = Some(at);
            }
            if actions.is_empty() {
                return Ok(false);
            }
            live.last_at = last;
            live.actions.extend(actions.iter().copied());
            live.trim();
            live.dirty = true;
            state.live_pending = true;
            Ok(true)
        })?;
        if woke {
            self.inner.wake.notify_all();
        }
        Ok(())
    }

    /// Sends pushed actions now instead of with the next batch. Full resends to players
    /// without `funscript_append` still wait for their 250 ms throttle.
    pub fn flush(&self) {
        let _ = self.with(|state, index| {
            if flush_one(state, index, Instant::now()) {
                state.live_pending = true;
            }
            Ok(())
        });
        self.inner.wake.notify_all();
    }

    /// Drops all actions and sends the empty script, so players reset it. The next action may
    /// start at any time again.
    pub fn clear(&self) -> Result<(), Error> {
        self.with(|state, index| {
            let live = Self::live(state, index);
            live.actions.clear();
            live.last_at = None;
            live.dirty = false;
            let id = live.id;
            let frame = full_frame(&self.name, live);
            for connection in &mut state.players {
                connection.outbox.push(frame.clone());
                connection.sent.remove(&id);
            }
            Ok(())
        })
    }

    /// Keeps at most this many actions, dropping the oldest; 8000 by default. Players keep
    /// what they already have; later full resends and replays carry only the kept actions.
    pub fn set_max_actions(&self, max_actions: usize) -> Result<(), Error> {
        if max_actions == 0 {
            return Err(invalid("max_actions must be at least 1"));
        }
        self.with(|state, index| {
            let live = Self::live(state, index);
            live.max_actions = max_actions;
            live.trim();
            Ok(())
        })
    }

    /// The actions kept now, as `(at_ms, pos)`.
    pub fn actions(&self) -> Vec<(u64, f64)> {
        self.with(|state, index| Ok(Self::live(state, index).actions.iter().copied().collect()))
            .unwrap_or_default()
    }

    /// Sends `funscript_remove` and ends the script. Same as dropping the handle.
    pub fn remove(self) {}
}

impl Drop for LiveScript {
    fn drop(&mut self) {
        let _ = self.with(|state, index| {
            state.scripts.remove(index);
            for connection in &mut state.players {
                connection.sent.remove(&self.id);
            }
            state.broadcast("funscript_remove", json!({ "name": self.name }));
            Ok(())
        });
    }
}

impl std::fmt::Debug for LiveScript {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveScript")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}
