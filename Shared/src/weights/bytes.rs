//! The decoder sees the same private copy that passed the digest. The model
//! file cannot change these bytes, even if replaced or truncated during load.
use std::io::Read;

pub(super) const MAX: u64 = 48 * 1024 * 1024;

pub(crate) enum Bytes {
    Borrowed(&'static [u8]),
    Heap(Vec<u8>),
    #[cfg(target_os = "macos")]
    Private(anonymous::Pages),
}

impl Bytes {
    pub(crate) fn as_slice(&self) -> &[u8] {
        match self {
            Bytes::Borrowed(s) => s,
            Bytes::Heap(v) => v,
            #[cfg(target_os = "macos")]
            Bytes::Private(p) => p.bytes(),
        }
    }

    pub(super) fn read(
        input: impl Read,
        size: u64,
        corrupt: &'static str,
    ) -> Result<Self, &'static str> {
        if !(1..=MAX).contains(&size) {
            return Err(corrupt);
        }
        let len = size as usize;
        #[cfg(target_os = "macos")]
        if len >= 1024 * 1024
            && let Some(mut pages) = anonymous::Pages::new(len)
        {
            let mut input = input;
            input.read_exact(pages.bytes_mut()).map_err(|_| corrupt)?;
            // Reject growth after the original metadata check as well as truncation.
            loop {
                match input.read(&mut [0]) {
                    Ok(0) => return Ok(Self::Private(pages)),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    _ => return Err(corrupt),
                }
            }
        }
        let mut data = Vec::new();
        data.try_reserve_exact(len).map_err(|_| corrupt)?;
        input
            .take(size + 1)
            .read_to_end(&mut data)
            .map_err(|_| corrupt)?;
        if data.len() != len {
            return Err(corrupt);
        }
        Ok(Self::Heap(data))
    }
}

// macOS may keep freed multi-MiB malloc blocks in the process footprint.
// A private, anonymous mapping returns those pages as soon as packing ends.
#[cfg(target_os = "macos")]
mod anonymous {
    use std::ptr::NonNull;

    pub(crate) struct Pages(NonNull<[u8]>);

    impl Pages {
        pub(super) fn new(len: usize) -> Option<Self> {
            if len == 0 || len > isize::MAX as usize {
                return None;
            }
            // SAFETY: request a new private zero-filled allocation. No file,
            // fixed address or sharing. A failure falls back to the Rust heap.
            let p = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANON,
                    -1,
                    0,
                )
            };
            if p == libc::MAP_FAILED {
                return None;
            }
            let Some(ptr) = NonNull::new(p.cast::<u8>()) else {
                // SAFETY: successful mapping at address zero can't back a Rust slice.
                unsafe {
                    libc::munmap(p, len);
                }
                return None;
            };
            Some(Self(NonNull::slice_from_raw_parts(ptr, len)))
        }
        pub(super) fn bytes(&self) -> &[u8] {
            // SAFETY: this owner keeps all initialized bytes mapped for the borrow.
            unsafe { self.0.as_ref() }
        }
        pub(super) fn bytes_mut(&mut self) -> &mut [u8] {
            // SAFETY: the unique owner is exclusively borrowed during the read.
            unsafe { self.0.as_mut() }
        }
    }

    impl Drop for Pages {
        fn drop(&mut self) {
            // SAFETY: original mapping and length, after all borrows ended.
            unsafe {
                libc::munmap(self.0.as_ptr().cast(), self.0.len());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_private_copy_rejects_short_long_and_out_of_bounds_inputs() {
        let read = |input: &[u8], size| Bytes::read(input, size, "changed");
        for len in [7, 1_048_579] {
            let bytes = vec![37; len];
            let size = len as u64;
            assert_eq!(read(&bytes, size).unwrap().as_slice(), bytes);
            assert_eq!(read(&bytes, size - 1).err(), Some("changed"));
            assert_eq!(read(&bytes, size + 1).err(), Some("changed"));
        }
        assert!(read(&[], 0).is_err());
        assert!(read(&[], MAX + 1).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn anonymous_pages_are_owned_zeroed_and_bounded() {
        use anonymous::Pages;
        assert!(Pages::new(0).is_none());
        assert!(Pages::new(usize::MAX).is_none());
        let mut a = Pages::new(16385).unwrap();
        let b = Pages::new(16385).unwrap();
        a.bytes_mut().fill(17);
        assert_eq!(a.bytes(), [17; 16385]);
        assert_eq!(b.bytes(), [0; 16385]);
    }
}
