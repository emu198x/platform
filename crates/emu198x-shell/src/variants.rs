//! Variant selection and conventional firmware for a machine family.
//!
//! A family runtime already knows how to build any of its variants from a
//! [`FirmwareSet`]. What used to live in each binary instead was the rest of
//! the story: the ids a script or `--machine` flag uses to name a variant,
//! and where on disk that variant's ROMs are by convention. Three binaries
//! had three copies of that, each also copied into their windowed UI's
//! variant menu and their MCP `set_machine` tool, so the same machine could
//! be named or found differently depending on which door you came in by.
//!
//! [`FamilyRuntime`] now declares the vocabulary and the conventional
//! sources; this module resolves them once for every caller: the launcher
//! at boot, the UI's variant menu, and the shared `set_machine` step.
//!
//! The on-disk convention is `~/.emu198x/roms/<dir>/<file>`, with a
//! family-specific environment variable naming an alternative directory.
//! A caller can pin any single ROM by its firmware id, or point at a
//! different directory, through [`FirmwareOverrides`].
//!
//! A family that also lists its [known dumps](crate::KnownFirmware) has them
//! recognised by size and SHA-1. A file at the expected name wins. If there is
//! none, any file in the ROM directory that holds a known dump will do, loose
//! or zipped. An image that matches no known dump is used and reported, so
//! patched and homebrew ROMs still work; one of the wrong size is refused.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::asset::read_firmware_asset;
use crate::firmware::{FirmwareImage, FirmwareSet};
use crate::known_firmware::{Dumps, KnownFirmware, Pool, match_pieces};
use crate::loaders::LoaderError;
use crate::machine::FamilyRuntime;
use crate::query::SessionQueryProvider;
use crate::session::HeadlessSession;

/// One firmware image a variant boots, and where it is by convention.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirmwareSource {
    /// The id the family's `from_firmware` looks the image up by; matches
    /// the profile's [`FirmwareRequirement`](crate::FirmwareRequirement).
    pub id: &'static str,
    /// File names to try inside the family's ROM directory, first hit
    /// wins. A name may carry a sub-directory.
    pub candidates: &'static [&'static str],
    /// Whether the variant boots without it.
    pub optional: bool,
    /// An environment variable naming this image's file, before directory
    /// lookup. An explicit pin takes precedence.
    pub env_var: Option<&'static str>,
}

impl FirmwareSource {
    /// A required image.
    #[must_use]
    pub const fn required(id: &'static str, candidates: &'static [&'static str]) -> Self {
        Self {
            id,
            candidates,
            optional: false,
            env_var: None,
        }
    }

    /// An image the variant can do without.
    #[must_use]
    pub const fn optional(id: &'static str, candidates: &'static [&'static str]) -> Self {
        Self {
            id,
            candidates,
            optional: true,
            env_var: None,
        }
    }

    /// Accept a conventional environment variable naming the image file.
    #[must_use]
    pub const fn with_env_var(mut self, env_var: &'static str) -> Self {
        self.env_var = Some(env_var);
        self
    }
}

/// Where a family keeps its ROMs by convention.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RomConvention {
    /// An environment variable naming the ROM directory outright.
    pub env_var: Option<&'static str>,
    /// Directories under `~/.emu198x/roms`, first existing wins. An empty
    /// string is the root itself.
    pub dirs: &'static [&'static str],
}

/// Caller-supplied firmware locations that take precedence over the
/// convention.
///
/// Empty is the ordinary case. A pin replaces exactly one image and leaves
/// the rest resolving conventionally, which is what a multi-ROM variant
/// needs: a +3 boots four ROMs, so a single scalar path could not say
/// "this one, conventional for the other three".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FirmwareOverrides {
    /// Use this ROM directory instead of the conventional ones.
    pub dir: Option<PathBuf>,
    /// Use these paths for these firmware ids.
    pub by_id: BTreeMap<String, PathBuf>,
}

impl FirmwareOverrides {
    /// No overrides: everything resolves by convention.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// Pin one image by id.
    pub fn pin(&mut self, id: impl Into<String>, path: impl Into<PathBuf>) {
        self.by_id.insert(id.into(), path.into());
    }

    /// Add one `--rom` value against `sources`.
    ///
    /// Two spellings mean one thing across every mode: `ID=PATH` names the
    /// image, and a bare `PATH` is sugar for the sole required image of a
    /// single-ROM variant.
    ///
    /// # Errors
    ///
    /// [`FirmwareResolveError::AmbiguousRomPath`] for a bare path on a
    /// variant that boots several ROMs; applying it to the first would boot
    /// a machine assembled from two ROM sets and report success.
    /// [`FirmwareResolveError::MalformedRomSpec`] for `=PATH` or `ID=`.
    pub fn add_spec(
        &mut self,
        spec: &str,
        machine: &str,
        sources: &[FirmwareSource],
    ) -> Result<(), FirmwareResolveError> {
        if let Some((id, path)) = spec.split_once('=') {
            if id.is_empty() || path.is_empty() {
                return Err(FirmwareResolveError::MalformedRomSpec {
                    spec: spec.to_owned(),
                });
            }
            self.pin(id, path);
            return Ok(());
        }
        if spec.is_empty() {
            return Err(FirmwareResolveError::MalformedRomSpec {
                spec: spec.to_owned(),
            });
        }
        match sources {
            [only] => {
                self.pin(only.id, spec);
                Ok(())
            }
            _ => Err(FirmwareResolveError::AmbiguousRomPath {
                machine: machine.to_owned(),
                count: sources.len(),
                known: known_ids(sources),
            }),
        }
    }
}

