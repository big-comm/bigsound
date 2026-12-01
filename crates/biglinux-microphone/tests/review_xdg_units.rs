/// The reconciler starts the level daemon only for a calibrated device: an
/// `[Install]` section would start it in every session of every user.
#[test]
fn level_daemon_has_no_install_section() {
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
    // A reconcile that keeps failing must not run every 30 s for the session.
    let directives = directives(service);
    assert!(directives.contains(&"StartLimitBurst=5"));
    assert!(!directives.contains(&"StartLimitIntervalSec=0"));
}

/// The lines of `unit` that are not comments.
fn directives(unit: &str) -> Vec<&str> {
    unit.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .collect()
}

const SYNC: &str = include_str!("../../cli/data/bigsound-sync.service");
const FAULTS: &str = include_str!("../../cli/data/bigsound-faults.service");
const FAULTS_WATCH: &str = include_str!("../../cli/data/bigsound-faults.path");

/// Greeters and system accounts have no sound to process: every unit refuses
/// them, and only the faults watch, which starts nothing at login, hangs on
/// default.target, which every account's manager reaches.
#[test]
fn units_run_only_for_people() {
    for (unit, name) in [
        (
            include_str!("../data/systemd/biglinux-microphone.service"),
            "reconcile",
        ),
        (
            include_str!("../data/systemd/biglinux-microphone-agc.service"),
            "agc",
        ),
        (SYNC, "bigsound-sync"),
        (FAULTS, "bigsound-faults.service"),
        (FAULTS_WATCH, "bigsound-faults.path"),
    ] {
        let directives = directives(unit);
        assert!(
            directives.contains(&"ConditionUser=!@system"),
            "{name} must refuse system accounts"
        );
        assert!(
            unit == FAULTS_WATCH
                || !directives
                    .iter()
                    .any(|line| line.starts_with("WantedBy=default.target")),
            "{name} must not be enabled into default.target"
        );
    }
}

/// Guards: security refusal: the sandbox of the units that run `bigsound`,
/// which no test of their behavior misses.
#[test]
fn bigsound_units_keep_their_sandbox() {
    for (unit, name) in [(SYNC, "bigsound-sync"), (FAULTS, "bigsound-faults")] {
        let directives = directives(unit);
        for line in [
            "NoNewPrivileges=yes",
            "CapabilityBoundingSet=",
            "AmbientCapabilities=",
            "ProtectSystem=full",
            "PrivateTmp=yes",
            "PrivateDevices=yes",
            "ProtectKernelTunables=yes",
            "ProtectKernelModules=yes",
            "ProtectControlGroups=yes",
            "RestrictNamespaces=yes",
            "RestrictSUIDSGID=yes",
            "MemoryDenyWriteExecute=yes",
            "SystemCallArchitectures=native",
            "SystemCallErrorNumber=EPERM",
        ] {
            assert!(directives.contains(&line), "{name} lacks {line}");
        }
    }
    assert!(directives(FAULTS).contains(&"ProtectHome=read-only"));
}
