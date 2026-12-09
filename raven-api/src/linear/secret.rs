//! Redacted string wrapper for OAuth codes, tokens, PKCE verifiers, client secrets, and state.

use std::fmt;

use subtle::ConstantTimeEq;

/// A secret string. `Debug` and `Display` always format as `[REDACTED]`; use
/// [`Secret::expose`] only at the point where the value leaves the process.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The raw value. Never log or format it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Constant-time comparison (for OAuth `state`).
    pub fn ct_eq(&self, other: &Secret) -> bool {
        let (left, right) = (self.0.as_bytes(), other.0.as_bytes());
        left.len() == right.len() && bool::from(left.ct_eq(right))
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_and_display_are_redacted() {
        let secret = Secret::new("lin_oauth_super_secret");
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
        assert_eq!(format!("{secret}"), "[REDACTED]");
        assert_eq!(format!("{:#?}", Some(&secret)), "Some(\n    [REDACTED],\n)");
        assert_eq!(secret.expose(), "lin_oauth_super_secret");
        assert!(!secret.is_empty());
        assert!(Secret::new("").is_empty());
    }

    #[test]
    fn constant_time_compare_matches_only_equal_values() {
        let secret = Secret::new("abc");
        assert!(secret.ct_eq(&Secret::new("abc")));
        assert!(!secret.ct_eq(&Secret::new("abd")));
        assert!(!secret.ct_eq(&Secret::new("abcd")));
        assert!(!secret.ct_eq(&Secret::new("")));
    }
}
