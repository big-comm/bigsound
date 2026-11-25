//! Reading a headphone correction from an Equalizer APO configuration, the
//! `ParametricEQ.txt` autoeq.app exports for a headphone model:
//!
//! ```text
//! Preamp: -6.2 dB
//! Filter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.70
//! Filter 2: ON PK Fc 2512 Hz Gain -3.1 dB Q 1.41
//! ```
//!
//! The file comes from outside, so it is read bounded ([`FILE_LIMIT`]) and
//! every value is checked against what the correction label plays. Comment
//! lines (`#`), blank lines, a byte order mark and CRLF line ends are
//! accepted; so are filters `OFF`, which are skipped. At most one `Preamp`
//! line and [`FILTERS_LIMIT`] filters of kind `PK`, `LSC` or `HSC` (`LS` and
//! `HS` with a Q, the same filters), each with `Fc`, `Gain` and `Q`. Any
//! other command or filter kind is refused with the line it is on: a
//! `Channel` or `Include` line, for instance, would change what the filters
//! below it mean.

use crate::Error;
use crate::correction::{FILTERS_LIMIT, Filter, FilterKind, Headphone, NAME_LIMIT, within};
use big_eq::correction::{FREQ_HZ, GAIN_DB, PREAMP_DB, Q};
use std::path::Path;

/// The largest file read: a file of ten filters is about 400 bytes.
pub const FILE_LIMIT: usize = 64 * 1024;

/// The name autoeq.app ends its file names with.
const AUTOEQ_SUFFIX: &str = " ParametricEQ";

/// The correction in `text`, named `name`.
///
/// # Errors
///
/// [`Error::Refused`], naming the line, for anything the format holds that
/// BigSound does not play, a value out of range, more than
/// [`FILTERS_LIMIT`] filters, or a file with no `Preamp` or filter.
pub fn parse(name: &str, text: &str) -> Result<Headphone, Error> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut preamp = None;
    let mut filters = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let refuse = |why: String| Error::Refused(format!("line {number}: {why}"));
        let (command, rest) = line
            .split_once(':')
            .ok_or_else(|| refuse("not a Preamp or Filter line".into()))?;
        let command = command.trim();
        if command.eq_ignore_ascii_case("preamp") {
            if preamp.is_some() {
                return Err(refuse("a second Preamp line".into()));
            }
            preamp = Some(read_preamp(rest).map_err(refuse)?);
        } else if is_filter_command(command) {
            if let Some(filter) = read_filter(rest).map_err(refuse)? {
                if filters.len() == FILTERS_LIMIT {
                    return Err(refuse(format!(
                        "more than {FILTERS_LIMIT} filters; BigSound plays at most {FILTERS_LIMIT}"
                    )));
                }
                filters.push(filter);
            }
        } else {
            return Err(refuse(format!(
                "'{}' is not supported; BigSound reads Preamp and Filter lines",
                printable_word(command)
            )));
        }
    }
    if preamp.is_none() && filters.is_empty() {
        return Err(Error::Refused(
            "no Preamp or Filter line: this is not an Equalizer APO parametric file".into(),
        ));
    }
    Ok(Headphone {
        name: name.to_string(),
        preamp_db: preamp.unwrap_or(0.0),
        filters,
        off: false,
    })
}

/// The correction in the file at `path`, named after the file (see
/// [`name_of`]).
///
/// # Errors
///
/// [`Error::Failed`] when it cannot be read; [`Error::Refused`] when it is
/// no regular file, is larger than [`FILE_LIMIT`], is not UTF-8, or as
/// [`parse`].
pub fn read(path: &Path) -> Result<Headphone, Error> {
    use big_os_kit::file_io::BigBoundedReadError;
    let bytes =
        big_os_kit::file_io::read_bounded(path, FILE_LIMIT as u64).map_err(|e| match e {
            BigBoundedReadError::Io(e) if e.kind() != std::io::ErrorKind::InvalidInput => {
                Error::Failed(format!("reading {}: {e}", path.display()))
            }
            refused => Error::Refused(format!(
                "{}: {refused}; an Equalizer APO file is a regular file of at most {} KiB",
                path.display(),
                FILE_LIMIT / 1024
            )),
        })?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| Error::Refused(format!("{} is not a text file", path.display())))?;
    parse(&name_of(path), text)
}

/// What a correction read from `path` is called: the file's name without
/// its extension and autoeq.app's " ParametricEQ", printable and at most
/// [`NAME_LIMIT`] bytes.
pub fn name_of(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = stem.strip_suffix(AUTOEQ_SUFFIX).unwrap_or(&stem);
    let mut name: String = stem.chars().filter(|c| !c.is_control()).collect();
    let mut end = name.len().min(NAME_LIMIT);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.truncate(end);
    let name = name.trim().to_string();
    if name.is_empty() {
        "Equalizer APO".to_string()
    } else {
        name
    }
}

