use clack_extensions::audio_ports::{
    AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, AudioPortType, PluginAudioPorts,
    PluginAudioPortsImpl,
};
use clack_extensions::audio_ports_config::{
    AudioPortConfigWriter, AudioPortsConfiguration, MainPortInfo, PluginAudioPortsConfig,
    PluginAudioPortsConfigImpl,
};
use clack_extensions::latency::{PluginLatency, PluginLatencyImpl};
use clack_extensions::params::{
    ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, PluginAudioProcessorParams,
    PluginMainThreadParams, PluginParams,
};
use clack_host::prelude::PluginEntry;
use clack_plugin::events::event_types::ParamValueEvent;
use clack_plugin::prelude::*;
use clack_plugin::utils::Cookie;
use std::cell::RefCell;
use std::ffi::CStr;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, ThreadId};

pub(crate) const NAME: &str = "Test Gain";
pub(crate) const LATENCY: u32 = 123;
const ID: &str = "mixer-clap.test.gain";
pub(crate) const GAIN: ClapId = ClapId::new(7);
pub(crate) const BAND_TWO_GAIN: ClapId = ClapId::new(8);
const METER: ClapId = ClapId::new(9);
const DEFAULT_GAIN: f64 = 0.75;
const MIN_DB: f64 = -60.0;
const MAX_DB: f64 = 12.0;
const FLOOD: usize = 10_000;
const PARTIAL_OUTPUT: f32 = 0.75;

#[derive(Clone)]
pub(crate) enum Ports {
    Configs(Vec<Topology>),
    Fixed(Topology),
}

#[derive(Clone)]
pub(crate) struct Topology {
    inputs: Vec<u32>,
    outputs: Vec<u32>,
}

pub(crate) fn topology(inputs: &[u32], outputs: &[u32]) -> Topology {
    Topology {
        inputs: inputs.to_vec(),
        outputs: outputs.to_vec(),
    }
}

