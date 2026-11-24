//! What `pw-top --batch-mode` measured of a node: the dropouts of its graph,
//! the load of its cycle and the format it runs at.
//!
//! In batch mode pw-top prints a table per refresh, each under the header
//! `S   ID  QUANT   RATE    WAIT    BUSY   W/Q   B/Q  ERR FORMAT           NAME`.
//! A refresh comes once a second and whenever the graph changes, so the
//! first tables come before any measurement: rows of nodes being created,
//! then a driver row with quantum and rate 0. Only a row whose driver has a
//! quantum and a rate carries a measurement.
//!
//! The first nine columns hold no spaces. FORMAT is printed `%16.16s`, after
//! one space, and NAME follows one space later, behind ` + ` (or ` = ` for
//! an asynchronous node) when the node follows a driver (`print_node` in
//! PipeWire's `src/tools/pw-top.c`).

/// One row of a pw-top table.
struct Row<'a> {
    name: &'a str,
    /// Whether the node drives its graph, rather than following the driver
    /// listed above it.
    driver: bool,
    quantum: u64,
    rate: u64,
    /// WAIT over QUANT; for a driver the time its graph takes over the time
    /// it has, which JACK tools call the DSP load. `None` for `---`, `+++`
    /// and `???`.
    wait_over_quantum: Option<f64>,
    /// Xruns and errors since the node started.
    errors: u64,
    /// Sample format, channels and rate, as `S32LE 2 48000`; empty while the
    /// node is not running.
    format: &'a str,
}

/// The table header's start.
const HEADER: &str = "S   ID  QUANT";

/// A row of `line`, or `None` for a header or anything else.
fn row(line: &str) -> Option<Row<'_>> {
    let mut rest = line;
    let mut columns = [""; 9];
    for column in &mut columns {
        rest = rest.trim_start_matches(' ');
        let end = rest.find(' ')?;
        (*column, rest) = rest.split_at(end);
    }
    let [
        _state,
        _id,
        quantum,
        rate,
        _wait,
        _busy,
        wait_over_quantum,
        _,
        errors,
    ] = columns;
    // One space, FORMAT in 16 columns, one space, then the follower's mark.
    let format = rest.get(1..17)?.trim();
    let name = rest.get(18..)?;
    let (driver, name) = match name
        .strip_prefix(" + ")
        .or_else(|| name.strip_prefix(" = "))
    {
        Some(name) => (false, name),
        None => (true, name),
    };
    Some(Row {
        name,
        driver,
        quantum: quantum.parse().ok()?,
        rate: rate.parse().ok()?,
        wait_over_quantum: wait_over_quantum.parse().ok(),
        errors: errors.parse().ok()?,
        format,
    })
}

/// What pw-top measured of one node over its run.
#[derive(Debug, PartialEq)]
pub struct Measurement {
    /// The node's error count in the first table that measured it.
    pub first_errors: u64,
    /// Its error count in the last one.
    pub last_errors: u64,
    /// The load of its graph in the last table, in whole percent: its
    /// driver's WAIT over QUANT.
    pub load_percent: Option<u32>,
    /// Sample format, channels and rate, as pw-top prints them.
    pub format: String,
}

impl Measurement {
    /// Dropouts while pw-top ran. A count lower than the first one is a
    /// node that started again, so none are counted.
    pub fn new_errors(&self) -> u64 {
        self.last_errors.saturating_sub(self.first_errors)
    }
}

/// The measurement of node `name` (its `node.name`) in pw-top's `output`,
/// `None` when no table measured it.
pub fn measure(output: &str, name: &str) -> Option<Measurement> {
    let mut found: Option<Measurement> = None;
    let mut driver: Option<Row<'_>> = None;
    for line in output.lines() {
        if line.starts_with(HEADER) {
            driver = None;
            continue;
        }
        let Some(row) = row(line) else { continue };
        if row.driver {
            if row.name == name {
                found = measured(found, &row, &row);
            }
            driver = Some(row);
        } else if row.name == name
            && let Some(driver) = &driver
        {
            found = measured(found, &row, driver);
        }
    }
    found
}

