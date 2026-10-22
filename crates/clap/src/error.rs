use mixer_engine::Layout;
use std::fmt;
use std::path::PathBuf;

#[derive(Debug)]
pub enum ClapError {
    NotFound {
        query: String,
        searched: Vec<PathBuf>,
        unloadable: Vec<PathBuf>,
    },
    Ambiguous {
        query: String,
        candidates: Vec<String>,
    },
    Instantiation {
        plugin: String,
        reason: String,
    },
    Layout {
        plugin: String,
        layout: Layout,
        offered: Vec<String>,
    },
    Activation {
        plugin: String,
        reason: String,
    },
    UnknownParameter {
        plugin: String,
        name: String,
        available: Vec<String>,
    },
    AmbiguousParameter {
        plugin: String,
        name: String,
        candidates: Vec<String>,
    },
    ReadOnlyParameter {
        plugin: String,
        param: String,
    },
    RejectedValue {
        plugin: String,
        param: String,
        text: String,
    },
    OutOfRange {
        plugin: String,
        param: String,
        text: String,
        value: f64,
        min: f64,
        max: f64,
    },
    NotActive {
        plugin: String,
    },
    QueueFull {
        plugin: String,
    },
}

impl fmt::Display for ClapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClapError::NotFound {
                query,
                searched,
                unloadable,
            } => {
                write!(
                    f,
                    "no CLAP plugin matches \"{query}\" in {}",
                    paths(searched)
                )?;
                if !unloadable.is_empty() {
                    write!(f, "; these bundles failed to load: {}", paths(unloadable))?;
                }
                Ok(())
            }
            ClapError::Ambiguous { query, candidates } => write!(
                f,
                "\"{query}\" matches several CLAP plugins, name one by its full name or id: {}",
                candidates.join("; ")
            ),
            ClapError::Instantiation { plugin, reason } => {
                write!(f, "{plugin} could not be created: {reason}")
            }
            ClapError::Layout {
                plugin,
                layout,
                offered,
            } => {
                let offered = if offered.is_empty() {
                    "no audio ports".to_string()
                } else {
                    offered.join("; ")
                };
                write!(
                    f,
                    "{plugin} cannot run as a {} insert with one input and one output port; it offers {offered}",
                    layout_name(*layout)
                )
            }
            ClapError::Activation { plugin, reason } => {
                write!(f, "{plugin} could not be activated: {reason}")
            }
            ClapError::UnknownParameter {
                plugin,
                name,
                available,
            } => {
                let available = if available.is_empty() {
                    "none".to_string()
                } else {
                    available.join(", ")
                };
                write!(
                    f,
                    "{plugin} has no parameter \"{name}\"; its parameters are {available}"
                )
            }
            ClapError::AmbiguousParameter {
                plugin,
                name,
                candidates,
            } => write!(
                f,
                "{plugin} has several parameters called \"{name}\"; name one with its module: {}",
                candidates.join(", ")
            ),
            ClapError::ReadOnlyParameter { plugin, param } => {
                write!(f, "{plugin} does not let hosts change {param}")
            }
            ClapError::RejectedValue {
                plugin,
                param,
                text,
            } => write!(f, "{plugin} does not accept \"{text}\" for {param}"),
            ClapError::OutOfRange {
                plugin,
                param,
                text,
                value,
                min,
                max,
            } => write!(
                f,
                "{plugin} turned \"{text}\" for {param} into {value}, outside its range {min} to {max}"
            ),
            ClapError::NotActive { plugin } => write!(
                f,
                "{plugin} takes parameter changes only once it runs as an insert"
            ),
            ClapError::QueueFull { plugin } => write!(
                f,
                "{plugin} has too many parameter changes waiting for its audio processing"
            ),
        }
    }
}

impl std::error::Error for ClapError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    StartRefused,
    ProcessFailed,
    InvalidOutput,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Failure::StartRefused => "refused to start processing",
            Failure::ProcessFailed => "failed while processing",
            Failure::InvalidOutput => "wrote samples that are not numbers",
        })
    }
}

pub(crate) fn layout_name(layout: Layout) -> &'static str {
    match layout {
        Layout::Mono => "mono",
        Layout::Stereo => "stereo",
    }
}

fn paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}