pub(crate) fn mono_and_stereo() -> Ports {
    Ports::Configs(vec![topology(&[1], &[1]), topology(&[2], &[2])])
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Behaviour {
    Gain,
    RefuseActivation,
    RefuseStart,
    FailProcessOnBlock(usize),
    FloodOutputEvents,
    RequestCallbacks,
    BandedParams,
    TopAndBandParams,
    NanOnBlock(usize),
    HugeLatency,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Callback {
    Activate,
    Start,
    StartRefused,
    Stop,
    Deactivate,
    Destroy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Main,
    Audio,
}

impl Callback {
    fn role(self) -> Role {
        match self {
            Callback::Start | Callback::StartRefused | Callback::Stop => Role::Audio,
            Callback::Activate | Callback::Deactivate | Callback::Destroy => Role::Main,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Call {
    pub(crate) callback: Callback,
    pub(crate) role: Role,
    pub(crate) thread: ThreadId,
}

pub(crate) fn call(callback: Callback, thread: ThreadId) -> Call {
    Call {
        callback,
        role: callback.role(),
        thread,
    }
}

pub(crate) struct Probe {
    calls: [OnceLock<Call>; 32],
    recorded: AtomicUsize,
    in_audio_role: AtomicBool,
    overlaps: AtomicUsize,
    processed: AtomicUsize,
    main_thread_callbacks: AtomicUsize,
    last_param: AtomicU32,
}

impl Probe {
    fn new() -> Probe {
        Probe {
            calls: std::array::from_fn(|_| OnceLock::new()),
            recorded: AtomicUsize::new(0),
            in_audio_role: AtomicBool::new(false),
            overlaps: AtomicUsize::new(0),
            processed: AtomicUsize::new(0),
            main_thread_callbacks: AtomicUsize::new(0),
            last_param: AtomicU32::new(u32::MAX),
        }
    }

    fn record(&self, callback: Callback) {
        let index = self.recorded.fetch_add(1, Ordering::SeqCst);
        if let Some(slot) = self.calls.get(index) {
            let _ = slot.set(call(callback, thread::current().id()));
        }
    }

    fn audio_role(&self) -> AudioRole<'_> {
        if self.in_audio_role.swap(true, Ordering::SeqCst) {
            self.overlaps.fetch_add(1, Ordering::SeqCst);
        }
        AudioRole(self)
    }

    pub(crate) fn calls(&self) -> Vec<Call> {
        self.calls
            .iter()
            .map_while(|slot| slot.get().copied())
            .collect()
    }

    pub(crate) fn count(&self, callback: Callback) -> usize {
        self.calls()
            .iter()
            .filter(|call| call.callback == callback)
            .count()
    }

    pub(crate) fn overlaps(&self) -> usize {
        self.overlaps.load(Ordering::SeqCst)
    }

    pub(crate) fn processed(&self) -> usize {
        self.processed.load(Ordering::SeqCst)
    }

    pub(crate) fn main_thread_callbacks(&self) -> usize {
        self.main_thread_callbacks.load(Ordering::SeqCst)
    }

    pub(crate) fn last_param(&self) -> Option<ClapId> {
        ClapId::from_raw(self.last_param.load(Ordering::SeqCst))
    }
}

struct AudioRole<'a>(&'a Probe);

impl Drop for AudioRole<'_> {
    fn drop(&mut self) {
        self.0.in_audio_role.store(false, Ordering::SeqCst);
    }
}

thread_local! {
    static NEXT: RefCell<Option<(Ports, Behaviour, Arc<Probe>)>> = const { RefCell::new(None) };
}

pub(crate) fn open(ports: Ports, behaviour: Behaviour) -> (crate::Plugin, Arc<Probe>) {
    let probe = Arc::new(Probe::new());
    NEXT.set(Some((ports, behaviour, probe.clone())));
    let entry =
        PluginEntry::load_from_clack::<SinglePluginEntry<Gain>>(c"/fixtures/gain.clap").unwrap();
    let plugin = crate::Plugin::instantiate(&entry, ID, NAME).unwrap();
    (plugin, probe)
}

pub(crate) fn gain_factor(normalized: f64) -> f32 {
    let db = normalized * (MAX_DB - MIN_DB) + MIN_DB;
    10f64.powf(db / 20.0) as f32
}

pub(crate) fn db_factor(db: f64) -> f32 {
    gain_factor((db - MIN_DB) / (MAX_DB - MIN_DB))
}

pub(crate) fn default_factor() -> f32 {
    gain_factor(DEFAULT_GAIN)
}

pub(crate) fn channel_sign(channel: usize) -> f32 {
    if channel % 2 == 1 { -1.0 } else { 1.0 }
}

pub(crate) struct Gain;

pub(crate) struct Shared {
    ports: Ports,
    behaviour: Behaviour,
    probe: Arc<Probe>,
    selected: AtomicUsize,
}

impl Shared {
    fn topology(&self) -> &Topology {
        match &self.ports {
            Ports::Configs(configs) => &configs[self.selected.load(Ordering::SeqCst)],
            Ports::Fixed(topology) => topology,
        }
    }
}

impl PluginShared<'_> for Shared {}

pub(crate) struct MainThread<'a> {
    host: HostMainThreadHandle<'a>,
    shared: &'a Shared,
}

impl<'a> PluginMainThread<'a, Shared> for MainThread<'a> {
    fn on_main_thread(&self) {
        let calls = self
            .shared
            .probe
            .main_thread_callbacks
            .fetch_add(1, Ordering::SeqCst);
        if self.shared.behaviour == Behaviour::RequestCallbacks && calls == 0 {
            self.host.request_callback();
        }
    }
}

impl Drop for MainThread<'_> {
    fn drop(&mut self) {
        self.shared.probe.record(Callback::Destroy);
    }
}

impl Plugin for Gain {
    type AudioProcessor<'a> = Processor<'a>;
    type Shared<'a> = Shared;
    type MainThread<'a> = MainThread<'a>;

    fn declare_extensions(builder: &mut PluginExtensions<Self>, shared: Option<&Shared>) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginLatency>()
            .register::<PluginParams>();
        if shared.is_some_and(|shared| matches!(shared.ports, Ports::Configs(_))) {
            builder.register::<PluginAudioPortsConfig>();
        }
    }
}

impl DefaultPluginFactory for Gain {
    fn get_descriptor() -> PluginDescriptor {
        PluginDescriptor::new(ID, NAME)
    }

    fn new_shared(_host: HostSharedHandle<'_>) -> Result<Shared, PluginError> {
        let (ports, behaviour, probe) = NEXT.take().ok_or(PluginError::Message(
            "the fixture was opened without a setup",
        ))?;
        Ok(Shared {
            ports,
            behaviour,
            probe,
            selected: AtomicUsize::new(0),
        })
    }

    fn new_main_thread<'a>(
        host: HostMainThreadHandle<'a>,
        shared: &'a Shared,
    ) -> Result<MainThread<'a>, PluginError> {
        Ok(MainThread { host, shared })
    }
}

