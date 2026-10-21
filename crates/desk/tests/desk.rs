use mixer_desk::{BusSettings, ChannelSettings, Desk};
use mixer_engine::{ChannelSpec, EngineConfig, Layout};

fn desk() -> Desk {
    let (_engine, control, _program) = mixer_engine::new(EngineConfig::default()).unwrap();
    Desk::new(control)
}

#[test]
fn keeps_strips_in_the_order_they_were_added() {
    let mut desk = desk();
    for name in ["zebra", "apple", "mango"] {
        desk.add_channel(name, ChannelSpec::new(Layout::Mono, 48_000))
            .unwrap();
    }
    desk.add_aux("monitor").unwrap();
    assert_eq!(desk.channel_names(), ["zebra", "apple", "mango"]);
    assert_eq!(desk.output_names(), ["program", "monitor"]);
}

#[test]
fn remembers_what_it_was_told() {
    let mut desk = desk();
    desk.add_channel("host", ChannelSpec::new(Layout::Mono, 48_000))
        .unwrap();
    desk.fader("host", -6.0).unwrap();
    desk.pan("host", 2.0).unwrap();
    desk.mute("host", true).unwrap();
    desk.program("host", false).unwrap();
    desk.fader("program", -3.0).unwrap();
    assert_eq!(
        desk.channel_settings("host").unwrap(),
        ChannelSettings {
            trim_db: 0.0,
            fader_db: -6.0,
            muted: true,
            pan: 1.0,
            program: false,
        }
    );
    assert_eq!(
        desk.output_settings("program").unwrap(),
        BusSettings {
            fader_db: -3.0,
            muted: false
        }
    );
}

#[test]
fn removing_a_channel_takes_its_mix_minus_along() {
    let mut desk = desk();
    desk.add_channel("guest", ChannelSpec::new(Layout::Mono, 48_000))
        .unwrap();
    desk.add_mix_minus("guest", "minus-guest").unwrap();
    assert_eq!(desk.remove("guest").unwrap(), ["minus-guest"]);
    assert_eq!(desk.output_names(), ["program"]);
    assert!(desk.channel_settings("guest").is_err());
}
