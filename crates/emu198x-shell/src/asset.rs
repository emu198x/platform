//! Host-side asset loading helpers.
//!
//! Emulated machines should receive normalized raw media bytes. Archive
//! unpacking is therefore a host concern, not a runtime concern.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use thiserror::Error;
use zip::ZipArchive;

use crate::gzip::{gunzip, gunzipped_name};
use crate::media::MediaKind;

/// One asset loaded from disk, optionally from inside one archive member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedAsset {
    /// The raw image bytes ready for runtime loading.
    pub bytes: Vec<u8>,
    /// The selected archive member path when the source was compressed. For a
    /// gzip file, alone or in a zip, it is the name of the image inside:
    /// `Game.adf` for `Game.adz`.
    pub archive_member: Option<String>,
}

/// Error surfaced while loading one host-side asset.
#[derive(Debug, Error)]
pub enum AssetLoadError {
    /// One filesystem operation failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// One zip archive could not be parsed.
    #[error("archive {path} is not a valid zip file: {reason}")]
    InvalidZip {
        /// Archive path on disk.
        path: PathBuf,
        /// Parser failure note.
        reason: String,
    },

    /// The archive had no non-directory members.
    #[error("archive {path} does not contain any files")]
    EmptyArchive {
        /// Archive path on disk.
        path: PathBuf,
    },

    /// No suitable archive member matched the expected asset kind.
    #[error("archive {path} does not contain a loadable {expected}")]
    NoMatchingArchiveMember {
        /// Archive path on disk.
        path: PathBuf,
        /// Human-readable expected member description.
        expected: &'static str,
    },

    /// More than one suitable archive member was present and none could be
    /// chosen automatically. Select one by appending `#<name-or-index>` to the
    /// path (e.g. `roms.zip#poleposc` or `roms.zip#2`).
    #[error(
        "archive {path} contains multiple loadable {expected} entries; \
         select one with PATH#<name-or-index>: {members:?}"
    )]
    AmbiguousArchiveMembers {
        /// Archive path on disk.
        path: PathBuf,
        /// Human-readable expected member description.
        expected: &'static str,
        /// Matching member paths inside the archive.
        members: Vec<String>,
    },

    /// A `#<fragment>` selector matched no loadable member.
    #[error("archive {path} has no {expected} matching '#{fragment}'; candidates: {members:?}")]
    NoMemberMatchesFragment {
        /// Archive path on disk.
        path: PathBuf,
        /// Human-readable expected member description.
        expected: &'static str,
        /// The selector fragment that matched nothing.
        fragment: String,
        /// The loadable member paths available to choose from.
        members: Vec<String>,
    },
}

/// Reads one firmware asset from disk, expanding a zip archive or a gzip file
/// when required.
///
/// # Errors
///
/// Returns an error if file I/O fails, the zip container is invalid, or the
/// archive does not contain exactly one firmware-like file.
pub fn read_firmware_asset(path: &Path) -> Result<LoadedAsset, AssetLoadError> {
    const TYPES: ArchiveTypes = ArchiveTypes {
        expected: "firmware image",
        common: &["rom", "bin"],
        other: &[],
    };
    read_asset(path, &TYPES, |_| false)
}

/// Reads one host-side source or program asset from disk, expanding a zip
/// archive or a gzip file when required.
///
/// # Errors
///
/// Returns an error if file I/O fails, the zip container is invalid, or the
/// archive does not contain exactly one `.bas`, `.prg`, `.t64`, `.d64`, or
/// `.p00` member. (Direct, non-zipped files skip the extension check, so the
/// numbered PC64 variants `.p01`, `.p02`, … load directly too.)
pub fn read_program_asset(path: &Path) -> Result<LoadedAsset, AssetLoadError> {
    const TYPES: ArchiveTypes = ArchiveTypes {
        expected: "program file",
        common: &["bas", "d64", "prg", "t64", "p00"],
        other: &[],
    };
    read_asset(path, &TYPES, |_| false)
}

/// Reads one media asset from disk, expanding a zip archive or a gzip file when
/// required.
///
/// A gzip file is one whose name ends in `.gz` or, for an Amiga disk, `.adz`.
/// It may unpack to 32 MiB at most. An archive may hold gzip files too, and
/// they are considered when it has no image that isn't packed.
///
/// A cartridge archive that holds a single file loads whatever the file is
/// called, because dumps are sometimes named after their chip (`mpr-5439.ic1`).
/// It is still refused when the extension is another kind of media's or a
/// document's.
///
/// An archive may hold a game in several machines' formats. Types that only a
/// few machines load are considered when the archive has none of the common
/// ones; `PATH.zip#NAME` picks one of them regardless.
///
/// # Errors
///
/// Returns an error if file I/O fails, the zip container is invalid, or the
/// archive does not contain exactly one image compatible with the media kind.
pub fn read_media_asset(path: &Path, kind: MediaKind) -> Result<LoadedAsset, AssetLoadError> {
    let accept_only_file = match kind {
        MediaKind::Cartridge => could_be_a_cartridge,
        _ => |_: &str| false,
    };
    read_asset(path, &archive_types(kind), accept_only_file)
}

