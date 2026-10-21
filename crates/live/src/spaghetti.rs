use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Mutex, Once, PoisonError};
use std::time::Duration;

const SOCKET: &str = "/tmp/spaghetti.sock";
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Serialize)]
enum Request {
    ListApps,
    CreateTap {
        pid: u32,
        mode: TapMode,
    },
    DestroyTap {
        tap_id: u32,
    },
    CreateRoute {
        tap_id: u32,
        device_uid: String,
        volume: f32,
    },
    DestroyRoute {
        route_id: u32,
    },
    CreateDevice {
        name: String,
        channels: Option<u32>,
    },
    DestroyDevice {
        device_uid: String,
    },
}

#[derive(Serialize)]
enum TapMode {
    MuteSourceWhenTapped,
}

#[derive(Deserialize)]
enum Response {
    Ok,
    Error { message: String },
    Apps(Vec<App>),
    TapCreated { tap_id: u32 },
    RouteCreated { route_id: u32 },
    DeviceCreated { device_uid: String },
}

#[derive(Clone, Debug, Deserialize)]
pub struct App {
    pub pid: u32,
    pub name: String,
}

pub(crate) fn apps() -> Result<Vec<App>, String> {
    match ask(&Request::ListApps)? {
        Response::Apps(apps) => Ok(apps),
        _ => Err(unexpected()),
    }
}

// Claude: a tapped app stays silent until its tap is gone, so everything this process
// asked Spaghetti for is also recorded here and undone if the process is interrupted.
static OWNED: Mutex<Owned> = Mutex::new(Owned {
    routes: Vec::new(),
    taps: Vec::new(),
    devices: Vec::new(),
});

struct Owned {
    routes: Vec<u32>,
    taps: Vec<u32>,
    devices: Vec<String>,
}

pub(crate) fn release_on_interrupt() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        let Ok(mut signals) = signal_hook::iterator::Signals::new([SIGINT, SIGTERM, SIGHUP]) else {
            return;
        };
        std::thread::spawn(move || {
            if signals.forever().next().is_some() {
                let owned = std::mem::replace(
                    &mut *OWNED.lock().unwrap_or_else(PoisonError::into_inner),
                    Owned {
                        routes: Vec::new(),
                        taps: Vec::new(),
                        devices: Vec::new(),
                    },
                );
                release(&owned.routes, &owned.taps, &owned.devices);
                std::process::exit(130);
            }
        });
    });
}

fn owned(change: impl FnOnce(&mut Owned)) {
    change(&mut OWNED.lock().unwrap_or_else(PoisonError::into_inner));
}

fn release(routes: &[u32], taps: &[u32], devices: &[String]) {
    for route_id in routes {
        let _ = ask(&Request::DestroyRoute {
            route_id: *route_id,
        });
    }
    for tap_id in taps {
        let _ = ask(&Request::DestroyTap { tap_id: *tap_id });
    }
    for device_uid in devices {
        let _ = ask(&Request::DestroyDevice {
            device_uid: device_uid.clone(),
        });
    }
}

// Claude: the virtual device, the tap and the route exist only for this one strip,
// so dropping the link removes all three and the app plays where it did before.
pub(crate) struct AppLink {
    pub device_uid: String,
    taps: Vec<u32>,
    routes: Vec<u32>,
}

impl AppLink {
    pub fn create_device(name: &str) -> Result<Self, String> {
        let request = Request::CreateDevice {
            name: name.to_string(),
            channels: Some(2),
        };
        match ask(&request)? {
            Response::DeviceCreated { device_uid } => {
                owned(|owned| owned.devices.push(device_uid.clone()));
                Ok(Self {
                    device_uid,
                    taps: Vec::new(),
                    routes: Vec::new(),
                })
            }
            _ => Err(unexpected()),
        }
    }

    pub fn connect(&mut self, pid: u32) -> Result<(), String> {
        let tap = Request::CreateTap {
            pid,
            mode: TapMode::MuteSourceWhenTapped,
        };
        let Response::TapCreated { tap_id } = ask(&tap)? else {
            return Err(unexpected());
        };
        self.taps.push(tap_id);
        owned(|owned| owned.taps.push(tap_id));
        let route = Request::CreateRoute {
            tap_id,
            device_uid: self.device_uid.clone(),
            volume: 1.0,
        };
        let Response::RouteCreated { route_id } = ask(&route)? else {
            return Err(unexpected());
        };
        self.routes.push(route_id);
        owned(|owned| owned.routes.push(route_id));
        Ok(())
    }
}

impl Drop for AppLink {
    fn drop(&mut self) {
        owned(|owned| {
            owned.routes.retain(|route| !self.routes.contains(route));
            owned.taps.retain(|tap| !self.taps.contains(tap));
            owned.devices.retain(|device| *device != self.device_uid);
        });
        release(
            &self.routes,
            &self.taps,
            std::slice::from_ref(&self.device_uid),
        );
    }
}

fn ask(request: &Request) -> Result<Response, String> {
    let mut stream = UnixStream::connect(SOCKET)
        .map_err(|error| format!("Spaghetti is not running ({error})"))?;
    stream
        .set_read_timeout(Some(REPLY_TIMEOUT))
        .map_err(|error| error.to_string())?;
    let body = serde_json::to_vec(request).map_err(|error| error.to_string())?;
    stream
        .write_all(&(body.len() as u32).to_be_bytes())
        .and_then(|()| stream.write_all(&body))
        .map_err(|error| format!("cannot reach Spaghetti: {error}"))?;
    let mut length = [0u8; 4];
    stream
        .read_exact(&mut length)
        .map_err(|error| format!("Spaghetti did not answer: {error}"))?;
    let mut reply = vec![0u8; u32::from_be_bytes(length) as usize];
    stream
        .read_exact(&mut reply)
        .map_err(|error| format!("Spaghetti did not answer: {error}"))?;
    match serde_json::from_slice(&reply).map_err(|error| error.to_string())? {
        Response::Error { message } => Err(format!("Spaghetti: {message}")),
        response => Ok(response),
    }
}

fn unexpected() -> String {
    "Spaghetti answered something unexpected".to_string()
}
