use crate::{
    BrokerPrincipal, audio_route_control::ControlledAudioRoutes,
    camera_ingress::CameraIngressService, native_workers::NativeAudioWorkers,
    verify_local_system_service_context,
};
use capyio_windows_capture_ring::CaptureRingOwner;
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub enum RunMode {
    Scm,
    ConsoleProbe { run_for: Duration },
}

#[derive(Debug)]
pub struct ServiceConfig {
    pub run: RunMode,
    audio: Option<BrokerPrincipal>,
    input: Option<BrokerPrincipal>,
    monitor: Option<BrokerPrincipal>,
    camera_ingress: Option<BrokerPrincipal>,
}

impl ServiceConfig {
    pub fn parse(arguments: impl IntoIterator<Item = impl Into<String>>) -> Result<Self, String> {
        let mut args = arguments.into_iter().map(Into::into).skip(1);
        let (mut audio, mut camera_ingress, mut run_for) = (None, None, None);
        let (mut input, mut monitor) = (None, None);
        let mut console = false;
        while let Some(flag) = args.next() {
            if flag == "--console" && !console {
                console = true;
                continue;
            }
            let value = args
                .next()
                .ok_or_else(|| format!("missing value for {flag}"))?;
            match flag.as_str() {
                "--input-control-user-sid" if input.is_none() => {
                    input = Some(BrokerPrincipal::parse(&value)?)
                }
                "--monitor-control-user-sid" if monitor.is_none() => {
                    monitor = Some(BrokerPrincipal::parse(&value)?)
                }
                "--audio-route-control-user-sid" if audio.is_none() => {
                    audio = Some(BrokerPrincipal::parse(&value)?)
                }
                "--camera-ingress-user-sid" if camera_ingress.is_none() => {
                    camera_ingress = Some(BrokerPrincipal::parse(&value)?)
                }
                "--run-for-ms" if run_for.is_none() => {
                    let ms: u64 = value.parse().map_err(|_| "invalid probe duration")?;
                    if !(1..=600_000).contains(&ms) {
                        return Err("probe duration must be 1..600000 ms".into());
                    }
                    run_for = Some(Duration::from_millis(ms));
                }
                _ => return Err(format!("unknown or repeated broker option {flag}")),
            }
        }
        let run = match (console, run_for) {
            (true, Some(run_for))
                if audio.is_none()
                    && camera_ingress.is_none()
                    && input.is_none()
                    && monitor.is_none() =>
            {
                RunMode::ConsoleProbe { run_for }
            }
            (false, None)
                if audio.is_some()
                    || camera_ingress.is_some()
                    || input.is_some()
                    || monitor.is_some() =>
            {
                RunMode::Scm
            }
            (false, None) => return Err("configure at least one broker resource".into()),
            _ => {
                return Err(
                    "console probes require a duration and accept no delegated resources".into(),
                );
            }
        };
        Ok(Self {
            run,
            input,
            monitor,
            audio,
            camera_ingress,
        })
    }
}

// Members drop in reverse acquisition order, including during startup rollback.
struct ScopedResources<A, C> {
    camera: Option<C>,
    audio: Option<A>,
}

impl<A, C> ScopedResources<A, C> {
    fn open(
        config: ServiceConfig,
        open_audio: impl FnOnce(BrokerPrincipal) -> Result<A, String>,
        open_camera: impl FnOnce(BrokerPrincipal) -> Result<C, String>,
    ) -> Result<Self, String> {
        let audio = config.audio.map(open_audio).transpose()?;
        let camera = config.camera_ingress.map(open_camera).transpose()?;
        Ok(Self { camera, audio })
    }
}

pub struct BrokerServiceRuntime {
    delegated: Vec<crate::delegation::Listener>,
    resources: ScopedResources<(ControlledAudioRoutes, CaptureRingOwner), CameraIngressService>,
}
impl BrokerServiceRuntime {
    pub fn open(config: ServiceConfig) -> Result<Self, String> {
        if config.run != RunMode::Scm {
            return Err("resources require SCM mode".into());
        }
        verify_local_system_service_context()?;
        let mut delegated = Vec::new();
        for (sid, endpoint) in [
            (&config.input, crate::delegation::Endpoint::Input),
            (&config.monitor, crate::delegation::Endpoint::Monitor),
        ] {
            if let Some(sid) = sid {
                delegated.push(crate::delegation::Listener::start(endpoint, sid.clone())?);
            }
        }
        let resources = ScopedResources::open(
            config,
            |principal| {
                let workers = NativeAudioWorkers::installed()?;
                let ring = CaptureRingOwner::create_baseline().map_err(|e| e.to_string())?;
                let routes = ControlledAudioRoutes::open(principal, workers)?;
                Ok((routes, ring))
            },
            |principal| CameraIngressService::open(&principal),
        )?;
        Ok(Self {
            resources,
            delegated,
        })
    }

    pub fn poll(&mut self) -> Result<(), String> {
        if self
            .delegated
            .iter()
            .any(crate::delegation::Listener::finished)
        {
            return Err("delegation listener exited".into());
        }
        if let Some((audio, _)) = &mut self.resources.audio {
            audio.poll()?;
        }
        if self
            .resources
            .camera
            .as_ref()
            .is_some_and(CameraIngressService::finished)
        {
            return Err("camera allocation listener exited".into());
        }
        Ok(())
    }

