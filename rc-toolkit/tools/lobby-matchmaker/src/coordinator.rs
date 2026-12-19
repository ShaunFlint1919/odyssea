//! Lobby coordinator: players, queue, rooms and their state machines.
//!
//! Pure and synchronous — every method takes `now` (ms) explicitly and pushes
//! outgoing messages to `outbox`. The tokio server and the offline simulator
//! both drive this same type, so the rules are unit-testable without sockets.
//!
//! Room lifecycle:
//! ```text
//!  formed ─► WaitingReady ──all ready──► Countdown ──elapsed──► Launched (handed off)
//!               │  ▲                         │
//!   deadline:   │  └── unready/disconnect ───┘
//!   kick unready; ≥min ready → Countdown, else disband → ready players requeued (keep priority)
//! ```

use crate::matcher::{MatchConfig, Matcher, Ticket};
use rc_core::rng::Rng;
use rc_proto::lobby::{ClientMsg, PlayerLocation, RoomMember, ServerMsg};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    WaitingReady { deadline: u64 },
    Countdown { ends_at: u64 },
}

#[derive(Clone, Debug)]
struct Member {
    ticket: Ticket,
    ready: bool,
    connected: bool,
}

#[derive(Clone, Debug)]
struct Room {
    members: Vec<Member>,
    phase: Phase,
}

