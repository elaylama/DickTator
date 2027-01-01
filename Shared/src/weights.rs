//! One set of read-only weights per model. Each caller verifies its own
//! resources before asking for a shared instance. No file paths, user input,
//! decoder state or translation results belong here.
mod bytes;
pub(crate) use bytes::Bytes;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    path::Path,
    sync::{Arc, Mutex, OnceLock, Weak},
    thread,
    time::{Duration, Instant},
};

const WARM: Duration = Duration::from_secs(90);

/// An immutable, process-lifetime image. Cache only the identity of the
/// exact slice that passed verification, including its length and digest.
/// Never use this for files, mmap views or addresses borrowed from an FFI caller.
pub(crate) struct EmbeddedCheck(OnceLock<(&'static [u8], &'static str)>);

impl EmbeddedCheck {
    pub(crate) const fn new() -> Self {
        Self(OnceLock::new())
    }

    pub(crate) fn accepts(&self, data: &'static [u8], expected: &'static str) -> bool {
        if let Some(&(verified, digest)) = self.0.get()
            && expected == digest
            && std::ptr::eq(data, verified)
        {
            return true;
        }
        if format!("{:x}", Sha256::digest(data)) != expected {
            return false;
        }
        // A different valid slice may have won a concurrent initialization.
        // This caller has still verified its own bytes independently.
        let _ = self.0.set((data, expected));
        true
    }
}

/// Verify even a warm request against the caller's model directory. Retain
/// the exact verified bytes only on a cold load. Streaming the check avoids
/// allocating tens of MiB for every short clip, especially in batch imports.
pub(crate) fn verified_file(
    path: &Path,
    expected: &str,
    retain: bool,
    missing: &'static str,
    corrupt: &'static str,
) -> Result<Bytes, &'static str> {
    let file = File::open(path).map_err(|_| missing)?;
    let metadata = file.metadata().map_err(|_| corrupt)?;
    let size = metadata.len();
    if !metadata.is_file() || !(1..=bytes::MAX).contains(&size) {
        return Err(corrupt);
    }
    let mut digest = Sha256::new();
    let data = if retain {
        let bytes = Bytes::read(file, size, corrupt)?;
        digest.update(bytes.as_slice());
        bytes
    } else {
        // Batch imports recheck large files. Read in larger blocks only
        // during this request, keeping the same size bound and digest.
        let mut input = std::io::BufReader::with_capacity(128 * 1024, file.take(size + 1));
        let count = std::io::copy(&mut input, &mut digest).map_err(|_| corrupt)?;
        if count != size {
            return Err(corrupt);
        }
        Bytes::Borrowed(&[])
    };
    if format!("{:x}", digest.finalize()) != expected {
        return Err(corrupt);
    }
    Ok(data)
}

pub(crate) struct Weights<T>(Mutex<Slot<T>>);

struct Slot<T> {
    current: Weak<T>,
    until: Option<Instant>,
}

