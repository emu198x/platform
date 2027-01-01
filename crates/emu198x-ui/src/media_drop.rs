//! Decide where files dropped on the window go.

use std::path::{Path, PathBuf};

use emu198x_shell::{AssetLoadError, MediaKind, gunzipped_name, read_media_asset};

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
    let image_name = path
        .file_name()
        .and_then(|name| gunzipped_name(&name.to_string_lossy()));
    let extension = image_name
        .as_deref()
        .map_or(path, Path::new)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    // A machine opens its states by their own names, so not from a gzip file.
    let is_state = image_name.is_none() && state_extensions.contains(&extension.as_str());

    if extension == "zip" {
        // The zip says what it is by what is in it.
        let mut problem = None;
        let mut unnamed_cartridge = false;
        for kind in kinds {
            match read_media_asset(path, kind) {
                // A lone file with an unfamiliar name may be a cartridge, but
                // only if nothing else on this machine claims it.
                Ok(loaded)
                    if kind == MediaKind::Cartridge
                        && !loaded
                            .archive_member
                            .as_deref()
                            .is_some_and(is_cartridge_name) =>
                {
                    unnamed_cartridge = true;
                }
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
            None if unnamed_cartridge => Ok(Some(MediaKind::Cartridge)),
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

fn is_cartridge_name(member: &str) -> bool {
    Path::new(member)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            media_filter(MediaKind::Cartridge)
                .1
                .contains(&extension.to_ascii_lowercase().as_str())
        })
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
    fn a_gzip_file_goes_where_the_image_inside_it_belongs() {
        for disk in ["Game.adz", "Game.ADF.GZ", "game.d64.gz"] {
            assert_eq!(
                placed(&[disk], C64, &[]),
                [into("drive-8", MediaKind::Disk)],
                "{disk}"
            );
        }
        assert_eq!(
            placed(&["game.tap.gz"], C64, &[]),
            [into("tape-1", MediaKind::Tape)]
        );
        for file in ["notes.txt.gz", "game.z80.gz", "game.gz"] {
            let targets = placed(&[file], C64, &["z80"]);
            assert!(
                matches!(&targets[0], Target::Refused(why) if why.contains(file)),
                "{file}"
            );
        }
    }

    #[test]
    fn a_t64_goes_to_the_program_slot_and_not_the_tape_deck() {
        const VIC_20: &[(&str, MediaKind)] = &[
            ("tape-1", MediaKind::Tape),
            ("program-1", MediaKind::Program),
        ];
        assert_eq!(
            placed(&["game.t64"], VIC_20, &[]),
            [into("program-1", MediaKind::Program)]
        );
        assert!(matches!(
            placed(&["game.t64"], C64, &[])[0],
            Target::Refused(_)
        ));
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

    /// A zip holding one empty file called `member`.
    fn zip_of(member: &str) -> Vec<u8> {
        let length = u8::try_from(member.len()).expect("short name");
        let mut zip = b"PK\x03\x04\x0a\0".to_vec();
        zip.extend([0; 20]);
        zip.extend([length, 0, 0, 0]);
        zip.extend(member.as_bytes());
        let directory = u8::try_from(zip.len()).expect("short zip");
        zip.extend(b"PK\x01\x02\x0a\0\x0a\0");
        zip.extend([0; 20]);
        zip.extend([length, 0]);
        zip.extend([0; 16]);
        zip.extend(member.as_bytes());
        let size = 46 + length;
        zip.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
        zip.extend([size, 0, 0, 0, directory, 0, 0, 0, 0, 0]);
        zip
    }

    #[test]
    fn a_zip_goes_where_the_file_inside_it_belongs() {
        const MACHINE: &[(&str, MediaKind)] = &[
            ("cartridge-1", MediaKind::Cartridge),
            ("tape-1", MediaKind::Tape),
        ];
        let path = std::env::temp_dir().join(format!("emu198x-ui-drop-{}.zip", std::process::id()));
        let file = path.to_str().expect("UTF-8 path");
        for (member, states, target) in [
            ("a.rom", &[][..], into("cartridge-1", MediaKind::Cartridge)),
            ("a.tap", &[], into("tape-1", MediaKind::Tape)),
            // Named after its chip, so nothing else claims it.
            ("a.ic1", &[], into("cartridge-1", MediaKind::Cartridge)),
            // A machine that opens zipped states gets first refusal.
            ("a.ic1", &["zip"], Target::State),
        ] {
            std::fs::write(&path, zip_of(member)).expect("zip should write");
            assert_eq!(placed(&[file], MACHINE, states), [target], "{member}");
        }
        std::fs::write(&path, zip_of("a.txt")).expect("zip should write");
        assert!(matches!(
            placed(&[file], MACHINE, &[])[0],
            Target::Refused(_)
        ));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn an_unreadable_zip_is_refused() {
        let targets = placed(&["/nonexistent/game.zip"], C64, &["zip"]);
        assert!(matches!(&targets[0], Target::Refused(why) if why.contains("game.zip")));
    }
}
