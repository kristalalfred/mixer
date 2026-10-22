mod strip;
mod taper;

use eframe::egui::{self, Color32, RichText, Ui};
use mixer_live::{ChannelView, LiveSession, OutputView, View};
use mixer_script::{ChannelDecl, Command, Layout, PlayDecl, Signal};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use strip::Hold;

const PROGRAM: &str = "program";
const STRIP_WIDTH: f32 = 92.0;
const REFRESH: Duration = Duration::from_millis(33);
const LIST_REFRESH: Duration = Duration::from_secs(1);
const NOTICE: Duration = Duration::from_secs(6);
const MUTED: Color32 = Color32::from_rgb(0xd0, 0x3b, 0x3b);

pub fn run(mut session: LiveSession) -> Result<(), String> {
    let program_is_idle = session
        .view()
        .map_err(|error| error.to_string())?
        .outputs
        .iter()
        .any(|output| output.name == PROGRAM && output.device.is_none());
    if program_is_idle {
        session
            .execute(&Command::Play(play(None)))
            .map_err(|error| error.to_string())?;
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Mixer")
            .with_inner_size([1040.0, 560.0])
            .with_min_inner_size([420.0, 380.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Mixer",
        options,
        Box::new(|creation| {
            creation.egui_ctx.set_theme(egui::Theme::Dark);
            Ok(Box::new(Mixer::new(session)))
        }),
    )
    .map_err(|error| error.to_string())
}

struct Mixer {
    session: LiveSession,
    holds: HashMap<String, Hold>,
    pending: Option<Pending>,
    notice: Option<(String, Instant)>,
    apps: Listing<Vec<String>>,
    inputs: Listing<Vec<(String, usize)>>,
    outputs: Listing<Vec<String>>,
}

struct Pending {
    decl: ChannelDecl,
    shown: bool,
}

struct Listing<T> {
    value: Option<Result<T, String>>,
    at: Option<Instant>,
}

impl<T> Listing<T> {
    fn new() -> Self {
        Self {
            value: None,
            at: None,
        }
    }

    fn get(&mut self, load: impl FnOnce() -> Result<T, String>) -> &Result<T, String> {
        let stale = self.at.is_none_or(|at| at.elapsed() > LIST_REFRESH);
        if stale || self.value.is_none() {
            self.value = Some(load());
            self.at = Some(Instant::now());
        }
        self.value.as_ref().expect("loaded above")
    }
}

impl Mixer {
    fn new(session: LiveSession) -> Self {
        Self {
            session,
            holds: HashMap::new(),
            pending: None,
            notice: None,
            apps: Listing::new(),
            inputs: Listing::new(),
            outputs: Listing::new(),
        }
    }

    fn run(&mut self, command: Command) {
        if let Err(error) = self.session.execute(&command) {
            self.notice = Some((error.to_string(), Instant::now()));
        }
    }

    fn add(&mut self, base: &str, layout: Layout, signal: Signal, view: &View) {
        let taken = |name: &str| {
            view.channels.iter().any(|channel| channel.name == name)
                || view.outputs.iter().any(|output| output.name == name)
        };
        let name = (1..)
            .map(|index| match index {
                1 => base.to_string(),
                index => format!("{base} {index}"),
            })
            .find(|name| !taken(name))
            .expect("some suffix is free");
        self.pending = Some(Pending {
            decl: ChannelDecl {
                name,
                layout,
                signal,
                rate: None,
                drift_ppm: 0.0,
                latency: None,
                packet: None,
            },
            shown: false,
        });
    }

    fn channel_strip(&mut self, ui: &mut Ui, channel: &ChannelView, height: f32) {
        let hold = self.holds.entry(channel.name.clone()).or_default();
        hold.update(channel.peak_dbfs, Instant::now());
        let hold = *hold;
        let name = channel.name.clone();
        strip_frame(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(&name).strong()).truncate());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").clicked() {
                        self.run(Command::Remove(name.clone()));
                    }
                });
            });
            let input = channel.input;
            ui.add(egui::Label::new(RichText::new(&channel.source).small().weak()).truncate())
                .on_hover_text(format!(
                    "{:.0} ms buffered  {:+.1} ppm  {} underruns",
                    input.buffered_ms, input.correction_ppm, input.underruns
                ));
            let mut pan = channel.settings.pan;
            let response = ui.add(egui::Slider::new(&mut pan, -1.0..=1.0).show_value(false));
            if response.double_clicked() {
                self.run(Command::Pan {
                    channel: name.clone(),
                    pan: 0.0,
                });
            } else if response.changed() {
                self.run(Command::Pan {
                    channel: name.clone(),
                    pan,
                });
            }
            self.fader_and_footer(
                ui,
                &name,
                channel.settings.fader_db,
                channel.settings.muted,
                channel.peak_dbfs,
                &hold,
                height,
            );
        });
    }

    fn program_strip(&mut self, ui: &mut Ui, view: &View, program: &OutputView, height: f32) {
        let hold = self.holds.entry(PROGRAM.to_string()).or_default();
        hold.update(program.peak_dbfs, Instant::now());
        let hold = *hold;
        strip_frame(ui, |ui| {
            ui.label(RichText::new("Program").strong());
            let current = program.device.clone().unwrap_or_default();
            let outputs = self
                .outputs
                .get(|| outputs(&mut self.session))
                .clone()
                .unwrap_or_default();
            let mut chosen = None;
            egui::ComboBox::from_id_salt("program-output")
                .width(STRIP_WIDTH - 16.0)
                .selected_text(RichText::new(&current).small())
                .show_ui(ui, |ui| {
                    for device in &outputs {
                        if ui.selectable_label(*device == current, device).clicked() {
                            chosen = Some(device.clone());
                        }
                    }
                })
                .response
                .on_hover_text(format!("clock {} at {} Hz", view.clock, view.rate));
            if let Some(device) = chosen.filter(|device| *device != current) {
                if program.device.is_some() {
                    self.run(Command::Stop(PROGRAM.to_string()));
                }
                self.run(Command::Play(play(Some(device))));
            }
            let lufs = view.loudness.short_term_lufs;
            ui.horizontal(|ui| {
                let shown = if lufs.is_finite() {
                    format!("{lufs:.1}").replace('-', "−")
                } else {
                    "−∞".to_string()
                };
                ui.label(RichText::new(shown).size(20.0).strong());
                ui.label(RichText::new("LUFS").small().weak());
            })
            .response
            .on_hover_text(format!(
                "integrated {:.1} LUFS  true peak {:.1} dBTP",
                view.loudness.integrated_lufs, view.loudness.max_true_peak_dbtp
            ));
            self.fader_and_footer(
                ui,
                PROGRAM,
                program.settings.fader_db,
                program.settings.muted,
                program.peak_dbfs,
                &hold,
                height,
            );
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn fader_and_footer(
        &mut self,
        ui: &mut Ui,
        target: &str,
        fader_db: f32,
        muted: bool,
        peaks: [f32; 2],
        hold: &Hold,
        height: f32,
    ) {
        let fader_height = (height - ui.min_rect().height() - 64.0).max(120.0);
        if let Some(db) = strip::fader(ui, fader_db, peaks, hold, fader_height) {
            self.run(Command::Fader {
                target: target.to_string(),
                db,
            });
        }
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(strip::level_label(fader_db)).monospace());
            let mute = egui::Button::new(RichText::new("M").strong())
                .min_size(egui::vec2(STRIP_WIDTH - 24.0, 24.0))
                .fill(if muted {
                    MUTED
                } else {
                    ui.visuals().widgets.inactive.weak_bg_fill
                });
            if ui.add(mute).clicked() {
                self.run(Command::Mute {
                    target: target.to_string(),
                    muted: !muted,
                });
            }
        });
    }

    fn add_strip(&mut self, ui: &mut Ui, view: &View) {
        strip_frame(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.menu_button(RichText::new("+").size(22.0), |ui| {
                    ui.menu_button("Apps", |ui| {
                        let apps = self
                            .apps
                            .get(|| mixer_live::playing_apps().map_err(|error| error.to_string()))
                            .clone();
                        match apps {
                            Ok(apps) if apps.is_empty() => {
                                ui.label(RichText::new("—").weak());
                            }
                            Ok(apps) => {
                                for app in apps {
                                    if ui.button(&app).clicked() {
                                        self.add(
                                            &app,
                                            Layout::Stereo,
                                            Signal::App(app.clone()),
                                            view,
                                        );
                                        ui.close();
                                    }
                                }
                            }
                            Err(error) => {
                                ui.label(RichText::new(error).weak());
                            }
                        }
                    });
                    ui.menu_button("Inputs", |ui| {
                        let inputs = self.inputs.get(|| inputs(&mut self.session)).clone();
                        match inputs {
                            Ok(inputs) => {
                                for (device, channels) in inputs {
                                    if ui.button(&device).clicked() {
                                        let layout = if channels > 1 {
                                            Layout::Stereo
                                        } else {
                                            Layout::Mono
                                        };
                                        self.add(
                                            &device,
                                            layout,
                                            Signal::Device(device.clone()),
                                            view,
                                        );
                                        ui.close();
                                    }
                                }
                            }
                            Err(error) => {
                                ui.label(RichText::new(error).weak());
                            }
                        }
                    });
                    if ui.button("Tone").clicked() {
                        let tone = Signal::Tone {
                            hz: 440.0,
                            dbfs: -18.0,
                        };
                        self.add("Tone", Layout::Stereo, tone, view);
                        ui.close();
                    }
                });
            });
        });
    }
}

