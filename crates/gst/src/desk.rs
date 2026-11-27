use crate::pad::{self, MixerDeskPad, MixerDeskSrcPad, Wanted};
use gst::glib;
use gst::prelude::*;
use gst::subclass::prelude::*;
use mixer_desk::{BusSettings, ChannelSettings, Desk};

glib::wrapper! {
    pub struct MixerDesk(ObjectSubclass<imp::MixerDesk>)
        @extends gst_audio::AudioAggregator, gst_base::Aggregator, gst::Element, gst::Object,
        @implements gst::ChildProxy;
}

impl MixerDesk {
    pub(crate) fn apply_channel(&self, name: &str, settings: ChannelSettings) {
        self.imp().with_desk(|desk| {
            if desk.has_channel(name) {
                apply_channel(desk, name, settings);
            }
        });
    }

    pub(crate) fn apply_output(&self, name: &str, settings: BusSettings) {
        self.imp().with_desk(|desk| {
            if desk.has_output(name) {
                apply_output(desk, name, settings);
            }
        });
    }

    pub(crate) fn apply_inserts(&self, channel: &str, inserts: &[Wanted]) {
        self.imp().apply_inserts(channel, inserts);
    }

    pub(crate) fn channel_settings(&self, name: &str) -> Option<ChannelSettings> {
        self.imp()
            .with_desk(|desk| desk.channel_settings(name).ok())
            .flatten()
    }

    pub(crate) fn output_settings(&self, name: &str) -> Option<BusSettings> {
        self.imp()
            .with_desk(|desk| desk.output_settings(name).ok())
            .flatten()
    }
}

fn apply_channel(desk: &mut Desk, name: &str, settings: ChannelSettings) {
    let applied = desk
        .trim(name, settings.trim_db)
        .and_then(|()| desk.fader(name, settings.fader_db))
        .and_then(|()| desk.mute(name, settings.muted))
        .and_then(|()| desk.pan(name, settings.pan))
        .and_then(|()| desk.program(name, settings.program));
    debug_assert!(applied.is_ok(), "{applied:?}");
}

fn apply_output(desk: &mut Desk, name: &str, settings: BusSettings) {
    let applied = desk
        .fader(name, settings.fader_db)
        .and_then(|()| desk.mute(name, settings.muted));
    debug_assert!(applied.is_ok(), "{applied:?}");
}

mod imp {
    use super::*;
    use gst_audio::prelude::*;
    use gst_audio::subclass::prelude::*;
    use mixer_desk::{
        Change, ChannelScene, ChannelSpec, DeskError, Engine, EngineConfig, InsertScene, Layout,
        OutputKind, OutputScene, PROGRAM, ParamState, Reader, Scene, Writer,
    };
    use std::sync::{LazyLock, Mutex};
    use std::time::Duration;

    static CAT: LazyLock<gst::DebugCategory> = LazyLock::new(|| {
        gst::DebugCategory::new(
            "mixerdesk",
            gst::DebugColorFlags::empty(),
            Some("Mixer desk"),
        )
    });

    const FRAME_BYTES: usize = 2 * size_of::<f32>();

    #[derive(Default)]
    pub struct MixerDesk {
        inner: Mutex<Inner>,
        program: Mutex<BusSettings>,
    }

    #[derive(Default)]
    struct Inner {
        rate: Option<u32>,
        running: Option<Running>,
        outputs: Vec<Output>,
        waiting: Scene,
        next_aux: u32,
    }

    // Claude: fields drop in order, so the engine hands back what it holds before
    // the desk goes.
    struct Running {
        engine: Engine,
        desk: Desk,
        program: Reader,
        block: usize,
        processed: u64,
        channels: Vec<Channel>,
        mix: Vec<f32>,
        scratch: Vec<f32>,
    }

    struct Channel {
        name: String,
        layout: Layout,
        writer: Writer,
        staging: Vec<f32>,
        inserts: Vec<Wanted>,
    }

