//! Explicit, local-only command composer. This is separate from the terminal:
//! no remote state, shell integration, keyboard interception or automatic replay.

/// Bound the complete record to 4 KiB, including the Enter byte.
pub const MAX_DRAFT_BYTES: usize = 4095;

/// One visible draft per pane. Keep it out of saved profiles and diagnostics.
#[derive(Default)]
pub struct Draft {
    pub text: String,
}

impl Draft {
    /// Build one record on explicit submission only. Reject the entire draft
    /// rather than silently truncating or joining pasted commands.
    pub fn record_to_send(&self) -> Option<Vec<u8>> {
        let line = &self.text;
        if line.len() > MAX_DRAFT_BYTES
            || line.trim().is_empty()
            || line
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return None;
        }
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\r');
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(text: &str) -> Option<Vec<u8>> {
        Draft { text: text.into() }.record_to_send()
    }

    #[test]
    fn preserves_unicode_and_spaces_and_appends_exactly_one_cr() {
        let draft = Draft {
            text: "  echo 'привет 🌍'  ".into(),
        };
        assert_eq!(
            draft.record_to_send().as_deref(),
            Some("  echo 'привет 🌍'  \r".as_bytes())
        );
        assert_eq!(draft.text, "  echo 'привет 🌍'  ");
        assert!(record("echo ok\r").is_none());
    }

    #[test]
    fn rejects_blank_records() {
        assert!(Draft::default().record_to_send().is_none());
        for text in ["", "  ", "\u{2003}\u{a0}", "\t"] {
            assert!(record(text).is_none());
        }
    }

    #[test]
    fn rejects_controls_and_line_separators_instead_of_joining_commands() {
        for c in ('\x00'..='\x1f')
            .chain('\u{7f}'..='\u{9f}')
            .chain(['\u{2028}', '\u{2029}'])
        {
            assert!(record(&format!("echo one{c}echo two")).is_none());
        }
        assert!(record("id\r\npwd").is_none());
        assert!(record("\x1b[200~cat\x1b[201~").is_none());
    }

    #[test]
    fn bounds_utf8_bytes_not_character_count() {
        let exact = "я".repeat(2047) + "!";
        assert_eq!(record(&exact).unwrap().len(), 4096);
        assert!(record(&"я".repeat(2048)).is_none());
        assert!(record(&"a".repeat(4096)).is_none());
    }
}
