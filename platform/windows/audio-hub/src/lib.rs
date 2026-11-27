//! Current-user Windows audio workers. Endpoint IDs and the restore journal stay local.
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::Path};

#[cfg(windows)]
mod native;
#[cfg(windows)]
pub use native::{AudioProcess, AudioStream, MfOpus, SystemPolicy, active_processes};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capture {
    Microphone,
    Include(std::num::NonZeroU32),
    Exclude(std::num::NonZeroU32),
}
impl Capture {
    pub fn parameters(self) -> (u32, u32) {
        match self {
            Self::Microphone => (1, 0),
            Self::Include(pid) => (2, pid.get()),
            Self::Exclude(pid) => (3, pid.get()),
        }
    }
}

#[derive(Clone, Copy)]
pub enum EndpointFlow {
    Render,
    Capture,
}

pub trait EndpointPolicy {
    fn current(&self, flow: EndpointFlow, role: usize) -> Result<String, String>;
    fn virtual_endpoint(&self, flow: EndpointFlow) -> Result<String, String>;
    fn select(&mut self, flow: EndpointFlow, role: usize, id: &str) -> Result<(), String>;
}

#[derive(Serialize, Deserialize)]
struct Saved {
    original: [String; 3],
    speaker: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Journal {
    // Retain the original top-level render fields for older journal readers.
    #[serde(flatten)]
    render: Option<Saved>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture: Option<Saved>,
}

impl Journal {
    fn slot(&mut self, flow: EndpointFlow) -> &mut Option<Saved> {
        match flow {
            EndpointFlow::Render => &mut self.render,
            EndpointFlow::Capture => &mut self.capture,
        }
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        if self.render.is_none() && self.capture.is_none() {
            return fs::remove_file(path).map_err(|e| e.to_string());
        }

        let tmp = path.with_extension("pending");
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let mut file = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        drop(file);
        fs::rename(tmp, path).map_err(|e| e.to_string())
    }
}

/// Called by the logged-in Node Host. Flush the recovery journal before any policy write.
pub fn activate_default(
    policy: &mut impl EndpointPolicy,
    path: &Path,
    flow: EndpointFlow,
) -> Result<(), String> {
    restore_default_flow(policy, path, flow)?;
    let virtual_id = policy.virtual_endpoint(flow)?;
    let mut journal = read_journal(path)?;
    let original = [
        policy.current(flow, 0)?,
        policy.current(flow, 1)?,
        policy.current(flow, 2)?,
    ];
    *journal.slot(flow) = Some(Saved {
        original: original.clone(),
        speaker: virtual_id.clone(),
    });
    journal.save(path)?;
    for (role, id) in original.iter().enumerate() {
        if id != &virtual_id
            && let Err(e) = policy.select(flow, role, &virtual_id)
        {
            return match restore_default_flow(policy, path, flow) {
                Ok(()) => Err(e),
                Err(restore) => Err(format!("{e}; endpoint restore pending: {restore}")),
            };
        }
    }
    Ok(())
}

fn read_journal(path: &Path) -> Result<Journal, String> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Journal::default()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(any(windows, test))]
fn original_multimedia_endpoint(path: &Path) -> Result<Option<String>, String> {
    Ok(read_journal(path)?
        .render
        .map(|saved| saved.original[1].clone()))
}

pub fn restore_default_flow(
    policy: &mut impl EndpointPolicy,
    path: &Path,
    flow: EndpointFlow,
) -> Result<(), String> {
    let mut journal = read_journal(path)?;
    let Some(saved) = journal.slot(flow).take() else {
        return Ok(());
    };
    let mut error = None;
    for (role, id) in saved.original.iter().enumerate() {
        let result = policy.current(flow, role).and_then(|current| {
            if current != *id {
                policy.select(flow, role, id)
            } else {
                Ok(())
            }
        });
        if let Err(e) = result {
            error = Some(e);
        }
    }
    if let Some(e) = error {
        return Err(e);
    }
    journal.save(path)
}

pub fn recover_default(policy: &mut impl EndpointPolicy, path: &Path) -> Result<(), String> {
    let render = restore_default_flow(policy, path, EndpointFlow::Render);
    let capture = restore_default_flow(policy, path, EndpointFlow::Capture);
    render.and(capture)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Mock {
        roles: [String; 3],
        capture: [String; 3],
        fail: Option<usize>,
    }
    impl Mock {
        fn roles(&self, flow: EndpointFlow) -> &[String; 3] {
            match flow {
                EndpointFlow::Render => &self.roles,
                EndpointFlow::Capture => &self.capture,
            }
        }
    }
    impl EndpointPolicy for Mock {
        fn current(&self, flow: EndpointFlow, r: usize) -> Result<String, String> {
            Ok(self.roles(flow)[r].clone())
        }
        fn virtual_endpoint(&self, flow: EndpointFlow) -> Result<String, String> {
            Ok(match flow {
                EndpointFlow::Render => "capy",
                EndpointFlow::Capture => "capy mic",
            }
            .into())
        }
        fn select(&mut self, flow: EndpointFlow, r: usize, id: &str) -> Result<(), String> {
            if self.fail == Some(r) {
                self.fail = None;
                return Err("injected policy failure".into());
            }
            match flow {
                EndpointFlow::Render => self.roles[r] = id.into(),
                EndpointFlow::Capture => self.capture[r] = id.into(),
            }
            Ok(())
        }
    }
    #[test]
    fn restores_distinct_roles_after_crash_disconnect_and_partial_start() {
        let path = std::env::temp_dir().join(format!(
            "capy-m3-policy-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let original = ["headphones", "speakers", "headset"].map(String::from);
        let mut p = Mock {
            roles: original.clone(),
            capture: ["usb mic", "array", "headset mic"].map(String::from),
            fail: Some(1),
        };
        assert!(activate_default(&mut p, &path, EndpointFlow::Render).is_err());
        assert_eq!(p.roles, original);
        activate_default(&mut p, &path, EndpointFlow::Render).unwrap();
        assert!(p.roles.iter().all(|id| id == "capy"));
        assert_eq!(
            original_multimedia_endpoint(&path).unwrap().as_deref(),
            Some("speakers")
        );
        // The previous render-only JSON shape remains readable.
        let legacy: Saved = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(legacy.original, original);
        let capture = p.capture.clone();
        activate_default(&mut p, &path, EndpointFlow::Capture).unwrap();
        assert!(p.capture.iter().all(|id| id == "capy mic"));
        restore_default_flow(&mut p, &path, EndpointFlow::Render).unwrap();
        assert_eq!(p.roles, original);
        assert!(p.capture.iter().all(|id| id == "capy mic"));
        assert_eq!(original_multimedia_endpoint(&path).unwrap(), None);
        activate_default(&mut p, &path, EndpointFlow::Render).unwrap();
        p.roles[0] = "temporary third device".into();
        p.fail = Some(2);
        assert!(recover_default(&mut p, &path).is_err());
        recover_default(&mut p, &path).unwrap();
        assert_eq!(p.roles, original);
        recover_default(&mut p, &path).unwrap();
        assert_eq!(p.capture, capture);
        assert!(!path.exists());
    }
    #[test]
    fn process_tree_modes_preserve_pid() {
        let id = std::num::NonZeroU32::new(1200).unwrap();
        assert_eq!(Capture::Include(id).parameters(), (2, 1200));
        assert_eq!(Capture::Exclude(id).parameters(), (3, 1200));
        assert_eq!(Capture::Microphone.parameters(), (1, 0));
    }
}
