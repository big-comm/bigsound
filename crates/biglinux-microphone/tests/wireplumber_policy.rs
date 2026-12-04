#![expect(
    clippy::disallowed_methods,
    reason = "tests read only files they made, the repository holds or /proc shows"
)]

use std::fs::{self, read_to_string};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

fn read_fixture(path: &str) -> String {
    read_to_string(Path::new(path)).expect("the fixture is readable")
}

/// The repository's root, which holds the package recipe.
fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Exercise the real package() function without compiling, installing a
/// package, running its hooks or accessing the user's audio services.
/// Placeholder binaries are input data, never executed. Runtime resources
/// remain read-only in the checkout and all output stays in a private tree.
fn stage_package_recipe(root: &Path, temporary: &Path) -> PathBuf {
    let srcdir = temporary.join("source tree");
    let release = srcdir.join("target/release");
    let package = temporary.join("staged package");
    fs::create_dir_all(&release).expect("the scratch tree is writable");
    fs::create_dir_all(&package).expect("the scratch tree is writable");
    for binary in [
        "libbig_bass.so",
        "libbig_clarity.so",
        "libbig_space.so",
        "libbig_cross.so",
        "libbig_eq.so",
        "libbig_loud.so",
        "libbig_deesser.so",
        "bigsound",
        "bigsound-app",
        "biglinux-microphone-cli",
        "biglinux-microphone-probe",
    ] {
        fs::write(release.join(binary), b"fixture\n").expect("the scratch tree is writable");
    }
    // package() reads the checkout and writes only below pkgdir.
    symlink(root, srcdir.join("bigsound")).expect("the scratch tree takes a link");

    let output = Command::new("/usr/bin/timeout")
        .args([
            "--kill-after=1s",
            "20s",
            "/usr/bin/bash",
            "--noprofile",
            "--norc",
            "-euc",
            "source \"$1\"; srcdir=$2; pkgdir=$3; package",
            "package-fixture",
        ])
        .arg(root.join("pkgbuild/PKGBUILD"))
        .arg(srcdir)
        .arg(&package)
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .output()
        .expect("execute package recipe in the disposable source tree");
    assert!(
        output.status.success(),
        "package() failed: {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    package
}

#[test]
fn main_pkgbuild_installs_wireplumber_files() {
    let root = repository();
    let temporary = tempfile::tempdir().unwrap();
    let package = stage_package_recipe(&root, temporary.path());

    // Verify the effects of package(), not whether its source lists each
    // resource individually. A bulk install is equally valid, but omitting
    // either policy file must still fail this regression.
    for (source, path) in [
        (
            "crates/biglinux-microphone/data/wireplumber/scripts/biglinux/echo-cancel-routing.lua",
            "usr/share/wireplumber/scripts/biglinux/echo-cancel-routing.lua",
        ),
        (
            "crates/biglinux-microphone/data/wireplumber/wireplumber.conf.d/60-biglinux-echo-cancel-routing.conf",
            "usr/share/wireplumber/wireplumber.conf.d/60-biglinux-echo-cancel-routing.conf",
        ),
    ] {
        let original = root.join(source);
        let installed = package.join(path);
        assert!(original.is_file(), "{source} must exist in the source tree");
        assert!(installed.is_file(), "package() did not install {path}");
        assert_eq!(
            fs::read(&installed).unwrap(),
            fs::read(original).unwrap(),
            "package() changed the contents of {path}"
        );
        let mode = fs::metadata(installed).unwrap().permissions().mode();
        assert_eq!(mode & 0o444, 0o444, "{path} must be readable");
        assert_eq!(mode & 0o6022, 0, "unsafe installed permissions for {path}");
    }
    // A GNU message catalog starts with its magic number, in either byte order.
    let catalog =
        fs::read(package.join("usr/share/locale/pt_BR/LC_MESSAGES/biglinux-microphone.mo"))
            .unwrap();
    assert!(
        catalog.starts_with(&[0xde, 0x12, 0x04, 0x95])
            || catalog.starts_with(&[0x95, 0x04, 0x12, 0xde])
    );
    // Only the catalogs LINGUAS lists ship.
    let shipped = fs::read_dir(package.join("usr/share/locale"))
        .unwrap()
        .filter(|locale| {
            let catalog = locale.as_ref().unwrap().path();
            catalog.join("LC_MESSAGES/biglinux-microphone.mo").is_file()
        })
        .count();
    let listed = fs::read_to_string(repository().join("microphone/po/LINGUAS"))
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .count();
    assert_eq!(shipped, listed);
    for binary in ["biglinux-microphone-cli", "biglinux-microphone-probe"] {
        assert_eq!(
            fs::read(package.join("usr/bin").join(binary)).unwrap(),
            b"fixture\n",
            "package() did not install {binary} as built"
        );
    }
    let docs = package.join("usr/share/doc/bigsound/microphone");
    for document in [
        "architecture.md",
        "support.md",
        "research/denoise-decision.md",
    ] {
        assert!(docs.join(document).is_file(), "{document} is not installed");
    }
    // The old window's command stays, opening Speak, for launchers that still
    // run it.
    let launcher = package.join("usr/bin/biglinux-microphone");
    assert_eq!(
        fs::metadata(launcher).unwrap().permissions().mode() & 0o777,
        0o755
    );
    // The other paths of the Python microphone window earlier packages owned:
    // an upgrade removes them only while package() installs none.
    for retired in [
        "usr/lib/biglinux-microphone",
        "usr/share/biglinux-microphone",
        "usr/share/applications/br.com.biglinux.microphone.desktop",
        "usr/share/metainfo/br.com.biglinux.microphone.metainfo.xml",
        "usr/share/icons/hicolor/scalable/apps/br.com.biglinux.microphone.svg",
        "usr/share/licenses/bigsound/LICENSE.big-gtk-kit",
        "usr/share/licenses/bigsound/LICENSE.subprocess",
    ] {
        assert!(
            package.join(retired).symlink_metadata().is_err(),
            "package() installs {retired}"
        );
    }
    // Nothing of the package hooks into pacman transactions.
    assert!(!package.join("usr/share/libalpm").exists());
}

#[test]
fn package_hooks_leave_homes_alone() {
    let root = repository();
    let install_hook = read_to_string(root.join("pkgbuild/bigsound.install")).unwrap();
    let pkgbuild = read_to_string(root.join("pkgbuild/PKGBUILD")).unwrap();

    for forbidden in [
        "/home/*",
        "/run/user",
        "bluez.lua",
        "pipewire-filter-bluetooth",
    ] {
        assert!(
            !install_hook.contains(forbidden) && !pkgbuild.contains(forbidden),
            "packaging must not contain foreign mutation target {forbidden}"
        );
    }
}

#[test]
fn bigsound_package_replaces_the_microphone_packages() {
    let pkgbuild = read_to_string(repository().join("pkgbuild/PKGBUILD")).unwrap();
    assert!(pkgbuild.contains("pkgname=bigsound"));
    for declaration in [
        "provides=('biglinux-noise-reduction-pipewire' 'biglinux-microphone')",
        "conflicts=('biglinux-noise-reduction-pipewire' 'biglinux-microphone')",
        "replaces=('biglinux-noise-reduction-pipewire' 'biglinux-microphone')",
    ] {
        assert!(pkgbuild.contains(declaration), "missing {declaration}");
    }
}

#[test]
fn binaries_keep_system_allocator() {
    // No Rust target pulls a custom allocator, and packaging never forces one through
    // the environment, which every child the tools launch would inherit.
    let cargo = read_fixture("Cargo.toml");
    let pkgbuild = read_to_string(repository().join("pkgbuild/PKGBUILD")).unwrap();

    assert!(
        !cargo.contains("jemalloc"),
        "Cargo.toml must not pull a custom allocator"
    );
    for forbidden in ["LD_PRELOAD=", "MALLOC_CONF="] {
        assert!(
            !pkgbuild.contains(forbidden),
            "allocator activation must not be inherited through {forbidden}"
        );
    }
    for binary in ["src/bin/cli.rs", "src/bin/probe.rs"] {
        assert!(
            !read_fixture(binary).contains("jemalloc"),
            "{binary} must keep the system allocator"
        );
    }
}

#[test]
fn drop_in_loads_aec_policy_hook() {
    let conf =
        read_to_string("data/wireplumber/wireplumber.conf.d/60-biglinux-echo-cancel-routing.conf")
            .unwrap();

    assert!(conf.contains("biglinux/echo-cancel-routing.lua"));
    // Wanted through a virtual component: a hook that fails to load must not
    // stop WirePlumber.
    assert!(!conf.contains("hooks.biglinux.echo-cancel-routing = required"));
    assert!(conf.contains("biglinux.echo-cancel-routing = required"));
    assert!(conf.contains("wants = [ hooks.biglinux.echo-cancel-routing ]"));
    assert!(conf.contains("type = script/lua"));
    assert!(conf.contains("provides = hooks.biglinux.echo-cancel-routing"));
    assert!(conf.contains("requires = [ metadata.default ]"));
}

#[test]
fn echo_policy_targets_physical_sources() {
    let script =
        read_to_string("data/wireplumber/scripts/biglinux/echo-cancel-routing.lua").unwrap();

    assert!(script.contains("local EC_CAPTURE_NODE_NAME = \"echo-cancel-capture\""));
    assert!(!script.contains("mic-biglinux"));
    // The canceler records the microphone it is the smart filter of.
    assert!(script.contains("filter.smart.target"));
    assert!(script.contains("[\"echo-cancel-source\"] = true"));
    assert!(script.contains("default.configured.audio.source"));
    assert!(script.contains("default.audio.source"));
    assert!(script.contains("si_flags.has_defined_target = true"));
    assert!(script.contains("event:set_data (\"target\", target)"));
    assert!(script.contains("event:stop_processing ()"));
}

#[test]
fn aec_reference_pinned_to_physical_sink() {
    // The reference follows a physical ALSA or Bluetooth output after effects.
    let script =
        read_to_string("data/wireplumber/scripts/biglinux/echo-cancel-routing.lua").unwrap();

    assert!(script.contains("biglinux/echo-cancel-sink-target"));
    assert!(script.contains("lookup_physical_sink"));
    assert!(script.contains("is_physical_sink"));
    assert!(script.contains("alsa_output."));
    assert!(script.contains("bluez_output."));
    // Must claim the target at the node level so no smart filter wraps
    // the device in front of the reference.
    assert!(script.contains("si_flags.has_node_defined_target = true"));
    // Must consult `default.configured.audio.sink` first: that's what
    // `wpctl set-default` writes, and the user's choice should win
    // over priority heuristics.
    assert!(script.contains("default.configured.audio.sink"));
    assert!(script.contains("default.audio.sink"));
}

#[test]
fn jamesdsp_sink_appearance_triggers_rescan() {
    // When jamesdsp_sink materializes after WP has already linked
    // echo-cancel-sink, we need a rescan to re-run the sink-target
    // hook; otherwise the AEC reference can stay on the wrong node
    // until an unrelated event happens.
    let script =
        read_to_string("data/wireplumber/scripts/biglinux/echo-cancel-routing.lua").unwrap();

    assert!(script.contains("biglinux/jamesdsp-sink-rescan"));
    assert!(script.contains("schedule-rescan"));
}

#[test]
fn default_metadata_change_triggers_rescan() {
    // wpctl set-default (or any client writing the `default` metadata)
    // does not emit session-item-added. Without a metadata-changed
    // hook, switching the default sink leaves the AEC reference pinned
    // to the previous target.
    let script =
        read_to_string("data/wireplumber/scripts/biglinux/echo-cancel-routing.lua").unwrap();

    assert!(script.contains("biglinux/default-changed-rescan"));
    assert!(script.contains("\"event.type\", \"=\", \"metadata-changed\""));
    assert!(script.contains("\"metadata.name\", \"=\", \"default\""));
    assert!(script.contains("default.configured.audio.sink"));
    assert!(script.contains("default.configured.audio.source"));
    assert!(script.contains("default.audio.sink"));
    assert!(script.contains("default.audio.source"));
    assert!(script.contains("schedule-rescan"));
}

#[test]
fn aec_module_downmixes_to_mono() {
    // The mic is mono and the canceler expects ref and capture
    // channel counts to match. Keeping the AEC mono lets PipeWire's
    // audioconvert downmix the stereo physical sink monitor (FL+FR)
    // before it reaches the canceler, so both speaker channels are
    // averaged into the reference instead of one side being dropped.
    let conf = read_to_string("../../configs/wireplumber/80-bigsound.conf.in").unwrap();
    let conf = conf.split_once("\nbigsound.echo-cancel = {").unwrap().1;
    assert!(conf.contains("audio.channels = 1"));
    assert!(conf.contains("audio.position = [ MONO ]"));
}
