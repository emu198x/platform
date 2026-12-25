//! Which tapes and disks hold work that has not been exported.
//!
//! What a machine saves stays in memory until the user exports it. The core
//! remembers each tape and disk as it was when it went in or was last
//! exported, and compares just before something would take it away.

use std::collections::HashMap;

use emu198x_shell::{MediaKind, MediaSlot};

use crate::UiSystem;

/// Something the window does that can take a tape or disk away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MediaEvent {
    /// Machine → Reset.
    Reset,
    /// Another tape or disk goes in the slot.
    Replace,
    /// File → Eject.
    Eject,
}

/// Each slot's contents when they went in or were last exported.
#[derive(Default)]
pub(crate) struct Exported(HashMap<String, Vec<u8>>);

impl Exported {
    /// `contents` need no export; `None` if the slot has none.
    pub(crate) fn remember(&mut self, slot: &str, contents: Option<Vec<u8>>) {
        match contents {
            Some(contents) => self.0.insert(slot.to_owned(), contents),
            None => self.0.remove(slot),
        };
    }

    /// Whether `now` holds something that was not there before.
    pub(crate) fn has_changed(&self, slot: &str, now: Option<&[u8]>) -> bool {
        now.is_some() && now != self.0.get(slot).map(Vec::as_slice)
    }
}

/// What File or Tape → Export would write for `slot` now. `None` if there is
/// nothing to export.
pub(crate) fn contents<S: UiSystem>(
    system: &S,
    runtime: &S::Runtime,
    slot: &MediaSlot,
) -> Option<Vec<u8>> {
    match slot.kind {
        MediaKind::Tape if system.tape_export_filter().is_some() => {
            system.export_tape(runtime).ok()
        }
        MediaKind::Disk if system.exports_disk(&slot.id) => system
            .export_disk(runtime, &slot.id)
            .ok()
            .map(|(bytes, _)| bytes),
        _ => None,
    }
}

/// What to call the contents of `slot` in a question.
pub(crate) fn name(slot: &MediaSlot) -> String {
    if slot.kind == MediaKind::Tape {
        "the tape".to_owned()
    } else {
        format!("the disk in {}", slot.display_name)
    }
}

/// The question to ask before `doing` loses `names`.
pub(crate) fn question(doing: &str, names: &[String]) -> String {
    let (what, them) = match names {
        [one] => (one.clone(), "it"),
        [rest @ .., last] => (format!("{} and {last}", rest.join(", ")), "them"),
        [] => (String::new(), "it"),
    };
    format!(
        "{doing} will lose what has been saved on {what}.\nTo keep {them}, choose Cancel and export {them} first."
    )
}

#[cfg(test)]
mod tests {
    use super::{Exported, question};

    #[test]
    fn only_new_contents_count_as_changed() {
        let mut exported = Exported::default();
        assert!(!exported.has_changed("tape-1", None));
        assert!(exported.has_changed("tape-1", Some(&[1])));
        exported.remember("tape-1", Some(vec![1]));
        assert!(!exported.has_changed("tape-1", Some(&[1])));
        assert!(exported.has_changed("tape-1", Some(&[1, 2])));
        // An empty slot has nothing to lose.
        assert!(!exported.has_changed("tape-1", None));
        exported.remember("tape-1", None);
        assert!(exported.has_changed("tape-1", Some(&[1])));
    }

    #[test]
    fn the_question_names_everything_at_risk() {
        let tape = "the tape".to_owned();
        let disk = "the disk in Disk Drive 8".to_owned();
        assert_eq!(
            question("Closing the window", std::slice::from_ref(&tape)),
            "Closing the window will lose what has been saved on the tape.\nTo keep it, choose Cancel and export it first."
        );
        assert!(
            question("Closing the window", &[tape, disk])
                .contains("the tape and the disk in Disk Drive 8.\nTo keep them")
        );
    }
}
