//! Which controls wait for a change they have started.
//!
//! A control is known by the message it sends. The application notes the message
//! that led to a change, and [`Ui`](super::Ui) draws whatever would send it again
//! as busy. Panels take no part in this.

use std::fmt::{self, Debug, Write};

/// The message behind a change, spelled out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    /// `None` for messages that are too long to be the press of a button, such
    /// as everything a panel has read. Those are given up on early, since this
    /// looks at every message there is.
    pub fn of(message: &impl Debug) -> Option<Self> {
        struct Short(String);

        impl Write for Short {
            fn write_str(&mut self, text: &str) -> fmt::Result {
                const LIMIT: usize = 512;
                if self.0.len() + text.len() > LIMIT {
                    return Err(fmt::Error);
                }
                self.0.push_str(text);
                Ok(())
            }
        }

        let mut short = Short(String::new());
        write!(short, "{message:?}").ok()?;
        Some(Self(short.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Wait {
    /// It has only just begun. Most changes are over before anyone would notice,
    /// and an indicator for them would only flicker.
    Short,
    /// It takes long enough to say so.
    Long,
}

/// The changes under way in one panel.
#[derive(Debug, Default)]
pub struct Busy {
    changes: Vec<(u64, Option<Key>, Wait)>,
    /// Buttons pressed a moment ago, even if their change is already over.
    pressed: Vec<(u64, Key)>,
}

impl Busy {
    pub const fn new() -> Self {
        Self { changes: Vec::new(), pressed: Vec::new() }
    }

    pub fn start(&mut self, change: u64, key: Option<Key>) {
        self.pressed.extend(key.clone().map(|key| (change, key)));
        self.changes.push((change, key, Wait::Short));
    }

    pub fn release(&mut self, change: u64) {
        self.pressed.retain(|(known, _)| *known != change);
    }

    /// Whether the button that sends `message` shows a spinner. Unlike a switch,
    /// a button has no other way to say that it has been pressed.
    pub fn spins(&self, message: &impl Debug) -> bool {
        let Some(key) = (!self.pressed.is_empty()).then(|| Key::of(message)).flatten() else {
            return self.wait(message) == Some(Wait::Long);
        };
        self.pressed.iter().any(|(_, known)| *known == key)
            || self.wait(message) == Some(Wait::Long)
    }

    /// Marks a change that is still going on as one that takes long.
    pub fn linger(&mut self, change: u64) {
        for (_, _, wait) in self.changes.iter_mut().filter(|(known, ..)| *known == change) {
            *wait = Wait::Long;
        }
    }

    pub fn finish(&mut self, change: u64) {
        self.changes.retain(|(known, ..)| *known != change);
    }

    pub fn key(&self, change: u64) -> Option<&Key> {
        self.changes.iter().find(|(known, ..)| *known == change)?.1.as_ref()
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Whether anything here takes long.
    pub fn lingers(&self) -> bool {
        self.changes.iter().any(|(_, _, wait)| *wait == Wait::Long)
    }

    /// Whether the control that sends `message` waits, and for how long.
    pub fn wait(&self, message: &impl Debug) -> Option<Wait> {
        if self.is_empty() {
            return None;
        }
        let key = Key::of(message)?;
        let same = self.changes.iter().filter(|(_, known, _)| known.as_ref() == Some(&key));
        same.map(|(_, _, wait)| *wait).max()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pressed_button_spins_even_if_its_change_is_over() {
        let mut busy = Busy::new();
        busy.start(1, Key::of(&"apply"));
        busy.finish(1);
        assert!(busy.is_empty() && busy.spins(&"apply") && !busy.spins(&"other"));
        busy.release(1);
        assert!(!busy.spins(&"apply"));
    }

    #[test]
    fn only_the_control_that_started_a_change_waits() {
        let mut busy = Busy::new();
        busy.start(1, Key::of(&("Connect", "a")));
        busy.start(2, None);
        assert_eq!(busy.wait(&("Connect", "a")), Some(Wait::Short));
        assert_eq!(busy.wait(&("Connect", "b")), None);
        busy.linger(1);
        assert_eq!(busy.wait(&("Connect", "a")), Some(Wait::Long));
        busy.finish(1);
        assert_eq!(busy.wait(&("Connect", "a")), None);
        assert!(!busy.is_empty() && !busy.lingers());
    }

    #[test]
    fn long_messages_have_no_key() {
        assert!(Key::of(&vec![0_u8; 100_000]).is_none());
        assert!(Key::of(&"x".repeat(600)).is_none());
    }
}
