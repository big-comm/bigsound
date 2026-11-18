#[test]
fn user_units_resolve_configuration_in_the_process_environment() {
    for (unit, name) in [
        (
            include_str!("../data/systemd/biglinux-microphone-mic.service"),
            "mic",
        ),
        (
            include_str!("../data/systemd/biglinux-microphone-aec.service"),
            "aec",
        ),
        (
            include_str!("../data/systemd/biglinux-microphone-output.service"),
            "output",
        ),
    ] {
        assert!(!unit.contains("%h/.config"));
        assert!(unit.contains(&format!("--check-config @config/{name}.args")));
    }
}

/// With every filter off, no unit of ours may be left running. The loaders were
/// already demand-started; these two were the ones that autostarted regardless,
/// and an `[Install]` section is all it takes to put them back in every session
/// of every user — including the ones who never turned the feature on.
#[test]
fn feature_daemons_are_started_by_the_reconciler_not_by_login() {
    for (unit, name) in [
        (
            include_str!("../data/systemd/biglinux-microphone-agc.service"),
            "agc",
        ),
        (
            include_str!("../data/systemd/biglinux-microphone-route.service"),
            "route",
        ),
    ] {
        // Directives only, so the comment explaining the absence does not read
        // as the thing it is explaining.
        let installs = unit
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .any(|line| line == "[Install]" || line.starts_with("WantedBy="));
        assert!(
            !installs,
            "{name}.service must not install itself into a target"
        );
    }
}

/// The reconcile unit runs at each start of WirePlumber and leaves; the command
/// that saves a setting applies it, so no second reconcile follows each change.
#[test]
fn reconciler_runs_at_each_wireplumber_start() {
    let service = include_str!("../data/systemd/biglinux-microphone.service");
    assert!(service.contains("Type=oneshot"));
    assert!(service.contains("biglinux-microphone-cli autostart"));
    assert!(!service.contains("RemainAfterExit"));
    assert!(service.contains("WantedBy=wireplumber.service"));
}

/// Greeters and system accounts have no microphone to clean: every unit refuses
/// them, and none hangs on default.target, which every account's manager reaches.
#[test]
fn units_run_only_in_sessions_of_people() {
    for (unit, name) in [
        (
            include_str!("../data/systemd/biglinux-microphone.service"),
            "reconcile",
        ),
        (
            include_str!("../data/systemd/biglinux-microphone-mic.service"),
            "mic",
        ),
        (
            include_str!("../data/systemd/biglinux-microphone-aec.service"),
            "aec",
        ),
        (
            include_str!("../data/systemd/biglinux-microphone-output.service"),
            "output",
        ),
        (
            include_str!("../data/systemd/biglinux-microphone-agc.service"),
            "agc",
        ),
        (
            include_str!("../data/systemd/biglinux-microphone-route.service"),
            "route",
        ),
        (
            include_str!("../data/systemd/biglinux-microphone-call-source.service"),
            "call-source",
        ),
    ] {
        let directives: Vec<&str> = unit
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .collect();
        assert!(
            directives.contains(&"ConditionUser=!@system"),
            "{name} must refuse system accounts"
        );
        assert!(
            !directives
                .iter()
                .any(|line| line.starts_with("WantedBy=default.target")),
            "{name} must not be enabled into default.target"
        );
    }
}