impl eframe::App for Mixer {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        if let Some(pending) = &mut self.pending {
            if pending.shown {
                let decl = self.pending.take().expect("checked above").decl;
                self.run(Command::Channel(decl));
            } else {
                pending.shown = true;
                ui.ctx().request_repaint();
            }
        }
        if let Some(notice) = joined(self.session.maintain()) {
            self.notice = Some((notice, Instant::now()));
        }
        let view = match self.session.view() {
            Ok(view) => view,
            Err(error) => {
                egui::CentralPanel::default_margins().show(ui, |ui| {
                    ui.label(error.to_string());
                });
                return;
            }
        };
        if self
            .notice
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() > NOTICE)
        {
            self.notice = None;
        }
        if let Some((text, _)) = self.notice.clone() {
            egui::Panel::bottom("notice").show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(text).color(ui.visuals().warn_fg_color));
                    if ui.small_button("×").clicked() {
                        self.notice = None;
                    }
                });
            });
        }
        egui::Panel::right("program")
            .resizable(false)
            .exact_size(STRIP_WIDTH + 24.0)
            .show(ui, |ui| {
                let height = ui.available_height();
                if let Some(program) = view.outputs.iter().find(|output| output.name == PROGRAM) {
                    self.program_strip(ui, &view, program, height);
                }
            });
        egui::CentralPanel::default_margins().show(ui, |ui| {
            let height = ui.available_height();
            egui::ScrollArea::horizontal().show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    for channel in &view.channels {
                        ui.push_id(&channel.name, |ui| self.channel_strip(ui, channel, height));
                    }
                    if self.pending.is_some() {
                        strip_frame(ui, |ui| {
                            ui.add_space(height / 2.0 - 24.0);
                            ui.vertical_centered(|ui| ui.spinner());
                        });
                    }
                    self.add_strip(ui, &view);
                });
            });
        });
        self.holds.retain(|name, _| {
            name == PROGRAM || view.channels.iter().any(|channel| channel.name == *name)
        });
        ui.ctx().request_repaint_after(REFRESH);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.session.finish();
    }
}