/// `Filter`, or `Filter` and a number.
fn is_filter_command(command: &str) -> bool {
    let mut words = command.split_whitespace();
    let first = words
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("filter"));
    let number = match words.next() {
        None => true,
        Some(word) => word.parse::<u32>().is_ok() && words.next().is_none(),
    };
    first && number
}

/// At most 32 printable characters of `word`, for a message.
fn printable_word(word: &str) -> String {
    word.chars().filter(|c| !c.is_control()).take(32).collect()
}

/// A number of the file; `what` names it in the message.
fn number(word: Option<&str>, what: &str) -> Result<f64, String> {
    let word = word.ok_or_else(|| format!("{what} has no value"))?;
    let value: f64 = word
        .parse()
        .map_err(|_| format!("{what} '{}' is not a number", printable_word(word)))?;
    if value.is_finite() {
        Ok(value)
    } else {
        Err(format!("{what} is not a finite number"))
    }
}

/// Refuse `value` outside `control`'s range.
fn in_range(
    value: f64,
    control: big_bass::control::Control,
    what: &str,
    unit: &str,
) -> Result<f64, String> {
    if within(control, value) {
        Ok(value)
    } else {
        Err(format!(
            "{what} {value} {unit} is outside {} to {} {unit}",
            control.min, control.max
        ))
    }
}

/// `<gain> dB` after `Preamp:`.
fn read_preamp(rest: &str) -> Result<f64, String> {
    let mut words = rest.split_whitespace();
    let value = number(words.next(), "Preamp")?;
    match words.next() {
        None => {}
        Some(unit) if unit.eq_ignore_ascii_case("db") && words.next().is_none() => {}
        Some(_) => return Err("Preamp is a gain in dB".into()),
    }
    in_range(value, PREAMP_DB, "Preamp", "dB")
}

