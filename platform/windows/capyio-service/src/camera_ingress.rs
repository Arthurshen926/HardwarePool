//! Privileged allocation only. Frames, decoding and camera lifetime stay with the user.
use crate::{
    local_pipe::{NamedPipe, invoke_service_handoff, wake},
    security::BrokerPrincipal,
};
use capyio_core::StreamId;
use capyio_windows_camera_share::{CameraMode, CameraSharedIngressProducer};
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
const PIPE: &str = r"\\.\pipe\CapyIO.Camera.Allocation.v2";
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u8,
    mode: CameraMode,
    stream: StreamId,
    epoch: u64,
}

pub fn allocate_camera_producer(
    stream: StreamId,
    epoch: u64,
) -> Result<CameraSharedIngressProducer, String> {
    allocate_camera_producer_for_mode(stream, epoch, CameraMode::default())
}

pub fn allocate_camera_producer_for_mode(
    stream: StreamId,
    epoch: u64,
    mode: CameraMode,
) -> Result<CameraSharedIngressProducer, String> {
    invoke_service_handoff(
        PIPE,
        &Request {
            version: 2,
            mode,
            stream,
            epoch,
        },
        || CameraSharedIngressProducer::open_reserved(stream, epoch).map_err(|e| e.to_string()),
    )
}

pub struct CameraIngressService {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Result<(), String>>>,
}
impl CameraIngressService {
    pub(crate) fn open(principal: &BrokerPrincipal) -> Result<Self, String> {
        let pipe_acl = principal.pipe_sddl();
        // Exactly one configured user can write. Frame Server keeps read-only access.
        let mapping_acl = principal.camera_mapping_sddl();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (ready, response) = std::sync::mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("capyio-camera-allocation".into())
            .spawn(move || {
                let pipe = match NamedPipe::create_exclusive(PIPE, &pipe_acl) {
                    Ok(pipe) => pipe,
                    Err(error) => {
                        let _ = ready.send(Err(error.clone()));
                        return Err(error);
                    }
                };
                let _ = ready.send(Ok(()));
                while !stopping.load(Ordering::Acquire) && pipe.wait_for_client(&stopping)? {
                    // Reservation stays alive until the client's bounded acknowledgement.
                    let allocation = pipe.read_json::<Request>().and_then(|request| {
                        if stopping.load(Ordering::Acquire) || request.version != 2 {
                            return Err("unsupported camera allocation version".into());
                        }
                        CameraSharedIngressProducer::reserve_for_user_mode(
                            request.stream,
                            request.epoch,
                            &mapping_acl,
                            request.mode,
                        )
                        .map_err(|e| e.to_string())
                    });
                    let response: Result<(), String> =
                        allocation.as_ref().map(|_| ()).map_err(Clone::clone);
                    let _ = pipe.write_acknowledged_response(&response);
                    drop(allocation);
                    pipe.disconnect();
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        let service = Self {
            stop,
            worker: Some(worker),
        };
        response
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "camera allocation listener timed out")??;
        Ok(service)
    }

    pub(crate) fn finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub(crate) fn fence(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub(crate) fn shutdown(&mut self) -> Result<(), String> {
        self.fence();
        if let Some(worker) = self.worker.take() {
            wake(PIPE);
            worker.join().map_err(|_| "camera allocator panicked")??;
        }
        Ok(())
    }
}

impl Drop for CameraIngressService {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