impl<T: Send + Sync + 'static> Weights<T> {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(Slot {
            current: Weak::new(),
            until: None,
        }))
    }

    /// Only the caller building a cold model retains the verified input. Concurrent
    /// requests stream their own checks while it initializes, even if the callers
    /// use different directories. A failed initialization never poisons the cache.
    pub(crate) fn get<V>(
        &'static self,
        verify: impl Fn(bool) -> Result<V, &'static str>,
        build: impl FnOnce(V) -> Result<T, &'static str>,
    ) -> Result<Arc<T>, &'static str> {
        let mut slot = match self.0.try_lock() {
            Ok(slot) if slot.current.strong_count() == 0 => slot,
            attempt => {
                // Hold any available model through the check, without holding
                // its lock. Only successful checks renew the idle timer.
                let current = attempt.ok().and_then(|s| s.current.upgrade());
                verify(false)?;
                let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(value) = current.or_else(|| slot.current.upgrade()) {
                    self.renew(&mut slot, &value);
                    return Ok(value);
                }
                // A competing load failed or expired. Recheck and retain the
                // exact bytes we decode instead of trusting the earlier read.
                slot
            }
        };
        let value = Arc::new(build(verify(true)?)?);
        slot.current = Arc::downgrade(&value);
        self.renew(&mut slot, &value);
        Ok(value)
    }

    fn renew(&'static self, slot: &mut Slot<T>, value: &Arc<T>) {
        if slot.until.replace(Instant::now() + WARM).is_none() {
            // One sleeper per active model, independent of the number of
            // callers. Losing it under resource pressure only loses warmth.
            let keep = Arc::clone(value);
            if thread::Builder::new()
                .name("studio-weights".into())
                .spawn(move || self.hold(keep))
                .is_err()
            {
                slot.until = None;
            }
        }
    }

    fn hold(&self, weights: Arc<T>) {
        loop {
            let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            if let Some(until) = slot.until
                && until > now
            {
                drop(slot);
                thread::sleep(until - now);
            } else {
                slot.until = None;
                break;
            }
        }
        // A long recording or an active dictation engine can still own the
        // weights. Keep the weak link so the next job can borrow them.
        drop(weights);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn embedded_verification_is_bound_to_the_slice_and_model() {
        static IMAGE: &[u8] = b"embedded speech data";
        let check = EmbeddedCheck::new();
        let digest: &'static str =
            Box::leak(format!("{:x}", Sha256::digest(IMAGE)).into_boxed_str());
        let copy = Vec::from(IMAGE).leak();
        assert!(!check.accepts(b"unverified", digest));
        assert!(check.0.get().is_none());
        assert!(check.accepts(IMAGE, digest));
        assert!(check.accepts(IMAGE, digest));
        assert!(!check.accepts(&IMAGE[..IMAGE.len() - 1], digest));
        assert!(!check.accepts(IMAGE, "other model"));
        assert!(!check.accepts(b"embedded speech datA", digest));
        assert!(!std::ptr::eq(IMAGE, copy));
        assert!(check.accepts(copy, digest));
    }

    #[test]
    fn warm_and_cold_reads_check_the_same_contents() {
        let path = std::env::temp_dir().join(format!("dicktator-weights-{}", std::process::id()));
        let sample = vec![123; 1_048_579];
        let hash = format!("{:x}", Sha256::digest(&sample));
        let read = |keep| verified_file(&path, &hash, keep, "missing", "changed");
        std::fs::write(&path, &sample).unwrap();
        let snapshot = read(true).unwrap();
        assert_eq!(snapshot.as_slice(), sample);
        assert!(read(false).unwrap().as_slice().is_empty());
        let mut changed = sample.clone();
        changed[100_000] ^= 1;
        std::fs::write(&path, &changed).unwrap();
        assert_eq!(snapshot.as_slice(), sample);
        assert_eq!(read(false).err(), Some("changed"));
        assert_eq!(read(true).err(), Some("changed"));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read(false).err(), Some("missing"));
    }

    #[test]
    fn failed_load_can_retry_and_concurrent_workers_retain_only_one_input() {
        static CACHE: Weights<u32> = Weights::new();
        let checked = AtomicUsize::new(0);
        let retained = AtomicUsize::new(0);
        let count = AtomicUsize::new(0);
        assert_eq!(CACHE.get(|_| Err("missing"), Ok).unwrap_err(), "missing");
        assert_eq!(
            CACHE.get(|_| Ok(()), |_| Err("decode")).unwrap_err(),
            "decode"
        );
        let results = thread::scope(|s| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    s.spawn(|| {
                        CACHE
                            .get(
                                |retain| {
                                    checked.fetch_add(1, Ordering::Relaxed);
                                    if retain {
                                        retained.fetch_add(1, Ordering::Relaxed);
                                    }
                                    Ok(retain.then_some(42))
                                },
                                |value| {
                                    count.fetch_add(1, Ordering::Relaxed);
                                    value.ok_or("input required")
                                },
                            )
                            .unwrap()
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(checked.load(Ordering::Relaxed), 8);
        assert_eq!(retained.load(Ordering::Relaxed), 1);
        assert_eq!(count.load(Ordering::Relaxed), 1);
        assert!(results.iter().all(|w| Arc::ptr_eq(w, &results[0])));
        drop(results);
        let deadline = CACHE.0.lock().unwrap().until;
        assert_eq!(CACHE.get(|_| Err("missing"), Ok).unwrap_err(), "missing");
        assert_eq!(CACHE.0.lock().unwrap().until, deadline);
        assert_eq!(
            *CACHE
                .get(|_| Ok(()), |_| Err("unnecessary reload"))
                .unwrap(),
            42
        );
    }

    #[test]
    fn concurrent_failure_rechecks_before_decoding() {
        static CACHE: Weights<u32> = Weights::new();
        // A contender checks while the slot is occupied, but if it ends up
        // building the model, a later change to the file must be detected too.
        for retry in [Err("changed"), Ok(17)] {
            let guard = CACHE.0.lock().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            thread::scope(|scope| {
                let worker = scope.spawn(|| {
                    CACHE.get(
                        |retain| {
                            tx.send(retain).unwrap();
                            if retain { retry.map(Some) } else { Ok(None) }
                        },
                        |v| v.ok_or("unverified"),
                    )
                });
                assert!(!rx.recv_timeout(Duration::from_secs(5)).unwrap());
                drop(guard);
                assert_eq!(worker.join().unwrap().map(|value| *value), retry);
                assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap());
            });
        }
    }
}
