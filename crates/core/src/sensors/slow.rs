//! Sensors that are not free to read, read every few seconds.
//!
//! The last value of each file is kept here, for the Sensors and the Disks
//! collector alike: both show a drive's temperature, and the drive is asked
//! once.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// A SATA drive's temperature (drivetemp). Each read is a SMART command,
/// which starts some hard disks' wait before they spin down over again: read
/// once a minute they would never sleep (the kernel's drivetemp documentation
/// names one). So a hard disk is asked only after it was used ([`activity`]).
pub const DRIVETEMP: Duration = Duration::from_secs(60);

/// An NVMe drive's: each read makes the drive answer with its SMART log,
/// for which it has to leave its low-power state, and takes milliseconds.
pub const NVME: Duration = Duration::from_secs(10);

/// A battery's: the laptop's embedded controller answers, in tens of
/// milliseconds on some machines.
pub const BATTERY: Duration = Duration::from_secs(10);

/// Light, air temperature and the like: often behind a sensor hub that is
/// powered up for the reading.
pub const AMBIENT: Duration = Duration::from_secs(5);

/// What the firmware answers: a Wi-Fi card's own temperature, and the thermal
/// zones of a laptop's ACPI tables, whose code the kernel runs for each
/// reading. A third of a millisecond each, and they change slowly.
pub const FIRMWARE: Duration = Duration::from_secs(5);

/// How often a drive with this hwmon driver is asked.
pub fn drive(driver: &str) -> Duration {
    match driver {
        "drivetemp" => DRIVETEMP,
        _ => NVME,
    }
}

/// How long a caller waits for a device to answer. One that takes longer (a
/// disk that spins up, a drive that fails) answers on a thread of its own,
/// and only its own value is missing meanwhile.
const WAIT: Duration = Duration::from_millis(100);

/// One file's last reading.
#[derive(Default)]
struct Reading {
    /// When the last one ended, and what it gave.
    last: Option<(Instant, Option<String>)>,
    /// Since when the device is being asked.
    asking: Option<Instant>,
    /// When someone last wanted to know.
    wanted: Option<Instant>,
    /// What the disk had done when it was last asked (see [`activity`]).
    activity: Option<String>,
}

impl Reading {
    /// The last value, while it is not older than `age`.
    fn within(&self, age: Duration) -> Option<Option<String>> {
        let (at, value) = self.last.as_ref()?;
        (at.elapsed() < age).then(|| value.clone())
    }
}

type Readings = HashMap<PathBuf, Reading>;

static READINGS: OnceLock<Mutex<Readings>> = OnceLock::new();
/// Told whenever a device has answered.
static ANSWERED: Condvar = Condvar::new();

fn readings() -> MutexGuard<'static, Readings> {
    READINGS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// The file's text, read again when the last reading is older than `every`.
