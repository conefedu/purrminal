use std::collections::BTreeSet;
use std::panic::{catch_unwind, UnwindSafe};

const MAX_DEVICES: usize = 256;
const MAX_PATH_BYTES: usize = 4096;

/// No path, hardware identifier or platform-specific error is exposed to callers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("serial device discovery unavailable")]
pub struct ScanError;

/// List local serial device paths, without opening a port. The OS query can
/// block; call it on a worker, not the UI thread. An empty result is not an error.
///
/// At most the first 256 distinct, displayable names in bytewise sort order
/// are returned. A name is never truncated, normalized, or resolved to a
/// different path. Manual entry does not depend on discovery.
pub fn scan_devices() -> Result<Vec<String>, ScanError> {
    scan_with(|| {
        serialport::available_ports().map(|ports| ports.into_iter().map(|port| port.port_name))
    })
}

fn scan_with<I, E>(
    enumerate: impl FnOnce() -> Result<I, E> + UnwindSafe,
) -> Result<Vec<String>, ScanError>
where
    I: IntoIterator<Item = String>,
{
    // serialport 4.10.1's no-libudev Linux backend uses expect() on the
    // sysfs class directory. Missing sysfs is a scan failure, not a blank
    // list or a worker that never delivers its completion.
    let names = catch_unwind(enumerate)
        .map_err(|_| ScanError)?
        .map_err(|_| ScanError)?;
    let mut kept = BTreeSet::new();
    for name in names {
        // The backend converts some OS strings lossily. Don't offer a path
        // containing a replacement character as if it were the original.
        if name.len() > MAX_PATH_BYTES
            || name.trim().is_empty()
            || name.chars().any(|c| {
                c.is_control()
                    || matches!(c, '\u{fffd}' | '\u{2028}' | '\u{2029}')
                    // Invisible bidi controls can disguise the chosen path.
                    || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}'
                        | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            continue;
        }
        if kept.insert(name) && kept.len() > MAX_DEVICES {
            kept.pop_last();
        }
    }
    Ok(kept.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(paths: &[&str]) -> Vec<String> {
        scan_with(|| Ok::<_, ()>(paths.iter().copied().map(str::to_owned))).unwrap()
    }

    #[test]
    fn an_empty_scan_is_not_an_error_and_backend_details_stay_private() {
        assert_eq!(list(&[]), Vec::<String>::new());
        let failure = scan_with(|| Err::<Vec<String>, _>("sensitive backend details")).unwrap_err();
        assert_eq!(failure.to_string(), "serial device discovery unavailable");
        assert_eq!(format!("{failure:?}"), "ScanError");
    }

    #[test]
    fn a_panicking_backend_is_a_completed_scan_error() {
        let result = scan_with(|| -> Result<Vec<String>, ()> { panic!("sysfs missing") });
        assert_eq!(result, Err(ScanError));
    }

    #[test]
    fn sorts_and_deduplicates_without_rewriting_device_identity() {
        let input = [
            "COM8", "/dev/tty.é", "/dev/tty.e\u{301}", "COM8",
            "com8", " 机架 / 甲 ", r"\\.\COM12", "/dev/cu.USB + A",
        ];
        assert_eq!(list(&input), [
            " 机架 / 甲 ", "/dev/cu.USB + A", "/dev/tty.e\u{301}", "/dev/tty.é",
            "COM8", r"\\.\COM12", "com8",
        ]);
    }

    #[test]
    fn refuses_unrepresentable_and_oversize_names_without_displaying_a_modified_path() {
        let maximum = "甲".repeat((MAX_PATH_BYTES - 1) / 3) + "x";
        let too_long = maximum.clone() + "!";
        assert_eq!(maximum.len(), MAX_PATH_BYTES);
        let paths = ["", "　 ", "a\nb", "a\0b", "a\u{fffd}b", "a\u{2028}b",
            "a\u{202e}b", "a\u{2066}b", &too_long, &maximum];
        assert_eq!(list(&paths), [maximum]);
        assert_eq!(list(&["/dev/tty.שלום"]), ["/dev/tty.שלום"]);
    }

    #[test]
    fn cap_is_applied_to_sorted_unique_names_independently_of_enumeration_order() {
        let input: Vec<_> = (0..MAX_DEVICES + 8).map(|i| format!("test-{i:04}")).collect();
        let expected = &input[..MAX_DEVICES];
        let forward = scan_with(|| Ok::<_, ()>(input.iter().cloned())).unwrap();
        let reverse = scan_with(|| {
            Ok::<_, ()>(input.iter().rev().chain(input.iter().rev()).cloned())
        }).unwrap();
        assert_eq!(forward, expected);
        assert_eq!(reverse, expected);
    }
}
