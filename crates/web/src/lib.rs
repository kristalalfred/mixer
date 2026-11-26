mod exports;

use mixer_desk::{
    Change, ChannelSpec, Desk, DeskError, Engine, EngineConfig, Layout, Reader, Scene, Snapshot,
    Writer,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const QUANTUM: usize = 128;

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Request {
    AddChannel {
        name: String,
        layout: Layout,
    },
    AddAux {
        name: String,
    },
    AddMixMinus {
        channel: String,
        name: String,
    },
    Remove {
        name: String,
    },
    Snapshot,
    Scene,
    Recall {
        scene: Scene,
    },
    #[serde(untagged)]
    Change(Change),
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reply {
    Input(usize),
    Output(usize),
    Removed(Vec<String>),
    Snapshot(Snapshot),
    Scene(Scene),
    Skipped(Vec<String>),
    Done,
}

#[derive(Debug)]
pub enum WorkletError {
    Desk(DeskError),
    Request(serde_json::Error),
    NoFreeInput,
    NoFreeOutput,
}

impl std::fmt::Display for WorkletError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkletError::Desk(error) => error.fmt(f),
            WorkletError::Request(error) => write!(f, "cannot read the request: {error}"),
            WorkletError::NoFreeInput => f.write_str("every input of the mixer node is in use"),
            WorkletError::NoFreeOutput => f.write_str("every output of the mixer node is in use"),
        }
    }
}

impl std::error::Error for WorkletError {}

impl From<DeskError> for WorkletError {
    fn from(error: DeskError) -> Self {
        WorkletError::Desk(error)
    }
}

struct Input {
    audio: Vec<f32>,
    channel: Option<(String, Layout, Writer)>,
}

struct Output {
    audio: Vec<f32>,
    bus: Option<(String, Reader)>,
}

// Claude: runs inside an AudioWorklet, where the engine and the desk share one
// thread and one clock. Audio moves through planar buffers of one render quantum,
// left then right, one per node input and output; output 0 is program. Fields drop
// in order, so the engine hands its inserts back before the desk goes.
pub struct Worklet {
    engine: Engine,
    desk: Desk,
    rate: u32,
    frame: u64,
    inputs: Vec<Input>,
    outputs: Vec<Output>,
    interleaved: Vec<f32>,
}

impl Worklet {
    pub fn new(rate: u32, inputs: usize, outputs: usize) -> Result<Self, WorkletError> {
        let (desk, engine, program) = Desk::create(EngineConfig {
            sample_rate: rate,
            block_size: QUANTUM,
            max_channels: inputs.max(1),
            max_buses: outputs.saturating_sub(1).max(1),
        })?;
        let mut outputs: Vec<Output> = (0..outputs.max(1))
            .map(|_| Output {
                audio: vec![0.0; 2 * QUANTUM],
                bus: None,
            })
            .collect();
        outputs[0].bus = Some((mixer_desk::PROGRAM.to_string(), program));
        Ok(Self {
            engine,
            desk,
            rate,
            frame: 0,
            inputs: (0..inputs)
                .map(|_| Input {
                    audio: vec![0.0; 2 * QUANTUM],
                    channel: None,
                })
                .collect(),
            outputs,
            interleaved: vec![0.0; 2 * QUANTUM],
        })
    }

    pub fn input(&mut self, index: usize) -> Option<&mut [f32]> {
        Some(&mut self.inputs.get_mut(index)?.audio)
    }

    pub fn output(&self, index: usize) -> Option<&[f32]> {
        Some(&self.outputs.get(index)?.audio)
    }

    pub fn request(&mut self, json: &[u8]) -> Result<Reply, WorkletError> {
        let request = serde_json::from_slice(json).map_err(WorkletError::Request)?;
        self.handle(request)
    }

    pub fn handle(&mut self, request: Request) -> Result<Reply, WorkletError> {
        Ok(match request {
            Request::AddChannel { name, layout } => {
                let index = self
                    .inputs
                    .iter()
                    .position(|input| input.channel.is_none())
                    .ok_or(WorkletError::NoFreeInput)?;
                let writer = self.desk.add_channel(&name, ChannelSpec::direct(layout))?;
                self.inputs[index].channel = Some((name, layout, writer));
                Reply::Input(index)
            }
            Request::AddAux { name } => {
                let index = self.free_output()?;
                let reader = self.desk.add_aux(&name)?;
                self.outputs[index].bus = Some((name, reader));
                Reply::Output(index)
            }
            Request::AddMixMinus { channel, name } => {
                let index = self.free_output()?;
                let reader = self.desk.add_mix_minus(&channel, &name)?;
                self.outputs[index].bus = Some((name, reader));
                Reply::Output(index)
            }
            Request::Remove { name } => {
                let removed = self.desk.remove(&name)?;
                for input in &mut self.inputs {
                    if input
                        .channel
                        .as_ref()
                        .is_some_and(|(held, ..)| *held == name)
                    {
                        input.channel = None;
                    }
                }
                for output in &mut self.outputs {
                    if output
                        .bus
                        .as_ref()
                        .is_some_and(|(held, _)| removed.contains(held))
                    {
                        output.bus = None;
                    }
                }
                Reply::Removed(removed)
            }
            Request::Snapshot => Reply::Snapshot(self.desk.snapshot()),
            Request::Scene => Reply::Scene(self.desk.scene()),
            Request::Recall { scene } => Reply::Skipped(
                self.desk
                    .recall(&scene)
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            ),
            Request::Change(change) => {
                self.desk.apply(&change)?;
                Reply::Done
            }
        })
    }

    pub fn process(&mut self) {
        let time = Duration::from_secs_f64(self.frame as f64 / self.rate as f64);
        for input in &mut self.inputs {
            let Some((_, layout, writer)) = &mut input.channel else {
                continue;
            };
            let (left, right) = input.audio.split_at(QUANTUM);
            let samples = match layout {
                Layout::Mono => {
                    for ((out, left), right) in self.interleaved.iter_mut().zip(left).zip(right) {
                        *out = 0.5 * (left + right);
                    }
                    QUANTUM
                }
                Layout::Stereo => {
                    for ((out, left), right) in self
                        .interleaved
                        .as_chunks_mut::<2>()
                        .0
                        .iter_mut()
                        .zip(left)
                        .zip(right)
                    {
                        *out = [*left, *right];
                    }
                    2 * QUANTUM
                }
            };
            writer.push(&self.interleaved[..samples], time);
        }

        self.engine.process(time);

        for output in &mut self.outputs {
            let frames = match &mut output.bus {
                Some((_, reader)) => reader.read(&mut self.interleaved),
                None => 0,
            };
            let (left, right) = output.audio.split_at_mut(QUANTUM);
            for (frame, (left, right)) in left.iter_mut().zip(right).enumerate() {
                (*left, *right) = if frame < frames {
                    (self.interleaved[2 * frame], self.interleaved[2 * frame + 1])
                } else {
                    (0.0, 0.0)
                };
            }
        }
        self.frame += QUANTUM as u64;
    }

    pub fn maintain(&mut self) -> Vec<String> {
        self.desk.maintain()
    }

    pub fn answer(&mut self, json: &[u8]) -> String {
        let answer = match self.request(json) {
            Ok(reply) => serde_json::json!({ "ok": reply }),
            Err(error) => serde_json::json!({ "error": error.to_string() }),
        };
        answer.to_string()
    }

    fn free_output(&self) -> Result<usize, WorkletError> {
        self.outputs
            .iter()
            .position(|output| output.bus.is_none())
            .ok_or(WorkletError::NoFreeOutput)
    }
}
