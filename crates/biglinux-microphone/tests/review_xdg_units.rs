#[test]
fn user_units_resolve_configuration_in_the_process_environment() {
    let unit = include_str!("../data/systemd/biglinux-microphone-output.service");
    assert!(!unit.contains("%h/.config"));
    assert!(unit.contains("--check-config @config/output.args"));
}

/// With every filter off, no unit of ours may be left running. The loader was
/// already demand-started; the level daemon autostarted regardless, and an
/// `[Install]` section is all it takes to put it back in every session of
/// every user — including the ones who never turned the feature on.
#[test]
fn level_daemon_is_started_by_the_reconciler_not_by_login() {
    let unit = include_str!("../data/systemd/biglinux-microphone-agc.service");
    // Directives only, so the comment explaining the absence does not read
    // as the thing it is explaining.
    let installs = unit
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .any(|line| line == "[Install]" || line.starts_with("WantedBy="));
    assert!(
        !installs,
        "agc.service must not install itself into a target"
    );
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
            include_str!("../data/systemd/biglinux-microphone-output.service"),
            "output",
        ),
        (
            include_str!("../data/systemd/biglinux-microphone-agc.service"),
            "agc",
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