impl Room {
    fn view(&self) -> Vec<RoomMember> {
        self.members
            .iter()
            .map(|m| RoomMember {
                player_id: m.ticket.player_id.clone(),
                rating: m.ticket.rating,
                ready: m.ready,
                connected: m.connected,
            })
            .collect()
    }
    fn spread(&self) -> u32 {
        let r = self.members.iter().map(|m| m.ticket.rating);
        r.clone().max().unwrap_or(0) - r.min().unwrap_or(0)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Loc {
    Idle,
    Queued,
    Room(u64),
}

#[derive(Clone, Debug)]
struct Player {
    token: String,
    connected: bool,
    disconnected_at: Option<u64>,
    loc: Loc,
}

#[derive(Serialize, Default, Debug, Clone)]
pub struct Stats {
    pub rooms_formed: u64,
    pub matches_started: u64,
    pub players_matched: u64,
    pub ready_timeouts: u64,
    pub rooms_disbanded: u64,
    pub reconnects: u64,
    pub expired_disconnects: u64,
    pub wait_ms: Vec<u64>,
    pub spreads: Vec<u32>,
    pub room_sizes: Vec<usize>,
}

pub struct Coordinator {
    pub cfg: MatchConfig,
    matcher: Matcher,
    rooms: BTreeMap<u64, Room>,
    players: HashMap<String, Player>,
    next_room: u64,
    next_instance: usize,
    rng: Rng,
    pub outbox: Vec<(String, ServerMsg)>,
    pub stats: Stats,
}

fn err(code: &str, message: impl Into<String>) -> ServerMsg {
    ServerMsg::Error {
        code: code.into(),
        message: message.into(),
    }
}

impl Coordinator {
    pub fn new(cfg: MatchConfig, seed: u64) -> Self {
        Coordinator {
            cfg,
            matcher: Matcher::default(),
            rooms: BTreeMap::new(),
            players: HashMap::new(),
            next_room: 1,
            next_instance: 0,
            rng: Rng::new(seed),
            outbox: Vec::new(),
            stats: Stats::default(),
        }
    }

    fn send(&mut self, to: &str, msg: ServerMsg) {
        self.outbox.push((to.to_string(), msg));
    }

    pub fn queued(&self) -> usize {
        self.matcher.len()
    }
    pub fn active_rooms(&self) -> usize {
        self.rooms.len()
    }
    pub fn is_connected(&self, player: &str) -> bool {
        self.players.get(player).is_some_and(|p| p.connected)
    }

    fn location(&self, p: &Player) -> PlayerLocation {
        match p.loc {
            Loc::Idle => PlayerLocation::Idle,
            Loc::Queued => PlayerLocation::Queued,
            Loc::Room(id) => PlayerLocation::InRoom { room_id: id },
        }
    }

    /// Handles `hello`. Returns `false` if the connection should be rejected.
    pub fn hello(&mut self, player_id: &str, token: Option<&str>) -> bool {
        if player_id.is_empty() || player_id.len() > 64 {
            self.send(
                player_id,
                err("bad_player_id", "player_id must be 1..=64 bytes"),
            );
            return false;
        }
        match self.players.get(player_id).cloned() {
            Some(p) if token == Some(p.token.as_str()) => {
                // Resume.
                let p = self.players.get_mut(player_id).expect("exists");
                p.connected = true;
                p.disconnected_at = None;
                let loc = p.loc.clone();
                let token = p.token.clone();
                self.stats.reconnects += 1;
                let location = self.location(&self.players[player_id]);
                self.send(
                    player_id,
                    ServerMsg::Welcome {
                        player_id: player_id.into(),
                        token,
                        resumed: true,
                        location,
                    },
                );
                if let Loc::Room(id) = loc {
                    if let Some(room) = self.rooms.get_mut(&id) {
                        if let Some(m) = room
                            .members
                            .iter_mut()
                            .find(|m| m.ticket.player_id == player_id)
                        {
                            m.connected = true;
                        }
                        let members = room.view();
                        for m in room.members.clone() {
                            self.send(
                                &m.ticket.player_id,
                                ServerMsg::RoomUpdate {
                                    room_id: id,
                                    members: members.clone(),
                                },
                            );
                        }
                    }
                }
                true
            }
            Some(p) if p.connected => {
                self.send(
                    player_id,
                    err("already_connected", "this player is connected elsewhere"),
                );
                false
            }
            Some(_) if token.is_some() => {
                self.send(
                    player_id,
                    err("bad_token", "reconnect token does not match"),
                );
                false
            }
            Some(_) => {
                self.send(
                    player_id,
                    err(
                        "token_required",
                        "player is in a grace period; reconnect with your token",
                    ),
                );
                false
            }
            None => {
                let token = format!("{:016x}", self.rng.next_u64());
                self.players.insert(
                    player_id.into(),
                    Player {
                        token: token.clone(),
                        connected: true,
                        disconnected_at: None,
                        loc: Loc::Idle,
                    },
                );
                self.send(
                    player_id,
                    ServerMsg::Welcome {
                        player_id: player_id.into(),
                        token,
                        resumed: false,
                        location: PlayerLocation::Idle,
                    },
                );
                true
            }
        }
    }

    pub fn handle(&mut self, player_id: &str, msg: ClientMsg, now: u64) {
        let Some(p) = self.players.get(player_id).cloned() else {
            self.send(player_id, err("no_session", "send hello first"));
            return;
        };
        match msg {
            ClientMsg::Hello { .. } => {
                self.send(player_id, err("duplicate_hello", "already identified"))
            }
            ClientMsg::Ping => self.send(player_id, ServerMsg::Pong),
            ClientMsg::Queue {
                rating,
                class,
                mode,
            } => {
                if p.loc != Loc::Idle {
                    self.send(player_id, err("not_idle", "already queued or in a room"));
                    return;
                }
                if rating > 10_000 {
                    self.send(player_id, err("bad_rating", "rating out of range"));
                    return;
                }
                self.matcher.enqueue(Ticket {
                    player_id: player_id.into(),
                    rating,
                    class,
                    mode,
                    enqueued_at: now,
                });
                self.players.get_mut(player_id).expect("exists").loc = Loc::Queued;
                let queue_size = self.matcher.queue_size((mode, class));
                self.send(
                    player_id,
                    ServerMsg::Queued {
                        mode,
                        class,
                        queue_size,
                    },
                );
            }
            ClientMsg::CancelQueue => {
                if self.matcher.remove(player_id).is_some() {
                    self.players.get_mut(player_id).expect("exists").loc = Loc::Idle;
                    self.send(player_id, ServerMsg::QueueCancelled);
                } else {
                    self.send(player_id, err("not_queued", "not in queue"));
                }
            }
            ClientMsg::Ready { ready } => match p.loc {
                Loc::Room(id) => self.set_ready(id, player_id, ready, now),
                _ => self.send(player_id, err("not_in_room", "not in a room")),
            },
            ClientMsg::Leave => match p.loc {
                Loc::Room(id) => {
                    self.remove_member(id, player_id, now, "left");
                    self.players.get_mut(player_id).expect("exists").loc = Loc::Idle;
                    self.send(
                        player_id,
                        ServerMsg::Removed {
                            reason: "you left the room".into(),
                        },
                    );
                }
                Loc::Queued => self.handle(player_id, ClientMsg::CancelQueue, now),
                Loc::Idle => {}
            },
        }
    }

    pub fn disconnect(&mut self, player_id: &str, now: u64) {
        let Some(p) = self.players.get_mut(player_id) else {
            return;
        };
        p.connected = false;
        p.disconnected_at = Some(now);
        if let Loc::Room(id) = p.loc {
            if let Some(room) = self.rooms.get_mut(&id) {
                if let Some(m) = room
                    .members
                    .iter_mut()
                    .find(|m| m.ticket.player_id == player_id)
                {
                    m.connected = false;
                    m.ready = false;
                }
                self.cancel_countdown(id, now, &format!("{player_id} disconnected"));
                self.broadcast_room(id);
            }
        }
    }

    fn broadcast_room(&mut self, id: u64) {
        let Some(room) = self.rooms.get(&id) else {
            return;
        };
        let members = room.view();
        let ids: Vec<String> = room
            .members
            .iter()
            .map(|m| m.ticket.player_id.clone())
            .collect();
        for pid in ids {
            self.send(
                &pid,
                ServerMsg::RoomUpdate {
                    room_id: id,
                    members: members.clone(),
                },
            );
        }
    }

    fn cancel_countdown(&mut self, id: u64, now: u64, reason: &str) {
        let deadline = now + self.cfg.ready_timeout_ms;
        let Some(room) = self.rooms.get_mut(&id) else {
            return;
        };
        if matches!(room.phase, Phase::Countdown { .. }) {
            room.phase = Phase::WaitingReady { deadline };
            let ids: Vec<String> = room
                .members
                .iter()
                .map(|m| m.ticket.player_id.clone())
                .collect();
            for pid in ids {
                self.send(
                    &pid,
                    ServerMsg::CountdownCancelled {
                        room_id: id,
                        reason: reason.into(),
                    },
                );
            }
        }
    }

    fn set_ready(&mut self, id: u64, player_id: &str, ready: bool, now: u64) {
        let Some(room) = self.rooms.get_mut(&id) else {
            return;
        };
        if let Some(m) = room
            .members
            .iter_mut()
            .find(|m| m.ticket.player_id == player_id)
        {
            if m.ready == ready {
                return;
            }
            m.ready = ready;
        }
        if !ready {
            self.cancel_countdown(id, now, &format!("{player_id} is no longer ready"));
        }
        self.broadcast_room(id);
    }

    /// Removes a member; disbands the room if it can no longer start.
    fn remove_member(&mut self, id: u64, player_id: &str, now: u64, why: &str) {
        let Some(room) = self.rooms.get_mut(&id) else {
            return;
        };
        room.members.retain(|m| m.ticket.player_id != player_id);
        if room.members.len() < self.cfg.room_min {
            self.disband(
                id,
                &format!(
                    "room fell below {} players ({player_id} {why})",
                    self.cfg.room_min
                ),
            );
        } else {
            self.cancel_countdown(id, now, &format!("{player_id} {why}"));
            self.broadcast_room(id);
        }
    }

    /// Requeues remaining connected members with their original queue time.
    fn disband(&mut self, id: u64, reason: &str) {
        let Some(room) = self.rooms.remove(&id) else {
            return;
        };
        self.stats.rooms_disbanded += 1;
        for m in room.members {
            let pid = m.ticket.player_id.clone();
            let Some(p) = self.players.get_mut(&pid) else {
                continue;
            };
            p.loc = Loc::Queued;
            self.matcher.enqueue(m.ticket);
            self.send(
                &pid,
                ServerMsg::ReturnedToQueue {
                    reason: reason.into(),
                },
            );
        }
    }

    pub fn tick(&mut self, now: u64) {
        // 1. Expire disconnected players past the grace period.
        let grace = self.cfg.reconnect_grace_ms;
        let expired: Vec<String> = self
            .players
            .iter()
            .filter(|(_, p)| {
                p.disconnected_at
                    .is_some_and(|t| now.saturating_sub(t) >= grace)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for pid in expired {
            let p = self.players.remove(&pid).expect("listed");
            self.stats.expired_disconnects += 1;
            match p.loc {
                Loc::Queued => {
                    self.matcher.remove(&pid);
                }
                Loc::Room(id) => self.remove_member(id, &pid, now, "did not reconnect in time"),
                Loc::Idle => {}
            }
        }

        // 2. Form rooms.
        for group in self.matcher.form(now, &self.cfg) {
            let id = self.next_room;
            self.next_room += 1;
            let members: Vec<Member> = group
                .into_iter()
                .map(|t| {
                    let connected = self.players.get(&t.player_id).is_some_and(|p| p.connected);
                    Member {
                        ticket: t,
                        ready: false,
                        connected,
                    }
                })
                .collect();
            let room = Room {
                members,
                phase: Phase::WaitingReady {
                    deadline: now + self.cfg.ready_timeout_ms,
                },
            };
            self.stats.rooms_formed += 1;
            self.stats.spreads.push(room.spread());
            self.stats.room_sizes.push(room.members.len());
            let view = room.view();
            let (mode, class) = (room.members[0].ticket.mode, room.members[0].ticket.class);
            for m in &room.members {
                self.stats
                    .wait_ms
                    .push(now.saturating_sub(m.ticket.enqueued_at));
                if let Some(p) = self.players.get_mut(&m.ticket.player_id) {
                    p.loc = Loc::Room(id);
                }
                self.outbox.push((
                    m.ticket.player_id.clone(),
                    ServerMsg::RoomJoined {
                        room_id: id,
                        mode,
                        class,
                        members: view.clone(),
                        ready_timeout_s: (self.cfg.ready_timeout_ms / 1000) as u32,
                    },
                ));
            }
            self.rooms.insert(id, room);
        }

        // 3. Advance room state machines.
        let ids: Vec<u64> = self.rooms.keys().copied().collect();
        for id in ids {
            let Some(room) = self.rooms.get(&id).cloned() else {
                continue;
            };
            match room.phase {
                Phase::WaitingReady { deadline } => {
                    let all_ready = room.members.iter().all(|m| m.ready && m.connected);
                    if all_ready && room.members.len() >= self.cfg.room_min {
                        self.start_countdown(id, now);
                    } else if now >= deadline {
                        let unready: Vec<String> = room
                            .members
                            .iter()
                            .filter(|m| !(m.ready && m.connected))
                            .map(|m| m.ticket.player_id.clone())
                            .collect();
                        for pid in &unready {
                            self.stats.ready_timeouts += 1;
                            if let Some(r) = self.rooms.get_mut(&id) {
                                r.members.retain(|m| &m.ticket.player_id != pid);
                            }
                            if let Some(p) = self.players.get_mut(pid) {
                                p.loc = Loc::Idle;
                            }
                            self.send(
                                pid,
                                ServerMsg::Removed {
                                    reason: "ready check timed out".into(),
                                },
                            );
                        }
                        let remaining = self.rooms.get(&id).map_or(0, |r| r.members.len());
                        if remaining >= self.cfg.room_min {
                            self.start_countdown(id, now);
                        } else {
                            self.disband(id, "not enough players readied up");
                        }
                    }
                }
                Phase::Countdown { ends_at } if now >= ends_at => {
                    let instance =
                        self.cfg.instances[self.next_instance % self.cfg.instances.len()].clone();
                    self.next_instance += 1;
                    let room = self.rooms.remove(&id).expect("exists");
                    self.stats.matches_started += 1;
                    self.stats.players_matched += room.members.len() as u64;
                    for m in room.members {
                        if let Some(p) = self.players.get_mut(&m.ticket.player_id) {
                            p.loc = Loc::Idle;
                        }
                        self.send(
                            &m.ticket.player_id,
                            ServerMsg::MatchStart {
                                room_id: id,
                                instance: instance.clone(),
                            },
                        );
                    }
                }
                Phase::Countdown { .. } => {}
            }
        }

        // 4. Forget idle, disconnected players with nothing to resume.
        self.players
            .retain(|_, p| p.connected || p.loc != Loc::Idle);
    }

    fn start_countdown(&mut self, id: u64, now: u64) {
        let ends_at = now + self.cfg.countdown_ms;
        let Some(room) = self.rooms.get_mut(&id) else {
            return;
        };
        room.phase = Phase::Countdown { ends_at };
        let ids: Vec<String> = room
            .members
            .iter()
            .map(|m| m.ticket.player_id.clone())
            .collect();
        let seconds = (self.cfg.countdown_ms / 1000) as u32;
        for pid in ids {
            self.send(
                &pid,
                ServerMsg::CountdownStarted {
                    room_id: id,
                    seconds,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rc_core::VehicleClass;
    use rc_proto::lobby::GameMode;

    fn coord() -> Coordinator {
        Coordinator::new(
            MatchConfig {
                room_min: 2,
                room_max: 3,
                ..Default::default()
            },
            1,
        )
    }
    fn queue(c: &mut Coordinator, id: &str, rating: u32, now: u64) {
        assert!(c.hello(id, None));
        c.handle(
            id,
            ClientMsg::Queue {
                rating,
                class: VehicleClass::Pro,
                mode: GameMode::Race,
            },
            now,
        );
    }
    fn msgs_for<'a>(c: &'a Coordinator, id: &str) -> Vec<&'a ServerMsg> {
        c.outbox
            .iter()
            .filter(|(p, _)| p == id)
            .map(|(_, m)| m)
            .collect()
    }
    fn token(c: &Coordinator, id: &str) -> String {
        c.outbox
            .iter()
            .find_map(|(p, m)| match m {
                ServerMsg::Welcome { token, .. } if p == id => Some(token.clone()),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn full_lifecycle_to_match_start() {
        let mut c = coord();
        for (i, r) in [1500, 1510, 1490].iter().enumerate() {
            queue(&mut c, &format!("p{i}"), *r, 0);
        }
        c.tick(100);
        assert_eq!(c.active_rooms(), 1);
        for i in 0..3 {
            c.handle(&format!("p{i}"), ClientMsg::Ready { ready: true }, 200);
        }
        c.tick(300);
        assert!(msgs_for(&c, "p0")
            .iter()
            .any(|m| matches!(m, ServerMsg::CountdownStarted { .. })));
        c.tick(300 + 5_000);
        assert!(msgs_for(&c, "p2")
            .iter()
            .any(|m| matches!(m, ServerMsg::MatchStart { .. })));
        assert_eq!(c.stats.matches_started, 1);
        assert_eq!(c.active_rooms(), 0);
    }

    #[test]
    fn unready_players_are_kicked_and_room_continues_or_disbands() {
        let mut c = coord();
        for (i, r) in [1500, 1510, 1490].iter().enumerate() {
            queue(&mut c, &format!("p{i}"), *r, 0);
        }
        c.tick(0);
        c.handle("p0", ClientMsg::Ready { ready: true }, 10);
        c.tick(15_001);
        // p1, p2 kicked → only p0 left < room_min → disbanded, p0 requeued.
        assert_eq!(c.stats.ready_timeouts, 2);
        assert_eq!(c.stats.rooms_disbanded, 1);
        assert!(msgs_for(&c, "p0")
            .iter()
            .any(|m| matches!(m, ServerMsg::ReturnedToQueue { .. })));
        assert_eq!(c.queued(), 1);
    }

    #[test]
    fn reconnect_within_grace_resumes_and_expiry_removes() {
        let mut c = coord();
        queue(&mut c, "a", 1500, 0);
        let tok = token(&c, "a");
        c.disconnect("a", 1_000);
        assert!(!c.hello("a", None), "token required during grace");
        assert!(!c.hello("a", Some("nope")));
        assert!(c.hello("a", Some(&tok)));
        assert_eq!(c.stats.reconnects, 1);
        assert_eq!(c.queued(), 1, "still queued after resume");
        c.disconnect("a", 3_000);
        c.tick(3_000 + 15_000);
        assert_eq!(c.queued(), 0);
        assert_eq!(c.stats.expired_disconnects, 1);
    }

    #[test]
    fn disconnect_during_countdown_cancels_it() {
        let mut c = coord();
        for (i, r) in [1500, 1510, 1490].iter().enumerate() {
            queue(&mut c, &format!("p{i}"), *r, 0);
        }
        c.tick(0);
        for i in 0..3 {
            c.handle(&format!("p{i}"), ClientMsg::Ready { ready: true }, 0);
        }
        c.tick(10);
        c.disconnect("p1", 20);
        assert!(msgs_for(&c, "p0")
            .iter()
            .any(|m| matches!(m, ServerMsg::CountdownCancelled { .. })));
        c.tick(10 + 5_000);
        assert_eq!(c.stats.matches_started, 0);
    }
}
