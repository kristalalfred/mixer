use crate::discovery::{self, Catalog, Mismatch};
use crate::error::{ClapError, Failure};
use crate::host::{self, Host, Shared};
use crate::params::{Change, Missing, Params};
use crate::ports::{self, Offered};
use crate::processor::Processor;
use clack_extensions::latency::PluginLatency;
use clack_host::prelude::{PluginAudioConfiguration, PluginEntry, PluginInstance};
use mixer_engine::InsertSpec;
use rtrb::{Producer, RingBuffer};
use std::ffi::CString;
use std::io::Write;

const QUEUED_CHANGES: usize = 256;
const MAX_LATENCY_SECONDS: u32 = 10;

pub struct Plugin {
    name: String,
    instance: PluginInstance<Host>,
    params: Params,
    changes: Option<Producer<Change>>,
}

impl Plugin {
    pub fn open(query: &str) -> Result<Plugin, ClapError> {
        let catalog = Catalog::scan(discovery::search_roots());
        let found =
            discovery::choose(query, &catalog.installed).map_err(|mismatch| match mismatch {
                Mismatch::Nothing => ClapError::NotFound {
                    query: query.to_string(),
                    searched: catalog.roots.clone(),
                    unloadable: catalog.unloadable.clone(),
                },
                Mismatch::Several(candidates) => ClapError::Ambiguous {
                    query: query.to_string(),
                    candidates: candidates
                        .iter()
                        .map(|candidate| candidate.listing.describe())
                        .collect(),
                },
            })?;
        Plugin::instantiate(&found.entry, &found.listing.id, &found.listing.name)
    }

    pub(crate) fn instantiate(
        entry: &PluginEntry,
        id: &str,
        name: &str,
    ) -> Result<Plugin, ClapError> {
        let failed = |reason: String| ClapError::Instantiation {
            plugin: name.to_string(),
            reason,
        };
        let id = CString::new(id).map_err(|error| failed(error.to_string()))?;
        let mut instance =
            PluginInstance::<Host>::new(|_| Shared::default(), |_| (), entry, &id, &host::info())
                .map_err(|error| failed(error.to_string()))?;
        let params = Params::read(&instance.plugin_handle());
        Ok(Plugin {
            name: name.to_string(),
            instance,
            params,
            changes: None,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn activate(&mut self, spec: &InsertSpec) -> Result<Processor, ClapError> {
        let refused = |reason: String| ClapError::Activation {
            plugin: self.name.clone(),
            reason,
        };
        let frames = u32::try_from(spec.block_size)
            .ok()
            .filter(|frames| *frames > 0)
            .ok_or_else(|| refused(format!("{} frames is no block size", spec.block_size)))?;
        if spec.sample_rate == 0 {
            return Err(refused("0 Hz is no sample rate".to_string()));
        }
        let Some(mut inactive) = self.instance.inactive_plugin_handle() else {
            return Err(refused(
                "it already runs as an insert, open it again for another one".to_string(),
            ));
        };
        ports::select(&mut inactive, spec.layout).map_err(|Offered(offered)| {
            ClapError::Layout {
                plugin: self.name.clone(),
                layout: spec.layout,
                offered,
            }
        })?;
        let configuration = PluginAudioConfiguration {
            sample_rate: f64::from(spec.sample_rate),
            min_frames_count: frames,
            max_frames_count: frames,
        };
        let audio = self
            .instance
            .activate(|_, _| (), configuration)
            .map_err(|_| {
                refused(format!(
                    "it refused {} Hz with {frames}-frame blocks",
                    spec.sample_rate
                ))
            })?;
        let handle = self.instance.plugin_handle();
        let latency = handle
            .get_extension::<PluginLatency>()
            .map_or(0, |latency| latency.get(&handle));
        if latency > spec.sample_rate.saturating_mul(MAX_LATENCY_SECONDS) {
            return Err(refused(format!(
                "it reports a latency of {latency} frames, more than {MAX_LATENCY_SECONDS} seconds"
            )));
        }
        let (producer, consumer) = RingBuffer::new(QUEUED_CHANGES);
        self.changes = Some(producer);
        Ok(Processor::new(audio, spec, consumer, latency))
    }

    pub fn set(&mut self, param: &str, value: &str) -> Result<(), ClapError> {
        let target = self.params.find(param).map_err(|missing| match missing {
            Missing::Unknown => ClapError::UnknownParameter {
                plugin: self.name.clone(),
                name: param.to_string(),
                available: self.params.names(),
            },
            Missing::Ambiguous(candidates) => ClapError::AmbiguousParameter {
                plugin: self.name.clone(),
                name: param.to_string(),
                candidates,
            },
        })?;
        if target.read_only {
            return Err(ClapError::ReadOnlyParameter {
                plugin: self.name.clone(),
                param: target.name.clone(),
            });
        }
        let converted = self
            .params
            .text_to_value(&self.instance.plugin_handle(), target, value)
            .ok_or_else(|| ClapError::RejectedValue {
                plugin: self.name.clone(),
                param: target.name.clone(),
                text: value.to_string(),
            })?;
        let change = target
            .change(converted)
            .map_err(|range| ClapError::OutOfRange {
                plugin: self.name.clone(),
                param: target.name.clone(),
                text: value.to_string(),
                value: converted,
                min: range.min,
                max: range.max,
            })?;
        let Some(changes) = &mut self.changes else {
            return Err(ClapError::NotActive {
                plugin: self.name.clone(),
            });
        };
        changes.push(change).map_err(|_| ClapError::QueueFull {
            plugin: self.name.clone(),
        })
    }

    pub fn poll(&mut self) {
        if self
            .instance
            .access_shared_handler(|shared| shared.take_callback_request())
        {
            self.instance.call_on_main_thread_callback();
        }
    }

    pub fn failure(&self) -> Option<Failure> {
        self.instance
            .access_shared_handler(|shared| shared.failure())
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        // Claude: eprintln! panics when stderr is a closed pipe, and a panic here aborts.
        if self.instance.is_active() && self.instance.try_deactivate().is_err() {
            let _ = writeln!(
                std::io::stderr(),
                "mixer-clap: {} was dropped while its processor was alive, so clack leaks the plugin instance instead of destroying it",
                self.name
            );
        }
    }
}
