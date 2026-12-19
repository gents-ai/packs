//! Shared-memory buffers backed by a `memfd`.
//!
//! `memfd_create` works in sandboxes where `$XDG_RUNTIME_DIR` and `/dev/shm`
//! are read-only, and needs no file name on disk.
//!
//! **No `unsafe`:** the compositor maps the fd on its side; we read the pixels
//! back with `pread` (`FileExt::read_exact_at`) into an owned `Vec` instead of
//! `mmap`ing it. That costs one copy (measured live in release: ≈1 ms for a
//! 1400×960 window, 4–7 ms for a 2560×1664 output) and keeps the
//! workspace-wide `unsafe_code = "forbid"` intact, so no lint exception is
//! needed. The resizer needs a slice either way.

use std::fs::File;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;

/// A memfd sized for one frame.
#[derive(Debug)]
pub struct ShmFile {
    file: File,
    len: usize,
}

impl ShmFile {
    /// Creates an anonymous, close-on-exec memfd of `len` bytes.
    pub fn new(len: usize) -> std::io::Result<Self> {
        Self::named("gents-capture", len)
    }

    /// A memfd holding exactly `data` (e.g. a keymap for a virtual keyboard).
    pub fn with_bytes(name: &str, data: &[u8]) -> std::io::Result<Self> {
        let shm = Self::named(name, data.len())?;
        shm.file.write_all_at(data, 0)?;
        Ok(shm)
    }

    fn named(name: &str, len: usize) -> std::io::Result<Self> {
        let fd: OwnedFd = rustix::fs::memfd_create(
            name,
            rustix::fs::MemfdFlags::CLOEXEC | rustix::fs::MemfdFlags::ALLOW_SEALING,
        )?;
        rustix::fs::ftruncate(&fd, len as u64)?;
        Ok(Self {
            file: File::from(fd),
            len,
        })
    }

    /// Size in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the file is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Borrowed fd, for `wl_shm.create_pool`.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }

    /// Copies the whole buffer out.
    pub fn read_all(&self) -> std::io::Result<Vec<u8>> {
        let mut buf = vec![0u8; self.len];
        self.file.read_exact_at(&mut buf, 0)?;
        Ok(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memfd_round_trip() {
        let shm = ShmFile::new(4096).unwrap();
        assert_eq!(shm.len(), 4096);
        shm.file.write_all_at(b"gents", 100).unwrap();
        let data = shm.read_all().unwrap();
        assert_eq!(data.len(), 4096);
        assert_eq!(&data[100..105], b"gents");
        assert!(data[..100].iter().all(|&b| b == 0));
    }

    #[test]
    fn memfd_with_bytes() {
        let shm = ShmFile::with_bytes("gents-keymap", b"xkb\0").unwrap();
        assert_eq!(shm.len(), 4);
        assert_eq!(shm.read_all().unwrap(), b"xkb\0");
    }
}
