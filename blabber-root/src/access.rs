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
mod tests {
    use super::*;

    #[test]
    fn unlimited_by_default() {
        assert!(SlotPolicy::default().check_one_more(10_000).is_ok());
    }

    #[test]
    fn refuses_at_the_limit() {
        let policy = SlotPolicy::new(Some(2));
        assert!(policy.check_one_more(1).is_ok());
        assert!(policy.check_one_more(2).is_err());
    }
}
