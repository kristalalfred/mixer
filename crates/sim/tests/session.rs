use mixer_script::Report;
use mixer_script::parse_line;
use mixer_sim::Session;

fn execute(session: &mut Session, line: &str) -> Result<Option<Report>, String> {
    let command = parse_line(line).map_err(|error| error.to_string())?;
    session
        .execute(&command.expect("not a blank line"))
        .map_err(|error| error.to_string())
}

fn script(session: &mut Session, lines: &str) {
    for line in lines.lines().filter(|line| !line.trim().is_empty()) {
        execute(session, line).unwrap_or_else(|error| panic!("{line}: {error}"));
    }
}

#[test]
fn names_are_unique_across_channels_and_buses() {
    let mut session = Session::new();
    script(&mut session, "channel host mono silence");
    assert_eq!(
        execute(&mut session, "aux host"),
        Err("the name host is already taken".into())
    );
    assert_eq!(
        execute(&mut session, "aux program"),
        Err("the name program is already taken".into())
    );
}

#[test]
fn engine_settings_come_before_anything_else() {
    let mut session = Session::new();
    script(&mut session, "echo starting\nengine rate 44100 block 64");
    script(&mut session, "run 10ms");
    assert!(execute(&mut session, "engine block 32").is_err());
}

#[test]
fn unknown_names_and_wrong_targets_are_reported() {
    let mut session = Session::new();
    script(&mut session, "channel host mono silence\nmixminus host");
    assert_eq!(
        execute(&mut session, "fader guest 0"),
        Err("no output named guest".into())
    );
    assert_eq!(
        execute(&mut session, "send host minus-host 0 pre"),
        Err("minus-host is not an aux".into())
    );
    assert_eq!(
        execute(&mut session, "expect minus-host momentary < 0"),
        Err("momentary is only measured on program".into())
    );
    assert_eq!(
        execute(&mut session, "remove program"),
        Err("program cannot be removed".into())
    );
}

#[test]
fn expectations_report_whether_they_hold() {
    let mut session = Session::new();
    script(&mut session, "channel host stereo tone 1000 -6\nrun 500ms");
    assert_eq!(
        execute(&mut session, "expect program tone 1000 ~ -6 within 0.1"),
        Ok(Some(Report::Check {
            passed: true,
            text: "program tone 1000 ~ -6 within 0.1 (got -6.0)".into()
        }))
    );
    assert!(matches!(
        execute(&mut session, "expect program peak < -20"),
        Ok(Some(Report::Check { passed: false, .. }))
    ));
}

#[test]
fn recordings_are_written_when_the_session_finishes() {
    let directory = std::env::temp_dir().join(format!("mixer-sim-{}", std::process::id()));
    let path = directory.join("program.wav");
    let mut session = Session::new();
    script(
        &mut session,
        &format!(
            "channel host mono tone 440 -12\nrecord program {}\nrun 250ms",
            path.display()
        ),
    );
    assert_eq!(session.finish().unwrap(), vec![path.clone()]);

    let reader = hound::WavReader::open(&path).unwrap();
    assert_eq!(reader.spec().channels, 2);
    assert_eq!(reader.duration(), 12_000);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_refused_play_leaves_the_output_as_it_was() {
    let mut session = Session::new();
    script(&mut session, "channel host stereo tone 1000 -6");
    assert_eq!(
        execute(&mut session, r#"play program "MacBook Pro Speakers""#),
        Err(
            "the simulator plays on simulated devices, so leave out \"MacBook Pro Speakers\""
                .into()
        )
    );
    assert_eq!(
        execute(&mut session, "play program latency 2s"),
        Err(
            "cannot play program: invalid bridge spec: the ring is too small for this latency"
                .into()
        )
    );
    assert_eq!(
        execute(&mut session, "expect program correction == 0"),
        Err("program is not played on a device".into())
    );
    script(&mut session, "run 500ms");
    assert!(matches!(
        execute(&mut session, "expect program tone 1000 ~ -6 within 0.1"),
        Ok(Some(Report::Check { passed: true, .. }))
    ));

    script(&mut session, "play program rate 44100");
    assert_eq!(
        execute(&mut session, "play program"),
        Err("program is already playing".into())
    );
    script(&mut session, "run 500ms");
    assert!(matches!(
        execute(&mut session, "expect program tone 1000 ~ -6 within 0.1"),
        Ok(Some(Report::Check { passed: true, .. }))
    ));
}

#[test]
fn played_recordings_keep_the_device_rate() {
    let directory = std::env::temp_dir().join(format!("mixer-sim-played-{}", std::process::id()));
    let path = directory.join("program.wav");
    let mut session = Session::new();
    script(
        &mut session,
        &format!(
            "channel host mono tone 440 -12\nplay program rate 44100\nrecord program {}\nrun 1s",
            path.display()
        ),
    );
    session.finish().unwrap();

    let reader = hound::WavReader::open(&path).unwrap();
    assert_eq!(reader.spec().sample_rate, 44_100);
    assert_eq!(reader.duration(), 44_100);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn devices_are_refused_with_a_reason() {
    let mut session = Session::new();
    assert_eq!(
        execute(&mut session, r#"engine clock "MacBook Pro Speakers""#),
        Err(
            "the simulator has no devices, so it cannot clock from \"MacBook Pro Speakers\"".into()
        )
    );
    assert_eq!(
        execute(
            &mut session,
            r#"channel mic mono device "MacBook Pro Microphone""#
        ),
        Err(
            "the simulator has no devices, so mic cannot play from \"MacBook Pro Microphone\""
                .into()
        )
    );
}

#[test]
fn a_stopped_output_returns_to_the_engine_and_can_play_again() {
    let mut session = Session::new();
    script(
        &mut session,
        "channel host stereo tone 1000 -6\nplay program rate 44100\nrun 500ms\nstop program\nrun 500ms",
    );
    assert!(matches!(
        execute(&mut session, "expect program tone 1000 ~ -6 within 0.1"),
        Ok(Some(Report::Check { passed: true, .. }))
    ));
    assert_eq!(
        execute(&mut session, "expect program correction == 0"),
        Err("program is not played on a device".into())
    );
    assert_eq!(
        execute(&mut session, "stop program"),
        Err("program is not playing".into())
    );
    script(&mut session, "play program drift 50\nrun 500ms");
    assert!(matches!(
        execute(&mut session, "expect program tone 1000 ~ -6 within 0.1"),
        Ok(Some(Report::Check { passed: true, .. }))
    ));
}