fn read_asset(
    path: &Path,
    types: &ArchiveTypes,
    accept_only_file: fn(&str) -> bool,
) -> Result<LoadedAsset, AssetLoadError> {
    let (path, member) = split_member_fragment(path);
    if !is_zip_path(&path) {
        let bytes = fs::read(&path)?;
        let image_name = path
            .file_name()
            .and_then(|name| gunzipped_name(&name.to_string_lossy()));
        return Ok(LoadedAsset {
            bytes: match image_name {
                Some(_) => gunzip(&bytes)?,
                None => bytes,
            },
            archive_member: image_name,
        });
    }

    read_zip_asset(&path, types, accept_only_file, member.as_deref())
}

/// Splits a trailing `#<fragment>` member selector off a `*.zip` path, e.g.
/// `roms.zip#poleposc` → (`roms.zip`, `Some("poleposc")`). Only `.zip` bases
/// are split, so ordinary paths containing `#` are left intact.
fn split_member_fragment(path: &Path) -> (PathBuf, Option<String>) {
    if let Some(text) = path.to_str()
        && let Some(hash) = text.rfind('#')
    {
        let (base, fragment) = (&text[..hash], &text[hash + 1..]);
        let base_is_zip = Path::new(base)
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
        if base_is_zip && !fragment.is_empty() {
            return (PathBuf::from(base), Some(fragment.to_owned()));
        }
    }
    (path.to_path_buf(), None)
}

fn read_zip_asset(
    path: &Path,
    types: &ArchiveTypes,
    accept_only_file: fn(&str) -> bool,
    member: Option<&str>,
) -> Result<LoadedAsset, AssetLoadError> {
    let expected = types.expected;
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file).map_err(|reason| AssetLoadError::InvalidZip {
        path: path.to_path_buf(),
        reason: reason.to_string(),
    })?;

    let mut file_count = 0usize;
    let mut matches = Vec::new();
    let mut others = Vec::new();
    let mut gzipped = Vec::new();
    let mut unmatched = Vec::new();

    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|reason| AssetLoadError::InvalidZip {
                path: path.to_path_buf(),
                reason: reason.to_string(),
            })?;
        if entry.is_dir() {
            continue;
        }

        file_count += 1;
        let name = entry
            .name()
            .map_err(|reason| AssetLoadError::InvalidZip {
                path: path.to_path_buf(),
                reason: reason.to_string(),
            })?
            .into_owned();
        if entry_name_matches(&name, types.common) {
            matches.push((index, name));
        } else if let Some(image) = gunzipped_name(&name)
            && (entry_name_matches(&image, types.common) || entry_name_matches(&image, types.other))
        {
            gzipped.push((index, name));
        } else if entry_name_matches(&name, types.other) {
            others.push((index, name));
        } else {
            unmatched.push((index, name));
        }
    }

    if file_count == 0 {
        return Err(AssetLoadError::EmptyArchive {
            path: path.to_path_buf(),
        });
    }

    // Deterministic order so a `#<index>` selector is stable; this also sorts a
    // merged MAME set's root parent ahead of its `clonename/…` subdir clones.
    matches.sort_by(|a, b| a.1.cmp(&b.1));
    others.sort_by(|a, b| a.1.cmp(&b.1));
    gzipped.sort_by(|a, b| a.1.cmp(&b.1));
    for mut less_common in [others, gzipped] {
        let names_none_so_far = member.is_some_and(|fragment| {
            matches!(select_by_fragment(&matches, fragment), FragmentMatch::None)
        });
        if matches.is_empty() || names_none_so_far {
            matches.append(&mut less_common);
        }
    }
    if matches.is_empty() && unmatched.len() == 1 && accept_only_file(&unmatched[0].1) {
        matches = unmatched;
    }
    if matches.is_empty() {
        return Err(AssetLoadError::NoMatchingArchiveMember {
            path: path.to_path_buf(),
            expected,
        });
    }

    let names = || matches.iter().map(|(_, name)| name.clone()).collect();

    let chosen = if let Some(fragment) = member {
        match select_by_fragment(&matches, fragment) {
            FragmentMatch::One(index) => index,
            FragmentMatch::None => {
                return Err(AssetLoadError::NoMemberMatchesFragment {
                    path: path.to_path_buf(),
                    expected,
                    fragment: fragment.to_owned(),
                    members: names(),
                });
            }
            FragmentMatch::Ambiguous(members) => {
                return Err(AssetLoadError::AmbiguousArchiveMembers {
                    path: path.to_path_buf(),
                    expected,
                    members,
                });
            }
        }
    } else if matches.len() == 1 {
        0
    } else {
        // No selector: prefer the single archive-root member (in a merged MAME
        // set that is the parent; clones live in `clonename/…` subdirs).
        let roots: Vec<usize> = (0..matches.len())
            .filter(|&i| !matches[i].1.contains('/'))
            .collect();
        match roots.as_slice() {
            [only] => *only,
            _ => {
                return Err(AssetLoadError::AmbiguousArchiveMembers {
                    path: path.to_path_buf(),
                    expected,
                    members: names(),
                });
            }
        }
    };

    let (index, member_name) = matches[chosen].clone();
    let mut entry = archive
        .by_index(index)
        .map_err(|reason| AssetLoadError::InvalidZip {
            path: path.to_path_buf(),
            reason: reason.to_string(),
        })?;
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes)?;

    let image_name = gunzipped_name(&member_name);
    if image_name.is_some() {
        bytes = gunzip(&bytes)?;
    }
    Ok(LoadedAsset {
        bytes,
        archive_member: Some(image_name.unwrap_or(member_name)),
    })
}

