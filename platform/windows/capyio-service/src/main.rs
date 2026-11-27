#[cfg(windows)]
mod windows_host {
    use capyio_windows_service::{BrokerServiceRuntime, RunMode, SERVICE_NAME, ServiceConfig};
    use std::{
        ffi::OsString,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::Duration,
    };
    use windows_service::{
        define_windows_service,
        service::{
            ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
            ServiceType,
        },
        service_control_handler::{self, ServiceControlHandlerResult},
        service_dispatcher,
    };

    define_windows_service!(ffi_service_main, service_main);

    pub fn main() -> Result<(), String> {
        if std::env::args().any(|arg| arg == "--console") {
            let RunMode::ConsoleProbe { run_for } = ServiceConfig::parse(std::env::args())?.run
            else {
                return Err("expected a bounded console probe".into());
            };
            thread::sleep(run_for);
            println!("console_probe=complete");
            return Ok(());
        }
        service_dispatcher::start(SERVICE_NAME, ffi_service_main).map_err(|error| error.to_string())
    }

    fn service_main(_arguments: Vec<OsString>) {
        let _ = run_service();
    }

    fn run_service() -> Result<(), String> {
        let stop = Arc::new(AtomicBool::new(false));
        let handler_stop = Arc::clone(&stop);
        let status_handle =
            service_control_handler::register(SERVICE_NAME, move |control| match control {
                ServiceControl::Stop => {
                    handler_stop.store(true, Ordering::Release);
                    ServiceControlHandlerResult::NoError
                }
                ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
                _ => ServiceControlHandlerResult::NotImplemented,
            })
            .map_err(|error| error.to_string())?;

        let report = |state, accepts_stop, checkpoint, wait_hint| {
            status_handle
                .set_service_status(service_status(state, accepts_stop, checkpoint, wait_hint))
                .map_err(|e| e.to_string())
        };
        let result = (|| {
            report(
                ServiceState::StartPending,
                false,
                1,
                Duration::from_secs(15),
            )?;
            let mut runtime = BrokerServiceRuntime::open(ServiceConfig::parse(std::env::args())?)?;
            report(ServiceState::Running, true, 0, Duration::ZERO)?;
            let mut health = Ok(());
            while !stop.load(Ordering::Acquire) {
                health = runtime.poll();
                if health.is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(250));
            }
            let pending = report(ServiceState::StopPending, false, 1, Duration::from_secs(30));
            health.and(pending).and(runtime.shutdown())
        })();
        let mut stopped = service_status(ServiceState::Stopped, false, 0, Duration::ZERO);
        if result.is_err() {
            stopped.exit_code = ServiceExitCode::ServiceSpecific(1);
        }
        status_handle
            .set_service_status(stopped)
            .map_err(|e| e.to_string())?;
        result
    }

    fn service_status(
        current_state: ServiceState,
        accepts_stop: bool,
        checkpoint: u32,
        wait_hint: Duration,
    ) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state,
            controls_accepted: if accepts_stop {
                ServiceControlAccept::STOP
            } else {
                ServiceControlAccept::empty()
            },
            exit_code: ServiceExitCode::Win32(0),
            checkpoint,
            wait_hint,
            process_id: None,
        }
    }
}

#[cfg(windows)]
fn main() -> Result<(), String> {
    windows_host::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("capyio-windows-service is supported only on Windows");
}