///
/// The file is read on a thread of its own and never under the lock: a drive
/// that does not answer must not hold up the other drives' readings, nor the
/// collector that asks.
pub fn text(path: &Path, every: Duration) -> Option<String> {
    if every.is_zero() {
        return super::read_trimmed(path);
    }
    let started = Instant::now();
    let mut all = readings();
    loop {
        // Looked up again after each wait: another page may have had the file
        // forgotten meanwhile, and then it is asked anew.
        let reading = all.entry(path.to_path_buf()).or_default();
        reading.wanted = Some(Instant::now());
        if let Some(value) = reading.within(every) {
            return value;
        }
        let since = match reading.asking {
            Some(since) => since,
            None => {
                let did = activity(path, every);
                // A hard disk nobody used since: asking would keep it from
                // sleeping.
                if did.is_some() && did == reading.activity && reading.last.is_some() {
                    return reading.within(2 * every).flatten();
                }
                let now = Instant::now();
                if !ask(path, now) {
                    return None;
                }
                reading.activity = did;
                reading.asking = Some(now);
                // Files of devices that are gone are asked for no more.
                all.retain(|_, r| {
                    r.asking.is_some() || r.wanted.is_some_and(|at| at.elapsed() < 2 * DRIVETEMP)
                });
                now
            }
        };
        let left = WAIT.saturating_sub(since.elapsed().max(started.elapsed()));
        if left.is_zero() {
            return all.get(path)?.within(2 * every).flatten();
        }
        all = ANSWERED
            .wait_timeout(all, left)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

/// Read the file at `path` on a new thread, and keep what it gives. `since`
/// names this reading. `false` when there is no thread to be had.
fn ask(path: &Path, since: Instant) -> bool {
    let file = path.to_path_buf();
    let read = move || {
        let value = super::read_trimmed(&file);
        // Forgotten meanwhile: it may have been another device's.
        if let Some(reading) = readings()
            .get_mut(&file)
            .filter(|r| r.asking == Some(since))
        {
            reading.last = Some((Instant::now(), value));
            reading.asking = None;
        }
        ANSWERED.notify_all();
    };
    let started = std::thread::Builder::new()
        .name("tv-slow-sensor".into())
        .spawn(read);
    if let Err(error) = &started {
        tracing::debug!(%error, "no thread to read a sensor");
    }
    started.is_ok()
}

/// What the hard disk behind a drivetemp sensor has read and written, which
/// the kernel tells without asking the disk; `None` for everything else.
/// Reading the temperature is not in it.
fn activity(path: &Path, every: Duration) -> Option<String> {
    if every != DRIVETEMP {
        return None;
    }
    let disk = std::fs::read_dir(path.parent()?.join("device/block"))
        .ok()?
        .flatten()
        .next()?
        .path();
    let spins = super::read_trimmed(&disk.join("queue/rotational"))? == "1";
    spins.then(|| super::read_trimmed(&disk.join("stat")))?
}

/// Thousandths of a degree, as hwmon gives them, in °C.
pub fn milli(path: &Path, every: Duration) -> Option<f32> {
    let value: i64 = text(path, every)?.parse().ok()?;
    Some(value as f32 / 1000.0)
}

/// Another device may be behind this file now: read it afresh.
pub fn forget(path: &Path) {
    readings().remove(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_file_is_read_once_in_a_while() {
        let path = std::env::temp_dir().join(format!("tuxvitals-slow-{}", std::process::id()));
        std::fs::write(&path, "41000\n").unwrap();
        assert_eq!(milli(&path, NVME), Some(41.0));
        std::fs::write(&path, "50000\n").unwrap();
        assert_eq!(milli(&path, NVME), Some(41.0));
        assert_eq!(milli(&path, Duration::ZERO), Some(50.0));
        forget(&path);
        assert_eq!(milli(&path, NVME), Some(50.0));
        std::fs::remove_file(&path).unwrap();
    }

    /// A named pipe nobody writes to: reading it hangs, like a drive that does
    /// not answer.
    fn stuck(path: &Path) {
        let made = std::process::Command::new("mkfifo").arg(path).status();
        assert!(made.unwrap().success());
    }

    #[test]
    fn a_device_that_does_not_answer_holds_up_no_other() {
        let dir = std::env::temp_dir().join(format!("tuxvitals-stuck-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (bad, good) = (dir.join("bad"), dir.join("good"));
        stuck(&bad);
        std::fs::write(&good, "41000\n").unwrap();
        let started = Instant::now();
        assert_eq!(milli(&bad, NVME), None);
        // Waited for once, not by everyone who asks.
        for _ in 0..20 {
            assert_eq!(milli(&bad, NVME), None);
        }
        assert_eq!(milli(&good, NVME), Some(41.0));
        assert!(started.elapsed() < Duration::from_secs(2));
        // It answers at last.
        std::fs::write(&bad, "39000\n").unwrap();
        let answered = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            milli(&bad, NVME) == Some(39.0)
        });
        assert!(answered);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_forgotten_while_it_is_waited_for_is_asked_anew() {
        let path = std::env::temp_dir().join(format!("tuxvitals-forgot-{}", std::process::id()));
        std::fs::write(&path, "41000\n").unwrap();
        let missed: usize = std::thread::scope(|scope| {
            let look = || {
                (0..300)
                    .filter(|_| {
                        forget(&path);
                        milli(&path, NVME).is_none()
                    })
                    .count()
            };
            let pages: Vec<_> = (0..4).map(|_| scope.spawn(look)).collect();
            pages.into_iter().map(|p| p.join().unwrap()).sum()
        });
        assert_eq!(missed, 0);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_hard_disk_is_asked_only_after_it_was_used() {
        let dir = std::env::temp_dir().join(format!("tuxvitals-idle-{}", std::process::id()));
        let disk = dir.join("device/block/sda");
        std::fs::create_dir_all(disk.join("queue")).unwrap();
        let path = dir.join("temp1_input");
        std::fs::write(disk.join("queue/rotational"), "1\n").unwrap();
        std::fs::write(disk.join("stat"), "10 0 80 5\n").unwrap();
        std::fs::write(&path, "35000\n").unwrap();
        assert_eq!(milli(&path, DRIVETEMP), Some(35.0));
        // `by` passes.
        let wait = |by: Duration| {
            let mut all = readings();
            let (at, _) = all.get_mut(&path).unwrap().last.as_mut().unwrap();
            *at = at.checked_sub(by).unwrap();
        };
        std::fs::write(&path, "36000\n").unwrap();
        wait(DRIVETEMP);
        assert_eq!(milli(&path, DRIVETEMP), Some(35.0), "left alone");
        wait(DRIVETEMP);
        assert_eq!(milli(&path, DRIVETEMP), None, "too old to show");
        std::fs::write(disk.join("stat"), "11 0 88 6\n").unwrap();
        assert_eq!(milli(&path, DRIVETEMP), Some(36.0), "used again");
        // An SSD has nothing to spin down.
        std::fs::write(disk.join("queue/rotational"), "0\n").unwrap();
        std::fs::write(&path, "37000\n").unwrap();
        wait(DRIVETEMP);
        assert_eq!(milli(&path, DRIVETEMP), Some(37.0));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
