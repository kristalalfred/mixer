use crate::MixerDesk;
use gst::glib;
use gst::prelude::*;
use gst::subclass::prelude::*;
use mixer_desk::{BusSettings, ChannelSettings};

glib::wrapper! {
    pub struct MixerDeskPad(ObjectSubclass<imp::MixerDeskPad>)
        @extends gst_audio::AudioAggregatorConvertPad, gst_audio::AudioAggregatorPad,
            gst_base::AggregatorPad, gst::Pad, gst::Object;
}

glib::wrapper! {
    pub struct MixerDeskSrcPad(ObjectSubclass<imp::MixerDeskSrcPad>)
        @extends gst::Pad, gst::Object;
}

impl MixerDeskPad {
    pub(crate) fn settings(&self) -> ChannelSettings {
        *self.imp().settings.lock().unwrap()
    }

    pub(crate) fn keep(&self, settings: ChannelSettings) {
        *self.imp().settings.lock().unwrap() = settings;
    }

    pub(crate) fn inserts(&self) -> Vec<Wanted> {
        self.imp().inserts.lock().unwrap().clone()
    }
}

impl MixerDeskSrcPad {
    pub(crate) fn settings(&self) -> BusSettings {
        *self.imp().settings.lock().unwrap()
    }

    pub(crate) fn keep(&self, settings: BusSettings) {
        *self.imp().settings.lock().unwrap() = settings;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Wanted {
    pub(crate) name: String,
    pub(crate) plugin: String,
}

fn parse_inserts(text: &str) -> Vec<Wanted> {
    text.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| match entry.split_once('=') {
            Some((name, plugin)) => Wanted {
                name: name.trim().to_string(),
                plugin: plugin.trim().to_string(),
            },
            None => Wanted {
                name: entry.to_string(),
                plugin: entry.to_string(),
            },
        })
        .collect()
}

fn format_inserts(inserts: &[Wanted]) -> String {
    inserts
        .iter()
        .map(|insert| {
            if insert.name == insert.plugin {
                insert.plugin.clone()
            } else {
                format!("{}={}", insert.name, insert.plugin)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn desk(pad: &impl IsA<gst::Pad>) -> Option<MixerDesk> {
    pad.as_ref().parent().and_downcast::<MixerDesk>()
}

pub(crate) fn level(name: &'static str, nick: &'static str) -> glib::ParamSpec {
    glib::ParamSpecDouble::builder(name)
        .nick(nick)
        .blurb("Level in dB, down to -inf")
        .minimum(f64::NEG_INFINITY)
        .maximum(24.0)
        .default_value(0.0)
        .mutable_playing()
        .build()
}

pub(crate) fn switch(
    name: &'static str,
    nick: &'static str,
    blurb: &'static str,
    default: bool,
) -> glib::ParamSpec {
    glib::ParamSpecBoolean::builder(name)
        .nick(nick)
        .blurb(blurb)
        .default_value(default)
        .mutable_playing()
        .build()
}

mod imp {
    use super::*;
    use gst_audio::subclass::prelude::*;
    use std::sync::{LazyLock, Mutex};

    #[derive(Default)]
    pub struct MixerDeskPad {
        pub(crate) settings: Mutex<ChannelSettings>,
        pub(crate) inserts: Mutex<Vec<Wanted>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MixerDeskPad {
        const NAME: &'static str = "GstMixerDeskPad";
        type Type = super::MixerDeskPad;
        type ParentType = gst_audio::AudioAggregatorConvertPad;
    }

    impl ObjectImpl for MixerDeskPad {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: LazyLock<Vec<glib::ParamSpec>> = LazyLock::new(|| {
                vec![
                    level("trim", "Trim"),
                    level("fader", "Fader"),
                    switch(
                        "mute",
                        "Mute",
                        "Silences the channel in program and every send",
                        false,
                    ),
                    glib::ParamSpecDouble::builder("pan")
                        .nick("Pan")
                        .blurb("Pan for a mono source or balance for a stereo one")
                        .minimum(-1.0)
                        .maximum(1.0)
                        .default_value(0.0)
                        .mutable_playing()
                        .build(),
                    switch("program", "Program", "Feeds the channel into program", true),
                    glib::ParamSpecString::builder("inserts")
                        .nick("Inserts")
                        .blurb("CLAP plugins in order, as name=plugin separated by commas")
                        .mutable_playing()
                        .build(),
                ]
            });
            &PROPERTIES
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            if pspec.name() == "inserts" {
                let text = value.get::<Option<String>>().unwrap().unwrap_or_default();
                let inserts = parse_inserts(&text);
                *self.inserts.lock().unwrap() = inserts.clone();
                if let Some(desk) = desk(&*self.obj()) {
                    desk.apply_inserts(&self.obj().name(), &inserts);
                }
                return;
            }
            let settings = {
                let mut settings = self.settings.lock().unwrap();
                match pspec.name() {
                    "trim" => settings.trim_db = value.get::<f64>().unwrap() as f32,
                    "fader" => settings.fader_db = value.get::<f64>().unwrap() as f32,
                    "mute" => settings.muted = value.get().unwrap(),
                    "pan" => settings.pan = value.get::<f64>().unwrap() as f32,
                    "program" => settings.program = value.get().unwrap(),
                    _ => unreachable!("only the declared properties are set"),
                }
                *settings
            };
            if let Some(desk) = desk(&*self.obj()) {
                desk.apply_channel(&self.obj().name(), settings);
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            if pspec.name() == "inserts" {
                return format_inserts(&self.inserts.lock().unwrap()).to_value();
            }
            let settings = desk(&*self.obj())
                .and_then(|desk| desk.channel_settings(&self.obj().name()))
                .unwrap_or_else(|| *self.settings.lock().unwrap());
            match pspec.name() {
                "trim" => (settings.trim_db as f64).to_value(),
                "fader" => (settings.fader_db as f64).to_value(),
                "mute" => settings.muted.to_value(),
                "pan" => (settings.pan as f64).to_value(),
                "program" => settings.program.to_value(),
                _ => unreachable!("only the declared properties are read"),
            }
        }
    }

    impl GstObjectImpl for MixerDeskPad {}
    impl PadImpl for MixerDeskPad {}
    impl AggregatorPadImpl for MixerDeskPad {}
    impl AudioAggregatorPadImpl for MixerDeskPad {}
    impl AudioAggregatorConvertPadImpl for MixerDeskPad {}

    #[derive(Default)]
    pub struct MixerDeskSrcPad {
        pub(crate) settings: Mutex<BusSettings>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MixerDeskSrcPad {
        const NAME: &'static str = "GstMixerDeskSrcPad";
        type Type = super::MixerDeskSrcPad;
        type ParentType = gst::Pad;
    }

    impl ObjectImpl for MixerDeskSrcPad {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: LazyLock<Vec<glib::ParamSpec>> = LazyLock::new(|| {
                vec![
                    level("fader", "Fader"),
                    switch("mute", "Mute", "Silences this output", false),
                ]
            });
            &PROPERTIES
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            let settings = {
                let mut settings = self.settings.lock().unwrap();
                match pspec.name() {
                    "fader" => settings.fader_db = value.get::<f64>().unwrap() as f32,
                    "mute" => settings.muted = value.get().unwrap(),
                    _ => unreachable!("only the declared properties are set"),
                }
                *settings
            };
            if let Some(desk) = desk(&*self.obj()) {
                desk.apply_output(&self.obj().name(), settings);
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            let settings = desk(&*self.obj())
                .and_then(|desk| desk.output_settings(&self.obj().name()))
                .unwrap_or_else(|| *self.settings.lock().unwrap());
            match pspec.name() {
                "fader" => (settings.fader_db as f64).to_value(),
                "mute" => settings.muted.to_value(),
                _ => unreachable!("only the declared properties are read"),
            }
        }
    }

    impl GstObjectImpl for MixerDeskSrcPad {}
    impl PadImpl for MixerDeskSrcPad {}
}
