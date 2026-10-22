use super::fixture::{
    self, BAND_TWO_GAIN, Behaviour, GAIN, LATENCY, NAME, Ports, channel_sign, db_factor,
    default_factor, mono_and_stereo, topology,
};
use super::{BLOCK, assert_scaled, block, spec};
use crate::ClapError;
use mixer_engine::{Insert, Layout};

#[test]
fn mono_activation_runs_the_plugin_on_the_block() {
    let (mut plugin, _) = fixture::open(mono_and_stereo(), Behaviour::Gain);
    let mut processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    let mut audio = block(Layout::Mono, 0);
    processor.process(&mut audio);
    assert_scaled(&audio, Layout::Mono, 0, |_| default_factor());
    processor.retire();
}

#[test]
fn stereo_activation_keeps_each_channel_in_place() {
    let (mut plugin, _) = fixture::open(mono_and_stereo(), Behaviour::Gain);
    let mut processor = plugin.activate(&spec(Layout::Stereo)).unwrap();
    for first_frame in [0, BLOCK, 2 * BLOCK] {
        let mut audio = block(Layout::Stereo, first_frame);
        processor.process(&mut audio);
        assert_scaled(&audio, Layout::Stereo, first_frame, |channel| {
            default_factor() * channel_sign(channel)
        });
    }
    processor.retire();
}

#[test]
fn fixed_ports_that_match_are_accepted() {
    let (mut plugin, _) = fixture::open(Ports::Fixed(topology(&[2], &[2])), Behaviour::Gain);
    let mut processor = plugin.activate(&spec(Layout::Stereo)).unwrap();
    let mut audio = block(Layout::Stereo, 0);
    processor.process(&mut audio);
    assert_scaled(&audio, Layout::Stereo, 0, |channel| {
        default_factor() * channel_sign(channel)
    });
    processor.retire();
}

#[test]
fn a_layout_the_plugin_lacks_is_rejected() {
    let (mut plugin, _) = fixture::open(Ports::Fixed(topology(&[2], &[2])), Behaviour::Gain);
    match plugin.activate(&spec(Layout::Mono)) {
        Err(ClapError::Layout {
            layout, offered, ..
        }) => {
            assert_eq!(layout, Layout::Mono);
            assert_eq!(offered, ["2 ch in, 2 ch out"]);
        }
        other => panic!("expected a layout error, got {:?}", other.err()),
    }

    let (mut plugin, _) =
        fixture::open(Ports::Configs(vec![topology(&[2], &[2])]), Behaviour::Gain);
    assert!(matches!(
        plugin.activate(&spec(Layout::Mono)),
        Err(ClapError::Layout { .. })
    ));
}

#[test]
fn a_configuration_with_an_extra_port_is_rejected() {
    let (mut plugin, _) = fixture::open(
        Ports::Configs(vec![topology(&[1], &[1]), topology(&[2, 2], &[2])]),
        Behaviour::Gain,
    );
    let error = plugin.activate(&spec(Layout::Stereo)).err().unwrap();
    assert_eq!(
        error.to_string(),
        "Test Gain cannot run as a stereo insert with one input and one output port; \
         it offers 1 ch in, 1 ch out; 2 ch and 1 more ports in, 2 ch out"
    );

    let (mut plugin, _) = fixture::open(Ports::Fixed(topology(&[2], &[2, 1])), Behaviour::Gain);
    assert!(matches!(
        plugin.activate(&spec(Layout::Stereo)),
        Err(ClapError::Layout { .. })
    ));
}

#[test]
fn a_plugin_runs_as_one_insert_only() {
    let (mut plugin, _) = fixture::open(mono_and_stereo(), Behaviour::Gain);
    let _processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    assert!(matches!(
        plugin.activate(&spec(Layout::Mono)),
        Err(ClapError::Activation { .. })
    ));
}

#[test]
fn latency_reaches_the_insert() {
    let (mut plugin, _) = fixture::open(mono_and_stereo(), Behaviour::Gain);
    let processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    assert_eq!(processor.latency(), LATENCY);
}

#[test]
fn a_latency_of_more_than_ten_seconds_is_refused() {
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::HugeLatency);
    match plugin.activate(&spec(Layout::Mono)) {
        Err(ClapError::Activation { reason, .. }) => {
            assert!(reason.contains("4294967295 frames"), "{reason}");
        }
        other => panic!("expected a refused activation, got {:?}", other.err()),
    }
    drop(plugin);
    assert_eq!(probe.count(fixture::Callback::Deactivate), 1);
    assert_eq!(probe.count(fixture::Callback::Destroy), 1);
}

