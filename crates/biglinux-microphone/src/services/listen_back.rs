//! Listen back: a microphone played through the output in use two seconds
//! late, so the person hears how they sound. Two streams carry it, a
//! recording that follows the microphone by `node.name` like any recorder,
//! filters and echo cancellation included, and a playback on the output in
//! use; this process joins them through two seconds of silence. They are
//! not linked to each other, so the microphone's card and the output's each
//! run on their own clock, and neither has to follow the other: a card that
//! follows another's clock is resynced, a click, whenever a busy machine
//! lets them drift a period apart.
//!
//! It runs until its standard input closes, which the window's exit does
//! too, a crash included, or SIGTERM arrives; then it stops both streams.
//! Speakers feed the microphone back into itself: the window asks for
//! headphones.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use super::PW_CAT;
use big_os_kit::subprocess::{BigSubprocessChild, BigSubprocessOutputMode, BigSubprocessSpec};

/// How often the streams are checked while the input stays open.
const CHECK: Duration = Duration::from_secs(1);

/// The samples both streams carry: 32-bit float mono at 48 kHz.
const RATE: usize = 48_000;
const SAMPLE_BYTES: usize = 4;

/// How late the microphone plays.
const DELAY_SECONDS: usize = 2;

/// The most seconds of the recording held for the playback.
const HELD_AT_MOST: usize = DELAY_SECONDS + 1;

/// The recording of `microphone`, onto its standard output.
fn recorder(microphone: &str) -> BigSubprocessSpec {
    super::recording(microphone, 48_000, "biglinux-mic-monitor-capture")
}