impl PluginAudioPortsImpl for MainThread<'_> {
    fn count(&self, is_input: bool) -> u32 {
        let topology = self.shared.topology();
        let ports = if is_input {
            &topology.inputs
        } else {
            &topology.outputs
        };
        ports.len() as u32
    }

    fn get(&self, index: u32, is_input: bool, writer: &mut AudioPortInfoWriter) {
        let topology = self.shared.topology();
        let ports = if is_input {
            &topology.inputs
        } else {
            &topology.outputs
        };
        if let Some(&channel_count) = ports.get(index as usize) {
            writer.set(&AudioPortInfo {
                id: ClapId::new(index),
                name: b"port",
                channel_count,
                flags: if index == 0 {
                    AudioPortFlags::IS_MAIN
                } else {
                    AudioPortFlags::empty()
                },
                port_type: AudioPortType::from_channel_count(channel_count),
                in_place_pair: None,
            });
        }
    }
}

impl PluginAudioPortsConfigImpl for MainThread<'_> {
    fn count(&self) -> u32 {
        match &self.shared.ports {
            Ports::Configs(configs) => configs.len() as u32,
            Ports::Fixed(_) => 0,
        }
    }

    fn get(&self, index: u32, writer: &mut AudioPortConfigWriter) {
        let Ports::Configs(configs) = &self.shared.ports else {
            return;
        };
        let Some(topology) = configs.get(index as usize) else {
            return;
        };
        let main = |ports: &[u32]| {
            ports.first().map(|&channel_count| MainPortInfo {
                channel_count,
                port_type: AudioPortType::from_channel_count(channel_count),
            })
        };
        writer.write(&AudioPortsConfiguration {
            id: ClapId::new(index),
            name: b"config",
            input_port_count: topology.inputs.len() as u32,
            output_port_count: topology.outputs.len() as u32,
            main_input: main(&topology.inputs),
            main_output: main(&topology.outputs),
        });
    }

    fn select(&self, config_id: ClapId) -> Result<(), PluginError> {
        let index = config_id.get() as usize;
        match &self.shared.ports {
            Ports::Configs(configs) if index < configs.len() => {
                self.shared.selected.store(index, Ordering::SeqCst);
                Ok(())
            }
            _ => Err(PluginError::Message("no such configuration")),
        }
    }
}

impl PluginLatencyImpl for MainThread<'_> {
    fn get(&self) -> u32 {
        match self.shared.behaviour {
            Behaviour::HugeLatency => u32::MAX,
            _ => LATENCY,
        }
    }
}

impl MainThread<'_> {
    fn params(&self) -> &'static [(ClapId, &'static [u8], &'static [u8], ParamInfoFlags)] {
        match self.shared.behaviour {
            Behaviour::BandedParams => &[
                (GAIN, b"Gain", b"Band 1", ParamInfoFlags::IS_AUTOMATABLE),
                (
                    BAND_TWO_GAIN,
                    b"Gain",
                    b"Band 2",
                    ParamInfoFlags::IS_AUTOMATABLE,
                ),
                (METER, b"Meter", b"", ParamInfoFlags::IS_READONLY),
            ],
            Behaviour::TopAndBandParams => &[
                (GAIN, b"Gain", b"", ParamInfoFlags::IS_AUTOMATABLE),
                (
                    BAND_TWO_GAIN,
                    b"Gain",
                    b"Band 2",
                    ParamInfoFlags::IS_AUTOMATABLE,
                ),
            ],
            _ => &[(GAIN, b"Gain", b"", ParamInfoFlags::IS_AUTOMATABLE)],
        }
    }
}

impl PluginMainThreadParams for MainThread<'_> {
    fn count(&self) -> u32 {
        self.params().len() as u32
    }

    fn get_info(&self, param_index: u32, info: &mut ParamInfoWriter) {
        if let Some(&(id, name, module, flags)) = self.params().get(param_index as usize) {
            info.set(&ParamInfo {
                id,
                flags,
                cookie: Cookie::empty(),
                name,
                module,
                min_value: 0.0,
                max_value: 1.0,
                default_value: DEFAULT_GAIN,
            });
        }
    }

    fn get_value(&self, param_id: ClapId) -> Option<f64> {
        (param_id == GAIN).then_some(DEFAULT_GAIN)
    }

    fn value_to_text(
        &self,
        _param_id: ClapId,
        value: f64,
        writer: &mut ParamDisplayWriter,
    ) -> std::fmt::Result {
        write!(writer, "{:.1} dB", value * (MAX_DB - MIN_DB) + MIN_DB)
    }

    fn text_to_value(&self, param_id: ClapId, text: &CStr) -> Option<f64> {
        if !self.params().iter().any(|&(id, ..)| id == param_id) {
            return None;
        }
        let db: f64 = text
            .to_str()
            .ok()?
            .trim()
            .trim_end_matches("dB")
            .trim()
            .parse()
            .ok()?;
        if !db.is_finite() {
            return Some(db);
        }
        (MIN_DB..=MAX_DB)
            .contains(&db)
            .then(|| (db - MIN_DB) / (MAX_DB - MIN_DB))
    }

    fn flush(&self, _input: &InputEvents, _output: &mut OutputEvents) {}
}

