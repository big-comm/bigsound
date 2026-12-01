//! Listen back: a microphone played through the output in use two seconds
//! late, so the person hears how they sound. A PipeWire client of its own
//! (`pipewire -c`, as `pipewire-filter-chain.service` runs one) hosts the
//! delay, whose capture follows the microphone by `node.name` like any
//! recorder, filters and echo cancellation included. The built-in delay
//! starts with silence: `target.delay.sec` in PipeWire 1.6.8 played
//! uninitialised history while it started.
//!
//! The microphone's filters and the echo canceler capture it passively, so
//! the microphone runs only while a reader with no driver of its own pulls
//! on it; the delay's playback makes the output the driver, which would let
//! the microphone fall silent. A second reader, routed like the delay's
//! capture and discarding what it hears, keeps it pulled.
//!
//! It runs until its standard input closes, which the window's exit does
//! too, a crash included, or SIGTERM arrives; then it stops both readers.
//! Speakers feed the microphone back into itself: the window asks for
//! headphones.

use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::PW_CAT;
use big_os_kit::subprocess::{BigSubprocessChild, BigSubprocessOutputMode, BigSubprocessSpec};

const PIPEWIRE: &str = "/usr/bin/pipewire";

/// How often the readers are checked while the input stays open.
const CHECK: Duration = Duration::from_secs(1);

/// The delay's client configuration, its capture following `microphone`.
fn delay_config(microphone: &str) -> String {
    // A JSON string is an SPA JSON string; a node.name holds no newline.
    let target = serde_json::Value::from(microphone);
    format!(
        r#"context.spa-libs = {{
    audio.convert.* = audioconvert/libspa-audioconvert
    support.* = support/libspa-support
}}
context.modules = [
    {{ name = libpipewire-module-rt flags = [ ifexists nofail ] }}
    {{ name = libpipewire-module-protocol-native }}
    {{ name = libpipewire-module-client-node }}
    {{ name = libpipewire-module-adapter }}
    {{ name = libpipewire-module-filter-chain
        args = {{
            audio.rate = 48000
            audio.position = [ MONO ]
            filter.graph = {{
                nodes = [ {{
                    type = builtin name = delay label = delay
                    config = {{ max-delay = 4.0 }}
                    control = {{ "Delay (s)" = 2.0 }}
                }} ]
            }}
            capture.props = {{
                node.name = biglinux-mic-monitor-capture
                media.class = Stream/Input/Audio
                # The microphone's card drives the output's while this runs,
                # and PipeWire resyncs the output, a click, once their clocks
                # drift a period apart: a long period gives a busy machine's
                # timing room, and the two seconds of delay hide it.
                node.latency = 2048/48000
                target.object = {target}
                node.dont-fallback = true
                node.dont-reconnect = true
                node.dont-move = true
            }}
            playback.props = {{
                node.name = biglinux-mic-monitor
                media.name = "Listen back"
                media.class = Stream/Output/Audio
                node.latency = 2048/48000
            }}
        }}
    }}
]
"#
    )
}

/// The reader that keeps `microphone` pulled, discarding what it hears.
fn reader(microphone: &str) -> BigSubprocessSpec {
    BigSubprocessSpec::builder()
        .program(PW_CAT)
        .args([
            "--record",
            "--raw",
            "--rate=48000",
            "--channels=1",
            "--format=s16",
            "--target",
            microphone,
            "-P",
            &format!(
                "{{ node.name=biglinux-mic-monitor-reader {} }}",
                super::PINNED
            ),
            "-",
        ])
        .stdout(BigSubprocessOutputMode::Null)
        .stderr(BigSubprocessOutputMode::Null)
        .allow_list([PW_CAT])
        .build()
}

/// Play `microphone`, a `node.name` of this session, back until standard
/// input closes or `stop` is set.
///
/// # Errors
///
/// When no microphone has that name, a reader cannot start, or one stops
/// on its own.
pub fn play_back(microphone: &str, stop: &AtomicBool) -> Result<(), String> {
    let (sources, _) = crate::services::pipewire::snapshot_sources();
    if !sources.iter().any(|source| source.node_name == microphone) {
        return Err(format!(
            "{microphone} is no real microphone of this session"
        ));
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    let config = PathBuf::from(runtime).join(format!(
        "biglinux-microphone-listen-back-{}.conf",
        std::process::id()
    ));
    std::fs::write(&config, delay_config(microphone))
        .map_err(|e| format!("{}: {e}", config.display()))?;
    let delay = BigSubprocessSpec::builder()
        .program(PIPEWIRE)
        .arg("-c")
        .arg(config.as_os_str())
        .stdout(BigSubprocessOutputMode::Null)
        .stderr(BigSubprocessOutputMode::Null)
        .allow_list([PIPEWIRE])
        .build()
        .spawn();
    let mut readers = Vec::new();
    let started = delay
        .map(|delay| readers.push(("the delay", delay)))
        .and_then(|()| reader(microphone).spawn())
        .map(|reader| readers.push(("the reader", reader)))
        .map_err(|e| e.to_string());
    let result = started.and_then(|()| wait(&mut readers, stop));
    for (_, child) in &mut readers {
        // A child that already exited has nothing to kill.
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = std::fs::remove_file(&config);
    result
}

/// Until standard input closes or `stop` is set; an error once a reader
/// exits on its own.
fn wait(readers: &mut [(&str, BigSubprocessChild)], stop: &AtomicBool) -> Result<(), String> {
    let input = io::stdin();
    let mut buffer = [0_u8; 64];
    while !stop.load(Ordering::Relaxed) {
        for (name, child) in readers.iter_mut() {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                return Err(format!("{name} stopped ({status:?})"));
            }
        }
        if super::poll_readable(input.as_raw_fd(), CHECK).map_err(|e| e.to_string())?
            && input.lock().read(&mut buffer).map_err(|e| e.to_string())? == 0
        {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The capture follows the microphone named, quoted as a JSON string,
    /// whatever the name holds.
    #[test]
    fn delay_follows_the_microphone() {
        let config = delay_config(r#"alsa_input.usb "mic"\1"#);
        assert!(
            config.contains(r#"target.object = "alsa_input.usb \"mic\"\\1""#),
            "{config}"
        );
        assert!(
            config.contains(r#"control = { "Delay (s)" = 2.0 }"#),
            "{config}"
        );
        assert!(config.contains("node.dont-move = true"), "{config}");
    }

    /// The reader stays on its microphone: never another one, never moved.
    #[test]
    fn reader_stays_on_its_microphone() {
        let argv = reader("alsa_input.usb").resolved().argv;
        let at = argv.iter().position(|arg| arg == "-P").unwrap();
        assert!(argv[at + 1].contains(super::super::PINNED), "{argv:?}");
    }
}
