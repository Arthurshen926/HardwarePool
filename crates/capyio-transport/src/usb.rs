//! Native Windows path inventory. A transport id and IP address locate a carrier.
//! Peer identity is established separately by the committed control Session and path proof.
use std::{
    io::{self, Read, Write},
    net::Ipv4Addr,
    num::{NonZeroU16, NonZeroU64},
    path::{Path, PathBuf},
    process::Command,
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbDevice {
    pub serial: String,
    pub transport: NonZeroU64,
}

/// Launch the one packaged input helper on a transport already proven by CDP1.
/// A smart socket selects the device once for both package lookup and launch.
/// The caller waits for the authenticated application to publish its input Sinks.
pub fn start_input_helper(device: &UsbDevice) -> io::Result<()> {
    use std::{
        net::{SocketAddr, TcpStream},
        time::Duration,
    };
    let timeout = Duration::from_secs(3);
    let socket =
        TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, 5037)), timeout)?;
    socket.set_read_timeout(Some(timeout))?;
    socket.set_write_timeout(Some(timeout))?;
    start_input_helper_on(socket, device)
}
fn start_input_helper_on(mut socket: std::net::TcpStream, device: &UsbDevice) -> io::Result<()> {
    fn request(socket: &mut std::net::TcpStream, service: &str) -> io::Result<()> {
        write!(socket, "{:04x}{service}", service.len())?;
        let mut status = [0; 4];
        socket.read_exact(&mut status)?;
        if &status == b"OKAY" {
            Ok(())
        } else {
            Err(io::Error::other("ADB transport unavailable"))
        }
    }
    // ADB's serial selector returns the transport ID on the selected connection.
    request(&mut socket, &format!("host:tport:serial:{}", device.serial))?;
    let mut id = [0u8; 8];
    socket.read_exact(&mut id)?;
    if u64::from_ne_bytes(id) != device.transport.get() {
        return Err(io::Error::other("USB identity changed"));
    }
    // Package name, main class and executable are fixed. The package manager's
    // path is passed as one quoted environment value. No UI string enters the shell.
    const LAUNCH: &str = r#"shell:p=$(pm path dev.capyio.android | head -n 1); case "$p" in package:/data/app/*/base.apk) CLASSPATH="${p#package:}" /system/bin/app_process / dev.capyio.android.input.CapyInputAgent </dev/null >/dev/null 2>&1 & echo capyio-started;; *) echo unavailable;; esac"#;
    request(&mut socket, LAUNCH)?;
    let mut reply = String::new();
    socket.take(128).read_to_string(&mut reply)?;
    if reply.trim() != "capyio-started" {
        return Err(io::Error::other("installed CapyIO APK unavailable"));
    }
    Ok(())
}
fn listed_devices(list: &str, mut physical: impl FnMut(NonZeroU64) -> bool) -> Vec<UsbDevice> {
    list.lines()
        .take(256)
        .filter_map(|line| {
            let mut words = line.split_ascii_whitespace();
            let serial = words.next()?;
            if words.next() != Some("device") || serial.len() > 256 {
                return None;
            }
            let mut usb = false;
            let mut transport = None;
            for w in words {
                if let Some(id) = w.strip_prefix("transport_id:") {
                    transport = id.parse().ok();
                }
                usb |= w.strip_prefix("usb:").is_some_and(|s| !s.is_empty());
            }
            let transport = transport?;
            (usb || physical(transport)).then(|| UsbDevice {
                serial: serial.to_owned(),
                transport,
            })
        })
        .collect()
}
// ADB's typed snapshot distinguishes physical USB even when libusb omits the bus path.
fn typed_devices(list: &str) -> Vec<UsbDevice> {
    let mut out = Vec::new();
    let (mut serial, mut transport, mut usb, mut ready) = (None, None, false, false);
    for line in list.lines().map(str::trim) {
        if line == "device {" {
            (serial, transport, usb, ready) = (None, None, false, false);
        } else if let Some(s) = line.strip_prefix("serial: ") {
            serial = s
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 256
                        && s.bytes()
                            .all(|b| b.is_ascii_graphic() && b != b'"' && b != 92)
                });
        } else if let Some(s) = line.strip_prefix("transport_id: ") {
            transport = s.parse().ok();
        } else if line == "connection_type: USB" {
            usb = true;
        } else if line == "state: DEVICE" {
            ready = true;
        } else if line == "}"
            && usb
            && ready
            && let Some((s, id)) = serial.take().zip(transport.take())
        {
            out.push(UsbDevice {
                serial: s.into(),
                transport: id,
            });
        }
    }
    out
}
fn command_output(command: &mut Command) -> io::Result<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let output = command.output()?;
    if !output.status.success() || output.stdout.len() > 256 * 1024 {
        return Err(io::Error::other("path provider command failed"));
    }
    String::from_utf8(output.stdout).map_err(io::Error::other)
}
#[derive(Clone)]
pub struct AdbProvider {
    executable: PathBuf,
}
impl AdbProvider {
    /// The SDK directory is supplied by native installation configuration.
    pub fn from_sdk(sdk: &Path) -> io::Result<Self> {
        if !sdk.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self {
            executable: sdk.join("platform-tools").join("adb.exe").canonicalize()?,
        })
    }
    fn run(&self, id: Option<NonZeroU64>, args: &[&str]) -> io::Result<String> {
        let mut command = Command::new(&self.executable);
        command.args(["-H", "127.0.0.1", "-P", "5037"]);
        if let Some(id) = id {
            command.arg("-t").arg(id.to_string());
        }
        command_output(command.args(args))
    }
    // Query an existing ADB server using its length-prefixed host service.
    // Discovery must never start, upgrade or restart the user's server.
    fn host_query(service: &str) -> io::Result<String> {
        use std::{
            net::{SocketAddr, TcpStream},
            time::Duration,
        };
        let timeout = Duration::from_millis(500);
        let mut socket =
            TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, 5037)), timeout)?;
        socket.set_read_timeout(Some(timeout))?;
        socket.set_write_timeout(Some(timeout))?;
        write!(socket, "{:04x}{service}", service.len())?;
        let mut buf = [0; 4];
        socket.read_exact(&mut buf)?;
        if &buf != b"OKAY" {
            return Err(io::ErrorKind::NotConnected.into());
        }
        socket.read_exact(&mut buf)?;
        let len = usize::from_str_radix(std::str::from_utf8(&buf).map_err(io::Error::other)?, 16)
            .map_err(io::Error::other)?;
        let mut body = vec![0; len];
        socket.read_exact(&mut body)?;
        String::from_utf8(body).map_err(io::Error::other)
    }
    pub fn devices(&self) -> io::Result<Vec<UsbDevice>> {
        if let Ok(snapshot) = Self::host_query("host:track-devices-proto-text") {
            return Ok(typed_devices(&snapshot));
        }
        Ok(listed_devices(&Self::host_query("host:devices-l")?, |id| {
            Self::host_query(&format!("host-transport-id:{id}:get-devpath"))
                .is_ok_and(|s| s.trim().starts_with("usb:"))
        }))
    }
    pub fn tunnel(
        &self,
        device: &UsbDevice,
        direction: TunnelDirection,
        destination: NonZeroU16,
    ) -> io::Result<OwnedTunnel> {
        if !self.devices()?.contains(device) {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let remote = format!("tcp:{destination}");
        let port = self
            .run(
                Some(device.transport),
                &[direction.command(), "--no-rebind", "tcp:0", &remote],
            )?
            .trim()
            .parse()
            .map_err(io::Error::other)?;
        Ok(OwnedTunnel {
            adb: self.clone(),
            device: device.clone(),
            direction,
            port,
            destination,
            closed: false,
        })
    }
}
#[derive(Clone, Copy)]
pub enum TunnelDirection {
    Forward,
    Reverse,
}
impl TunnelDirection {
    fn command(self) -> &'static str {
        match self {
            Self::Forward => "forward",
            Self::Reverse => "reverse",
        }
    }
}
pub struct OwnedTunnel {
    adb: AdbProvider,
    device: UsbDevice,
    direction: TunnelDirection,
    pub port: NonZeroU16,
    destination: NonZeroU16,
    closed: bool,
}
impl OwnedTunnel {
    fn contains_mapping(&self, listing: &str) -> bool {
        let local = format!("tcp:{}", self.port);
        let remote = format!("tcp:{}", self.destination);
        listing.lines().any(|line| {
            let mut cols = line.split_ascii_whitespace();
            let device = cols.next();
            (matches!(self.direction, TunnelDirection::Reverse)
                || device == Some(self.device.serial.as_str()))
                && cols.next() == Some(local.as_str())
                && cols.next() == Some(remote.as_str())
                && cols.next().is_none()
        })
    }
    pub fn close(&mut self) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        let id = Some(self.device.transport);
        let cmd = self.direction.command();
        let local = format!("tcp:{}", self.port);
        if self.adb.devices()?.contains(&self.device)
            && self.contains_mapping(&self.adb.run(id, &[cmd, "--list"])?)
        {
            self.adb.run(id, &[cmd, "--remove", &local])?;
        }
        self.closed = true;
        Ok(())
    }
}
impl Drop for OwnedTunnel {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RndisAddress {
    pub interface: u32,
    pub address: Ipv4Addr,
    pub prefix: u8,
}
impl RndisAddress {
    pub fn reaches(self, ip: Ipv4Addr) -> bool {
        if !(1..=32).contains(&self.prefix) {
            return false;
        }
        let mask = u32::MAX << (32 - self.prefix);
        ip != self.address
            && !ip.is_multicast()
            && !ip.is_unspecified()
            && u32::from(self.address) & mask == u32::from(ip) & mask
    }
}
#[cfg(windows)]
pub fn windows_interfaces() -> io::Result<Vec<(Ipv4Addr, u8, u32, crate::Bearer)>> {
    let system = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
    let powershell = Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let script = r#"$ErrorActionPreference='Stop'
foreach ($nic in (Get-CimInstance Win32_NetworkAdapter -Filter 'NetEnabled=True')) {
 $kind = if ($nic.PNPDeviceID -like 'USB\*' -and $nic.ServiceName -match 'rndis') {'rndis'} elseif ($nic.Name -match 'Tailscale') {'tail'} elseif ($nic.PhysicalAdapter) {'lan'} else {continue}
 Get-NetIPAddress -InterfaceIndex $nic.InterfaceIndex -AddressFamily IPv4 -AddressState Preferred -ErrorAction SilentlyContinue | ForEach-Object { '{0} {1} {2} {3}' -f $_.InterfaceIndex,$_.IPAddress,$_.PrefixLength,$kind }
}"#;
    Ok(command_output(Command::new(powershell).args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        script,
    ]))?
    .lines()
    .take(64)
    .filter_map(|l| {
        let mut f = l.split_ascii_whitespace();
        let index = f.next()?.parse().ok()?;
        let ip = f.next()?.parse().ok()?;
        let prefix = f.next()?.parse().ok()?;
        let bearer = match f.next()? {
            "rndis" => crate::Bearer::UsbRndis,
            "tail" => crate::Bearer::Tailscale,
            "lan" => crate::Bearer::Lan,
            _ => return None,
        };
        Some((ip, prefix, index, bearer))
    })
    .collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helper_only_launches_on_the_proven_transport() {
        use std::net::{TcpListener, TcpStream};
        fn read_service(stream: &mut TcpStream) -> String {
            let mut prefix = [0; 4];
            stream.read_exact(&mut prefix).unwrap();
            let len = usize::from_str_radix(std::str::from_utf8(&prefix).unwrap(), 16).unwrap();
            let mut bytes = vec![0; len];
            stream.read_exact(&mut bytes).unwrap();
            String::from_utf8(bytes).unwrap()
        }
        for matched in [true, false] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let peer = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert_eq!(read_service(&mut stream), "host:tport:serial:device-A");
                stream.write_all(b"OKAY").unwrap();
                stream
                    .write_all(&(if matched { 42u64 } else { 43u64 }).to_ne_bytes())
                    .unwrap();
                if matched {
                    let launch = read_service(&mut stream);
                    assert!(launch.starts_with("shell:p=$(pm path dev.capyio.android"));
                    assert!(launch.contains(
                        "/system/bin/app_process / dev.capyio.android.input.CapyInputAgent"
                    ));
                    stream.write_all(b"OKAYcapyio-started\n").unwrap();
                } else {
                    assert_eq!(stream.read(&mut [0u8; 1]).unwrap(), 0);
                }
            });
            let device = UsbDevice {
                serial: "device-A".into(),
                transport: NonZeroU64::new(42).unwrap(),
            };
            assert_eq!(
                start_input_helper_on(TcpStream::connect(address).unwrap(), &device).is_ok(),
                matched
            );
            peer.join().unwrap();
        }
    }
    #[test]
    fn exact_owned_forward_and_transport_scoped_reverse() {
        let mut t = OwnedTunnel {
            adb: AdbProvider {
                executable: PathBuf::new(),
            },
            device: UsbDevice {
                serial: "A".into(),
                transport: NonZeroU64::MIN,
            },
            direction: TunnelDirection::Forward,
            port: 32.try_into().unwrap(),
            destination: 33.try_into().unwrap(),
            closed: true,
        };
        assert!(!t.contains_mapping("B tcp:32 tcp:33\nA tcp:32 tcp:34"));
        assert!(t.contains_mapping("A tcp:32 tcp:33"));
        t.direction = TunnelDirection::Reverse;
        assert!(t.contains_mapping("(reverse) tcp:32 tcp:33"));
        assert!(!t.contains_mapping("(reverse) tcp:33 tcp:32"));
    }
    #[test]
    fn selects_usb_transport_and_rejects_wireless_and_unauthorized() {
        let snap = "device {\nserial: \"usb-1\"\nstate: DEVICE\nconnection_type: USB\ntransport_id: 3\n}\n";
        let mixed = format!(
            "{snap}{}{}",
            snap.replace("USB", "SOCKET"),
            snap.replace("DEVICE", "UNAUTHORIZED")
        );
        assert_eq!(
            typed_devices(&mixed),
            [UsbDevice {
                serial: "usb-1".into(),
                transport: NonZeroU64::new(3).unwrap()
            }]
        );
        let listing = "List of devices attached\nONE device usb:1-2 transport_id:2\nTWO device transport_id:3\n192.168.1.2:5555 device transport_id:4\nTHREE unauthorized usb:2 transport_id:5";
        assert_eq!(
            listed_devices(listing, |id| id.get() == 3)
                .iter()
                .map(|d| d.serial.as_str())
                .collect::<Vec<_>>(),
            ["ONE", "TWO"]
        );
    }
}