/// Outcome of resolving a `#<fragment>` selector against the matched members.
enum FragmentMatch {
    /// Exactly one member resolved, at this index into the sorted matches.
    One(usize),
    /// The fragment matched nothing.
    None,
    /// The fragment matched several members.
    Ambiguous(Vec<String>),
}

/// Resolves a selector fragment: a bare integer is an index into the sorted
/// matches; otherwise a case-insensitive substring of the member path (so a
/// MAME clone's short name like `poleposc`, or a descriptive `tron`/`pal`,
/// selects it).
fn select_by_fragment(matches: &[(usize, String)], fragment: &str) -> FragmentMatch {
    if let Ok(index) = fragment.parse::<usize>() {
        return if index < matches.len() {
            FragmentMatch::One(index)
        } else {
            FragmentMatch::None
        };
    }
    let needle = fragment.to_ascii_lowercase();
    let hits: Vec<usize> = (0..matches.len())
        .filter(|&i| matches[i].1.to_ascii_lowercase().contains(&needle))
        .collect();
    match hits.as_slice() {
        [] => FragmentMatch::None,
        [one] => FragmentMatch::One(*one),
        _ => FragmentMatch::Ambiguous(hits.iter().map(|&i| matches[i].1.clone()).collect()),
    }
}

fn is_zip_path(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
}

fn entry_name_matches(name: &str, extensions: &[&str]) -> bool {
    Path::new(name)
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| {
            extensions
                .iter()
                .any(|expected| ext.eq_ignore_ascii_case(expected))
        })
}

/// Whether an archive's only file may be a cartridge image, although its
/// extension is not a cartridge's.
fn could_be_a_cartridge(name: &str) -> bool {
    let image_name = gunzipped_name(name);
    let name = image_name.as_deref().unwrap_or(name);
    const DOCUMENTS: &[&str] = &["diz", "htm", "html", "nfo", "pdf", "txt"];
    const LISTINGS_AND_CONTAINERS: &[&str] = &["bas", "p00", "t64"];
    ![
        MediaKind::Tape,
        MediaKind::Disk,
        MediaKind::Optical,
        MediaKind::Snapshot,
        MediaKind::Program,
    ]
    .into_iter()
    .map(archive_types)
    .flat_map(|types| [types.common, types.other])
    .chain([DOCUMENTS, LISTINGS_AND_CONTAINERS])
    .any(|extensions| entry_name_matches(name, extensions))
}

/// Which files in an archive are one kind of asset.
struct ArchiveTypes {
    /// What the asset is called in an error.
    expected: &'static str,
    /// Extensions looked for first.
    common: &'static [&'static str],
    /// Extensions looked for when the archive has none of the common ones.
    ///
    /// An archive often holds one of these beside the file its user wants: the
    /// same tape as `.tap` and `.cdt`, a `.scl` with its `.trd`, or a
    /// compiler's `.o` beside a `.tzx`. They don't make such an archive
    /// ambiguous.
    other: &'static [&'static str],
}