    pub fn shutdown(&mut self) -> Result<(), String> {
        let delegation = self
            .delegated
            .drain(..)
            .map(|mut l| l.shutdown())
            .collect::<Result<Vec<_>, _>>();
        if let Some((audio, _)) = &self.resources.audio {
            audio.fence();
        }
        if let Some(camera) = &self.resources.camera {
            camera.fence();
        }
        let camera = self
            .resources
            .camera
            .take()
            .map(|mut c| c.shutdown())
            .transpose();
        let audio = self
            .resources
            .audio
            .take()
            .map(|(mut routes, _ring)| routes.shutdown())
            .transpose();
        delegation.and(camera).and(audio).map(|_| ())
    }
}
impl Drop for BrokerServiceRuntime {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SID: &str = "S-1-5-21-1-2-3-1001";
    #[test]
    fn resources_parse_independently_and_require_one_account_each() {
        for flag in [
            "--input-control-user-sid",
            "--monitor-control-user-sid",
            "--camera-ingress-user-sid",
            "--audio-route-control-user-sid",
        ] {
            let config = ServiceConfig::parse(["svc", flag, SID]).unwrap();
            assert_eq!(config.run, RunMode::Scm);
            assert_eq!(config.input.is_some(), flag == "--input-control-user-sid");
            assert_eq!(
                config.monitor.is_some(),
                flag == "--monitor-control-user-sid"
            );
            assert_eq!(
                config.audio.is_some(),
                flag == "--audio-route-control-user-sid"
            );
            assert_eq!(
                config.camera_ingress.is_some(),
                flag == "--camera-ingress-user-sid"
            );
            assert!(ServiceConfig::parse(["svc", flag, SID, flag, SID]).is_err());
            for invalid in ["S-1-1-0", "S-1-5-4", "S-1-5-21-1-2-3-1001)(A;;GA;;;IU)"] {
                assert!(ServiceConfig::parse(["svc", flag, invalid]).is_err());
            }
            assert!(
                ServiceConfig::parse(["svc", flag, SID, "--console", "--run-for-ms", "1"]).is_err()
            );
            assert!(
                ServiceConfig::parse(["svc", "--run-for-ms", "1", "--console", flag, SID]).is_err()
            );
        }
        let both = ServiceConfig::parse([
            "svc",
            "--camera-ingress-user-sid",
            SID,
            "--audio-route-control-user-sid",
            SID,
        ])
        .unwrap();
        assert!(both.audio.is_some() && both.camera_ingress.is_some());
    }
    #[test]
    fn startup_opens_only_selected_listeners_and_unwinds_partial_readiness() {
        use std::cell::RefCell;
        let log = RefCell::new(Vec::new());
        struct Lease<'a>(&'static str, &'a RefCell<Vec<&'static str>>);
        impl Drop for Lease<'_> {
            fn drop(&mut self) {
                self.1.borrow_mut().push(self.0);
            }
        }
        let audio = |_| {
            log.borrow_mut().push("audio ready");
            Ok(Lease("drop audio", &log))
        };
        let camera = |_| {
            log.borrow_mut().push("camera ready");
            Ok(Lease("drop camera", &log))
        };
        const AUDIO: &str = "--audio-route-control-user-sid";
        const CAMERA: &str = "--camera-ingress-user-sid";
        for (args, expected) in [
            (vec![AUDIO, SID], vec!["audio ready", "drop audio"]),
            (vec![CAMERA, SID], vec!["camera ready", "drop camera"]),
            (
                vec![CAMERA, SID, AUDIO, SID],
                vec!["audio ready", "camera ready", "drop camera", "drop audio"],
            ),
        ] {
            let config = ServiceConfig::parse(["svc"].into_iter().chain(args)).unwrap();
            drop(ScopedResources::open(config, audio, camera).unwrap());
            assert_eq!(log.take(), expected);
        }
        let config = ServiceConfig::parse(["svc", AUDIO, SID, CAMERA, SID]).unwrap();
        assert!(
            ScopedResources::<_, ()>::open(config, audio, |_| Err("pipe already owned".into()))
                .is_err()
        );
        assert_eq!(log.take(), ["audio ready", "drop audio"]);
    }

    #[test]
    fn console_probe_is_bounded_and_inert() {
        for args in [
            vec!["--console"],
            vec!["--run-for-ms", "1"],
            vec!["--console", "--run-for-ms", "0"],
            vec!["--console", "--run-for-ms", "600001"],
            vec!["--control", "start"],
            vec!["--broker", "anything.exe"],
        ] {
            assert!(ServiceConfig::parse(["svc"].into_iter().chain(args)).is_err());
        }
        let probe = ServiceConfig::parse(["svc", "--run-for-ms", "1", "--console"]).unwrap();
        assert_eq!(
            probe.run,
            RunMode::ConsoleProbe {
                run_for: Duration::from_millis(1)
            }
        );
        assert!(BrokerServiceRuntime::open(probe).is_err());
    }
}