#[test]
fn set_converts_text_and_changes_the_next_block() {
    let (mut plugin, _) = fixture::open(mono_and_stereo(), Behaviour::Gain);
    let mut processor = plugin.activate(&spec(Layout::Stereo)).unwrap();
    let mut audio = block(Layout::Stereo, 0);
    processor.process(&mut audio);

    for (param, text, db) in [
        ("gain", "+6", 6.0),
        ("GAIN", "-12 dB", -12.0),
        ("Gain", "0.5", 0.5),
    ] {
        plugin.set(param, text).unwrap();
        let mut audio = block(Layout::Stereo, BLOCK);
        processor.process(&mut audio);
        assert_scaled(&audio, Layout::Stereo, BLOCK, |channel| {
            db_factor(db) * channel_sign(channel)
        });
    }
    processor.retire();
}

#[test]
fn parameter_errors_name_what_went_wrong() {
    let (mut plugin, _) = fixture::open(mono_and_stereo(), Behaviour::Gain);
    assert!(matches!(
        plugin.set("Gain", "-6"),
        Err(ClapError::NotActive { .. })
    ));

    let _processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    match plugin.set("Volume", "-6") {
        Err(ClapError::UnknownParameter {
            plugin, available, ..
        }) => {
            assert_eq!(plugin, NAME);
            assert_eq!(available, ["Gain"]);
        }
        other => panic!("expected an unknown parameter, got {other:?}"),
    }
    for text in ["loud", "100", "-6\0"] {
        assert!(
            matches!(
                plugin.set("Gain", text),
                Err(ClapError::RejectedValue { .. })
            ),
            "{text:?} was not rejected"
        );
    }
    for text in ["nan", "inf"] {
        assert!(
            matches!(plugin.set("Gain", text), Err(ClapError::OutOfRange { .. })),
            "{text:?} was not refused as non-finite"
        );
    }
}

#[test]
fn parameters_that_share_a_name_are_told_apart_by_their_module() {
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::BandedParams);
    let mut processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    match plugin.set("Gain", "-6") {
        Err(ClapError::AmbiguousParameter { candidates, .. }) => {
            assert_eq!(candidates, ["Band 1/Gain", "Band 2/Gain"]);
        }
        other => panic!("expected an ambiguous parameter, got {other:?}"),
    }
    plugin.set("band 2/gain", "-6").unwrap();
    processor.process(&mut block(Layout::Mono, 0));
    assert_eq!(probe.last_param(), Some(BAND_TWO_GAIN));
    match plugin.set("Volume", "-6") {
        Err(ClapError::UnknownParameter { available, .. }) => {
            assert_eq!(available, ["Band 1/Gain", "Band 2/Gain", "Meter"]);
        }
        other => panic!("expected an unknown parameter, got {other:?}"),
    }
    processor.retire();
}

#[test]
fn a_top_level_parameter_does_not_hide_a_namesake_in_a_module() {
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::TopAndBandParams);
    let mut processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    match plugin.set("Gain", "-6") {
        Err(ClapError::AmbiguousParameter { candidates, .. }) => {
            assert_eq!(candidates, ["/Gain", "Band 2/Gain"]);
        }
        other => panic!("expected an ambiguous parameter, got {other:?}"),
    }
    processor.process(&mut block(Layout::Mono, 0));
    assert_eq!(probe.last_param(), None);

    plugin.set("/gain", "-6").unwrap();
    processor.process(&mut block(Layout::Mono, BLOCK));
    assert_eq!(probe.last_param(), Some(GAIN));
    plugin.set("Band 2/Gain", "-6").unwrap();
    processor.process(&mut block(Layout::Mono, 2 * BLOCK));
    assert_eq!(probe.last_param(), Some(BAND_TWO_GAIN));
    processor.retire();
}

#[test]
fn a_read_only_parameter_refuses_changes_before_they_reach_the_plugin() {
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::BandedParams);
    let mut processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    assert!(matches!(
        plugin.set("meter", "-12"),
        Err(ClapError::ReadOnlyParameter { ref param, .. }) if param == "Meter"
    ));
    processor.process(&mut block(Layout::Mono, 0));
    assert_eq!(probe.last_param(), None);
    processor.retire();
}

#[test]
fn a_full_queue_refuses_more_changes() {
    let (mut plugin, _) = fixture::open(mono_and_stereo(), Behaviour::Gain);
    let mut processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    let mut accepted = 0;
    let error = loop {
        match plugin.set("Gain", "-6") {
            Ok(()) => accepted += 1,
            Err(error) => break error,
        }
    };
    assert!(matches!(error, ClapError::QueueFull { .. }));
    assert!(accepted >= 64, "only {accepted} changes fit");

    let mut audio = block(Layout::Mono, 0);
    processor.process(&mut audio);
    plugin.set("Gain", "-6").unwrap();
    processor.retire();
}