    struct Output {
        pad: MixerDeskSrcPad,
        kind: Kind,
        bus: Option<Reader>,
        refused: bool,
        audio: Vec<f32>,
        needs_start: bool,
        needs_segment: bool,
    }

    struct Push {
        pad: MixerDeskSrcPad,
        events: Vec<gst::Event>,
        samples: Vec<f32>,
    }

    enum Kind {
        Aux,
        MixMinus { channel: String },
    }

    impl Kind {
        fn scene(&self) -> OutputKind {
            match self {
                Kind::Aux => OutputKind::Aux,
                Kind::MixMinus { channel } => OutputKind::MixMinus {
                    channel: channel.clone(),
                },
            }
        }
    }

    impl MixerDesk {
        pub(super) fn with_desk<T>(&self, change: impl FnOnce(&mut Desk) -> T) -> Option<T> {
            let mut inner = self.inner.lock().unwrap();
            Some(change(&mut inner.running.as_mut()?.desk))
        }

        fn change(&self, json: &str) -> String {
            let change: Change = match serde_json::from_str(json) {
                Ok(change) => change,
                Err(error) => return format!("cannot read the change: {error}"),
            };
            let mut inner = self.inner.lock().unwrap();
            let applied = match &mut inner.running {
                Some(running) => running.desk.apply(&change),
                None => {
                    let mut scene = self.scene(&inner);
                    scene.apply(&change).map(|()| self.adopt(&mut inner, scene))
                }
            };
            match applied {
                Ok(()) => String::new(),
                Err(error) => error.to_string(),
            }
        }

        // Claude: while the desk runs it holds the mix. Pads keep the settings of
        // channels and outputs it has not started, and `waiting` keeps their sends
        // and anything named before its pad was requested.
        fn scene(&self, inner: &Inner) -> Scene {
            let mut scene = match &inner.running {
                Some(running) => running.desk.scene(),
                None => Scene {
                    channels: Vec::new(),
                    outputs: vec![OutputScene {
                        name: PROGRAM.to_string(),
                        kind: OutputKind::Program,
                        settings: *self.program.lock().unwrap(),
                    }],
                },
            };
            for pad in self.obj().sink_pads() {
                let Some(pad) = pad.downcast_ref::<MixerDeskPad>() else {
                    continue;
                };
                let name = pad.name();
                if scene.channel(&name).is_none() {
                    let waiting = inner.waiting.channel(&name);
                    scene.channels.push(ChannelScene {
                        settings: pad.settings(),
                        sends: waiting
                            .map(|waiting| waiting.sends.clone())
                            .unwrap_or_default(),
                        inserts: pad
                            .inserts()
                            .into_iter()
                            .map(|insert| InsertScene {
                                params: waiting_params(waiting, &insert.name).to_vec(),
                                name: insert.name,
                            })
                            .collect(),
                        name: name.to_string(),
                    });
                }
            }
            for output in &inner.outputs {
                let name = output.pad.name();
                if scene.output(&name).is_none() {
                    scene.outputs.push(OutputScene {
                        name: name.to_string(),
                        kind: output.kind.scene(),
                        settings: output.pad.settings(),
                    });
                }
            }
            for channel in &inner.waiting.channels {
                if scene.channel(&channel.name).is_none() {
                    scene.channels.push(channel.clone());
                }
            }
            for output in &inner.waiting.outputs {
                if scene.output(&output.name).is_none() {
                    scene.outputs.push(output.clone());
                }
            }
            scene
        }

        fn adopt(&self, inner: &mut Inner, scene: Scene) {
            for pad in self.obj().sink_pads() {
                if let (Some(pad), Some(channel)) = (
                    pad.downcast_ref::<MixerDeskPad>(),
                    scene.channel(&pad.name()),
                ) {
                    pad.keep(channel.settings);
                }
            }
            for output in &inner.outputs {
                if let Some(held) = scene.output(&output.pad.name()) {
                    output.pad.keep(held.settings);
                }
            }
            if let Some(program) = scene.output(PROGRAM) {
                *self.program.lock().unwrap() = program.settings;
            }
            inner.waiting = scene;
        }

