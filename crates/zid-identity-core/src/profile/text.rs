//! Validation of the text fields of a profile update.

use super::{Profile, ProfileError};

/// Longest display name, in characters.
pub const MAX_PROFILE_NAME_CHARS: usize = 64;

/// Longest status line, in characters (a Slack-style status).
pub const MAX_PROFILE_STATUS_CHARS: usize = 100;

/// Longest bio, in characters.
pub const MAX_PROFILE_BIO_CHARS: usize = 500;

/// What an update does to one text field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum FieldUpdate {
    /// Leave the field as it is
    #[default]
    Keep,
    /// Remove the field's value
    Clear,
    /// Replace the field's value
    Set(String),
}

impl FieldUpdate {
    /// Apply this update to `field`.
    fn apply(&self, field: &mut Option<String>) {
        match self {
            FieldUpdate::Keep => {}
            FieldUpdate::Clear => *field = None,
            FieldUpdate::Set(value) => *field = Some(value.clone()),
        }
    }
}

/// A change to the text fields of a profile. The avatar has its own calls.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileUpdate {
    pub name: FieldUpdate,
    pub bio: FieldUpdate,
    pub status: FieldUpdate,
}

/// Which characters a field accepts besides printable ones.
#[derive(Clone, Copy)]
enum Lines {
    /// One line: no control characters at all
    Single,
    /// Free text: newlines and tabs allowed
    Multi,
}

impl ProfileUpdate {
    /// The update with every value normalized, or why it is refused.
    ///
    /// Values are trimmed; a value empty after trimming clears the field.
    /// Bio line endings become `\n`. Limits count characters, not bytes.
    pub fn validated(self) -> Result<Self, ProfileError> {
        Ok(Self {
            name: normalize(self.name, "name", MAX_PROFILE_NAME_CHARS, Lines::Single)?,
            bio: normalize(self.bio, "bio", MAX_PROFILE_BIO_CHARS, Lines::Multi)?,
            status: normalize(
                self.status,
                "status",
                MAX_PROFILE_STATUS_CHARS,
                Lines::Single,
            )?,
        })
    }

    /// Whether the update changes nothing.
    pub fn is_noop(&self) -> bool {
        [&self.name, &self.bio, &self.status]
            .iter()
            .all(|field| **field == FieldUpdate::Keep)
    }

    /// Apply the update to `profile`.
    pub(crate) fn apply(&self, profile: &mut Profile) {
        self.name.apply(&mut profile.name);
        self.bio.apply(&mut profile.bio);
        self.status.apply(&mut profile.status);
    }
}

fn normalize(
    update: FieldUpdate,
    field: &'static str,
    max: usize,
    lines: Lines,
) -> Result<FieldUpdate, ProfileError> {
    let FieldUpdate::Set(value) = update else {
        return Ok(update);
    };
    let value = match lines {
        Lines::Single => value.trim().to_string(),
        Lines::Multi => value.replace("\r\n", "\n").trim().to_string(),
    };
    if value.is_empty() {
        return Ok(FieldUpdate::Clear);
    }
    let allowed = |c: char| matches!(lines, Lines::Multi) && (c == '\n' || c == '\t');
    if value.chars().any(|c| c.is_control() && !allowed(c)) {
        return Err(ProfileError::ControlCharacters { field });
    }
    if value.chars().count() > max {
        return Err(ProfileError::TooLong { field, max });
    }
    Ok(FieldUpdate::Set(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(value: &str) -> FieldUpdate {
        FieldUpdate::Set(value.to_string())
    }

    fn name_only(update: FieldUpdate) -> ProfileUpdate {
        ProfileUpdate {
            name: update,
            ..ProfileUpdate::default()
        }
    }

    #[test]
    fn values_are_normalized() {
        let cases = [
            (set("  Ada  "), set("Ada")),
            (set("   "), FieldUpdate::Clear),
            (set(""), FieldUpdate::Clear),
            (FieldUpdate::Clear, FieldUpdate::Clear),
            (FieldUpdate::Keep, FieldUpdate::Keep),
            (set(&"é".repeat(64)), set(&"é".repeat(64))),
        ];
        for (input, expected) in cases {
            let update = name_only(input.clone()).validated().unwrap();
            assert_eq!(update.name, expected, "input {input:?}");
        }
    }

    #[test]
    fn invalid_values_are_refused() {
        let too_long = |field, max| ProfileError::TooLong { field, max };
        let control = |field| ProfileError::ControlCharacters { field };
        let cases = [
            (name_only(set(&"a".repeat(65))), too_long("name", 64)),
            (name_only(set("Ada\nLovelace")), control("name")),
            (name_only(set("A\u{7}")), control("name")),
            (
                ProfileUpdate {
                    status: set(&"s".repeat(101)),
                    ..ProfileUpdate::default()
                },
                too_long("status", 100),
            ),
            (
                ProfileUpdate {
                    status: set("in\ta meeting"),
                    ..ProfileUpdate::default()
                },
                control("status"),
            ),
            (
                ProfileUpdate {
                    bio: set(&"b".repeat(501)),
                    ..ProfileUpdate::default()
                },
                too_long("bio", 500),
            ),
            (
                ProfileUpdate {
                    bio: set("a\u{0}b"),
                    ..ProfileUpdate::default()
                },
                control("bio"),
            ),
        ];
        for (update, expected) in cases {
            assert_eq!(update.validated().unwrap_err(), expected);
        }
    }

    #[test]
    fn bio_keeps_newlines_and_tabs() {
        let update = ProfileUpdate {
            bio: set(" line one\r\n\tline two \n"),
            ..ProfileUpdate::default()
        };
        let bio = update.validated().unwrap().bio;
        assert_eq!(bio, set("line one\n\tline two"));
    }

    #[test]
    fn apply_sets_clears_and_keeps() {
        let mut profile = Profile {
            name: Some("old".into()),
            bio: Some("bio".into()),
            status: Some("busy".into()),
            ..Profile::default()
        };
        let update = ProfileUpdate {
            name: set("new"),
            bio: FieldUpdate::Clear,
            status: FieldUpdate::Keep,
        };
        assert!(!update.is_noop());
        update.apply(&mut profile);
        assert_eq!(profile.name.as_deref(), Some("new"));
        assert_eq!(profile.bio, None);
        assert_eq!(profile.status.as_deref(), Some("busy"));
        assert!(ProfileUpdate::default().is_noop());
    }
}
