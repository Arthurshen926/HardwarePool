use super::*;
use capyio_control_tls::{MeshChannel, VerifiedCandidate};
use capyio_core::SessionId;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

type Rank = (bool, [u8; 16]);
#[derive(Default)]
struct Race {
    candidates: BTreeSet<Rank>,
    selected: Option<Rank>,
}
/// Shared by both dial and accept for exactly one local Node.
#[derive(Clone)]
pub struct MeshSessions {
    local: NodeId,
    races: Arc<Mutex<BTreeMap<NodeId, Race>>>,
}
pub(super) struct CandidateTicket {
    owner: MeshSessions,
    peer: NodeId,
    rank: Rank,
}
impl Drop for CandidateTicket {
    fn drop(&mut self) {
        let mut races = self.owner.races.lock().expect("mesh registry");
        if let Some(race) = races.get_mut(&self.peer) {
            race.candidates.remove(&self.rank);
            if race.selected == Some(self.rank) {
                race.selected = None;
            }
            if race.candidates.is_empty() {
                races.remove(&self.peer);
            }
        }
    }
}
impl CandidateTicket {
    fn reserve(&self, authority: bool) -> Result<(), ControlTlsError> {
        let mut races = self.owner.races.lock().expect("mesh registry");
        let race = races
            .get_mut(&self.peer)
            .ok_or(ControlTlsError::UnauthorizedBinding)?;
        if race.selected.is_some() || (authority && race.candidates.first() != Some(&self.rank)) {
            return Err(ControlTlsError::UnauthorizedBinding);
        }
        race.selected = Some(self.rank);
        Ok(())
    }
}
pub struct SelectedSession {
    candidate: VerifiedCandidate,
    session: SessionId,
    ticket: CandidateTicket,
}
impl SelectedSession {
    pub fn dialed(&self) -> bool {
        self.candidate.dialer() == self.candidate.local()
    }
    pub fn admit(
        self,
        runtime: &mut NodeRuntime,
        name: String,
    ) -> Result<CatalogControlLink, CatalogLinkError> {
        let connection = self.candidate.connection().into_bytes();
        let mut link = match self.candidate.into_channel(self.session)? {
            MeshChannel::Dialed(c) => CatalogControlLink::admit_dialed_peer(runtime, c, name)?,
            MeshChannel::Accepted(c) => CatalogControlLink::admit_accepted_peer(runtime, c, name)?,
        };
        if let Err(error) = link.init_media(connection) {
            let _ = link.close_and_reconcile(runtime);
            return Err(error);
        }
        link.mesh_owner = Some(self.ticket);
        Ok(link)
    }
}
impl MeshSessions {
    pub fn new(local: NodeId) -> Self {
        Self {
            local,
            races: Default::default(),
        }
    }
    pub fn arbitrate(&self, mut c: VerifiedCandidate) -> Result<SelectedSession, CatalogLinkError> {
        if c.local() != self.local {
            return Err(CatalogLinkError::BindingMismatch);
        }
        let authority = self.local.as_uuid().as_bytes() < c.peer().as_uuid().as_bytes();
        let preferred = if authority { self.local } else { c.peer() };
        let rank = (c.dialer() != preferred, *c.connection().as_bytes());
        let ticket = {
            let mut races = self.races.lock().expect("mesh registry");
            let race = races.entry(c.peer()).or_default();
            if race.selected.is_some()
                || race.candidates.len() >= 2
                || !race.candidates.insert(rank)
            {
                return Err(CatalogLinkError::PeerAlreadyPresent);
            }
            CandidateTicket {
                owner: self.clone(),
                peer: c.peer(),
                rank,
            }
        };
        let id = if authority {
            // Collect simultaneous candidates without holding any registry or Runtime lock.
            std::thread::sleep(Duration::from_millis(150));
            ticket.reserve(true)?;
            let id = SessionId::new();
            c.select(id)?;
            id
        } else {
            c.await_selection(|| ticket.reserve(false))?
        };
        Ok(SelectedSession {
            candidate: c,
            session: id,
            ticket,
        })
    }
}
