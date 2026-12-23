//! Decide where files dropped on the window go.

use std::path::{Path, PathBuf};

use emu198x_shell::{AssetLoadError, MediaKind, read_media_asset};

use crate::host_core::media_filter;

/// What to do with one dropped file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// Load it into this slot, as File → Open does.
    Slot { slot: String, kind: MediaKind },
    /// Open it as a saved state or snapshot.
    State,
    /// Tell the user why it cannot be used.
    Refused(String),
}

/// Give each dropped file a place on a machine with these media `slots`,
/// which opens `state_extensions` as states.
///
/// A file goes to the first slot of its kind. Files dropped together fill
/// the slots of a kind in turn, in name order, so a two-disk game lands in
/// both drives.
pub(crate) fn place(
    mut paths: Vec<PathBuf>,
    slots: &[(String, MediaKind)],
    state_extensions: &[&str],
) -> Vec<(PathBuf, Target)> {
    paths.sort();
    let mut filled: Vec<&str> = Vec::new();
    paths
        .into_iter()
        .map(|path| {
            let target = match kind_of(&path, slots, state_extensions) {
                Ok(Some(kind)) => match slots
                    .iter()
                    .find(|(id, slot)| *slot == kind && !filled.contains(&id.as_str()))
                {
                    Some((id, _)) => {
                        filled.push(id);
                        Target::Slot {
                            slot: id.clone(),
                            kind,
                        }
                    }
                    None => {
                        Target::Refused(format!("There is no free slot left for {}.", name(&path)))
                    }
                },
                Ok(None) => Target::State,
                Err(reason) => Target::Refused(reason),
            };
            (path, target)
        })
        .collect()
}

/// The kind of media `path` holds, or `None` for a state.
fn kind_of(
    path: &Path,
    slots: &[(String, MediaKind)],
    state_extensions: &[&str],
) -> Result<Option<MediaKind>, String> {
    let mut kinds: Vec<MediaKind> = Vec::new();
    for (_, kind) in slots {
        if !kinds.contains(kind) {
            kinds.push(*kind);
        }
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let is_state = state_extensions.contains(&extension.as_str());

    if extension == "zip" {
        // The zip says what it is by what is in it.
        let mut problem = None;
        for kind in kinds {
            match read_media_asset(path, kind) {
                Ok(_) => return Ok(Some(kind)),
                Err(
                    AssetLoadError::NoMatchingArchiveMember { .. }
                    | AssetLoadError::EmptyArchive { .. },
                ) => {}
                Err(err) => problem = problem.or(Some(err)),
            }
        }
        return match problem {
            Some(err) => Err(format!("{} could not be used.\n{err}", name(path))),
            None if is_state => Ok(None),
            None => Err(format!(
                "Nothing in {} can be loaded on this machine.",
                name(path)
            )),
        };
    }
    if let Some(kind) = kinds
        .iter()
        .find(|kind| media_filter(**kind).1.contains(&extension.as_str()))
    {
        return Ok(Some(*kind));
    }
    if is_state {
        return Ok(None);
    }
    Err(format!("This machine cannot load {}.", name(path)))
}

fn name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::{Target, place};
    use emu198x_shell::MediaKind;
    use std::path::PathBuf;

    fn slots(slots: &[(&str, MediaKind)]) -> Vec<(String, MediaKind)> {
        slots
            .iter()
            .map(|(id, kind)| ((*id).to_owned(), *kind))
            .collect()
    }

    fn placed(files: &[&str], on: &[(&str, MediaKind)], states: &[&str]) -> Vec<Target> {
        place(
            files.iter().map(PathBuf::from).collect(),
            &slots(on),
            states,
        )
        .into_iter()
        .map(|(_, target)| target)
        .collect()
    }

    fn into(slot: &str, kind: MediaKind) -> Target {
        Target::Slot {
            slot: slot.to_owned(),
            kind,
        }
    }

    const C64: &[(&str, MediaKind)] = &[
        ("cartridge-1", MediaKind::Cartridge),
        ("drive-8", MediaKind::Disk),
        ("drive-9", MediaKind::Disk),
        ("tape-1", MediaKind::Tape),
    ];

    #[test]
    fn a_file_goes_to_the_slot_for_its_kind() {
        assert_eq!(
            placed(&["Game.TAP"], C64, &[]),
            [into("tape-1", MediaKind::Tape)]
        );
        assert_eq!(
            placed(&["game.d64"], C64, &[]),
            [into("drive-8", MediaKind::Disk)]
        );
        assert_eq!(
            placed(&["game.crt"], C64, &[]),
            [into("cartridge-1", MediaKind::Cartridge)]
        );
        let console = &[("cartridge-1", MediaKind::Cartridge)];
        for game in ["game.sms", "game.gg", "game.gb", "game.sfc", "game.md"] {
            assert_eq!(
                placed(&[game], console, &[]),
                [into("cartridge-1", MediaKind::Cartridge)],
                "{game}"
            );
        }
    }

    #[test]
    fn disks_dropped_together_fill_the_drives_in_name_order() {
        assert_eq!(
            placed(&["side b.d64", "side a.d64"], C64, &[]),
            [
                into("drive-8", MediaKind::Disk),
                into("drive-9", MediaKind::Disk)
            ]
        );
        let targets = placed(&["1.d64", "2.d64", "3.d64"], C64, &[]);
        assert!(matches!(&targets[2], Target::Refused(why) if why.contains("3.d64")));
    }

    #[test]
    fn a_state_is_opened_and_anything_else_is_refused_by_name() {
        assert_eq!(placed(&["game.z80"], C64, &["z80"]), [Target::State]);
        for file in ["photo.jpg", "README"] {
            let targets = placed(&[file], C64, &["z80"]);
            assert!(matches!(&targets[0], Target::Refused(why) if why.contains(file)));
        }
    }

    #[test]
    fn an_unreadable_zip_is_refused() {
        let targets = placed(&["/nonexistent/game.zip"], C64, &["zip"]);
        assert!(matches!(&targets[0], Target::Refused(why) if why.contains("game.zip")));
    }
}