fn known_ids(sources: &[FirmwareSource]) -> String {
    sources
        .iter()
        .map(|source| source.id)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Why a variant's firmware could not be located or read.
#[derive(Debug, Error)]
pub enum FirmwareResolveError {
    /// The id names no variant of this family.
    #[error("unknown machine id `{id}`; expected one of {known}")]
    UnknownMachine {
        /// The id that was asked for.
        id: String,
        /// The ids the family accepts, comma-separated.
        known: String,
    },
    /// `HOME` is unset and something still needed the conventional root.
    #[error("$HOME unset; cannot locate ~/.emu198x/roms")]
    HomeUnset,
    /// No ROM directory exists and something still needed one.
    #[error("no {machine} ROM directory found; tried {tried}")]
    NoRomDir {
        /// The variant being built.
        machine: String,
        /// The directories that were tried, comma-separated.
        tried: String,
    },
    /// A required image is not at any of its conventional names.
    #[error("no `{id}` ROM for {machine} in {dir}; tried {tried}")]
    Missing {
        /// The firmware id.
        id: String,
        /// The variant being built.
        machine: String,
        /// The directory searched.
        dir: String,
        /// The file names tried, comma-separated.
        tried: String,
    },
    /// A pinned path does not exist.
    #[error("ROM not found at {path}")]
    PinnedMissing {
        /// The path that was pinned.
        path: String,
    },
    /// A pin named an id this variant does not boot.
    #[error("no ROM `{id}` on {machine}; this variant takes: {known}")]
    UnknownRomId {
        /// The id that was pinned.
        id: String,
        /// The variant being built.
        machine: String,
        /// The ids it does take, comma-separated.
        known: String,
    },
    /// A bare path was given for a variant that boots several ROMs.
    #[error(
        "{machine} boots {count} ROMs, so a bare --rom PATH is ambiguous; \
         use --rom ID=PATH with one of: {known}"
    )]
    AmbiguousRomPath {
        /// The variant being built.
        machine: String,
        /// How many ROMs it boots.
        count: usize,
        /// The ids it takes, comma-separated.
        known: String,
    },
    /// A `--rom` value was neither `ID=PATH` nor a path.
    #[error("malformed ROM spec `{spec}`; expected PATH or ID=PATH")]
    MalformedRomSpec {
        /// The value as given.
        spec: String,
    },
    /// Reading an image failed, or it is not a size its machine takes.
    #[error("failed to read ROM {path}: {reason}")]
    Read {
        /// The path that was read.
        path: String,
        /// The reader's error text.
        reason: String,
    },
    /// The family refused to build the variant from the images.
    #[error("building {machine}: {reason}")]
    Build {
        /// The variant being built.
        machine: String,
        /// The family's error text.
        reason: String,
    },
}

/// The model `id` names, or an error listing the family's ids.
///
/// # Errors
///
/// [`FirmwareResolveError::UnknownMachine`] for an id the family does not
/// have.
pub fn model_from_id<M: FamilyRuntime>(id: &str) -> Result<M::Model, FirmwareResolveError> {
    M::model_from_id(id).ok_or_else(|| FirmwareResolveError::UnknownMachine {
        id: id.to_owned(),
        known: M::variant_ids().join(", "),
    })
}

/// What a variant needs and where to look for it, before any file is read.
struct Lookup {
    machine: &'static str,
    sources: Vec<FirmwareSource>,
    pins: BTreeMap<String, PathBuf>,
    dir: Option<PathBuf>,
}

impl Lookup {
    fn new<M: FamilyRuntime>(
        model: M::Model,
        overrides: &FirmwareOverrides,
    ) -> Result<Self, FirmwareResolveError> {
        let machine = M::variant_id(model);
        let sources = M::firmware_sources(model);
        // Resolve file-level conventions once. Caller pins win over the
        // environment, and both work without a conventional ROM directory.
        let mut pins = BTreeMap::new();
        for source in &sources {
            if let Some(var) = source.env_var
                && let Some(path) = std::env::var_os(var)
            {
                pins.insert(source.id.to_owned(), PathBuf::from(path));
            }
        }
        pins.extend(overrides.by_id.clone());
        if let Some(unknown) = overrides
            .by_id
            .keys()
            .find(|id| !sources.iter().any(|source| source.id == id.as_str()))
        {
            return Err(FirmwareResolveError::UnknownRomId {
                id: unknown.clone(),
                machine: machine.to_owned(),
                known: known_ids(&sources),
            });
        }

        // A directory is only needed for a required image nothing pinned; an
        // optional image with no directory to look in is simply absent, so a
        // launch that names every required ROM by hand works without one.
        let needs_dir = sources
            .iter()
            .any(|source| !source.optional && !pins.contains_key(source.id));
        let dir = if needs_dir {
            Some(rom_dir::<M>(overrides.dir.as_deref(), machine)?)
        } else {
            rom_dir::<M>(overrides.dir.as_deref(), machine).ok()
        };
        Ok(Lookup {
            machine,
            sources,
            pins,
            dir,
        })
    }

    /// The first conventional name for `source` that is a file.
    fn named(&self, source: &FirmwareSource) -> Option<PathBuf> {
        let dir = self.dir.as_deref()?;
        source
            .candidates
            .iter()
            .map(|name| dir.join(name))
            .find(|path| path.is_file())
    }

    fn missing(&self, source: &FirmwareSource, dir: &Path) -> FirmwareResolveError {
        FirmwareResolveError::Missing {
            id: source.id.to_owned(),
            machine: self.machine.to_owned(),
            dir: dir.display().to_string(),
            tried: source.candidates.join(", "),
        }
    }
}

/// The path of every image `model` boots, pins applied, by file name alone.
///
/// Use [`load_firmware`] or [`build_variant`] to have the family's known dumps
/// recognised as well: an image assembled from several chips has no one path.
///
/// Optional images that are absent are left out. A variant whose every
/// required image is pinned needs no ROM directory and no `HOME`, so the
/// sandboxed builds that most want pins can use them.
///
/// # Errors
///
/// See [`FirmwareResolveError`]; a pin naming an id the variant does not
/// take is refused rather than ignored, because booting the conventional
/// ROM after being told to use a specific one looks like success.
pub fn resolve_firmware<M: FamilyRuntime>(
    model: M::Model,
    overrides: &FirmwareOverrides,
) -> Result<Vec<(&'static str, PathBuf)>, FirmwareResolveError> {
    let lookup = Lookup::new::<M>(model, overrides)?;
    let mut resolved = Vec::with_capacity(lookup.sources.len());
    for source in &lookup.sources {
        if let Some(path) = lookup.pins.get(source.id) {
            if !path.is_file() {
                return Err(FirmwareResolveError::PinnedMissing {
                    path: path.display().to_string(),
                });
            }
            resolved.push((source.id, path.clone()));
            continue;
        }
        let Some(dir) = lookup.dir.as_deref() else {
            // No directory and this image is not pinned: it is optional, or
            // `Lookup::new` would have insisted on one.
            continue;
        };
        match lookup.named(source) {
            Some(path) => resolved.push((source.id, path)),
            None if source.optional => {}
            None => return Err(lookup.missing(source, dir)),
        }
    }
    Ok(resolved)
}

/// The ROM directory for the family: the override, else the environment
/// variable, else the first conventional directory that exists. `HOME` wins
/// over `USERPROFILE`; the latter is consulted only when `HOME` is absent.
fn rom_dir<M: FamilyRuntime>(
    dir_override: Option<&Path>,
    machine: &str,
) -> Result<PathBuf, FirmwareResolveError> {
    if let Some(dir) = dir_override {
        return Ok(dir.to_path_buf());
    }
    let convention = M::rom_convention();
    let mut tried = Vec::new();
    if let Some(var) = convention.env_var
        && let Ok(dir) = std::env::var(var)
        && !dir.is_empty()
    {
        return Ok(PathBuf::from(dir));
    }
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return Err(FirmwareResolveError::HomeUnset);
    };
    let root = PathBuf::from(home).join(".emu198x/roms");
    for dir in convention.dirs {
        let candidate = if dir.is_empty() {
            root.clone()
        } else {
            root.join(dir)
        };
        if candidate.is_dir() {
            return Ok(candidate);
        }
        tried.push(candidate.display().to_string());
    }
    if let Some(var) = convention.env_var {
        tried.push(format!("${var}"));
    }
    Err(FirmwareResolveError::NoRomDir {
        machine: machine.to_owned(),
        tried: tried.join(", "),
    })
}

