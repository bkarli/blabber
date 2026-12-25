use anyhow::{bail, Result};

/// Decides how many spaces this root node may relay at once.
#[derive(Debug, Clone, Copy, Default)]
pub struct SlotPolicy {
    max_spaces: Option<usize>,
}

impl SlotPolicy {
    /// `None` means unlimited.
    pub fn new(max_spaces: Option<usize>) -> Self {
        Self { max_spaces }
    }

    pub fn max_spaces(&self) -> Option<usize> {
        self.max_spaces
    }

    /// Ok if one more space fits next to the `attached` ones.
    pub fn check_one_more(&self, attached: usize) -> Result<()> {
        match self.max_spaces {
            Some(max) if attached >= max => {
                bail!("slot limit reached: {attached} of {max} spaces attached (max_spaces)")
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
#[path = "unit_tests/access.rs"]
mod tests;