/// `found` updated with `row`, which `driver` drives (itself, for a
/// driver), when the driver has a quantum and a rate to measure against.
fn measured(found: Option<Measurement>, row: &Row<'_>, driver: &Row<'_>) -> Option<Measurement> {
    if driver.quantum == 0 || driver.rate == 0 {
        return found;
    }
    Some(Measurement {
        first_errors: found.map_or(row.errors, |found| found.first_errors),
        last_errors: row.errors,
        // A float cast saturates: no load pw-top prints overflows it.
        load_percent: driver
            .wait_over_quantum
            .map(|load| (load * 100.0).round() as u32),
        format: row.format.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured with `pw-top --batch-mode --iterations 4` on a desktop with
    /// PipeWire 1.6.10: an HDA card playing a browser, a USB microphone
    /// recorded by a noise filter. The first table is every node being
    /// created; in the second the card runs before any measurement (quantum
    /// and rate 0, W/Q `???`).
    const DESKTOP: &str = include_str!("../../tests/pw-top/desktop.txt");

    /// Captured with `pw-top --batch-mode --iterations 5` in
    /// `scripts/audio-session.sh --fixtures`, PipeWire 1.6.10: a null sink
    /// `qa_sink` driving `pw-loopback` (`qa_loop`, `qa_loop.out`) and an
    /// asynchronous `pw-cat` that plays into the loopback, with the
    /// loopback's process stopped (`kill -STOP`) before pw-top started. The
    /// stopped follower misses every cycle and the driver waits the whole
    /// quantum.
    const STALLED: &str = include_str!("../../tests/pw-top/stalled-follower.txt");

    /// A case: what it shows, the node, and the error counts of the first
    /// and last tables with a measurement, the last load and the format,
    /// read off the fixture by eye.
    type Case = (
        &'static str,
        &'static str,
        Option<(u64, u64, Option<u32>, &'static str)>,
    );

    fn assert_measured(output: &str, cases: &[Case]) {
        for (case, name, expected) in cases {
            let found = measure(output, name).map(|found| {
                (
                    found.first_errors,
                    found.last_errors,
                    found.load_percent,
                    found.format,
                )
            });
            let expected = expected
                .map(|(first, last, load, format)| (first, last, load, String::from(format)));
            assert_eq!(found, expected, "{case}");
        }
    }

    #[test]
    fn desktop_measurements() {
        assert_measured(
            DESKTOP,
            &[
                (
                    "card that drives its graph, before and during measurement",
                    "alsa_output.pci-0000_00_1f.3.analog-stereo",
                    Some((24, 24, Some(0), "S32LE 2 48000")),
                ),
                (
                    "microphone with xruns in the past",
                    "alsa_input.usb-AKG_C44-USB_Microphone_AKG_C44-USB_Microphone-00.analog-stereo",
                    Some((85, 85, Some(49), "S24LE 2 48000")),
                ),
                (
                    "follower of the card, name with a space",
                    "Google Chrome",
                    Some((0, 0, Some(0), "F32LE 2 48000")),
                ),
                (
                    "suspended device",
                    "alsa_output.pci-0000_01_00.1.hdmi-stereo",
                    None,
                ),
                ("no such node", "alsa_output.gone", None),
            ],
        );
    }

    #[test]
    fn stalled_graph_measurements() {
        assert_measured(
            STALLED,
            &[
                (
                    "driver of a stalled graph",
                    "qa_sink",
                    Some((0, 0, Some(100), "F32P 2 48000")),
                ),
                (
                    "stalled follower",
                    "qa_loop",
                    Some((11, 80, Some(100), "F32P 2 0")),
                ),
                (
                    "asynchronous follower",
                    "pw-cat",
                    Some((0, 0, Some(100), "F32LE 2 48000")),
                ),
            ],
        );
    }

    #[test]
    fn restarted_node_counts_no_new_errors() {
        let growing = Measurement {
            first_errors: 11,
            last_errors: 80,
            load_percent: None,
            format: String::new(),
        };
        assert_eq!(growing.new_errors(), 69);
        let restarted = Measurement {
            first_errors: 80,
            last_errors: 2,
            ..growing
        };
        assert_eq!(restarted.new_errors(), 0);
    }

    /// Truncated, garbled or foreign lines are no rows, and none panics.
    #[test]
    fn foreign_lines_ignored() {
        let lines = [
            "",
            "S   ID  QUANT   RATE    WAIT    BUSY   W/Q   B/Q  ERR FORMAT           NAME ",
            "R   78   1024  48000  38.5us 322.2us  0.00  0.02   24",
            "R   78   1024  48000  38.5us 322.2us  0.00  0.02   24    S32LE 2 4",
            "R   78   many  48000  38.5us 322.2us  0.00  0.02   24    S32LE 2 48000 x",
            "R   78   1024  48000  38.5us 322.2us  0.00  0.02   -1    S32LE 2 48000 x",
            "Ignoring profiler 7: already attached",
            "R   78   1024  48000  38.5us 322.2us  0.00  0.02   24 ççççççççççççççççççç x",
        ];
        for line in lines {
            assert!(row(line).is_none(), "{line:?}");
        }
    }
}
