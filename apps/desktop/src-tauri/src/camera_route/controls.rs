use super::*;
use capyio_protocol::v2::CameraControl;
use std::sync::{
    OnceLock,
    mpsc::{self, Receiver, SyncSender},
};

struct Request {
    kind: i32,
    value: u32,
    reply: SyncSender<Result<u32, String>>,
}
fn registry() -> &'static Mutex<BTreeMap<RouteId, SyncSender<Request>>> {
    static OWNERS: OnceLock<Mutex<BTreeMap<RouteId, SyncSender<Request>>>> = OnceLock::new();
    OWNERS.get_or_init(Default::default)
}

pub(crate) fn submit(route: RouteId, kind: i32, value: u32) -> Result<u32, String> {
    let (reply, rx) = mpsc::sync_channel(1);
    registry()
        .lock()
        .map_err(|_| "相机控制不可用")?
        .get(&route)
        .ok_or("当前相机没有可用的控制端口")?
        .try_send(Request { kind, value, reply })
        .map_err(|_| "相机正在处理其他操作")?;
    rx.recv_timeout(Duration::from_secs(6))
        .map_err(|_| "等待相机响应超时")?
}

type Pending = (CameraControl, SyncSender<Result<u32, String>>, Instant);

pub(super) struct Owner {
    route: RouteId,
    epoch: u64,
    port: PortId,
    requests: Receiver<Request>,
    pending: Option<Pending>,
}
impl Owner {
    pub(super) fn new(route: RouteId, epoch: u64, port: PortId) -> Result<Self, String> {
        let (tx, requests) = mpsc::sync_channel(1);
        registry()
            .lock()
            .map_err(|_| "相机控制不可用")?
            .insert(route, tx);
        Ok(Self {
            route,
            epoch,
            port,
            requests,
            pending: None,
        })
    }
    pub(super) fn tick(&mut self, link: &mut CatalogControlLink) -> Result<(), String> {
        if let Some(mut answer) = link.take_camera_control()
            && answer.result != 0
        {
            let result = if answer.result == 1 {
                Ok(answer.max_zoom_milli)
            } else {
                Err("该镜头或采集模式不支持此设置".into())
            };
            answer.result = 0;
            answer.max_zoom_milli = 0;
            if self
                .pending
                .as_ref()
                .is_some_and(|(sent, _, _)| *sent == answer)
                && let Some((_, reply, _)) = self.pending.take()
            {
                let _ = reply.send(result);
            }
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, _, time)| time.elapsed() > Duration::from_secs(4))
            && let Some((_, reply, _)) = self.pending.take()
        {
            let _ = reply.send(Err("相机响应超时".into()));
        }
        if self.pending.is_none()
            && let Ok(req) = self.requests.try_recv()
        {
            let cmd = CameraControl {
                route: self.route.as_uuid().as_bytes().to_vec(),
                epoch: self.epoch,
                port: self.port.as_uuid().as_bytes().to_vec(),
                request: MessageId::new().as_uuid().as_bytes().to_vec(),
                kind: req.kind,
                value: req.value,
                result: 0,
                max_zoom_milli: 0,
            };
            if !cmd.valid() {
                let _ = req.reply.send(Err("相机参数无效".into()));
                return Ok(());
            }
            link.send_camera_control(cmd.clone())
                .map_err(|e| e.to_string())?;
            self.pending = Some((cmd, req.reply, Instant::now()));
        }
        Ok(())
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        if let Ok(mut map) = registry().lock() {
            map.remove(&self.route);
        }
    }
}