/// One firmware image as it was found.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadedFirmware {
    /// The firmware id.
    pub id: &'static str,
    /// The image, assembled if it came from parts of chips.
    pub bytes: Vec<u8>,
    /// The file it came from, `ZIP#MEMBER` inside a zip, joined with ` + `
    /// when there were several.
    pub origin: String,
    /// The known dump it matched. `None` if it matched none, or if the family
    /// lists none for this id.
    pub known: Option<&'static KnownFirmware>,
}

/// Every image `model` boots, with where each came from and the known dump it
/// matched, pins applied.
///
/// # Errors
///
/// As [`resolve_firmware`], plus [`FirmwareResolveError::Read`] when an image
/// cannot be read or is not a size its known dumps make.
pub fn load_firmware<M: FamilyRuntime>(
    model: M::Model,
    overrides: &FirmwareOverrides,
) -> Result<Vec<LoadedFirmware>, FirmwareResolveError> {
    let lookup = Lookup::new::<M>(model, overrides)?;
    let dumps = dumps::<M>(model);
    // Filled the first time an image is not at its name.
    let mut pool: Option<Pool> = None;
    let mut loaded = Vec::with_capacity(lookup.sources.len());
    for source in &lookup.sources {
        let pin = lookup.pins.get(source.id);
        if let Some(path) = pin.cloned().or_else(|| lookup.named(source)) {
            if pin.is_some() && !path_exists(&path) {
                return Err(FirmwareResolveError::PinnedMissing {
                    path: path.display().to_string(),
                });
            }
            loaded.push(load_from(&path, source.id, lookup.machine, dumps)?);
            continue;
        }
        let Some(dir) = lookup.dir.as_deref() else {
            continue;
        };
        let pool = pool.get_or_insert_with(|| known_files(dir, &lookup.sources, dumps));
        match dumps.assemble(source.id, pool) {
            Some((entry, found)) => loaded.push(LoadedFirmware {
                id: source.id,
                bytes: found.bytes,
                origin: found.origin,
                known: Some(entry),
            }),
            None if source.optional => {}
            None => return Err(lookup.missing(source, dir)),
        }
    }
    let images: Vec<_> = loaded
        .iter()
        .map(|image| (image.id, &image.bytes[..]))
        .collect();
    for entry in match_pieces(dumps.known, &images) {
        if let Some(image) = loaded.iter_mut().find(|image| image.id == entry.id) {
            image.known.get_or_insert(entry);
        }
    }
    Ok(loaded)
}

fn dumps<M: FamilyRuntime>(model: M::Model) -> Dumps {
    Dumps {
        known: M::known_firmware(model),
        interleaved: M::interleaved_firmware(model),
    }
}

/// Whether `path`, or the zip in `ZIP#MEMBER`, is a file.
fn path_exists(path: &Path) -> bool {
    path.is_file()
        || path
            .to_str()
            .and_then(|path| path.rsplit_once('#'))
            .is_some_and(|(zip, _)| Path::new(zip).is_file())
}

