use rand::prelude::*;
use zeroize::Zeroize;

pub struct LockedSecret {
    bytes: Box<[u8; 32]>,
    locked: bool,
}

impl LockedSecret {
    /// Allocates a zeroed, page-locked buffer, then copies `src` into it in place.
    pub fn from_bytes(src: &[u8; 32]) -> Self {
        let mut boxed: Box<[u8; 32]> = Box::new([0u8; 32]);
        let locked = Self::lock(&mut boxed);
        boxed.copy_from_slice(src);
        Self { bytes: boxed, locked }
    }

    /// Allocates a zeroed, page-locked buffer, then fills it from the
    /// CSPRNG. avoids extra unlocked stack copy that generating the
    /// bytes first and copying them in leaves behind.
    pub fn generate_random() -> Self {
        let mut boxed: Box<[u8; 32]> = Box::new([0u8; 32]);
        let locked = Self::lock(&mut boxed);
        rand::rng().fill(boxed.as_mut());
        Self { bytes: boxed, locked }
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.bytes
    }

    fn lock(boxed: &mut Box<[u8; 32]>) -> bool {
        let locked = unsafe { memsec::mlock(boxed.as_mut_ptr(), boxed.len()) };
        if !locked {
            eprintln!("warning: failed to mlock identity secret (RLIMIT_MEMLOCK?); continuing without swap protection");
        }
        locked
    }
}

impl Drop for LockedSecret {
    fn drop(&mut self) {
        self.bytes.zeroize();
        if self.locked {
            unsafe { memsec::munlock(self.bytes.as_mut_ptr(), self.bytes.len()) };
        }
    }
}

impl std::fmt::Debug for LockedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LockedSecret(REDACTED)")
    }
}

#[cfg(test)]
#[path = "unit_tests/secret.rs"]
mod tests;
