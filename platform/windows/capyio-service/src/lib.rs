//! Windows SCM broker for locally delegated, independently owned resources.
pub const SERVICE_NAME: &str = "CapyIOBroker";

#[cfg(windows)]
mod audio_route_control;
#[cfg(windows)]
mod native_workers;
#[cfg(windows)]
pub use audio_route_control::{
    AudioRouteDirection, AudioRouteKey, AudioRouteOperation, AudioRouteServiceClient,
    AudioRouteSnapshot, AudioRouteStart,
};
#[cfg(windows)]
mod camera_control;
#[cfg(windows)]
pub use camera_control::{
    CAMERA_CONTROL_PIPE_NAME, CameraBrokerClient, CameraBrokerProcess, CameraBrokerRuntime,
    CameraBrokerSnapshot, CameraBrokerState, camera_control_server_loop,
    camera_control_server_loop_until_stopped, camera_control_server_loop_until_stopped_for_user,
    wake_camera_control_server,
};
#[cfg(windows)]
mod camera_ingress;
#[cfg(windows)]
pub use camera_ingress::{allocate_camera_producer, allocate_camera_producer_for_mode};
#[cfg(windows)]
pub mod local_pipe;
#[cfg(windows)]
mod security;
#[cfg(windows)]
pub use security::{
    BrokerPrincipal, current_process_user_sid, verify_local_system_service_context,
};
#[cfg(windows)]
pub mod delegation;
#[cfg(windows)]
mod service;
#[cfg(windows)]
pub use service::{BrokerServiceRuntime, RunMode, ServiceConfig};