/// The file extensions of a kind of media, across every machine, in lower case
/// and without the dot. [`read_media_asset`] looks for these in a zip.
pub fn media_extensions(kind: MediaKind) -> impl Iterator<Item = &'static str> {
    let types = archive_types(kind);
    types.common.iter().chain(types.other).copied()
}

fn archive_types(kind: MediaKind) -> ArchiveTypes {
    match kind {
        MediaKind::Tape => ArchiveTypes {
            expected: "tape image",
            common: &["cas", "csw", "pzx", "tap", "tzx"],
            other: &["80", "81", "cdt", "mtx", "o", "p", "p81", "uef"],
        },
        MediaKind::Disk => ArchiveTypes {
            expected: "disk image",
            common: &[
                "adf", "atr", "d64", "d71", "d81", "dsk", "g64", "ipf", "nib", "trd", "vdk", "woz",
            ],
            // An `.adz` is an `.adf` packed with gzip, and a `.dms` holds a
            // packed Amiga disk too.
            other: &[
                "adl", "adz", "dms", "dsd", "fds", "img", "msa", "scl", "ssd", "st",
            ],
        },
        MediaKind::Cartridge => ArchiveTypes {
            expected: "cartridge image",
            common: &[
                "a26", "a52", "a78", "bin", "car", "col", "crt", "dgn", "gb", "gbc", "gen", "gg",
                "md", "nes", "rom", "sc", "sfc", "sg", "smc", "smd", "sms",
            ],
            // A Microdrive cartridge.
            other: &["mdr"],
        },
        MediaKind::Optical => ArchiveTypes {
            expected: "optical image",
            common: &["bin", "ccd", "chd", "cue", "img", "iso"],
            other: &[],
        },
        MediaKind::Snapshot => ArchiveTypes {
            expected: "snapshot image",
            common: &["pak", "pst", "sna", "szx", "z80"],
            other: &["ace"],
        },
        // All are looked for together. A `.bin` beside a `.prg` may be a
        // cartridge dump, and a machine told to run the wrong one would start.
        MediaKind::Program => ArchiveTypes {
            expected: "program image",
            common: &["atm", "bin", "prg", "run", "xex"],
            // A container of Commodore programs, often beside the `.prg`.
            other: &["t64"],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::{Cursor, Write};

    use crate::gzip::tests::gzip;
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    fn write_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (name, bytes) in entries {
                writer
                    .start_file(*name, options)
                    .expect("zip test entry should start");
                writer
                    .write_all(bytes)
                    .expect("zip test entry should write");
            }
            writer.finish().expect("zip test archive should finish");
        }
        cursor.into_inner()
    }

    fn temp_path(suffix: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "emu198x-shell-asset-{}-{suffix}",
            std::process::id()
        ))
    }

    #[test]
    fn a_gzip_file_opens_as_the_image_inside_it() {
        let path = temp_path("packed");
        for (extension, kind, image_extension) in [
            ("adz", MediaKind::Disk, "adf"),
            ("ADF.GZ", MediaKind::Disk, "ADF"),
            ("d64.gz", MediaKind::Disk, "d64"),
            ("sms.gz", MediaKind::Cartridge, "sms"),
        ] {
            let (image, path) = (
                path.with_extension(image_extension),
                path.with_extension(extension),
            );
            let packed = gzip(b"an image");
            fs::write(&path, &packed).expect("fixture should write");
            let asset = read_media_asset(&path, kind).expect("a gzip file should open");
            assert_eq!(asset.bytes, b"an image", "{extension}");
            let name = image.file_name().and_then(OsStr::to_str).map(str::to_owned);
            assert_eq!(asset.archive_member, name, "{extension}");
            assert_eq!(fs::read(&path).expect("the file is still there"), packed);
            let _ = fs::remove_file(path);
        }
    }

    #[test]
    fn a_gzip_file_is_known_by_its_name_and_not_by_its_bytes() {
        let path = temp_path("named.adf");
        let packed = gzip(b"an image");
        fs::write(&path, &packed).expect("fixture should write");
        let asset = read_media_asset(&path, MediaKind::Disk).expect("an ADF should open");
        assert_eq!(asset.bytes, packed);
        assert_eq!(asset.archive_member, None);

        let path = path.with_extension("adz");
        fs::write(&path, b"an image").expect("fixture should write");
        let error = read_media_asset(&path, MediaKind::Disk).expect_err("this isn't gzip");
        assert_eq!(error.to_string(), "not a gzip file");
        let _ = fs::remove_file(path.with_extension("adf"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn a_gzip_file_opens_from_a_zip() {
        let path = temp_path("packed.zip");
        let (first, second) = (gzip(b"first"), gzip(b"second"));
        let open = |entries: &[(&str, &[u8])], member: &str, kind| {
            fs::write(&path, write_zip(entries)).expect("zip should write");
            let path = format!("{}{member}", path.display());
            read_media_asset(Path::new(&path), kind)
                .map(|asset| (asset.bytes, asset.archive_member.unwrap_or_default()))
                .map_err(|error| error.to_string())
        };
        let opened = |bytes: &[u8], name: &str| Ok((bytes.to_vec(), name.to_owned()));

        for (name, image_name) in [("disks/a.adz", "disks/a.adf"), ("a.adf.gz", "a.adf")] {
            assert_eq!(
                open(
                    &[("readme.txt", b"notes"), (name, &first)],
                    "",
                    MediaKind::Disk
                ),
                opened(b"first", image_name)
            );
        }
        // A zip that opened before opens the same file now.
        for name in ["b.adf", "b.adl"] {
            let both: &[(&str, &[u8])] = &[("a.adz", &first), (name, b"plain")];
            assert_eq!(open(both, "", MediaKind::Disk), opened(b"plain", name));
        }
        let both: &[(&str, &[u8])] = &[("a.adz", &first), ("b.adf", b"plain")];
        assert_eq!(
            open(both, "#a.adz", MediaKind::Disk),
            opened(b"first", "a.adf")
        );
        let two: &[(&str, &[u8])] = &[("a.adz", &first), ("b.adz", &second)];
        assert!(open(two, "", MediaKind::Disk).is_err_and(|why| why.contains("multiple")));
        assert_eq!(open(two, "#1", MediaKind::Disk), opened(b"second", "b.adf"));
        // A disk or a document isn't a cartridge for being packed.
        for name in ["a.adz", "a.adf.gz", "readme.txt.gz"] {
            assert!(open(&[(name, &first)], "", MediaKind::Cartridge).is_err());
        }
        let _ = fs::remove_file(path);
    }

    #[test]
    fn a_dms_archive_opens_from_a_zip_as_it_is() {
        let path = temp_path("dms.zip");
        let open = |entries: &[(&str, &[u8])]| {
            fs::write(&path, write_zip(entries)).expect("zip should write");
            read_media_asset(&path, MediaKind::Disk).expect("a disk should open")
        };
        let asset = open(&[("file_id.diz", b"notes"), ("Game.DMS", b"DMS!")]);
        assert_eq!(asset.bytes, b"DMS!");
        assert_eq!(asset.archive_member.as_deref(), Some("Game.DMS"));
        // A zip that opened before opens the same file now.
        let asset = open(&[("a.dms", b"DMS!"), ("b.adf", b"plain")]);
        assert_eq!(asset.bytes, b"plain");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn read_media_asset_extracts_matching_member_from_zip() {
        let path = temp_path("media.zip");
        let zip = write_zip(&[
            ("manual.txt", b"not media"),
            ("Manic Miner.tzx", b"ZXTape!\x1A\x01"),
        ]);
        fs::write(&path, zip).expect("zip test fixture should write");

        let loaded = read_media_asset(&path, MediaKind::Tape)
            .expect("zip tape asset should extract one tzx member");

        assert_eq!(loaded.bytes, b"ZXTape!\x1A\x01");
        assert_eq!(loaded.archive_member.as_deref(), Some("Manic Miner.tzx"));

        let _ = fs::remove_file(path);
    }

    #[test]
    fn read_media_asset_extracts_spectrum_tape_and_disk_from_zip() {
        let tape = b"PZXT\x02\x00\x00\x00\x01\x00";
        let disk = [0x42; 256];
        for (kind, name, bytes) in [
            (MediaKind::Tape, "replay.PZX", tape.as_slice()),
            (
                MediaKind::Tape,
                "replay.CSW",
                b"Compressed Square Wave\x1a".as_slice(),
            ),
            (MediaKind::Disk, "replay.TRD", disk.as_slice()),
        ] {
            let path = temp_path(&format!("{name}.zip"));
            fs::write(&path, write_zip(&[("readme.txt", b"notes"), (name, bytes)]))
                .expect("archive fixture should write");

            let loaded = read_media_asset(&path, kind).expect("extract Spectrum media");
            assert_eq!(loaded.bytes, bytes);
            assert_eq!(loaded.archive_member.as_deref(), Some(name));
            fs::remove_file(path).expect("remove archive fixture");
        }
    }

    #[test]
    fn read_media_asset_preserves_utf8_member_names() {
        let path = temp_path("utf8.zip");
        let name = "Jeux/Évasion.tzx";
        fs::write(&path, write_zip(&[(name, b"tape")])).expect("UTF-8 fixture should write");

        let loaded = read_media_asset(&path, MediaKind::Tape)
            .expect("UTF-8 member should load without changing its name");
        assert_eq!(loaded.bytes, b"tape");
        assert_eq!(loaded.archive_member.as_deref(), Some(name));

        fs::remove_file(path).expect("UTF-8 fixture should be removed");
    }

    #[test]
    fn read_media_asset_decodes_cp437_member_names() {
        let path = temp_path("cp437.zip");
        let mut bytes = write_zip(&[("xvasion.tzx", b"tape")]);
        // Replace the name in both headers with CP437 é (0x82). Keeping the
        // byte length and file data unchanged leaves the archive valid.
        let offsets: Vec<_> = bytes
            .windows(b"xvasion.tzx".len())
            .enumerate()
            .filter_map(|(offset, name)| (name == b"xvasion.tzx").then_some(offset))
            .collect();
        assert_eq!(offsets.len(), 2, "local and central names must both change");
        for offset in offsets {
            bytes[offset] = 0x82;
        }
        fs::write(&path, bytes).expect("CP437 fixture should write");

        let loaded =
            read_media_asset(&path, MediaKind::Tape).expect("legacy CP437 member should load");
        assert_eq!(loaded.bytes, b"tape");
        assert_eq!(loaded.archive_member.as_deref(), Some("évasion.tzx"));

        fs::remove_file(path).expect("CP437 fixture should be removed");
    }

    #[test]
    fn read_media_asset_extracts_a26_cartridge_from_zip() {
        // TOSEC distributes Atari 2600 carts zipped with the `.a26` extension;
        // the cartridge match rules must recognise it.
        let path = temp_path("cart-a26.zip");
        let zip = write_zip(&[("scans.txt", b"not a rom"), ("Combat.a26", &[0xEA; 2048])]);
        fs::write(&path, zip).expect("zip test fixture should write");

        let loaded = read_media_asset(&path, MediaKind::Cartridge)
            .expect("zip cartridge asset should extract the .a26 member");

        assert_eq!(loaded.bytes.len(), 2048);
        assert_eq!(loaded.archive_member.as_deref(), Some("Combat.a26"));

        let _ = fs::remove_file(path);
    }

    #[test]
    fn read_media_asset_extracts_dragon_pak_snapshot() {
        let path = temp_path("snapshot.zip");
        let zip = write_zip(&[("manual.txt", b"not media"), ("game.pak", &[0x35, 0x7f])]);
        fs::write(&path, zip).expect("zip test fixture should write");

        let loaded = read_media_asset(&path, MediaKind::Snapshot)
            .expect("zip snapshot asset should extract one PAK member");

        assert_eq!(loaded.bytes, vec![0x35, 0x7f]);
        assert_eq!(loaded.archive_member.as_deref(), Some("game.pak"));

        let _ = fs::remove_file(path);
    }

    #[test]
    fn read_media_asset_extracts_sega_and_snes_cartridges_from_zip() {
        for ext in ["col", "gen", "gg", "sc", "sfc", "sg", "smc", "smd", "SMS"] {
            let member = format!("Game.{ext}");
            let path = temp_path(&format!("cart-{ext}.zip"));
            let zip = write_zip(&[("readme.txt", b"notes"), (&member, ext.as_bytes())]);
            fs::write(&path, zip).expect("zip test fixture should write");
            let loaded = read_media_asset(&path, MediaKind::Cartridge).expect(ext);
            assert_eq!(loaded.bytes, ext.as_bytes());
            assert_eq!(loaded.archive_member, Some(member));
            let _ = fs::remove_file(path);
        }
    }

    #[test]
    fn an_archives_only_file_is_a_cartridge_whatever_its_chip_name() {
        let path = temp_path("chip.zip");
        for name in ["mpr-5439.ic1", "GAME"] {
            fs::write(&path, write_zip(&[(name, b"cart")])).expect("zip should write");
            let loaded = read_media_asset(&path, MediaKind::Cartridge).expect(name);
            assert_eq!(loaded.bytes, b"cart");
            assert_eq!(loaded.archive_member.as_deref(), Some(name));
        }
        let refused: [&[(&str, &[u8])]; 5] = [
            &[("game.tap", b"")],
            &[("game.d64", b"")],
            &[("game.sna", b"")],
            &[("readme.txt", b"")],
            &[("a.ic1", b""), ("b.ic2", b"")],
        ];
        for entries in refused {
            fs::write(&path, write_zip(entries)).expect("zip should write");
            assert!(
                matches!(
                    read_media_asset(&path, MediaKind::Cartridge),
                    Err(AssetLoadError::NoMatchingArchiveMember { .. })
                ),
                "{entries:?}"
            );
        }
        fs::write(&path, write_zip(&[("a.ic1", b"")])).expect("zip should write");
        assert!(read_media_asset(&path, MediaKind::Disk).is_err());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn a_zip_opens_for_every_type_a_machine_loads() {
        let path = temp_path("every-type.zip");
        for (kind, extensions) in [
            (
                MediaKind::Tape,
                &["80", "81", "cdt", "mtx", "o", "p", "p81", "uef"][..],
            ),
            (
                MediaKind::Disk,
                &["adl", "dsd", "fds", "img", "msa", "scl", "ssd", "st"],
            ),
            (MediaKind::Cartridge, &["mdr"]),
            (MediaKind::Snapshot, &["ace"]),
            (
                MediaKind::Program,
                &["atm", "bin", "prg", "run", "t64", "xex"],
            ),
        ] {
            for extension in extensions {
                let member = format!("Game.{}", extension.to_ascii_uppercase());
                fs::write(
                    &path,
                    write_zip(&[("readme.txt", b"notes"), (&member, b"G")]),
                )
                .expect("zip should write");
                let loaded = read_media_asset(&path, kind).expect(extension);
                assert_eq!(loaded.bytes, b"G");
                assert_eq!(loaded.archive_member, Some(member));
            }
        }
        let _ = fs::remove_file(path);
    }

    #[test]
    fn a_second_format_beside_a_common_one_does_not_make_a_zip_ambiguous() {
        let path = temp_path("two-formats.zip");
        for (kind, common, other) in [
            (MediaKind::Tape, "game.tap", "game.cdt"),
            (MediaKind::Tape, "game.tzx", "main.o"),
            (MediaKind::Disk, "game.trd", "game.scl"),
            (MediaKind::Disk, "demo.adf", "demo.st"),
            (MediaKind::Snapshot, "game.z80", "game.ace"),
            (MediaKind::Cartridge, "game.rom", "game.mdr"),
        ] {
            fs::write(&path, write_zip(&[(other, b"other"), (common, b"common")]))
                .expect("zip should write");
            let loaded = read_media_asset(&path, kind).expect(common);
            assert_eq!(loaded.archive_member.as_deref(), Some(common));

            let selector = PathBuf::from(format!("{}#{other}", path.display()));
            let loaded = read_media_asset(&selector, kind).expect(other);
            assert_eq!(loaded.archive_member.as_deref(), Some(other));

            // A name both files share still means the common one.
            let shared = common.split_once('.').expect("has an extension").0;
            if other.starts_with(shared) {
                let selector = PathBuf::from(format!("{}#{shared}", path.display()));
                let loaded = read_media_asset(&selector, kind).expect(shared);
                assert_eq!(loaded.archive_member.as_deref(), Some(common));
            }
        }
        let _ = fs::remove_file(path);
    }

    #[test]
    fn a_zip_with_no_clear_choice_is_ambiguous() {
        let path = temp_path("no-choice.zip");
        for (kind, first, second) in [
            (MediaKind::Tape, "a.mtx", "b.mtx"),
            (MediaKind::Disk, "disk a.st", "disk b.msa"),
            // A cartridge dump beside a program: loading the wrong one would
            // start and run rubbish.
            (MediaKind::Program, "game.bin", "game.prg"),
        ] {
            fs::write(&path, write_zip(&[(first, b"1"), (second, b"2")]))
                .expect("zip should write");
            match read_media_asset(&path, kind) {
                Err(AssetLoadError::AmbiguousArchiveMembers { members, .. }) => {
                    assert_eq!(members, [first, second]);
                }
                other => panic!("{first} and {second}: {other:?}"),
            }
        }
        let _ = fs::remove_file(path);
    }

    #[test]
    fn a_program_is_not_taken_for_a_cartridge() {
        let path = temp_path("program-not-cart.zip");
        for name in ["game.prg", "game.run", "game.xex", "game.t64"] {
            fs::write(&path, write_zip(&[(name, b"")])).expect("zip should write");
            assert!(
                matches!(
                    read_media_asset(&path, MediaKind::Cartridge),
                    Err(AssetLoadError::NoMatchingArchiveMember { .. })
                ),
                "{name}"
            );
        }
        let _ = fs::remove_file(path);
    }

    #[test]
    fn read_media_asset_rejects_ambiguous_zip_members() {
        let path = temp_path("ambiguous.zip");
        let zip = write_zip(&[("a.tap", b"a"), ("b.tzx", b"b")]);
        fs::write(&path, zip).expect("zip test fixture should write");

        let error =
            read_media_asset(&path, MediaKind::Tape).expect_err("multiple tape members must fail");

        assert!(matches!(
            error,
            AssetLoadError::AmbiguousArchiveMembers { .. }
        ));

        let _ = fs::remove_file(path);
    }

    #[test]
    fn read_firmware_asset_reads_plain_file() {
        let path = temp_path("48.rom");
        fs::write(&path, [0x01, 0x02, 0x03]).expect("firmware fixture should write");

        let loaded = read_firmware_asset(&path).expect("plain firmware file should read directly");

        assert_eq!(loaded.bytes, vec![0x01, 0x02, 0x03]);
        assert_eq!(loaded.archive_member, None);

        let _ = fs::remove_file(path);
    }

    /// A merged MAME software-list zip: the parent ROM at the archive root and
    /// clones in `clonename/…` subdirs. Mirrors the real `a2600/polepos.zip`.
    fn merged_software_list_zip() -> Vec<u8> {
        write_zip(&[
            ("pole position (cx2694).bin", &[0xA0; 32]),
            ("polepos1/pole position [a].bin", &[0xA1; 32]),
            ("poleposc/pole position (cce).bin", &[0xCC; 32]),
            ("polepost/pole position (tron).bin", &[0x70; 32]),
        ])
    }

    #[test]
    fn merged_zip_loads_the_root_parent_by_default() {
        let path = temp_path("merged.zip");
        fs::write(&path, merged_software_list_zip()).expect("fixture writes");

        let loaded = read_media_asset(&path, MediaKind::Cartridge)
            .expect("the single root member (parent) loads with no selector");
        assert_eq!(loaded.bytes[0], 0xA0);
        assert_eq!(
            loaded.archive_member.as_deref(),
            Some("pole position (cx2694).bin")
        );

        let _ = fs::remove_file(path);
    }

    #[test]
    fn member_fragment_selects_a_clone_by_short_name() {
        let path = temp_path("merged-name.zip");
        fs::write(&path, merged_software_list_zip()).expect("fixture writes");
        let selector = PathBuf::from(format!("{}#poleposc", path.display()));

        let loaded = read_media_asset(&selector, MediaKind::Cartridge)
            .expect("clone subdir short name selects it");
        assert_eq!(loaded.bytes[0], 0xCC);

        // A descriptive substring works too.
        let selector = PathBuf::from(format!("{}#tron", path.display()));
        let loaded = read_media_asset(&selector, MediaKind::Cartridge)
            .expect("descriptive substring selects");
        assert_eq!(loaded.bytes[0], 0x70);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn member_fragment_selects_by_index() {
        let path = temp_path("merged-index.zip");
        fs::write(&path, merged_software_list_zip()).expect("fixture writes");
        // Sorted order puts the space-prefixed root parent first (#0).
        let selector = PathBuf::from(format!("{}#0", path.display()));

        let loaded = read_media_asset(&selector, MediaKind::Cartridge).expect("index selects");
        assert_eq!(loaded.bytes[0], 0xA0);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn member_fragment_miss_is_reported_with_candidates() {
        let path = temp_path("merged-miss.zip");
        fs::write(&path, merged_software_list_zip()).expect("fixture writes");
        let selector = PathBuf::from(format!("{}#nonesuch", path.display()));

        let error = read_media_asset(&selector, MediaKind::Cartridge)
            .expect_err("a fragment matching nothing fails");
        assert!(matches!(
            error,
            AssetLoadError::NoMemberMatchesFragment { .. }
        ));

        let _ = fs::remove_file(path);
    }

    #[test]
    fn multiple_root_members_stay_ambiguous() {
        // Two members both at the archive root, no selector: nothing to prefer.
        let path = temp_path("multi-root.zip");
        let zip = write_zip(&[("a.bin", &[0x01; 16]), ("b.bin", &[0x02; 16])]);
        fs::write(&path, zip).expect("fixture writes");

        let error = read_media_asset(&path, MediaKind::Cartridge)
            .expect_err("two root members are ambiguous");
        assert!(matches!(
            error,
            AssetLoadError::AmbiguousArchiveMembers { .. }
        ));

        let _ = fs::remove_file(path);
    }
}