/// `ON <kind> Fc <f> Hz Gain <g> dB Q <q>` after `Filter:`; `None` for a
/// filter turned off.
fn read_filter(rest: &str) -> Result<Option<Filter>, String> {
    let mut words = rest.split_whitespace();
    match words.next() {
        Some(state) if state.eq_ignore_ascii_case("on") => {}
        Some(state) if state.eq_ignore_ascii_case("off") => return Ok(None),
        _ => return Err("a filter starts with ON or OFF".into()),
    }
    let kind_word = words.next().unwrap_or_default();
    let kind = match kind_word.to_ascii_uppercase().as_str() {
        "PK" => FilterKind::Peaking,
        "LSC" | "LS" => FilterKind::LowShelf,
        "HSC" | "HS" => FilterKind::HighShelf,
        _ => {
            return Err(format!(
                "filter kind '{}' is not supported; BigSound plays PK, LSC and HSC",
                printable_word(kind_word)
            ));
        }
    };
    let (mut freq, mut gain, mut q) = (None, None, None);
    while let Some(key) = words.next() {
        let slot = match key.to_ascii_lowercase().as_str() {
            "fc" => &mut freq,
            "gain" => &mut gain,
            "q" => &mut q,
            "hz" | "db" => continue,
            _ => {
                return Err(format!(
                    "'{}' is not supported in a filter; BigSound reads Fc, Gain and Q",
                    printable_word(key)
                ));
            }
        };
        if slot.is_some() {
            return Err(format!("{key} is given twice"));
        }
        *slot = Some(number(words.next(), key)?);
    }
    let missing = |what: &str| format!("the filter has no {what}");
    Ok(Some(Filter {
        kind,
        freq_hz: in_range(freq.ok_or_else(|| missing("Fc"))?, FREQ_HZ, "Fc", "Hz")?,
        q: in_range(q.ok_or_else(|| missing("Q"))?, Q, "Q", "")?,
        gain_db: in_range(gain.ok_or_else(|| missing("Gain"))?, GAIN_DB, "Gain", "dB")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file autoeq.app exports for one headphone, as published.
    const AUTOEQ: &str = "Preamp: -6.2 dB\n\
        Filter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.70\n\
        Filter 2: ON PK Fc 160 Hz Gain -2.3 dB Q 0.52\n\
        Filter 3: ON PK Fc 1406 Hz Gain 2.1 dB Q 1.73\n\
        Filter 4: ON PK Fc 2512 Hz Gain -3.1 dB Q 2.29\n\
        Filter 5: ON PK Fc 3637 Hz Gain 3.8 dB Q 3.18\n\
        Filter 6: ON PK Fc 5361 Hz Gain -4.4 dB Q 4.04\n\
        Filter 7: ON PK Fc 7193 Hz Gain 2.6 dB Q 5.53\n\
        Filter 8: ON PK Fc 8766 Hz Gain -1.9 dB Q 2.15\n\
        Filter 9: ON PK Fc 19584 Hz Gain -1.0 dB Q 0.74\n\
        Filter 10: ON HSC Fc 10000 Hz Gain -0.7 dB Q 0.70\n";

    #[test]
    fn autoeq_file_reads_whole() {
        let headphone = parse("HD 600", AUTOEQ).unwrap();
        assert_eq!(headphone.preamp_db, -6.2);
        assert_eq!(headphone.filters.len(), 10);
        assert_eq!(
            headphone.filters[0],
            Filter {
                kind: FilterKind::LowShelf,
                freq_hz: 105.0,
                q: 0.7,
                gain_db: 5.5
            }
        );
        assert_eq!(headphone.filters[9].kind, FilterKind::HighShelf);
        assert!(headphone.valid());
        // Windows line ends, a byte order mark, comments, blank lines,
        // lower case and a filter turned off read the same.
        let windows = format!(
            "\u{feff}# from autoeq.app\r\n\r\n{}filter: off pk fc 50 hz gain 3 db q 1\r\n",
            AUTOEQ.replace('\n', "\r\n")
        );
        assert_eq!(parse("HD 600", &windows).unwrap(), headphone);
        let short = parse("x", "Filter: ON LS Fc 100 Hz Gain 2 dB Q 0.7").unwrap();
        assert_eq!((short.preamp_db, short.filters.len()), (0.0, 1));
    }

    /// Each row: a file BigSound refuses, and a word its message names.
    #[test]
    fn hostile_files_are_refused() {
        let eleven = format!("{AUTOEQ}Filter 11: ON PK Fc 300 Hz Gain 1 dB Q 1\n");
        let table: &[(&str, &str)] = &[
            ("", "no Preamp"),
            ("# only a comment\n", "no Preamp"),
            (&eleven, "line 12"),
            ("Preamp: -3 dB\nPreamp: -3 dB", "second Preamp"),
            ("Preamp: NaN dB", "finite"),
            ("Preamp: inf dB", "finite"),
            ("Preamp: -45 dB", "outside"),
            ("Preamp: -3,5 dB", "not a number"),
            ("Filter 1: ON PK Fc 1e9 Hz Gain 3 dB Q 1", "Fc"),
            ("Filter 1: ON PK Fc 1000 Hz Gain 300 dB Q 1", "Gain"),
            ("Filter 1: ON PK Fc 1000 Hz Gain 3 dB Q 0", "Q"),
            ("Filter 1: ON PK Fc 1000 Hz Gain 3 dB", "no Q"),
            (
                "Filter 1: ON PK Fc 1000 Hz Fc 900 Hz Gain 3 dB Q 1",
                "twice",
            ),
            ("Filter 1: ON LP Fc 1000 Hz Q 0.7", "LP"),
            ("Filter 1: ON PK Fc 1000 Hz Gain 3 dB BW Oct 1", "BW"),
            ("Filter 1: MAYBE PK Fc 1000 Hz Gain 3 dB Q 1", "ON or OFF"),
            (
                "Channel: L\nFilter 1: ON PK Fc 1000 Hz Gain 3 dB Q 1",
                "'Channel'",
            ),
            ("Include: other.txt", "'Include'"),
            ("GraphicEQ: 20 0; 20000 0", "'GraphicEQ'"),
            ("Filter one: ON PK Fc 1000 Hz Gain 3 dB Q 1", "'Filter one'"),
            ("just some text", "not a Preamp"),
        ];
        for (text, word) in table {
            let error = parse("x", text).unwrap_err().to_string();
            assert!(error.contains(word), "{text:?}: {error}");
        }
    }

    #[test]
    fn file_past_the_limit_is_refused() {
        let dir = std::env::temp_dir().join(format!("bigsound-apo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let at_limit = dir.join("Sennheiser HD 600 ParametricEQ.txt");
        let mut text = AUTOEQ.to_string();
        text.push_str(&"#".repeat(FILE_LIMIT - text.len() - 1));
        text.push('\n');
        std::fs::write(&at_limit, &text).unwrap();
        assert_eq!(read(&at_limit).unwrap().name, "Sennheiser HD 600");
        let past = dir.join("past.txt");
        text.push('\n');
        std::fs::write(&past, &text).unwrap();
        assert!(matches!(read(&past), Err(Error::Refused(_))));
        let binary = dir.join("binary.txt");
        std::fs::write(&binary, [0xff, 0xfe, 0x00]).unwrap();
        assert!(matches!(read(&binary), Err(Error::Refused(_))));
        assert!(matches!(read(&dir), Err(Error::Refused(_))));
        let fifo = dir.join("fifo.txt");
        let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `fifo_name` is a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
        assert!(matches!(read(&fifo), Err(Error::Refused(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_are_printable_and_bounded() {
        let long = format!("{}é.txt", "a".repeat(NAME_LIMIT - 1));
        let table = [
            (
                "Sennheiser HD 600 ParametricEQ.txt",
                "Sennheiser HD 600".to_string(),
            ),
            ("my\u{1b}[2Jphones.txt", "my[2Jphones".to_string()),
            (" ParametricEQ.txt", "Equalizer APO".to_string()),
            (long.as_str(), "a".repeat(NAME_LIMIT - 1)),
        ];
        for (file, name) in table {
            assert_eq!(name_of(Path::new(file)), name, "{file}");
        }
    }
}
