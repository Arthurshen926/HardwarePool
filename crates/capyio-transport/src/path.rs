use crate::{Carrier, Error, Kind, Opened, RecordSender};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    num::NonZeroU64,
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub enum Bearer {
    AdbUsb,
    UsbRndis,
    Lan,
    Tailscale,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Candidate {
    pub id: NonZeroU64,
    pub bearer: Bearer,
    pub carrier: Carrier,
    pub interface: u32,
    pub local: SocketAddr,
    pub remote: SocketAddr,
    /// Unique per socket lifetime, including reconnect at the same address.
    pub connection: NonZeroU64,
}
struct Path {
    candidate: Candidate,
    pending: Option<([u8; 16], Instant, Instant)>,
    rtt: Option<Duration>,
    since: Option<Instant>,
    successes: u32,
    misses: u8,
    next_probe: Instant,
}
impl Path {
    fn dead(&mut self) {
        self.pending = None;
        self.rtt = None;
        self.since = None;
        self.successes = 0;
        self.misses = 3;
    }
}
#[derive(Default)]
pub struct PathManager {
    paths: BTreeMap<NonZeroU64, Path>,
    active: Option<NonZeroU64>,
    revision: u64,
}
impl PathManager {
    pub fn offer(&mut self, candidate: Candidate, now: Instant) -> Result<(), Error> {
        if let Some(old) = self.paths.get(&candidate.id) {
            return if old.candidate == candidate {
                Ok(())
            } else {
                Err(Error::Invalid)
            };
        }
        if self.paths.len() >= 8 {
            return Err(Error::Capacity);
        }
        if candidate.remote.port() == 0
            || candidate.remote.ip().is_unspecified()
            || candidate.remote.ip().is_multicast()
            || (candidate.bearer == Bearer::AdbUsb
                && (candidate.carrier != Carrier::FramedStream
                    || !candidate.local.ip().is_loopback()
                    || !candidate.remote.ip().is_loopback()))
        {
            return Err(Error::Invalid);
        }
        self.paths.insert(
            candidate.id,
            Path {
                candidate,
                pending: None,
                rtt: None,
                since: None,
                successes: 0,
                misses: 0,
                next_probe: now,
            },
        );
        Ok(())
    }
    pub fn active(&self) -> Option<Candidate> {
        self.paths.get(&self.active?).map(|p| p.candidate)
    }
    pub fn validated(&self, c: Candidate) -> bool {
        self.paths
            .get(&c.id)
            .is_some_and(|p| p.candidate == c && p.rtt.is_some())
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    fn select(&mut self, now: Instant) {
        let active = self
            .active
            .and_then(|id| self.paths.get(&id))
            .filter(|p| p.rtt.is_some());
        let best = self
            .paths
            .values()
            .filter(|p| p.rtt.is_some())
            .filter(|p| {
                active.is_none_or(|a| {
                    a.candidate.id == p.candidate.id
                        || (p.candidate.bearer < a.candidate.bearer
                            && p.successes >= 3
                            && p.since.is_some_and(|t| {
                                now.saturating_duration_since(t) >= Duration::from_secs(1)
                            }))
                })
            })
            .min_by_key(|p| (p.candidate.bearer, p.rtt, p.candidate.id))
            .map(|p| p.candidate.id);
        if best != self.active {
            self.revision = self.revision.saturating_add(1);
            self.active = best;
        }
    }
    pub fn active_rtt(&self) -> Option<Duration> {
        self.active
            .and_then(|id| self.paths.get(&id))
            .and_then(|p| p.rtt)
    }
    pub fn disconnected(&mut self, candidate: Candidate, now: Instant) {
        if self
            .paths
            .get(&candidate.id)
            .is_some_and(|p| p.candidate == candidate)
        {
            self.paths.remove(&candidate.id);
            self.select(now);
        }
    }
    pub fn poll(&mut self, now: Instant) -> Vec<Candidate> {
        for p in self.paths.values_mut() {
            if p.pending.is_some_and(|(_, _, expires)| now >= expires) {
                p.pending = None;
                p.successes = 0;
                p.since = None;
                p.misses = p.misses.saturating_add(1);
                if p.misses >= 3 {
                    p.dead();
                }
            }
        }
        self.select(now);
        self.paths
            .values()
            .filter(|p| p.pending.is_none() && now >= p.next_probe)
            .map(|p| p.candidate)
            .collect()
    }
    pub fn challenge(
        &mut self,
        candidate: Candidate,
        key: &mut RecordSender,
        now: Instant,
    ) -> Result<Vec<u8>, Error> {
        let warm = self
            .paths
            .values()
            .filter(|p| p.rtt.is_some() && Some(p.candidate.id) != self.active)
            .map(|p| (p.candidate.bearer, p.rtt, p.candidate.id))
            .collect::<std::collections::BTreeSet<_>>();
        let busy =
            Some(candidate.id) == self.active || warm.iter().take(2).any(|p| p.2 == candidate.id);
        let path = self
            .paths
            .get_mut(&candidate.id)
            .filter(|p| p.candidate == candidate && p.pending.is_none() && now >= p.next_probe)
            .ok_or(Error::Invalid)?;
        let mut token = [0; 16];
        SystemRandom::new()
            .fill(&mut token)
            .map_err(|_| Error::Authentication)?;
        let mut body = candidate.id.get().to_be_bytes().to_vec();
        body.extend(token);
        let challenge = key.seal(candidate.carrier, Kind::PathChallenge, &body)?;
        let interval = Duration::from_millis(if busy || path.misses < 3 && path.successes == 0 {
            250
        } else {
            2000
        });
        path.pending = Some((token, now, now + Duration::from_millis(250)));
        path.next_probe = now + interval + Duration::from_millis(u64::from(token[0] % 17));
        Ok(challenge)
    }
    pub fn echo(
        candidate: Candidate,
        record: &Opened<'_>,
        key: &mut RecordSender,
    ) -> Result<Vec<u8>, Error> {
        if record.kind != Kind::PathChallenge
            || record.body.get(..8) != Some(&candidate.id.get().to_be_bytes())
        {
            return Err(Error::Invalid);
        }
        key.seal(candidate.carrier, Kind::PathResponse, record.body)
    }
    pub fn response(
        &mut self,
        candidate: Candidate,
        record: &Opened<'_>,
        now: Instant,
    ) -> Result<(), Error> {
        let path = self
            .paths
            .get_mut(&candidate.id)
            .filter(|p| p.candidate == candidate)
            .ok_or(Error::Invalid)?;
        let (token, sent, deadline) = path.pending.ok_or(Error::Invalid)?;
        if record.kind != Kind::PathResponse
            || record.body.get(..8) != Some(&candidate.id.get().to_be_bytes())
            || record.body.get(8..) != Some(&token)
            || now < sent
            || now >= deadline
        {
            return Err(Error::Invalid);
        }
        path.pending = None;
        path.misses = 0;
        path.successes = path.successes.saturating_add(1);
        path.since.get_or_insert(now);
        let rtt = now - sent;
        path.rtt = Some(path.rtt.map_or(rtt, |old| (old * 7 + rtt) / 8));
        self.select(now);
        Ok(())
    }
}