        fn recall(&self, json: &str) {
            let scene: Scene = match serde_json::from_str(json) {
                Ok(scene) => scene,
                Err(error) => {
                    gst::element_imp_warning!(
                        self,
                        gst::CoreError::Failed,
                        ("cannot read the scene: {error}")
                    );
                    return;
                }
            };
            let mut inner = self.inner.lock().unwrap();
            let problems = match &mut inner.running {
                Some(running) => running.desk.recall(&scene),
                None => Vec::new(),
            };
            self.adopt(&mut inner, scene);
            drop(inner);
            for problem in problems {
                let waiting = match &problem {
                    DeskError::NoChannel(name) | DeskError::NoOutput(name) => {
                        self.obj().static_pad(name).is_some()
                    }
                    _ => false,
                };
                if !waiting {
                    gst::element_imp_warning!(
                        self,
                        gst::CoreError::Failed,
                        ("the scene skipped something: {problem}")
                    );
                }
            }
        }

        fn snapshot(&self) -> String {
            let mut inner = self.inner.lock().unwrap();
            match &mut inner.running {
                Some(running) => serde_json::to_string(&running.desk.snapshot())
                    .expect("a snapshot always serializes"),
                None => "null".to_string(),
            }
        }

        fn running<'a>(&self, inner: &'a mut Inner, frames: usize) -> Option<&'a mut Running> {
            if inner.running.is_none() {
                let rate = inner.rate?;
                let config = EngineConfig {
                    sample_rate: rate,
                    block_size: frames,
                    ..EngineConfig::default()
                };
                let (mut desk, engine, program) = match Desk::create(config) {
                    Ok(started) => started,
                    Err(error) => {
                        gst::element_imp_error!(
                            self,
                            gst::CoreError::Failed,
                            ("cannot start the mixer: {error}")
                        );
                        return None;
                    }
                };
                apply_output(&mut desk, PROGRAM, *self.program.lock().unwrap());
                inner.running = Some(Running {
                    engine,
                    desk,
                    program,
                    block: frames,
                    processed: 0,
                    channels: Vec::new(),
                    mix: Vec::new(),
                    scratch: vec![0.0; 2 * frames],
                });
            }
            inner.running.as_mut()
        }

        pub(super) fn apply_inserts(&self, channel: &str, inserts: &[Wanted]) {
            let mut inner = self.inner.lock().unwrap();
            let inner = &mut *inner;
            let Some(running) = &mut inner.running else {
                return;
            };
            if let Some(index) = running.channels.iter().position(|c| c.name == channel) {
                self.load_inserts(running, index, &inner.waiting, inserts);
            }
        }

        // Claude: the desk cannot reorder inserts, so everything after the first
        // difference from the wanted list is unloaded and loaded again in order.
        fn load_inserts(
            &self,
            running: &mut Running,
            index: usize,
            waiting: &Scene,
            wanted: &[Wanted],
        ) {
            let channel = running.channels[index].name.clone();
            let mut loaded = std::mem::take(&mut running.channels[index].inserts);
            let kept = loaded
                .iter()
                .zip(wanted)
                .take_while(|(loaded, wanted)| loaded == wanted)
                .count();
            for gone in loaded.drain(kept..) {
                let _ = running.desk.remove(&gone.name);
            }
            for insert in &wanted[kept..] {
                if let Err(error) = running
                    .desk
                    .add_plugin(&channel, &insert.name, &insert.plugin)
                {
                    gst::element_imp_warning!(
                        self,
                        gst::LibraryError::Init,
                        ("{channel} cannot load {}: {error}", insert.plugin)
                    );
                    continue;
                }
                for param in waiting_params(waiting.channel(&channel), &insert.name) {
                    if let Err(error) =
                        running
                            .desk
                            .set_param(&insert.name, &param.param, &param.value)
                    {
                        gst::element_imp_warning!(
                            self,
                            gst::LibraryError::Settings,
                            ("the scene could not set {}: {error}", insert.name)
                        );
                    }
                }
                loaded.push(insert.clone());
            }
            running.channels[index].inserts = loaded;
        }

        fn channel(
            &self,
            running: &mut Running,
            waiting: &Scene,
            pad: &MixerDeskPad,
        ) -> Option<usize> {
            let name = pad.name();
            if let Some(index) = running.channels.iter().position(|c| c.name == name) {
                return Some(index);
            }
            let layout = match pad.audio_info()?.channels() {
                1 => Layout::Mono,
                _ => Layout::Stereo,
            };
            let writer = match running.desk.add_channel(&name, ChannelSpec::direct(layout)) {
                Ok(writer) => writer,
                Err(error) => {
                    gst::warning!(CAT, obj = pad, "cannot add a channel: {error}");
                    return None;
                }
            };
            apply_channel(&mut running.desk, &name, pad.settings());
            for send in waiting.channel(&name).map_or(&[][..], |held| &held.sends) {
                if running.desk.has_output(&send.aux) {
                    let _ = running.desk.send(&name, &send.aux, send.db, send.tap);
                }
            }
            running.channels.push(Channel {
                name: name.to_string(),
                layout,
                writer,
                staging: Vec::new(),
                inserts: Vec::new(),
            });
            let index = running.channels.len() - 1;
            self.load_inserts(running, index, waiting, &pad.inserts());
            Some(index)
        }

        fn connect_outputs(&self, inner: &mut Inner) {
            let Some(running) = &mut inner.running else {
                return;
            };
            for output in inner.outputs.iter_mut().filter(|o| o.bus.is_none()) {
                let name = output.pad.name();
                let added = match &output.kind {
                    Kind::Aux => running.desk.add_aux(&name),
                    Kind::MixMinus { channel } if running.desk.has_channel(channel) => {
                        running.desk.add_mix_minus(channel, &name)
                    }
                    Kind::MixMinus { .. } => continue,
                };
                match added {
                    Ok(reader) => {
                        apply_output(&mut running.desk, &name, output.pad.settings());
                        for channel in &inner.waiting.channels {
                            if let Some(send) = channel.sends.iter().find(|send| send.aux == name)
                                && running.desk.has_channel(&channel.name)
                            {
                                let _ = running.desk.send(&channel.name, &name, send.db, send.tap);
                            }
                        }
                        output.bus = Some(reader);
                        output.refused = false;
                    }
                    Err(error) if !output.refused => {
                        output.refused = true;
                        gst::element_imp_warning!(
                            self,
                            gst::CoreError::Negotiation,
                            ("{name} cannot play: {error}")
                        );
                    }
                    Err(_) => {}
                }
            }
        }

        fn mix(&self, inner: &mut Inner, frames: usize) -> Option<Vec<Push>> {
            let rate = inner.rate?;
            self.running(inner, frames)?;
            self.connect_outputs(inner);
            let running = inner.running.as_mut().expect("started above");
            let samples = 2 * frames;
            running.mix.resize(samples, 0.0);
            if running.scratch.len() < samples {
                running.scratch.resize(samples, 0.0);
            }

            for channel in &mut running.channels {
                channel.staging.resize(samples, 0.0);
                let pushed = match channel.layout {
                    Layout::Mono => {
                        for (mono, [left, right]) in running
                            .scratch
                            .iter_mut()
                            .zip(channel.staging.as_chunks::<2>().0)
                        {
                            *mono = 0.5 * (left + right);
                        }
                        &running.scratch[..frames]
                    }
                    Layout::Stereo => &channel.staging[..samples],
                };
                channel.writer.push(pushed, Duration::ZERO);
                channel.staging.fill(0.0);
            }
            for output in &mut inner.outputs {
                output.audio.resize(samples, 0.0);
                output.audio.fill(0.0);
            }

            let block = running.block;
            let mut start = 0;
            while start < frames {
                let length = block.min(frames - start);
                let time = Duration::from_secs_f64(running.processed as f64 / rate as f64);
                running.engine.process(time);
                running.processed += block as u64;
                let region = 2 * start..2 * (start + length);
                let read = &mut running.scratch[..2 * block];
                let got = running.program.read(read);
                running.mix[region.clone()].copy_from_slice(&read[..2 * length]);
                if got < length {
                    running.mix[2 * (start + got)..region.end].fill(0.0);
                }
                for output in &mut inner.outputs {
                    let Some(bus) = &mut output.bus else { continue };
                    let got = bus.read(read).min(length);
                    output.audio[2 * start..2 * (start + got)].copy_from_slice(&read[..2 * got]);
                }
                start += length;
            }
            for notice in running.desk.maintain() {
                gst::element_imp_warning!(self, gst::LibraryError::Failed, ("{notice}"));
            }

            let segment = self.obj().src_pad().segment();
            let caps = gst_audio::AudioInfo::builder(gst_audio::AUDIO_FORMAT_F32, rate, 2)
                .build()
                .expect("float stereo at a positive rate is valid")
                .to_caps()
                .expect("audio info turns into caps");
            Some(
                inner
                    .outputs
                    .iter_mut()
                    .map(|output| {
                        let mut events = Vec::new();
                        if output.needs_start {
                            let stream = format!("{}/{}", self.obj().name(), output.pad.name());
                            events.push(gst::event::StreamStart::new(&stream));
                            events.push(gst::event::Caps::new(&caps));
                            output.needs_start = false;
                            output.needs_segment = true;
                        }
                        if output.needs_segment {
                            events.push(gst::event::Segment::new(&segment));
                            output.needs_segment = false;
                        }
                        Push {
                            pad: output.pad.clone(),
                            events,
                            samples: output.audio.clone(),
                        }
                    })
                    .collect(),
            )
        }

        fn output_pads(&self) -> Vec<MixerDeskSrcPad> {
            let inner = self.inner.lock().unwrap();
            inner
                .outputs
                .iter()
                .map(|output| output.pad.clone())
                .collect()
        }
    }

    fn waiting_params<'a>(channel: Option<&'a ChannelScene>, insert: &str) -> &'a [ParamState] {
        channel
            .and_then(|channel| channel.inserts.iter().find(|held| held.name == insert))
            .map_or(&[], |held| &held.params)
    }

    fn to_bytes(samples: &[f32], bytes: &mut [u8]) {
        for (out, sample) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(samples) {
            *out = sample.to_ne_bytes();
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MixerDesk {
        const NAME: &'static str = "GstMixerDesk";
        type Type = super::MixerDesk;
        type ParentType = gst_audio::AudioAggregator;
        type Interfaces = (gst::ChildProxy,);
    }

    impl ObjectImpl for MixerDesk {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: LazyLock<Vec<glib::ParamSpec>> = LazyLock::new(|| {
                vec![
                    pad::level("fader", "Program fader"),
                    pad::switch("mute", "Program mute", "Silences program", false),
                    glib::ParamSpecString::builder("scene")
                        .nick("Scene")
                        .blurb("Every setting and send of the mix, as JSON; setting it recalls one")
                        .mutable_playing()
                        .build(),
                    glib::ParamSpecString::builder("snapshot")
                        .nick("Snapshot")
                        .blurb("Every channel and output with its settings and meters, as JSON")
                        .read_only()
                        .build(),
                ]
            });
            &PROPERTIES
        }

        fn signals() -> &'static [glib::subclass::Signal] {
            static SIGNALS: LazyLock<Vec<glib::subclass::Signal>> = LazyLock::new(|| {
                vec![
                    glib::subclass::Signal::builder("change")
                        .param_types([String::static_type()])
                        .return_type::<String>()
                        .action()
                        .class_handler(|args| {
                            let desk = args[0].get::<super::MixerDesk>().expect("the emitter");
                            let json = args[1].get::<String>().expect("a JSON change");
                            Some(desk.imp().change(&json).to_value())
                        })
                        .build(),
                ]
            });
            &SIGNALS
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            if pspec.name() == "scene" {
                if let Some(json) = value.get::<Option<String>>().unwrap() {
                    self.recall(&json);
                }
                return;
            }
            let settings = {
                let mut program = self.program.lock().unwrap();
                match pspec.name() {
                    "fader" => program.fader_db = value.get::<f64>().unwrap() as f32,
                    "mute" => program.muted = value.get().unwrap(),
                    _ => unreachable!("only the declared properties are set"),
                }
                *program
            };
            self.with_desk(|desk| apply_output(desk, PROGRAM, settings));
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "snapshot" => return self.snapshot().to_value(),
                "scene" => {
                    let scene = self.scene(&self.inner.lock().unwrap());
                    return serde_json::to_string(&scene)
                        .expect("a scene always serializes")
                        .to_value();
                }
                _ => {}
            }
            let program = self
                .with_desk(|desk| desk.output_settings(PROGRAM).ok())
                .flatten()
                .unwrap_or_else(|| *self.program.lock().unwrap());
            match pspec.name() {
                "fader" => (program.fader_db as f64).to_value(),
                "mute" => program.muted.to_value(),
                _ => unreachable!("only the declared properties are read"),
            }
        }
    }

    impl GstObjectImpl for MixerDesk {}

    impl ChildProxyImpl for MixerDesk {
        fn child_by_index(&self, index: u32) -> Option<glib::Object> {
            let pads = self.obj().pads();
            pads.into_iter().nth(index as usize).map(|pad| pad.upcast())
        }

        fn children_count(&self) -> u32 {
            self.obj().num_pads() as u32
        }

        fn child_by_name(&self, name: &str) -> Option<glib::Object> {
            self.obj().static_pad(name).map(|pad| pad.upcast())
        }
    }

    impl ElementImpl for MixerDesk {
        fn metadata() -> Option<&'static gst::subclass::ElementMetadata> {
            static METADATA: LazyLock<gst::subclass::ElementMetadata> = LazyLock::new(|| {
                gst::subclass::ElementMetadata::new(
                    "Mixer desk",
                    "Generic/Audio",
                    "Mixes channels with faders, pan and mute into program, aux buses and mix-minus returns",
                    "kristalalfred",
                )
            });
            Some(&*METADATA)
        }

        fn pad_templates() -> &'static [gst::PadTemplate] {
            static TEMPLATES: LazyLock<Vec<gst::PadTemplate>> = LazyLock::new(|| {
                let output = gst_audio::AudioCapsBuilder::new_interleaved()
                    .format(gst_audio::AUDIO_FORMAT_F32)
                    .channels(2)
                    .build();
                let input = gst_audio::AudioCapsBuilder::new_interleaved().build();
                let template = |name, direction, presence, caps: &gst::Caps, gtype| {
                    gst::PadTemplate::with_gtype(name, direction, presence, caps, gtype)
                        .expect("the templates are valid")
                };
                vec![
                    template(
                        "src",
                        gst::PadDirection::Src,
                        gst::PadPresence::Always,
                        &output,
                        gst_audio::AudioAggregatorPad::static_type(),
                    ),
                    template(
                        "sink_%u",
                        gst::PadDirection::Sink,
                        gst::PadPresence::Request,
                        &input,
                        MixerDeskPad::static_type(),
                    ),
                    template(
                        "aux_%u",
                        gst::PadDirection::Src,
                        gst::PadPresence::Request,
                        &output,
                        MixerDeskSrcPad::static_type(),
                    ),
                    template(
                        "minus_%s",
                        gst::PadDirection::Src,
                        gst::PadPresence::Request,
                        &output,
                        MixerDeskSrcPad::static_type(),
                    ),
                ]
            });
            &TEMPLATES
        }

        fn request_new_pad(
            &self,
            template: &gst::PadTemplate,
            name: Option<&str>,
            caps: Option<&gst::Caps>,
        ) -> Option<gst::Pad> {
            let kind = match template.name_template() {
                "aux_%u" => Kind::Aux,
                "minus_%s" => {
                    let channel = name.and_then(|name| name.strip_prefix("minus_"));
                    match channel {
                        Some(channel) if !channel.is_empty() => Kind::MixMinus {
                            channel: channel.to_string(),
                        },
                        _ => {
                            gst::error!(
                                CAT,
                                imp = self,
                                "name a mix-minus pad after its channel, such as minus_sink_0"
                            );
                            return None;
                        }
                    }
                }
                _ => {
                    let pad = self.parent_request_new_pad(template, name, caps)?;
                    let inner = self.inner.lock().unwrap();
                    if let (Some(held), Some(channel)) = (
                        pad.downcast_ref::<MixerDeskPad>(),
                        inner.waiting.channel(&pad.name()),
                    ) {
                        held.keep(channel.settings);
                    }
                    drop(inner);
                    self.obj().child_added(&pad, &pad.name());
                    return Some(pad);
                }
            };
            let mut inner = self.inner.lock().unwrap();
            let name = match (name, &kind) {
                (Some(name), _) => name.to_string(),
                (None, _) => loop {
                    let name = format!("aux_{}", inner.next_aux);
                    inner.next_aux += 1;
                    if self.obj().static_pad(&name).is_none() {
                        break name;
                    }
                },
            };
            if self.obj().static_pad(&name).is_some() {
                gst::error!(CAT, imp = self, "there is already a pad named {name}");
                return None;
            }
            let pad = gst::PadBuilder::<MixerDeskSrcPad>::from_template(template)
                .name(name.as_str())
                .build();
            if let Some(held) = inner.waiting.output(&name) {
                pad.keep(held.settings);
            }
            inner.outputs.push(Output {
                pad: pad.clone(),
                kind,
                bus: None,
                refused: false,
                audio: Vec::new(),
                needs_start: true,
                needs_segment: true,
            });
            drop(inner);
            if self.obj().current_state() > gst::State::Ready {
                let _ = pad.set_active(true);
            }
            self.obj().add_pad(&pad).ok()?;
            self.obj().child_added(&pad, &pad.name());
            Some(pad.upcast())
        }

        fn release_pad(&self, pad: &gst::Pad) {
            let name = pad.name();
            let mut inner = self.inner.lock().unwrap();
            if let Some(output) = pad.downcast_ref::<MixerDeskSrcPad>() {
                inner.outputs.retain(|held| held.pad != *output);
                if let Some(running) = &mut inner.running
                    && running.desk.has_output(&name)
                {
                    let _ = running.desk.remove(&name);
                }
                drop(inner);
                let _ = pad.set_active(false);
                self.obj().child_removed(pad, &name);
                let _ = self.obj().remove_pad(pad);
                return;
            }
            if let Some(running) = &mut inner.running
                && running.desk.has_channel(&name)
            {
                let removed = running.desk.remove(&name).unwrap_or_default();
                running.channels.retain(|channel| channel.name != name);
                for output in &mut inner.outputs {
                    if removed.iter().any(|gone| *gone == output.pad.name()) {
                        output.bus = None;
                    }
                }
            }
            drop(inner);
            self.obj().child_removed(pad, &name);
            self.parent_release_pad(pad);
        }
    }

    impl AggregatorImpl for MixerDesk {
        fn aggregate(&self, timeout: bool) -> Result<gst::FlowSuccess, gst::FlowError> {
            let result = self.parent_aggregate(timeout);
            if result == Err(gst::FlowError::Eos) {
                for pad in self.output_pads() {
                    pad.push_event(gst::event::Eos::new());
                }
            }
            result
        }

        fn flush(&self) -> Result<gst::FlowSuccess, gst::FlowError> {
            let pads = {
                let mut inner = self.inner.lock().unwrap();
                for output in &mut inner.outputs {
                    output.needs_segment = true;
                }
                inner
                    .outputs
                    .iter()
                    .map(|o| o.pad.clone())
                    .collect::<Vec<_>>()
            };
            for pad in pads {
                pad.push_event(gst::event::FlushStart::new());
                pad.push_event(gst::event::FlushStop::new(true));
            }
            self.parent_flush()
        }

        fn negotiated_src_caps(&self, caps: &gst::Caps) -> Result<(), gst::LoggableError> {
            let info = gst_audio::AudioInfo::from_caps(caps)
                .map_err(|_| gst::loggable_error!(CAT, "cannot read {caps}"))?;
            let mut inner = self.inner.lock().unwrap();
            if inner.running.is_some() && inner.rate != Some(info.rate()) {
                return Err(gst::loggable_error!(
                    CAT,
                    "the mixer cannot change its rate while it runs"
                ));
            }
            inner.rate = Some(info.rate());
            drop(inner);
            self.parent_negotiated_src_caps(caps)
        }

        fn stop(&self) -> Result<(), gst::ErrorMessage> {
            let mut inner = self.inner.lock().unwrap();
            if inner.running.is_some() {
                let scene = self.scene(&inner);
                inner.running = None;
                for output in &mut inner.outputs {
                    output.bus = None;
                    output.needs_start = true;
                }
                self.adopt(&mut inner, scene);
            }
            inner.rate = None;
            drop(inner);
            self.parent_stop()
        }

        fn finish_buffer(&self, buffer: gst::Buffer) -> Result<gst::FlowSuccess, gst::FlowError> {
            let frames = buffer.size() / FRAME_BYTES;
            let mut buffer = buffer;
            let outputs = {
                let mut inner = self.inner.lock().unwrap();
                let Some(outputs) = self.mix(&mut inner, frames) else {
                    drop(inner);
                    return self.parent_finish_buffer(buffer);
                };
                let running = inner.running.as_ref().expect("mixed above");
                let buffer = buffer.make_mut();
                let mut map = buffer.map_writable().map_err(|_| gst::FlowError::Error)?;
                to_bytes(&running.mix, &mut map);
                drop(map);
                buffer.unset_flags(gst::BufferFlags::GAP);
                outputs
            };
            for Push {
                pad,
                events,
                samples,
            } in outputs
            {
                for event in events {
                    pad.push_event(event);
                }
                let mut bytes = vec![0; samples.len() * size_of::<f32>()];
                to_bytes(&samples, &mut bytes);
                let mut out = gst::Buffer::from_mut_slice(bytes);
                {
                    let out = out.get_mut().expect("a new buffer is writable");
                    out.set_pts(buffer.pts());
                    out.set_duration(buffer.duration());
                    out.set_offset(buffer.offset());
                    out.set_offset_end(buffer.offset_end());
                }
                match pad.push(out) {
                    Ok(_) | Err(gst::FlowError::NotLinked | gst::FlowError::Flushing) => {}
                    Err(error) => gst::warning!(CAT, obj = pad, "pushing failed: {error:?}"),
                }
            }
            self.parent_finish_buffer(buffer)
        }
    }

    impl AudioAggregatorImpl for MixerDesk {
        fn aggregate_one_buffer(
            &self,
            pad: &gst_audio::AudioAggregatorPad,
            inbuf: &gst::BufferRef,
            in_offset: u32,
            outbuf: &mut gst::BufferRef,
            out_offset: u32,
            num_frames: u32,
        ) -> bool {
            let Some(pad) = pad.downcast_ref::<MixerDeskPad>() else {
                return false;
            };
            let frames = outbuf.size() / FRAME_BYTES;
            let mut inner = self.inner.lock().unwrap();
            if self.running(&mut inner, frames).is_none() {
                return false;
            }
            let inner = &mut *inner;
            let running = inner.running.as_mut().expect("started above");
            let Some(index) = self.channel(running, &inner.waiting, pad) else {
                return false;
            };
            let Ok(map) = inbuf.map_readable() else {
                return false;
            };
            let staging = &mut running.channels[index].staging;
            staging.resize(2 * frames, 0.0);
            let bytes =
                &map[in_offset as usize * FRAME_BYTES..][..num_frames as usize * FRAME_BYTES];
            let into = &mut staging[2 * out_offset as usize..][..2 * num_frames as usize];
            for (sample, bytes) in into.iter_mut().zip(bytes.as_chunks::<4>().0) {
                *sample = f32::from_ne_bytes(*bytes);
            }
            true
        }
    }
}
