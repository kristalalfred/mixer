use crate::{
    BusSettings, Change, ChannelSettings, Desk, DeskError, InsertControl, OutputKind, ParamState,
    Result, SendState,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scene {
    pub channels: Vec<ChannelScene>,
    pub outputs: Vec<OutputScene>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelScene {
    pub name: String,
    #[serde(default)]
    pub settings: ChannelSettings,
    #[serde(default)]
    pub sends: Vec<SendState>,
    #[serde(default)]
    pub inserts: Vec<InsertScene>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InsertScene {
    pub name: String,
    #[serde(default)]
    pub params: Vec<ParamState>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutputScene {
    pub name: String,
    #[serde(flatten)]
    pub kind: OutputKind,
    #[serde(default)]
    pub settings: BusSettings,
}

impl Scene {
    pub fn channel(&self, name: &str) -> Option<&ChannelScene> {
        self.channels.iter().find(|channel| channel.name == name)
    }

    pub fn output(&self, name: &str) -> Option<&OutputScene> {
        self.outputs.iter().find(|output| output.name == name)
    }

    pub fn apply(&mut self, change: &Change) -> Result<()> {
        match change {
            Change::Trim { channel, db } => self.channel_mut(channel)?.settings.trim_db = *db,
            Change::Fader { target, db } => match self.channel_mut(target) {
                Ok(channel) => channel.settings.fader_db = *db,
                Err(_) => self.output_mut(target)?.settings.fader_db = *db,
            },
            Change::Mute { target, muted } => match self.channel_mut(target) {
                Ok(channel) => channel.settings.muted = *muted,
                Err(_) => self.output_mut(target)?.settings.muted = *muted,
            },
            Change::Pan { channel, pan } => {
                self.channel_mut(channel)?.settings.pan = pan.clamp(-1.0, 1.0)
            }
            Change::Program { channel, assigned } => {
                self.channel_mut(channel)?.settings.program = *assigned
            }
            Change::Send {
                channel,
                aux,
                db,
                tap,
            } => {
                let output = self
                    .output(aux)
                    .ok_or_else(|| DeskError::NoOutput(aux.clone()))?;
                if output.kind != OutputKind::Aux {
                    return Err(DeskError::NotAnAux(aux.clone()));
                }
                let send = SendState {
                    aux: aux.clone(),
                    db: *db,
                    tap: *tap,
                };
                let sends = &mut self.channel_mut(channel)?.sends;
                match sends.iter_mut().find(|held| held.aux == *aux) {
                    Some(existing) => *existing = send,
                    None => sends.push(send),
                }
            }
            Change::Param {
                insert,
                param,
                value,
            } => {
                let params = &mut self
                    .channels
                    .iter_mut()
                    .flat_map(|channel| &mut channel.inserts)
                    .find(|held| held.name == *insert)
                    .ok_or_else(|| DeskError::NoInsert(insert.clone()))?
                    .params;
                let state = ParamState {
                    param: param.clone(),
                    value: value.clone(),
                };
                match params.iter_mut().find(|held| held.param == *param) {
                    Some(existing) => *existing = state,
                    None => params.push(state),
                }
            }
        }
        Ok(())
    }

    fn channel_mut(&mut self, name: &str) -> Result<&mut ChannelScene> {
        self.channels
            .iter_mut()
            .find(|channel| channel.name == name)
            .ok_or_else(|| DeskError::NoChannel(name.to_string()))
    }

    fn output_mut(&mut self, name: &str) -> Result<&mut OutputScene> {
        self.outputs
            .iter_mut()
            .find(|output| output.name == name)
            .ok_or_else(|| DeskError::NoOutput(name.to_string()))
    }
}

impl<C: ?Sized + InsertControl> Desk<C> {
    pub fn scene(&self) -> Scene {
        Scene {
            channels: self
                .channels
                .iter()
                .map(|entry| ChannelScene {
                    name: entry.name.clone(),
                    settings: entry.settings,
                    sends: entry.sends.clone(),
                    inserts: self
                        .inserts(&entry.name)
                        .expect("the channel is on the desk")
                        .into_iter()
                        .map(|insert| InsertScene {
                            name: insert.name,
                            params: insert.params,
                        })
                        .collect(),
                })
                .collect(),
            outputs: self
                .outputs
                .iter()
                .map(|entry| OutputScene {
                    name: entry.name.clone(),
                    kind: entry.output.kind(),
                    settings: entry.settings,
                })
                .collect(),
        }
    }

    // Claude: a channel in the scene is recalled whole, so a send it does not list is
    // turned off. Whatever the scene names that the desk lacks is skipped and reported,
    // since channels and outputs belong to the host.
    pub fn recall(&mut self, scene: &Scene) -> Vec<DeskError> {
        let mut problems = Vec::new();
        for output in &scene.outputs {
            let BusSettings { fader_db, muted } = output.settings;
            note(&mut problems, self.fader(&output.name, fader_db));
            note(&mut problems, self.mute(&output.name, muted));
        }
        for channel in &scene.channels {
            let name = channel.name.as_str();
            let Ok(entry) = self.channel(name) else {
                problems.push(DeskError::NoChannel(name.to_string()));
                continue;
            };
            let unlisted: Vec<SendState> = entry
                .sends
                .iter()
                .filter(|held| !channel.sends.iter().any(|send| send.aux == held.aux))
                .cloned()
                .collect();
            let ChannelSettings {
                trim_db,
                fader_db,
                muted,
                pan,
                program,
            } = channel.settings;
            note(&mut problems, self.trim(name, trim_db));
            note(&mut problems, self.fader(name, fader_db));
            note(&mut problems, self.mute(name, muted));
            note(&mut problems, self.pan(name, pan));
            note(&mut problems, self.program(name, program));
            for send in &channel.sends {
                note(&mut problems, self.send(name, &send.aux, send.db, send.tap));
            }
            for send in unlisted {
                note(
                    &mut problems,
                    self.send(name, &send.aux, f32::NEG_INFINITY, send.tap),
                );
            }
            for insert in &channel.inserts {
                if !self.has_insert(&insert.name) {
                    problems.push(DeskError::NoInsert(insert.name.clone()));
                    continue;
                }
                for param in &insert.params {
                    note(
                        &mut problems,
                        self.set_param(&insert.name, &param.param, &param.value),
                    );
                }
            }
        }
        let mut told = Vec::new();
        problems.retain(|problem| {
            let text = problem.to_string();
            let new = !told.contains(&text);
            told.push(text);
            new
        });
        problems
    }
}

fn note(problems: &mut Vec<DeskError>, result: Result<()>) {
    if let Err(problem) = result {
        problems.push(problem);
    }
}