/// The playback on the output in use, from its standard input.
fn player() -> BigSubprocessSpec {
    BigSubprocessSpec::builder()
        .program(PW_CAT)
        .args([
            "--playback",
            "--raw",
            "--rate=48000",
            "--channels=1",
            "--format=f32",
            "-P",
            "{ node.name=biglinux-mic-monitor media.name=\"Listen back\" }",
            "-",
        ])
        .stdin(Vec::new())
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
/// When no microphone has that name, a stream cannot start, or one stops
/// on its own.
pub fn play_back(microphone: &str, stop: &AtomicBool) -> Result<(), String> {
    let (sources, _) = crate::services::pipewire::snapshot_sources();
    if !sources.iter().any(|source| source.node_name == microphone) {
        return Err(format!(
            "{microphone} is no real microphone of this session"
        ));
    }
    let mut streams = Vec::new();
    let started = player()
        .spawn()
        .map(|player| streams.push(("the playback", player)))
        .and_then(|()| recorder(microphone).spawn())
        .map(|recorder| streams.push(("the recording", recorder)))
        .map_err(|e| e.to_string())
        .and_then(|()| join(&mut streams));
    let result = started.and_then(|()| wait(&mut streams, stop));
    for (_, child) in &mut streams {
        // A child that already exited has nothing to kill.
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

/// Copy the recording into the playback after [`DELAY_SECONDS`] of silence,
/// on two threads of their own, which end as either stream does.
///
/// The reading never waits for the playback: the recording's pipe holds a
/// third of a second, and a recorder that cannot write stalls its stream.
/// What waits is held here, and past [`HELD_AT_MOST`] seconds, when the
/// microphone's clock runs ahead of the output's, the oldest is dropped; a
/// playback that stops taking audio leaves the newest dropped past twice that.
fn join(streams: &mut [(&str, BigSubprocessChild)]) -> Result<(), String> {
    let [(_, player), (_, recorder)] = streams else {
        return Err("the streams did not start".into());
    };
    let output = player.take_stdin().ok_or("no playback pipe")?;
    let input = recorder.take_stdout().ok_or("no recording pipe")?;
    relay(input, output).map_err(|e| e.to_string())
}

/// [`join`]'s two threads, from `input` to `output`.
fn relay(
    mut input: impl Read + Send + 'static,
    mut output: impl Write + Send + 'static,
) -> io::Result<()> {
    let (heard, held) = std::sync::mpsc::channel::<Vec<u8>>();
    let waiting = Arc::new(AtomicUsize::new(0));
    let counted = waiting.clone();
    std::thread::Builder::new()
        .name("listen-back-read".into())
        .spawn(move || -> io::Result<()> {
            let mut buffer = vec![0_u8; 16 * 1024];
            let mut kept = 0;
            loop {
                let read = input.read(&mut buffer[kept..])?;
                if read == 0 {
                    return Ok(());
                }
                kept += read;
                // Whole samples only, so dropping a chunk keeps the framing.
                let whole = kept - kept % SAMPLE_BYTES;
                // A playback that stops taking audio blocks the writer, whose
                // own dropping then cannot run: past twice what may wait, the
                // new audio goes, so the queue stays bounded.
                if counted.load(Ordering::Relaxed) <= 2 * RATE * SAMPLE_BYTES * HELD_AT_MOST {
                    counted.fetch_add(whole, Ordering::Relaxed);
                    if heard.send(buffer[..whole].to_vec()).is_err() {
                        return Ok(());
                    }
                }
                buffer.copy_within(whole..kept, 0);
                kept -= whole;
            }
        })?;
    std::thread::Builder::new()
        .name("listen-back".into())
        .spawn(move || -> io::Result<()> {
            output.write_all(&vec![0; RATE * SAMPLE_BYTES * DELAY_SECONDS])?;
            for chunk in held {
                let late = waiting.fetch_sub(chunk.len(), Ordering::Relaxed);
                if late > RATE * SAMPLE_BYTES * HELD_AT_MOST {
                    continue;
                }
                output.write_all(&chunk)?;
            }
            Ok(())
        })
        .map(drop)
}

/// Until standard input closes or `stop` is set; an error once a stream
/// exits on its own.
fn wait(streams: &mut [(&str, BigSubprocessChild)], stop: &AtomicBool) -> Result<(), String> {
    let input = io::stdin();
    let mut buffer = [0_u8; 64];
    while !stop.load(Ordering::Relaxed) {
        for (name, child) in streams.iter_mut() {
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

    /// The recording is read while the playback still takes its silence:
    /// a second of it passes through a pipe that holds a fraction, and the
    /// playback gets the silence, then the recording as it was.
    #[test]
    fn recording_read_while_playback_waits() {
        let (recorded, recording) = io::pipe().unwrap();
        let (mut played, playback) = io::pipe().unwrap();
        relay(recorded, playback).unwrap();
        let second: Vec<u8> = (0..RATE * SAMPLE_BYTES).map(|i| (i % 251) as u8).collect();
        let sent = second.clone();
        let writer = std::thread::spawn(move || {
            let mut recording = recording;
            recording.write_all(&sent)
        });
        let started = std::time::Instant::now();
        while !writer.is_finished() {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the recording waited for the playback"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        writer.join().unwrap().unwrap();
        let mut out = vec![0_u8; RATE * SAMPLE_BYTES * DELAY_SECONDS + second.len()];
        played.read_exact(&mut out).unwrap();
        let (silence, heard) = out.split_at(RATE * SAMPLE_BYTES * DELAY_SECONDS);
        assert!(silence.iter().all(|&byte| byte == 0));
        assert_eq!(heard, second);
    }

    /// The recording stays on its microphone: never another one, never
    /// moved; the playback is linked to nothing of it.
    #[test]
    fn streams_apart() {
        let argv = recorder("alsa_input.usb").resolved().argv;
        let at = argv.iter().position(|arg| arg == "-P").unwrap();
        assert!(argv[at + 1].contains(super::super::PINNED), "{argv:?}");
        assert!(argv.contains(&String::from("alsa_input.usb")), "{argv:?}");
        let argv = player().resolved().argv;
        assert!(
            !argv
                .iter()
                .any(|arg| arg == "--target" || arg.contains("link-group")),
            "{argv:?}"
        );
    }
}