pub(crate) struct Processor<'a> {
    host: HostAudioProcessorHandle<'a>,
    shared: &'a Shared,
    gain: f64,
}

impl<'a> PluginAudioProcessor<'a, Shared, MainThread<'a>> for Processor<'a> {
    fn activate(
        host: HostAudioProcessorHandle<'a>,
        _main_thread: &MainThread<'a>,
        shared: &'a Shared,
        _audio_config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        shared.probe.record(Callback::Activate);
        if shared.behaviour == Behaviour::RefuseActivation {
            return Err(PluginError::Message("the fixture refuses to activate"));
        }
        Ok(Processor {
            host,
            shared,
            gain: DEFAULT_GAIN,
        })
    }

    fn process(
        &mut self,
        _process: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        let _role = self.shared.probe.audio_role();
        let block = self.shared.probe.processed.fetch_add(1, Ordering::SeqCst);
        for event in events.input {
            let Some(change) = event.as_event::<ParamValueEvent>() else {
                continue;
            };
            if let Some(id) = change.param_id() {
                self.shared
                    .probe
                    .last_param
                    .store(id.get(), Ordering::SeqCst);
            }
            if change.param_id() == Some(GAIN) {
                self.gain = change.value();
            }
        }
        match self.shared.behaviour {
            Behaviour::FailProcessOnBlock(failing) if block == failing => {
                for mut port in &mut audio {
                    if let Some(channels) = port.channels()?.into_f32() {
                        for pair in channels {
                            if let ChannelPair::InputOutput(_, output)
                            | ChannelPair::OutputOnly(output)
                            | ChannelPair::InPlace(output) = pair
                            {
                                let half = output.len() / 2;
                                output[..half].fill(PARTIAL_OUTPUT);
                            }
                        }
                    }
                }
                return Err(PluginError::Message("the fixture fails this block"));
            }
            Behaviour::FloodOutputEvents => {
                for _ in 0..FLOOD {
                    let _ = events.output.try_push(ParamValueEvent::new(
                        0,
                        GAIN,
                        Pckn::match_all(),
                        self.gain,
                    ));
                }
            }
            Behaviour::RequestCallbacks => self.host.request_callback(),
            _ => {}
        }
        let factor = gain_factor(self.gain);
        for mut port in &mut audio {
            let Some(channels) = port.channels()?.into_f32() else {
                continue;
            };
            for (index, pair) in channels.into_iter().enumerate() {
                let factor = factor * channel_sign(index);
                match pair {
                    ChannelPair::InputOutput(input, output) => {
                        for (output, input) in output.iter_mut().zip(input) {
                            *output = input * factor;
                        }
                    }
                    ChannelPair::InPlace(samples) => {
                        for sample in samples {
                            *sample *= factor;
                        }
                    }
                    ChannelPair::OutputOnly(output) => output.fill(0.0),
                    ChannelPair::InputOnly(_) => {}
                }
            }
        }
        if self.shared.behaviour == Behaviour::NanOnBlock(block)
            && let Some(mut port) = (&mut audio).into_iter().next()
            && let Some(channels) = port.channels()?.into_f32()
            && let Some(ChannelPair::InputOutput(_, output) | ChannelPair::OutputOnly(output)) =
                channels.into_iter().next()
        {
            output[0] = f32::NAN;
        }
        Ok(ProcessStatus::Continue)
    }

    fn deactivate(self, _main_thread: &MainThread<'a>) {
        self.shared.probe.record(Callback::Deactivate);
    }

    fn start_processing(&mut self) -> Result<(), PluginError> {
        let _role = self.shared.probe.audio_role();
        if self.shared.behaviour == Behaviour::RefuseStart {
            self.shared.probe.record(Callback::StartRefused);
            return Err(PluginError::Message("the fixture refuses to start"));
        }
        self.shared.probe.record(Callback::Start);
        Ok(())
    }

    fn stop_processing(&mut self) {
        let _role = self.shared.probe.audio_role();
        self.shared.probe.record(Callback::Stop);
    }
}

impl PluginAudioProcessorParams for Processor<'_> {
    fn flush(&mut self, _input: &InputEvents, _output: &mut OutputEvents) {}
}
