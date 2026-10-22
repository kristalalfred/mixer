use crate::{EngineConfig, Insert, InsertId, Layout, MAX_INSERTS};
use mixer_dsp::Ramp;

enum Stage {
    WarmingUp { remaining: u32 },
    FadingIn(Ramp),
    Wet,
    FadingOut(Ramp),
    Finished,
}

struct Link {
    id: InsertId,
    insert: Box<dyn Insert>,
    stage: Stage,
}

pub(crate) struct InsertChain {
    links: Vec<Link>,
    dry: Vec<f32>,
    channels: usize,
    ramp_samples: u32,
}

impl InsertChain {
    pub fn new(layout: Layout, config: &EngineConfig) -> Self {
        Self {
            links: Vec::with_capacity(MAX_INSERTS),
            dry: vec![0.0; config.block_size * layout.channels()],
            channels: layout.channels(),
            ramp_samples: config.ramp_samples(),
        }
    }

    pub fn add(&mut self, id: InsertId, insert: Box<dyn Insert>, latency: u32) {
        debug_assert!(self.links.len() < MAX_INSERTS, "Control reserves room");
        self.links.push(Link {
            id,
            insert,
            stage: Stage::WarmingUp { remaining: latency },
        });
    }

    pub fn remove(&mut self, id: InsertId) {
        let Some(link) = self.links.iter_mut().find(|link| link.id == id) else {
            return;
        };
        link.stage = match std::mem::replace(&mut link.stage, Stage::Finished) {
            Stage::WarmingUp { .. } | Stage::Finished => Stage::Finished,
            Stage::FadingIn(mut mix) | Stage::FadingOut(mut mix) => {
                mix.set(0.0);
                Stage::FadingOut(mix)
            }
            Stage::Wet => Stage::FadingOut(ramp(1.0, 0.0, self.ramp_samples)),
        };
    }

    pub fn process(&mut self, audio: &mut [f32]) {
        let frames = (audio.len() / self.channels) as u32;
        for link in &mut self.links {
            if let Stage::WarmingUp { remaining: 0 } = link.stage {
                link.stage = Stage::FadingIn(ramp(0.0, 1.0, self.ramp_samples));
            }
            let next = match &mut link.stage {
                Stage::Finished => None,
                Stage::Wet => {
                    link.insert.process(audio);
                    None
                }
                Stage::WarmingUp { remaining } => {
                    self.dry.copy_from_slice(audio);
                    link.insert.process(audio);
                    audio.copy_from_slice(&self.dry);
                    *remaining = remaining.saturating_sub(frames);
                    None
                }
                Stage::FadingIn(mix) => {
                    self.dry.copy_from_slice(audio);
                    link.insert.process(audio);
                    crossfade(audio, &self.dry, mix, self.channels);
                    mix.is_settled().then_some(Stage::Wet)
                }
                Stage::FadingOut(mix) => {
                    self.dry.copy_from_slice(audio);
                    link.insert.process(audio);
                    crossfade(audio, &self.dry, mix, self.channels);
                    mix.is_silent().then_some(Stage::Finished)
                }
            };
            if let Some(next) = next {
                link.stage = next;
            }
        }
    }

    pub fn take_finished(&mut self) -> Option<(InsertId, Box<dyn Insert>)> {
        let index = self
            .links
            .iter()
            .position(|link| matches!(link.stage, Stage::Finished))?;
        let link = self.links.remove(index);
        Some((link.id, link.insert))
    }

    pub fn take_all(&mut self) -> impl Iterator<Item = (InsertId, Box<dyn Insert>)> {
        self.links.drain(..).map(|link| (link.id, link.insert))
    }
}

fn ramp(from: f32, to: f32, length: u32) -> Ramp {
    let mut ramp = Ramp::new(from, length);
    ramp.set(to);
    ramp
}

fn crossfade(wet: &mut [f32], dry: &[f32], mix: &mut Ramp, channels: usize) {
    for (wet, dry) in wet
        .chunks_exact_mut(channels)
        .zip(dry.chunks_exact(channels))
    {
        let mix = mix.advance();
        for (wet, dry) in wet.iter_mut().zip(dry) {
            *wet = *wet * mix + dry * (1.0 - mix);
        }
    }
}
