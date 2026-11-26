use mixer_desk::{BoxError, ChannelSpec, Desk, DeskError, Engine, Insert, InsertControl, Layout};
use mixer_engine::{EngineConfig, MAX_INSERTS};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

struct Gain(Arc<AtomicU32>);

impl Insert for Gain {
    fn process(&mut self, audio: &mut [f32]) {
        let gain = f32::from_bits(self.0.load(Ordering::Relaxed));
        audio.iter_mut().for_each(|sample| *sample *= gain);
    }
}

struct GainControl {
    gain: Arc<AtomicU32>,
    _alive: Arc<()>,
}

impl InsertControl for GainControl {
    fn label(&self) -> &str {
        "gain"
    }

    fn set(&mut self, param: &str, value: &str) -> Result<(), BoxError> {
        if param != "gain" {
            return Err(format!("gain has no parameter {param}").into());
        }
        let gain: f32 = value.parse()?;
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
        Ok(())
    }
}

fn gain(alive: &Arc<()>) -> (GainControl, Gain) {
    let shared = Arc::new(AtomicU32::new(1.0f32.to_bits()));
    let control = GainControl {
        gain: shared.clone(),
        _alive: alive.clone(),
    };
    (control, Gain(shared))
}

fn desk_with_mic() -> (Desk, Engine) {
    let (engine, control, _program) = mixer_engine::new(EngineConfig::default()).unwrap();
    let mut desk = Desk::new(control);
    desk.add_channel("mic", ChannelSpec::new(Layout::Mono, 48_000))
        .unwrap();
    (desk, engine)
}

#[test]
fn an_insert_built_in_rust_takes_parameters_through_the_desk() {
    let (mut desk, _engine) = desk_with_mic();
    let alive = Arc::new(());
    desk.add_insert("mic", "fx", |_| Ok::<_, BoxError>(gain(&alive)))
        .unwrap();

    desk.set_param("fx", "gain", "0.5").unwrap();
    let inserts = desk.inserts("mic").unwrap();
    assert_eq!(inserts.len(), 1);
    assert_eq!(
        (inserts[0].name.as_str(), inserts[0].label.as_str()),
        ("fx", "gain")
    );
    assert!(matches!(
        desk.set_param("fx", "drive", "1"),
        Err(DeskError::Insert(error)) if error.to_string() == "gain has no parameter drive"
    ));
}

#[test]
fn a_refused_insert_reports_why_and_leaves_its_name_free() {
    let (mut desk, _engine) = desk_with_mic();
    let refused = desk.add_insert("mic", "fx", |_| {
        Err::<(GainControl, Gain), _>(BoxError::from("no such effect"))
    });
    assert!(
        matches!(refused, Err(DeskError::Insert(error)) if error.to_string() == "no such effect")
    );
    assert!(!desk.has_insert("fx"));
}

#[test]
fn a_full_channel_refuses_before_building_the_insert() {
    let (mut desk, _engine) = desk_with_mic();
    let alive = Arc::new(());
    for slot in 0..MAX_INSERTS {
        desk.add_insert("mic", &format!("fx{slot}"), |_| {
            Ok::<_, BoxError>(gain(&alive))
        })
        .unwrap();
    }
    let mut built = false;
    let refused = desk.add_insert("mic", "one-more", |_| {
        built = true;
        Ok::<_, BoxError>(gain(&alive))
    });
    assert!(matches!(refused, Err(DeskError::NoInsertRoom(channel)) if channel == "mic"));
    assert!(!built);
}

#[test]
fn a_removed_insert_keeps_its_control_until_the_engine_hands_it_back() {
    let (mut desk, mut engine) = desk_with_mic();
    let alive = Arc::new(());
    desk.add_insert("mic", "fx", |_| Ok::<_, BoxError>(gain(&alive)))
        .unwrap();
    engine.process(Duration::ZERO);

    desk.remove("fx").unwrap();
    desk.maintain();
    assert_eq!(desk.held_inserts(), 1);
    assert_eq!(Arc::strong_count(&alive), 2);

    for block in 1..100 {
        engine.process(Duration::from_millis(block));
    }
    desk.maintain();
    assert_eq!(desk.held_inserts(), 0);
    assert_eq!(Arc::strong_count(&alive), 1);
}

#[test]
fn a_send_desk_can_move_between_threads() {
    fn movable<T: Send>() {}
    movable::<mixer_desk::SendDesk>();
}
