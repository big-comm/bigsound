#!/bin/bash
# audio-session.sh: run any command against a private PipeWire + WirePlumber
# session with synthetic devices, so audio tests never touch the sound of the
# person using the machine. Taken from BigDesktop's harness of the same name.
#
# A test that shares `XDG_RUNTIME_DIR` with the real session moves the
# machine's real volume while somebody is working on it.
#
# **The hardware monitors are off, and that is the point.** A second WirePlumber
# with `hardware.audio` enabled would open the same ALSA cards as the live
# session and fight it for them. The profile below inherits `main` and disables
# audio, bluetooth and video capture, so this session owns nothing physical: the
# only devices in it are the ones `--fixtures` creates.
#
# Usage: scripts/audio-session.sh [--fixtures] <command> [args…]
#        scripts/audio-session.sh --fixtures wpctl status
#        scripts/audio-session.sh --fixtures cargo test -p bigsound-audio --test live_session -- --ignored
# Exit: the command's exit code, 2 on missing deps.
set -Eeuo pipefail

fixtures=0
if [[ ${1:-} == --fixtures ]]; then
	fixtures=1
	shift
fi

for tool in pipewire wireplumber pw-cli; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "SKIP audio-session: $tool is not installed." >&2
		exit 2
	fi
done
if [[ $# -lt 1 ]] || ! command -v "$1" >/dev/null 2>&1; then
	echo "usage: audio-session.sh [--fixtures] <command> [args…]" >&2
	exit 2
fi
if [[ $fixtures == 1 ]]; then
	for tool in pw-loopback pactl pipewire-pulse; do
		if ! command -v "$tool" >/dev/null 2>&1; then
			echo "SKIP audio-session: --fixtures needs $tool." >&2
			exit 2
		fi
	done
fi

exec 3<&0

# Terse: this stands in for XDG_RUNTIME_DIR and socket paths under it have to
# fit 108 bytes.
runtime_dir="$(mktemp -d "${TMPDIR:-/tmp}/ba.XXXXXX")"
chmod 700 "$runtime_dir"

cleanup() {
	# Reverse order of starting: the command, then the clients before the
	# daemon that serves them.
	for pid in "${command_pid:-}" "${mic_pid:-}" "${hdmi_pid:-}" "${speakers_pid:-}" "${pulse_pid:-}" \
		"${wireplumber_pid:-}" "${pipewire_pid:-}" "${bus_pid:-}"; do
		if [[ -n "$pid" ]]; then
			kill "$pid" 2>/dev/null || true
			wait "$pid" 2>/dev/null || true
		fi
	done
	rm -rf "$runtime_dir"
}
# TERM and INT as well as EXIT, and the command runs in the background below for
# the same reason: bash defers a trap until the foreground child finishes, so a
# session with `sleep 900` in front would ignore the signal meant to tear it
# down and leave a daemon behind.
# A signal ends the script with its status, through the one EXIT cleanup,
# rather than returning into the setup or the wait after the teardown.
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# A private session bus with an empty servicedir: WirePlumber asks for
# `org.freedesktop.ReserveDevice1` and for BlueZ, and neither may reach the real
# session. Nothing here is activatable, which is the baseline a test needs.
mkdir -p "$runtime_dir/services"
cat >"$runtime_dir/session.conf" <<EOF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=$runtime_dir</listen>
  <servicedir>$runtime_dir/services</servicedir>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF
DBUS_SESSION_BUS_ADDRESS="$(dbus-daemon --fork --config-file="$runtime_dir/session.conf" \
	--print-address --print-pid=3 3>"$runtime_dir/bus.pid")"
export DBUS_SESSION_BUS_ADDRESS
bus_pid="$(<"$runtime_dir/bus.pid")"

export XDG_RUNTIME_DIR="$runtime_dir"
# Every client of this session, the command's included, reaches its daemons
# and no other: an inherited remote, runtime directory or Pulse server would
# name the person's own session.
unset PIPEWIRE_REMOTE PULSE_RUNTIME_PATH
export PIPEWIRE_RUNTIME_DIR="$runtime_dir"
export PULSE_SERVER="unix:$runtime_dir/pulse/native"
export XDG_CONFIG_HOME="$runtime_dir/config"
export XDG_STATE_HOME="$runtime_dir/state"
mkdir -p "$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d" "$XDG_STATE_HOME"

# The profile that owns no hardware. A fragment rather than a replacement config:
# `-c` would drop the component list the distribution ships, and then the session
# manager has no policy at all.
cat >"$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d/50-test-profile.conf" <<'EOF'
wireplumber.profiles = {
  bigsound-test = {
    inherits = [ main ]

    hardware.audio = disabled
    hardware.bluetooth = disabled
    hardware.video-capture = disabled
  }
}
EOF

pipewire >"$runtime_dir/pipewire.log" 2>&1 &
pipewire_pid=$!

# Wait for the daemon's socket (max ~10s).
for ((attempt = 0; attempt < 100; attempt++)); do
	[[ -S "$runtime_dir/pipewire-0" ]] && break
	sleep 0.1
done
if [[ ! -S "$runtime_dir/pipewire-0" ]]; then
	# 1, not 2: the tool was found and then failed to come up. Reporting that as
	# "not applicable" would turn every audio test into a silent pass.
	echo "FAIL audio-session: the private pipewire socket never appeared" >&2
	exit 1
fi

wireplumber --profile=bigsound-test >"$runtime_dir/wireplumber.log" 2>&1 &
wireplumber_pid=$!

if [[ $fixtures == 1 ]]; then
	pipewire-pulse >"$runtime_dir/pipewire-pulse.log" 2>&1 &
	pulse_pid=$!
	for ((attempt = 0; attempt < 100; attempt++)); do
		pactl info >/dev/null 2>&1 && break
		sleep 0.1
	done
	if ! pactl info >/dev/null 2>&1; then
		echo "FAIL audio-session: pipewire-pulse never answered" >&2
		exit 1
	fi

	# Two outputs and one input, named so a test can assert on them without
	# knowing this machine, and all three built with the same tool.
	#
	# `pw-loopback` rather than pactl's `module-null-sink`, and that is not
	# taste: pactl's module parser splits arguments on whitespace and neither
	# `device.description='Test Speakers'` nor `device.description=Test\ Speakers`
	# survives it: both arrive as the description "Test", measured. `pw-loopback`
	# reads SPA-JSON, where `key="two words"` is simply right. One escaping rule
	# in the file beats two.
	#
	# Each sink gets a monitor for free, which is what the capture classifier has
	# to tell apart from a real source: hence the third fixture, a source that is
	# a source. Nothing lingers: every node dies with its process.
	#
	# `node.autoconnect=false` on the far end of every loopback, and it is load
	# bearing: without it the policy connects each loopback's other side to the
	# default device, the fixtures wire themselves into each other, and "Test HDMI"
	# reads as in use with no player anywhere.
	pw-loopback \
		--capture-props='media.class=Audio/Sink node.name=test_speakers node.description="Test Speakers"' \
		--playback-props='node.name=test.speakers.out node.passive=true node.autoconnect=false' \
		>"$runtime_dir/speakers.log" 2>&1 &
	speakers_pid=$!
	pw-loopback \
		--capture-props='media.class=Audio/Sink node.name=test_hdmi node.description="Test HDMI"' \
		--playback-props='node.name=test.hdmi.out node.passive=true node.autoconnect=false' \
		>"$runtime_dir/hdmi.log" 2>&1 &
	hdmi_pid=$!
	pw-loopback \
		--capture-props='node.name=test.mic.capture node.passive=true node.autoconnect=false' \
		--playback-props='media.class=Audio/Source node.name=test_mic node.description="Test Microphone"' \
		>"$runtime_dir/mic.log" 2>&1 &
	mic_pid=$!

	# Wait for all three before handing the session over. Without this the first
	# command can run against a graph that is still filling, and
	# `pactl list short sinks` comes back empty once in three runs.
	for ((attempt = 0; attempt < 100; attempt++)); do
		nodes="$(pw-cli ls Node 2>/dev/null || true)"
		if [[ $nodes == *test_speakers* && $nodes == *test_hdmi* && $nodes == *test_mic* ]]; then
			break
		fi
		sleep 0.1
	done
	if [[ $nodes != *test_speakers* || $nodes != *test_hdmi* || $nodes != *test_mic* ]]; then
		echo "FAIL audio-session: the fixture nodes never appeared" >&2
		exit 1
	fi

	# The default is asked for until it is answered, because a node existing in
	# the graph does not mean pipewire-pulse has finished adopting it: setting the
	# default too early fails with "Not supported" and the session hands over with
	# no default at all (measured: twice in three runs).
	for ((attempt = 0; attempt < 50; attempt++)); do
		pactl set-default-sink test_speakers 2>/dev/null || true
		[[ "$(pactl get-default-sink 2>/dev/null)" == test_speakers ]] && break
		sleep 0.1
	done
	if [[ "$(pactl get-default-sink 2>/dev/null)" != test_speakers ]]; then
		echo "FAIL audio-session: the fixture default sink never took" >&2
		exit 1
	fi
fi

# Two jobs: it tells the command it is inside a private session, the only place
# an audio test may run, and it names the daemon by a pid this script recorded,
# so a test can restart PipeWire under itself without hunting for a process.
export AUDIO_SESSION_PIPEWIRE_PID="$pipewire_pid"

# The pid is on the line because getting it wrong is how this session leaks:
# started in the background, `$!` is whatever wrapper ran the script (`nohup`,
# `setsid`, a subshell forked for a redirection), and killing that leaves the
# script orphaned with its daemons alive. This is the pid to signal.
echo "audio-session: private session at $runtime_dir (pid $$)" >&2
# The caller's standard input, which bash would replace with /dev/null for a
# command in the background.
"$@" <&3 &
command_pid=$!
# `wait` rather than running it in front: bash cannot act on a signal while a
# foreground child is running, and `set -e` hands the command's exit code on
# from here, so nothing is lost by stepping aside.
wait "$command_pid"