fn joined(notices: Vec<String>) -> Option<String> {
    (!notices.is_empty()).then(|| notices.join("\n"))
}

fn strip_frame(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(STRIP_WIDTH);
        ui.vertical(contents);
    });
}

fn play(device: Option<String>) -> PlayDecl {
    PlayDecl {
        output: PROGRAM.to_string(),
        device,
        rate: None,
        drift_ppm: 0.0,
        period: None,
        latency: None,
    }
}

fn inputs(session: &mut LiveSession) -> Result<Vec<(String, usize)>, String> {
    session.inputs().map_err(|error| error.to_string())
}

fn outputs(session: &mut LiveSession) -> Result<Vec<String>, String> {
    session.outputs().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn keeps_every_notice_that_arrives_together() {
        assert_eq!(joined(Vec::new()), None);
        assert_eq!(
            joined(vec![
                "voice on mic is silent".into(),
                "echo on bed is silent".into()
            ])
            .as_deref(),
            Some("voice on mic is silent\necho on bed is silent")
        );
    }

    const DEVICE: &str = "Mixer Test";
    const OTHER_OUTPUT: &str = "DELL U2723QE";

    fn execute(session: &mut LiveSession, line: &str) {
        let command = mixer_script::parse_line(line).unwrap().unwrap();
        session.execute(&command).unwrap();
    }

    fn channels(harness: &mut Harness<'_, Mixer>) -> Vec<(String, String)> {
        let view = harness.state_mut().session.view().unwrap();
        view.channels
            .into_iter()
            .map(|channel| (channel.name, channel.source))
            .collect()
    }

    fn leftmost<'a>(harness: &'a Harness<'_, Mixer>, label: &'a str) -> egui_kittest::Node<'a> {
        harness
            .query_all_by_label(label)
            .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
            .unwrap_or_else(|| panic!("no {label} on screen"))
    }

    // Claude: needs this Mac's devices, a virtual output named "Mixer Test" and another
    // process called "mixer" playing audio. Program stays muted at -inf throughout.
    #[test]
    #[ignore = "drives real audio devices"]
    fn the_window_adds_mutes_moves_and_removes_strips() {
        let mut session = LiveSession::new();
        execute(&mut session, "fader program -inf");
        execute(&mut session, "mute program on");
        execute(&mut session, &format!("play program \"{OTHER_OUTPUT}\""));
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1040.0, 560.0))
            .build_eframe(|_| Mixer::new(session));
        harness.run_steps(3);

        harness.get_by_label("+").click();
        harness.run_steps(3);
        harness.get_by_label("Tone").click();
        harness.run_steps(4);
        assert_eq!(channels(&mut harness), [("Tone".into(), "440 Hz".into())]);

        leftmost(&harness, "M").click();
        harness.run_steps(2);
        let view = harness.state_mut().session.view().unwrap();
        assert!(view.channels[0].settings.muted);
        assert!(view.outputs.iter().all(|output| output.settings.muted));

        harness.get_by_label("+").click();
        harness.run_steps(3);
        harness.get_by_label("Inputs").hover();
        harness.run_steps(3);
        harness.get_by_label(DEVICE).click();
        harness.run_steps(4);
        harness.get_by_label("+").click();
        harness.run_steps(3);
        harness.get_by_label("Apps").hover();
        harness.run_steps(3);
        harness.get_by_label("mixer").click();
        harness.run_steps(4);
        assert_eq!(
            channels(&mut harness),
            [
                ("Tone".into(), "440 Hz".into()),
                (DEVICE.into(), DEVICE.into()),
                ("mixer".into(), "mixer".into()),
            ]
        );

        let session = &mut harness.state_mut().session;
        let inputs = session.inputs().unwrap();
        let outputs = session.outputs().unwrap();
        assert!(inputs.iter().all(|(name, _)| name != "Mixer mixer"));
        assert!(outputs.iter().all(|name| name != "Mixer mixer"));

        harness.get_by_role(egui::accesskit::Role::ComboBox).click();
        harness.run_steps(3);
        harness.get_by_label("MacBook Pro Speakers").click();
        harness.run_steps(3);
        let view = harness.state_mut().session.view().unwrap();
        let program = view
            .outputs
            .iter()
            .find(|output| output.name == PROGRAM)
            .unwrap();
        assert_eq!(program.device.as_deref(), Some("MacBook Pro Speakers"));

        for _ in 0..3 {
            leftmost(&harness, "×").click();
            harness.run_steps(3);
        }
        assert!(channels(&mut harness).is_empty());
        assert!(
            harness.state().notice.is_none(),
            "{:?}",
            harness.state().notice
        );
    }
}
