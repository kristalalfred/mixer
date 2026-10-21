use cpal::traits::{DeviceTrait, HostTrait};
use std::fmt::{self, Write as _};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Input,
    Output,
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Direction::Input => "input",
            Direction::Output => "output",
        })
    }
}

pub(crate) fn find(
    host: &cpal::Host,
    wanted: Option<&str>,
    direction: Direction,
) -> Result<cpal::Device, String> {
    let Some(wanted) = wanted.filter(|wanted| *wanted != "default") else {
        return default(host, direction).ok_or_else(|| format!("there is no default {direction}"));
    };
    let devices = all(host, direction)?;
    if let Some((_, device)) = devices.iter().find(|(name, _)| name == wanted) {
        return Ok(device.clone());
    }
    let lowered = wanted.to_lowercase();
    let matches: Vec<&(String, cpal::Device)> = devices
        .iter()
        .filter(|(name, _)| name.to_lowercase().contains(&lowered))
        .collect();
    match matches.as_slice() {
        [(_, device)] => Ok(device.clone()),
        [] => Err(format!(
            "no {direction} matches \"{wanted}\"; there is {}",
            quoted(devices.iter().map(|(name, _)| name))
        )),
        _ => Err(format!(
            "\"{wanted}\" matches {}",
            quoted(matches.iter().map(|(name, _)| name))
        )),
    }
}

pub(crate) fn find_by_uid(
    host: &cpal::Host,
    uid: &str,
    direction: Direction,
    patience: std::time::Duration,
) -> Result<cpal::Device, String> {
    let deadline = std::time::Instant::now() + patience;
    loop {
        let found = all(host, direction)?
            .into_iter()
            .map(|(_, device)| device)
            .find(|device| device.id().is_ok_and(|id| id.id() == uid));
        if let Some(device) = found {
            return Ok(device);
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!("the {direction} {uid} never appeared"));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

pub(crate) fn outputs(host: &cpal::Host, except: &[&str]) -> Result<Vec<String>, String> {
    Ok(all_except(host, Direction::Output, except)?
        .into_iter()
        .map(|(name, _)| name)
        .collect())
}

pub(crate) fn inputs(host: &cpal::Host, except: &[&str]) -> Result<Vec<(String, usize)>, String> {
    Ok(all_except(host, Direction::Input, except)?
        .into_iter()
        .filter_map(|(name, device)| {
            let channels = device.default_input_config().ok()?.channels() as usize;
            Some((name, channels))
        })
        .collect())
}

fn all_except(
    host: &cpal::Host,
    direction: Direction,
    except: &[&str],
) -> Result<Vec<(String, cpal::Device)>, String> {
    let mut devices = all(host, direction)?;
    devices.retain(|(_, device)| device.id().map_or(true, |id| !except.contains(&id.id())));
    Ok(devices)
}

pub(crate) fn name(device: &cpal::Device) -> String {
    device
        .description()
        .map(|description| description.name().to_string())
        .unwrap_or_else(|_| "an unnamed device".to_string())
}

pub fn list() -> Result<String, String> {
    let host = cpal::default_host();
    let mut text = String::new();
    for direction in [Direction::Input, Direction::Output] {
        let default = default(&host, direction).map(|device| name(&device));
        let _ = write!(text, "{direction}s:");
        for (name, device) in all(&host, direction)? {
            let config = match direction {
                Direction::Input => device.default_input_config(),
                Direction::Output => device.default_output_config(),
            };
            let detail = match config {
                Ok(config) => format!("{} ch  {} Hz", config.channels(), config.sample_rate()),
                Err(error) => error.to_string(),
            };
            let marker = if default.as_ref() == Some(&name) {
                "*"
            } else {
                " "
            };
            let _ = write!(text, "\n  {marker} {name:<36} {detail}");
        }
        text.push('\n');
    }
    Ok(text)
}

fn default(host: &cpal::Host, direction: Direction) -> Option<cpal::Device> {
    match direction {
        Direction::Input => host.default_input_device(),
        Direction::Output => host.default_output_device(),
    }
}

fn all(host: &cpal::Host, direction: Direction) -> Result<Vec<(String, cpal::Device)>, String> {
    let devices = match direction {
        Direction::Input => host.input_devices(),
        Direction::Output => host.output_devices(),
    }
    .map_err(|error| error.to_string())?;
    Ok(devices.map(|device| (name(&device), device)).collect())
}

fn quoted<'a>(names: impl Iterator<Item = &'a String>) -> String {
    names
        .map(|name| format!("\"{name}\""))
        .collect::<Vec<_>>()
        .join(", ")
}
