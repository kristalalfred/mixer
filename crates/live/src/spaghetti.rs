use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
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
            Response::DeviceCreated { device_uid } => Ok(Self {
                device_uid,
                taps: Vec::new(),
                routes: Vec::new(),
            }),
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
        let route = Request::CreateRoute {
            tap_id,
            device_uid: self.device_uid.clone(),
            volume: 1.0,
        };
        let Response::RouteCreated { route_id } = ask(&route)? else {
            return Err(unexpected());
        };
        self.routes.push(route_id);
        Ok(())
    }
}

impl Drop for AppLink {
    fn drop(&mut self) {
        for route_id in self.routes.drain(..) {
            let _ = ask(&Request::DestroyRoute { route_id });
        }
        for tap_id in self.taps.drain(..) {
            let _ = ask(&Request::DestroyTap { tap_id });
        }
        let _ = ask(&Request::DestroyDevice {
            device_uid: self.device_uid.clone(),
        });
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