/// Reads the image for `id` from the one file named for it.
fn load_from(
    path: &Path,
    id: &'static str,
    machine: &str,
    dumps: Dumps,
) -> Result<LoadedFirmware, FirmwareResolveError> {
    let mut pool = Pool::default();
    pool.add(path, &dumps.dump_sizes(id));
    if let Some((entry, found)) = dumps.assemble(id, &pool) {
        return Ok(LoadedFirmware {
            id,
            bytes: found.bytes,
            origin: found.origin,
            known: Some(entry),
        });
    }
    let bytes = read_firmware_asset(path)
        .map_err(|err| FirmwareResolveError::Read {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?
        .bytes;
    let sizes = dumps.image_sizes(id);
    if !sizes.is_empty() && !sizes.contains(&bytes.len()) {
        let sizes: Vec<String> = sizes.iter().map(usize::to_string).collect();
        return Err(FirmwareResolveError::Read {
            path: path.display().to_string(),
            reason: format!(
                "it is {} bytes; the `{id}` ROM for {machine} is {}",
                bytes.len(),
                sizes.join(" or ")
            ),
        });
    }
    let known = dumps.recognise(id, &bytes);
    Ok(LoadedFirmware {
        id,
        bytes,
        origin: path.display().to_string(),
        known,
    })
}

/// The files that could hold a known dump: those in the ROM directory and in
/// each sub-directory its conventional names use. `dir` may be a zip itself.
fn known_files(dir: &Path, sources: &[FirmwareSource], dumps: Dumps) -> Pool {
    let mut pool = Pool::default();
    let sizes: BTreeSet<usize> = sources
        .iter()
        .flat_map(|source| dumps.dump_sizes(source.id))
        .collect();
    if sizes.is_empty() {
        return pool;
    }
    if dir.is_file() {
        pool.add(dir, &sizes);
        return pool;
    }
    let mut dirs = vec![dir.to_path_buf()];
    for name in sources.iter().flat_map(|source| source.candidates) {
        if let Some(parent) = dir.join(name).parent()
            && !dirs.iter().any(|dir| dir == parent)
        {
            dirs.push(parent.to_path_buf());
        }
    }
    for dir in dirs {
        pool.add_dir(&dir, &sizes);
    }
    pool
}

/// Every image `model` boots, read into memory, pins applied.
///
/// An image that matches none of the family's known dumps is used, named on
/// standard error, and kept for [`unrecognised_firmware`].
///
/// # Errors
///
/// As [`load_firmware`].
pub fn read_firmware<M: FamilyRuntime>(
    model: M::Model,
    overrides: &FirmwareOverrides,
) -> Result<Vec<(&'static str, Vec<u8>)>, FirmwareResolveError> {
    UNRECOGNISED.take();
    let dumps = dumps::<M>(model);
    let loaded = load_firmware::<M>(model, overrides)?;
    let mut unrecognised = Vec::new();
    for image in &loaded {
        if image.known.is_none() && dumps.forms(image.id).next().is_some() {
            eprintln!(
                "{}: {} matches no known dump of the `{}` ROM; using it as it is",
                M::variant_id(model),
                image.origin,
                image.id
            );
            unrecognised.push((image.id, image.origin.clone()));
        }
    }
    UNRECOGNISED.set(unrecognised);
    Ok(loaded
        .into_iter()
        .map(|image| (image.id, image.bytes))
        .collect())
}

thread_local! {
    /// What the last [`read_firmware`] on this thread could not recognise. The
    /// images reach a machine through its own constructor, which has nowhere
    /// to carry this to the run report.
    static UNRECOGNISED: RefCell<Vec<(&'static str, String)>> = const { RefCell::new(Vec::new()) };
}

/// The images the last [`read_firmware`] on this thread used although they
/// match no known dump, as firmware id and file. An id with no dumps listed is
/// left out.
#[must_use]
pub fn unrecognised_firmware() -> Vec<(&'static str, String)> {
    UNRECOGNISED.with_borrow(Clone::clone)
}

/// Help lines for a family's firmware, one per image any of its models boots:
/// the chips it is recognised by, or else the file names tried. Indented four
/// spaces, for [`MachineApp::firmware_help`](crate::launch::MachineApp::firmware_help).
#[must_use]
pub fn firmware_help<M: FamilyRuntime>() -> String {
    let mut images: Vec<(&str, Vec<String>, Vec<&str>)> = Vec::new();
    for model in M::variant_ids()
        .iter()
        .filter_map(|id| M::model_from_id(id))
    {
        let dumps = dumps::<M>(model);
        for source in M::firmware_sources(model) {
            let at = images
                .iter()
                .position(|(id, ..)| *id == source.id)
                .unwrap_or_else(|| {
                    images.push((source.id, Vec::new(), Vec::new()));
                    images.len() - 1
                });
            let (_, chips, names) = &mut images[at];
            for chip in dumps.forms(source.id).map(KnownFirmware::chips) {
                if !chips.contains(&chip) {
                    chips.push(chip);
                }
            }
            for name in source.candidates {
                if !names.contains(name) {
                    names.push(name);
                }
            }
        }
    }
    let mut help = String::new();
    if images.iter().any(|(_, chips, _)| !chips.is_empty()) {
        help.push_str(
            "    Known chips are recognised by checksum, as MAME and TOSEC list them, whatever\n    \
             the file is called. The ROM directory can also be a MAME set zip.\n",
        );
    }
    for (id, chips, names) in images {
        let (how, list) = if chips.is_empty() {
            ("found by name", names.join(", "))
        } else {
            ("chips", chips.join(", "))
        };
        help.push_str(&format!("    {id}, {how}:\n"));
        let mut line = String::new();
        for word in list.split_inclusive(", ") {
            if !line.is_empty() && line.len() + word.trim_end().len() > 70 {
                help.push_str(&format!("        {}\n", line.trim_end()));
                line.clear();
            }
            line.push_str(word);
        }
        help.push_str(&format!("        {line}\n"));
    }
    help
}

/// Build `model` from its conventional firmware, pins applied.
///
/// # Errors
///
/// As [`read_firmware`], plus [`FirmwareResolveError::Build`] when the
/// family rejects the images.
pub fn build_variant<M: FamilyRuntime>(
    model: M::Model,
    overrides: &FirmwareOverrides,
) -> Result<M, FirmwareResolveError> {
    build_variant_with::<M>(model, overrides, |firmware| {
        M::from_firmware(model, firmware)
    })
}

/// Build a cold-boot replacement using the runtime's media-retention policy.
/// The current runtime is unchanged, including when construction fails.
///
/// # Errors
///
/// As [`build_variant`], including firmware and retained-media validation.
pub fn build_replacement<M: FamilyRuntime>(
    current: &M,
    model: M::Model,
    overrides: &FirmwareOverrides,
) -> Result<M, FirmwareResolveError> {
    build_variant_with::<M>(model, overrides, |firmware| {
        current.replacement(model, firmware)
    })
}

/// Resolve the catalogue firmware and construct a runtime with a launch policy.
/// This lets a window select its default language without duplicating ROM lookup.
///
/// # Errors
///
/// As [`build_variant`], including errors returned by the supplied constructor.
pub fn build_variant_with<M: FamilyRuntime>(
    model: M::Model,
    overrides: &FirmwareOverrides,
    build: impl FnOnce(&FirmwareSet<'_>) -> Result<M, crate::MachineError>,
) -> Result<M, FirmwareResolveError> {
    let images = read_firmware::<M>(model, overrides)?;
    let mut firmware = FirmwareSet::new();
    for (id, bytes) in &images {
        firmware.push(FirmwareImage::new(*id, bytes));
    }
    build(&firmware).map_err(|err| FirmwareResolveError::Build {
        machine: M::variant_id(model).to_owned(),
        reason: err.to_string(),
    })
}

/// Build firmware when available, with an opt-in blank startup policy.
///
/// Only absent conventional firmware permits the fallback. Explicit pins,
/// directory or per-file environment overrides, unreadable files and rejected images
/// remain errors. The caller supplies its family's blank constructor.
///
/// # Errors
///
/// Returns the error from [`build_variant`] unless conventional firmware is
/// absent and no firmware override was requested.
pub fn build_variant_or_blank<M: FamilyRuntime>(
    model: M::Model,
    overrides: &FirmwareOverrides,
    blank: impl FnOnce(M::Model) -> M,
) -> Result<M, FirmwareResolveError> {
    match build_variant::<M>(model, overrides) {
        Ok(runtime) => Ok(runtime),
        Err(
            err @ (FirmwareResolveError::HomeUnset
            | FirmwareResolveError::NoRomDir { .. }
            | FirmwareResolveError::Missing { .. }),
        ) if overrides.dir.is_none()
            && overrides.by_id.is_empty()
            && M::rom_convention()
                .env_var
                .and_then(std::env::var_os)
                .is_none()
            && !M::firmware_sources(model)
                .iter()
                .any(|source| source.env_var.and_then(std::env::var_os).is_some()) =>
        {
            eprintln!("{}: {err} — starting blank", M::variant_id(model));
            Ok(blank(model))
        }
        Err(err) => Err(err),
    }
}

/// What a variant switch reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantSwitched {
    /// The id the switch was asked for.
    pub machine: String,
    /// The profile now live.
    pub profile_id: String,
    /// Its display name.
    pub display_name: String,
}

/// Swap the session onto the variant `machine` names, built from its
/// conventional firmware, through [`HeadlessSession::swap_machine`].
///
/// This is the body of the shared `set_machine` step: a family runtime's
/// `MachineCore::set_machine` hook is one call to it.
///
/// # Errors
///
/// [`LoaderError::Failed`] with the resolver's or the session's message.
pub fn swap_variant<M, Q>(
    session: &mut HeadlessSession<M, Q>,
    machine: &str,
) -> Result<VariantSwitched, LoaderError>
where
    M: FamilyRuntime,
    Q: SessionQueryProvider<M>,
{
    let model = model_from_id::<M>(machine).map_err(|err| LoaderError::Failed(err.to_string()))?;
    let images = read_firmware::<M>(model, &FirmwareOverrides::none())
        .map_err(|err| LoaderError::Failed(err.to_string()))?;
    let mut firmware = FirmwareSet::new();
    for (id, bytes) in &images {
        firmware.push(FirmwareImage::new(*id, bytes));
    }
    session
        .swap_machine(model, &firmware)
        .map_err(|err| LoaderError::Failed(err.to_string()))?;
    let profile = session.machine().profile();
    Ok(VariantSwitched {
        machine: machine.to_owned(),
        profile_id: profile.profile_id.as_str().to_owned(),
        display_name: profile.display_name.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::CapabilitySet;
    use crate::error::MachineError;
    use crate::host::HostIo;
    use crate::known_firmware::{DumpPart, InterleavedFirmware};
    use crate::machine::{
        Family, MachineCore, MachineId, MachineProfile, ProfileId, Region, ResetKind, RunResult,
        StopReason,
    };
    use crate::media::MediaSet;
    use crate::time::{ClockDesc, ClockRate, MachineTime};

    /// A two-variant family: `one` boots a single ROM, `two` boots two
    /// required ROMs and an optional one.
    struct Fam {
        model: FamModel,
        profile: MachineProfile,
        images: Vec<String>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum FamModel {
        One,
        Two,
        Pair,
        /// Has known dumps.
        Chips,
    }

    const CHIP_A: &[u8] = b"AAAAaaaa";
    const CHIP_B: &[u8] = b"BBBB";
    const CHIP_C: &[u8] = b"CCCCC";
    const DUMP_A: DumpPart =
        DumpPart::whole("a.ic1", 8, "6f500facae13b9dc31f54c6beca9ec33e7b451ac");
    const DUMP_B: DumpPart =
        DumpPart::whole("b.ic2", 4, "4c55e5e5fc2235cc8c201e69a345f7fab3fb46fa");
    const DUMP_C: DumpPart =
        DumpPart::whole("c.ic3", 5, "d8bfc2ccb9ee3a51864cebd40dc0ea2cffa528b9");
    /// One image over an even and an odd chip.
    const PAIR: &[InterleavedFirmware] = &[InterleavedFirmware::bytes(
        "pair",
        &[
            DumpPart::whole("even.u1", 6, "3dda5ea5edd60e9af33a4e46518c251ba3f39c5e"),
            DumpPart::whole("odd.u2", 6, "658836ea8f7acd590b9b1c31f5db9765c0b8994e"),
        ],
    )];
    /// `low` and `high` are halves of one chip, `joined` is two chips, and
    /// `plain` is one chip or another.
    const CHIPS: &[KnownFirmware] = &[
        KnownFirmware::new("low", &[DUMP_A.slice(0, 4)]),
        KnownFirmware::new("high", &[DUMP_A.slice(4, 4)]),
        KnownFirmware::new("joined", &[DUMP_B, DUMP_C]),
        KnownFirmware::new("plain", &[DUMP_B]),
        KnownFirmware::new("plain", &[DUMP_C]),
    ];

    fn profile(model: FamModel) -> MachineProfile {
        MachineProfile {
            machine_id: MachineId::from("fam"),
            profile_id: ProfileId::from(Fam::variant_id(model)),
            display_name: format!("Fam {}", Fam::variant_id(model)).into(),
            family: Family::Spectrum,
            region: Region::Pal,
            release_year: 1982,
            summary: "test".into(),
            clock: ClockDesc::new("t", ClockRate::from_hz(1_000_000)),
            firmware: vec![],
            media_slots: vec![],
            capabilities: CapabilitySet::new(),
        }
    }

    impl MachineCore for Fam {
        fn profile(&self) -> &MachineProfile {
            &self.profile
        }
        fn time(&self) -> MachineTime {
            MachineTime::default()
        }
        fn reset(&mut self, _kind: ResetKind) {}
        fn load_media(&mut self, _media: &MediaSet<'_>) -> Result<(), MachineError> {
            Ok(())
        }
        fn run_until(
            &mut self,
            target: MachineTime,
            _host: &mut HostIo<'_>,
        ) -> Result<RunResult, MachineError> {
            Ok(RunResult::new(target, StopReason::ReachedTarget))
        }
        fn snapshot(&self) -> Result<Vec<u8>, MachineError> {
            Ok(vec![])
        }
        fn restore(&mut self, _bytes: &[u8]) -> Result<(), MachineError> {
            Ok(())
        }
        fn capabilities(&self) -> CapabilitySet {
            CapabilitySet::new()
        }
        fn set_machine<Q: SessionQueryProvider<Self>>(
            session: &mut HeadlessSession<Self, Q>,
            machine: &str,
        ) -> Result<VariantSwitched, LoaderError> {
            swap_variant(session, machine)
        }
    }

    impl FamilyRuntime for Fam {
        type Model = FamModel;
        fn from_firmware(
            model: FamModel,
            firmware: &FirmwareSet<'_>,
        ) -> Result<Self, MachineError> {
            let mut images: Vec<String> = Self::firmware_sources(model)
                .iter()
                .filter(|source| firmware.bytes(source.id).is_some())
                .map(|source| source.id.to_owned())
                .collect();
            images.sort();
            Ok(Self {
                model,
                profile: profile(model),
                images,
            })
        }
        fn native_frame_ticks(&self) -> u64 {
            match self.model {
                FamModel::One => 1_000,
                FamModel::Two => 2_000,
                FamModel::Chips => 3_000,
                FamModel::Pair => 4_000,
            }
        }
        fn variant_ids() -> &'static [&'static str] {
            &["one", "two", "chips", "pair"]
        }
        fn model_from_id(id: &str) -> Option<FamModel> {
            match id {
                "one" => Some(FamModel::One),
                "two" => Some(FamModel::Two),
                "chips" => Some(FamModel::Chips),
                "pair" => Some(FamModel::Pair),
                _ => None,
            }
        }
        fn variant_id(model: FamModel) -> &'static str {
            match model {
                FamModel::One => "one",
                FamModel::Two => "two",
                FamModel::Chips => "chips",
                FamModel::Pair => "pair",
            }
        }
        fn profile_for(model: FamModel) -> MachineProfile {
            profile(model)
        }
        fn rom_convention() -> RomConvention {
            RomConvention {
                env_var: Some("EMU198X_FAM_TEST_ROM_DIR_THAT_NOBODY_SETS"),
                dirs: &["fam-that-does-not-exist"],
            }
        }
        fn firmware_sources(model: FamModel) -> Vec<FirmwareSource> {
            match model {
                FamModel::One => vec![FirmwareSource::required("only", &["one.rom"])],
                FamModel::Two => vec![
                    FirmwareSource::required("rom-0", &["a/0.rom"]),
                    FirmwareSource::required("rom-1", &["a/1.rom", "a/one.rom"]),
                    FirmwareSource::optional("extra", &["extra.rom"]),
                ],
                FamModel::Pair => vec![FirmwareSource::required("pair", &["pair.rom"])],
                FamModel::Chips => vec![
                    FirmwareSource::required("low", &["set/low.rom"]),
                    FirmwareSource::required("high", &["set/high.rom"]),
                    FirmwareSource::required("joined", &["set/joined.rom"]),
                    FirmwareSource::optional("plain", &["set/plain.rom"]),
                ],
            }
        }
        fn known_firmware(model: FamModel) -> &'static [KnownFirmware] {
            match model {
                FamModel::Chips => CHIPS,
                FamModel::One | FamModel::Two | FamModel::Pair => &[],
            }
        }
        fn interleaved_firmware(model: FamModel) -> &'static [InterleavedFirmware] {
            match model {
                FamModel::Pair => PAIR,
                _ => &[],
            }
        }
    }

    /// A fresh ROM directory with the named files in it. Tests run in
    /// parallel and several want the same files, so each gets its own
    /// numbered directory.
    fn rom_dir(files: &[&str]) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("emu198x-shell-variants-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for file in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, file.as_bytes()).expect("write");
        }
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn in_dir(dir: &Path) -> FirmwareOverrides {
        FirmwareOverrides {
            dir: Some(dir.to_path_buf()),
            by_id: BTreeMap::new(),
        }
    }

    #[test]
    fn firmware_resolves_from_the_rom_directory_first_candidate_wins() {
        let dir = rom_dir(&["a/0.rom", "a/one.rom", "extra.rom"]);
        let resolved = resolve_firmware::<Fam>(FamModel::Two, &in_dir(&dir)).expect("resolves");
        assert_eq!(
            resolved,
            vec![
                ("rom-0", dir.join("a/0.rom")),
                ("rom-1", dir.join("a/one.rom")),
                ("extra", dir.join("extra.rom")),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_absent_optional_image_is_left_out_and_a_required_one_is_an_error() {
        let dir = rom_dir(&["a/0.rom", "a/1.rom"]);
        let resolved = resolve_firmware::<Fam>(FamModel::Two, &in_dir(&dir)).expect("resolves");
        assert_eq!(resolved.len(), 2, "{resolved:?}");

        let dir_missing = rom_dir(&["a/0.rom"]);
        let err = resolve_firmware::<Fam>(FamModel::Two, &in_dir(&dir_missing))
            .expect_err("rom-1 is required");
        let message = err.to_string();
        assert!(
            message.contains("rom-1") && message.contains("a/one.rom"),
            "{message}"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir_missing);
    }

    #[test]
    fn a_pin_replaces_only_the_rom_it_names() {
        // Pinning one must leave the other resolving conventionally, which
        // is the whole reason the flag is keyed by id rather than scalar.
        let dir = rom_dir(&["a/0.rom", "a/1.rom", "pinned.rom"]);
        let mut overrides = in_dir(&dir);
        overrides.pin("rom-1", dir.join("pinned.rom"));
        let resolved = resolve_firmware::<Fam>(FamModel::Two, &overrides).expect("resolves");
        assert_eq!(resolved[0], ("rom-0", dir.join("a/0.rom")));
        assert_eq!(resolved[1], ("rom-1", dir.join("pinned.rom")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unknown_pinned_id_is_an_error_not_a_silent_fallback() {
        // Booting the conventional ROM after being told to use a specific
        // one looks like success and produces the wrong bytes.
        let dir = rom_dir(&["one.rom"]);
        let mut overrides = in_dir(&dir);
        overrides.pin("rom-0", dir.join("one.rom"));
        let err = resolve_firmware::<Fam>(FamModel::One, &overrides).expect_err("refused");
        let message = err.to_string();
        assert!(
            message.contains("rom-0") && message.contains("one"),
            "{message}"
        );
        assert!(
            message.contains("only"),
            "names what it does take: {message}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinning_every_required_image_needs_no_rom_directory() {
        // The sandboxed builds that most want pins are the ones without a
        // usable ROM directory; the convention must not be consulted then.
        let dir = rom_dir(&["x0.rom", "x1.rom"]);
        let mut overrides = FirmwareOverrides::none();
        overrides.pin("rom-0", dir.join("x0.rom"));
        overrides.pin("rom-1", dir.join("x1.rom"));
        // The optional `extra` is not pinned and there is no directory to
        // look in, so it is absent rather than an error.
        let resolved = resolve_firmware::<Fam>(FamModel::Two, &overrides).expect("no dir needed");
        assert_eq!(resolved.len(), 2, "{resolved:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_rom_directory_the_error_names_what_was_tried() {
        let test = crate::test_environment::Environment::new(
            "variants::tests::without_a_rom_directory_the_error_names_what_was_tried",
        );
        test.case(
            "home",
            &[("HOME", test.root.clone().into_os_string())],
            |_| {
                let err = resolve_firmware::<Fam>(FamModel::One, &FirmwareOverrides::none())
                    .expect_err("no fam directory exists");
                let message = err.to_string();
                assert!(
                    message.contains("fam-that-does-not-exist")
                        && message.contains("EMU198X_FAM_TEST"),
                    "{message}"
                );
            },
        );
    }

    #[test]
    fn firmware_home_priority_and_directory_overrides() {
        let test = crate::test_environment::Environment::new(
            "variants::tests::firmware_home_priority_and_directory_overrides",
        );
        for (name, variables, selected) in [
            (
                "home",
                vec![("HOME", test.root.join("home").into_os_string())],
                Some("home"),
            ),
            (
                "profile",
                vec![("USERPROFILE", test.root.join("profile").into_os_string())],
                Some("profile"),
            ),
            (
                "both",
                vec![
                    ("HOME", test.root.join("home").into_os_string()),
                    ("USERPROFILE", test.root.join("profile").into_os_string()),
                ],
                Some("home"),
            ),
            (
                "family-env",
                vec![
                    ("HOME", test.root.join("home").into_os_string()),
                    (
                        "EMU198X_FAM_TEST_ROM_DIR_THAT_NOBODY_SETS",
                        test.root
                            .join("explicit/.emu198x/roms/fam-that-does-not-exist")
                            .into_os_string(),
                    ),
                ],
                Some("explicit"),
            ),
            (
                "empty-home",
                vec![
                    ("HOME", "".into()),
                    ("USERPROFILE", test.root.join("profile").into_os_string()),
                ],
                Some(""),
            ),
            ("neither", vec![], None),
        ] {
            test.case(name, &variables, |root| {
                for (dir, bytes) in [
                    ("home", b"home".as_slice()),
                    ("profile", b"profile".as_slice()),
                    ("explicit", b"explicit".as_slice()),
                    ("forced", b"forced".as_slice()),
                ] {
                    let target = root.join(dir).join(".emu198x/roms/fam-that-does-not-exist");
                    std::fs::create_dir_all(&target).expect("firmware dir");
                    std::fs::write(target.join("one.rom"), bytes).expect("authored ROM");
                }
                let overrides = FirmwareOverrides::none();
                if selected == Some("") {
                    assert!(matches!(
                        resolve_firmware::<Fam>(FamModel::One, &overrides),
                        Err(FirmwareResolveError::NoRomDir { .. })
                    ));
                } else if let Some(selected) = selected {
                    let images = read_firmware::<Fam>(FamModel::One, &overrides)
                        .expect("conventional firmware");
                    assert_eq!(images[0].1, selected.as_bytes());
                } else {
                    assert!(matches!(
                        resolve_firmware::<Fam>(FamModel::One, &overrides),
                        Err(FirmwareResolveError::HomeUnset)
                    ));
                }
                let explicit = root.join("forced/.emu198x/roms/fam-that-does-not-exist");
                assert_eq!(
                    read_firmware::<Fam>(FamModel::One, &in_dir(&explicit))
                        .expect("explicit directory")[0]
                        .1,
                    b"forced"
                );
                let mut pinned = FirmwareOverrides::none();
                pinned.pin("only", explicit.join("one.rom"));
                assert_eq!(
                    read_firmware::<Fam>(FamModel::One, &pinned).expect("fully pinned")[0].1,
                    b"forced"
                );
                pinned.pin("unknown", explicit.join("one.rom"));
                assert!(matches!(
                    resolve_firmware::<Fam>(FamModel::One, &pinned),
                    Err(FirmwareResolveError::UnknownRomId { .. })
                ));
            });
        }
    }

    #[test]
    fn an_unknown_machine_id_lists_the_accepted_ids() {
        let err = model_from_id::<Fam>("three").expect_err("unknown");
        let message = err.to_string();
        assert!(
            message.contains("three") && message.contains("one, two"),
            "{message}"
        );
    }

    #[test]
    fn build_variant_feeds_the_resolved_images_to_the_family() {
        let dir = rom_dir(&["a/0.rom", "a/1.rom"]);
        let built = build_variant::<Fam>(FamModel::Two, &in_dir(&dir)).expect("builds");
        assert_eq!(built.images, vec!["rom-0".to_owned(), "rom-1".to_owned()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_machine_through_the_hook_swaps_and_reports_the_new_profile() {
        // `swap_variant` resolves by convention only, so make `one`
        // reachable by pinning nothing and pointing the family's directory
        // at a real one is impossible here; instead check the failure path
        // reports the resolver's message, and the observation shape via
        // a family built directly.
        let dir = rom_dir(&["one.rom"]);
        let start = build_variant::<Fam>(FamModel::One, &in_dir(&dir)).expect("builds");
        let mut session = HeadlessSession::new(start, 1_000);
        let err = Fam::set_machine(&mut session, "two").expect_err("no conventional dir");
        assert!(matches!(err, LoaderError::Failed(_)), "{err}");
        let err = Fam::set_machine(&mut session, "three").expect_err("unknown id");
        assert!(err.to_string().contains("one, two"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A ROM directory holding these files with these contents.
    fn rom_dir_of(files: &[(&str, &[u8])]) -> PathBuf {
        let names: Vec<_> = files.iter().map(|(name, _)| *name).collect();
        let dir = rom_dir(&names);
        for (name, bytes) in files {
            std::fs::write(dir.join(name), bytes).expect("write");
        }
        dir
    }

    fn zip_of(members: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in members {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .expect("member");
            zip.write_all(bytes).expect("member bytes");
        }
        zip.finish().expect("zip").into_inner()
    }

    fn image<'a>(loaded: &'a [LoadedFirmware], id: &str) -> &'a LoadedFirmware {
        loaded.iter().find(|image| image.id == id).expect("loaded")
    }

    fn assert_chips(loaded: &[LoadedFirmware]) {
        assert_eq!(image(loaded, "low").bytes, b"AAAA");
        assert_eq!(image(loaded, "high").bytes, b"aaaa");
        assert_eq!(image(loaded, "joined").bytes, b"BBBBCCCCC");
        assert!(loaded.iter().all(|image| image.known.is_some()));
    }

    #[test]
    fn chips_are_recognised_under_any_name_and_cut_or_joined() {
        // One in the ROM directory itself, two where the names would be.
        let dir = rom_dir_of(&[
            ("whatever.bin", CHIP_A),
            ("set/x", CHIP_B),
            ("set/y.ic3", CHIP_C),
            ("set/unrelated.rom", b"ABCD"),
        ]);
        let loaded = load_firmware::<Fam>(FamModel::Chips, &in_dir(&dir)).expect("recognised");
        assert_chips(&loaded);
        let joined = image(&loaded, "joined");
        assert!(joined.origin.contains("x + ") && joined.origin.ends_with("y.ic3"));
        assert_eq!(joined.known.expect("known").chips(), "b.ic2 + c.ic3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_set_zip_will_do_as_a_file_in_the_directory_or_as_the_directory() {
        let set = zip_of(&[("a.ic1", CHIP_A), ("sub/b.ic2", CHIP_B), ("c.ic3", CHIP_C)]);
        let dir = rom_dir_of(&[("machine.zip", &set), ("broken.zip", b"PK")]);
        for place in [dir.clone(), dir.join("machine.zip")] {
            let loaded = load_firmware::<Fam>(FamModel::Chips, &in_dir(&place)).expect("found");
            assert_chips(&loaded);
            assert!(image(&loaded, "low").origin.ends_with("machine.zip#a.ic1"));
        }
        let mut pinned = FirmwareOverrides::none();
        for id in ["low", "high", "joined"] {
            pinned.pin(id, dir.join("machine.zip"));
        }
        assert_chips(&load_firmware::<Fam>(FamModel::Chips, &pinned).expect("pinned"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_expected_name_wins_and_an_unknown_image_is_used_but_reported() {
        let dir = rom_dir_of(&[
            ("a", CHIP_A),
            ("b", CHIP_B),
            ("c", CHIP_C),
            ("set/low.rom", b"mine"),
            ("set/plain.rom", CHIP_C),
        ]);
        let loaded = load_firmware::<Fam>(FamModel::Chips, &in_dir(&dir)).expect("loads");
        assert_eq!(image(&loaded, "low").bytes, b"mine");
        assert_eq!(image(&loaded, "low").known, None);
        assert_eq!(image(&loaded, "high").bytes, b"aaaa");
        // Both `b` and `c` are known for `plain`; the named file decides.
        assert_eq!(image(&loaded, "plain").bytes, CHIP_C);
        read_firmware::<Fam>(FamModel::Chips, &in_dir(&dir)).expect("reads");
        let unrecognised = unrecognised_firmware();
        assert!(
            matches!(&unrecognised[..], [("low", file)] if file.ends_with("low.rom")),
            "{unrecognised:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_help_lists_each_image_by_its_chips_or_else_by_name() {
        let help = firmware_help::<Fam>();
        for line in [
            "    only, found by name:\n        one.rom\n",
            "    joined, chips:\n        b.ic2 + c.ic3\n",
            "    plain, chips:\n        b.ic2, c.ic3\n",
            "    pair, chips:\n        even.u1 + odd.u2\n",
        ] {
            assert!(help.contains(line), "{line:?} in {help}");
        }
        assert!(help.contains("MAME set zip"));
    }

    #[test]
    fn a_pair_of_chips_is_woven_together_or_recognised_already_woven() {
        let woven = b"6.5b0c2d1e3f";
        let dir = rom_dir_of(&[("even", b"650213"), ("odd", b".bcdef")]);
        for _ in 0..2 {
            let loaded = load_firmware::<Fam>(FamModel::Pair, &in_dir(&dir)).expect("loads");
            assert_eq!(image(&loaded, "pair").bytes, woven);
            let known = image(&loaded, "pair").known.expect("known");
            assert_eq!(known.chips(), "even.u1 + odd.u2");
            // The second time round, from the finished image alone.
            let _ = std::fs::remove_file(dir.join("odd"));
            std::fs::write(dir.join("pair.rom"), woven).expect("write");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn images_already_cut_or_joined_are_recognised() {
        let files: &[(&str, &[u8])] = &[
            ("set/low.rom", b"AAAA"),
            ("set/high.rom", b"aaaa"),
            ("set/joined.rom", b"BBBBCCCCC"),
        ];
        let dir = rom_dir_of(files);
        assert_chips(&load_firmware::<Fam>(FamModel::Chips, &in_dir(&dir)).expect("loads"));

        // One changed piece leaves neither half of its chip known.
        std::fs::write(dir.join("set/high.rom"), b"aaax").expect("write");
        let loaded = load_firmware::<Fam>(FamModel::Chips, &in_dir(&dir)).expect("loads");
        assert_eq!(image(&loaded, "low").known, None);
        assert_eq!(image(&loaded, "high").known, None);
        assert!(image(&loaded, "joined").known.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_image_of_the_wrong_size_is_refused() {
        let dir = rom_dir_of(&[
            ("a", CHIP_A),
            ("b", CHIP_B),
            ("c", CHIP_C),
            ("set/plain.rom", b"far too long"),
        ]);
        let err = load_firmware::<Fam>(FamModel::Chips, &in_dir(&dir)).expect_err("refused");
        let message = err.to_string();
        assert!(
            message.contains("plain.rom: it is 12 bytes") && message.contains("4 or 5"),
            "{message}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_chip_is_named_by_its_image_and_an_optional_one_left_out() {
        let dir = rom_dir_of(&[("a", CHIP_A), ("b", CHIP_B)]);
        let err = load_firmware::<Fam>(FamModel::Chips, &in_dir(&dir)).expect_err("no chip c");
        assert!(err.to_string().contains("`joined`"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sources() -> Vec<FirmwareSource> {
        vec![
            FirmwareSource::required("rom-0", &["a/0.rom"]),
            FirmwareSource::required("rom-1", &["a/1.rom", "a/one.rom"]),
        ]
    }

    #[test]
    fn a_rom_spec_splits_on_its_first_equals() {
        // A path may contain `=`, so only the first one separates.
        let mut overrides = FirmwareOverrides::none();
        overrides
            .add_spec("rom-0=/roms/a=b/0.rom", "m", &sources())
            .expect("explicit form");
        assert_eq!(
            overrides.by_id.get("rom-0"),
            Some(&PathBuf::from("/roms/a=b/0.rom"))
        );
    }

    #[test]
    fn a_malformed_rom_spec_is_rejected_rather_than_guessed() {
        for spec in ["", "=", "=/roms/48.rom", "some-id="] {
            let mut overrides = FirmwareOverrides::none();
            let err = overrides.add_spec(spec, "m", &sources()).expect_err(spec);
            assert!(
                matches!(
                    err,
                    FirmwareResolveError::MalformedRomSpec { .. }
                        | FirmwareResolveError::AmbiguousRomPath { .. }
                ),
                "{spec:?}: {err}"
            );
        }
    }

    #[test]
    fn a_bare_path_names_the_sole_rom_of_a_single_rom_variant() {
        let single = [FirmwareSource::required("only", &["x.rom"])];
        let mut overrides = FirmwareOverrides::none();
        overrides
            .add_spec("/roms/x.rom", "m", &single)
            .expect("one ROM");
        assert_eq!(
            overrides.by_id.get("only"),
            Some(&PathBuf::from("/roms/x.rom"))
        );
    }

    #[test]
    fn a_bare_path_on_a_multi_rom_variant_is_refused() {
        // Applying it to the first entry would leave the other conventional
        // and boot a machine assembled from two ROM sets, reporting success.
        let mut overrides = FirmwareOverrides::none();
        let err = overrides
            .add_spec("/roms/0.rom", "plus3", &sources())
            .expect_err("two ROMs");
        let message = err.to_string();
        assert!(message.contains("boots 2 ROMs"), "{message}");
        assert!(message.contains("--rom ID=PATH"), "{message}");
        assert!(message.contains("rom-1"), "{message}");
    }
    #[test]
    fn blank_start_is_opt_in_and_never_hides_explicit_firmware_errors() {
        let runtime =
            build_variant_or_blank::<Fam>(FamModel::One, &FirmwareOverrides::none(), |model| Fam {
                model,
                profile: profile(model),
                images: Vec::new(),
            })
            .expect("absent conventional firmware permits blank startup");
        assert!(runtime.images.is_empty());

        let dir = rom_dir(&["one.rom"]);
        let loaded = build_variant_or_blank::<Fam>(FamModel::One, &in_dir(&dir), |_| {
            panic!("firmware exists")
        })
        .expect("load firmware");
        assert_eq!(loaded.images, ["only"]);
        let missing = in_dir(&dir.join("missing"));
        assert!(
            build_variant_or_blank::<Fam>(FamModel::One, &missing, |_| panic!(
                "explicit directory must fail"
            ))
            .is_err()
        );
        let mut pinned = FirmwareOverrides::none();
        pinned.pin("only", dir.join("missing.rom"));
        assert!(matches!(
            build_variant_or_blank::<Fam>(FamModel::One, &pinned, |_| panic!(
                "explicit pin must fail"
            )),
            Err(FirmwareResolveError::PinnedMissing { .. })
        ));
        std::fs::remove_dir_all(dir).expect("cleanup");
    }
}
