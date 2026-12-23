//! Recognising firmware by what it holds, not by what its file is called.
//!
//! A family lists the dumps it knows through
//! [`FamilyRuntime::known_firmware`](crate::FamilyRuntime::known_firmware):
//! each by the physical chip, its size and its SHA-1, as MAME and TOSEC
//! publish them. The loader in [`crate::variants`] then finds a chip under any
//! name, loose or in a zip. Where a machine's image is part of a larger chip,
//! or spread over several, the entry says how to assemble it.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use zip::ZipArchive;

/// One published dump of a chip, or the part of it an image uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DumpPart {
    /// The chip's name in the set it was published in, such as `mos320.ic24`.
    pub chip: &'static str,
    /// The size of the whole dump in bytes.
    pub size: usize,
    /// The SHA-1 of the whole dump, in lower-case hex.
    pub sha1: &'static str,
    /// Where the part starts within the dump.
    pub offset: usize,
    /// How long the part is.
    pub length: usize,
}

impl DumpPart {
    /// A whole chip.
    #[must_use]
    pub const fn whole(chip: &'static str, size: usize, sha1: &'static str) -> Self {
        Self {
            chip,
            size,
            sha1,
            offset: 0,
            length: size,
        }
    }

    /// The `length` bytes of this chip from `offset`.
    #[must_use]
    pub const fn slice(mut self, offset: usize, length: usize) -> Self {
        self.offset = offset;
        self.length = length;
        self
    }
}

/// One known form of a firmware image: its parts in order, joined.
///
/// An id may have several entries, one for each revision or packaging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownFirmware {
    /// The [`FirmwareSource`](crate::FirmwareSource) id this is an image for.
    pub id: &'static str,
    /// The dumps it is made from.
    pub parts: &'static [DumpPart],
}

impl KnownFirmware {
    /// An image made from `parts` in order.
    #[must_use]
    pub const fn new(id: &'static str, parts: &'static [DumpPart]) -> Self {
        Self { id, parts }
    }

    /// The size of the finished image.
    #[must_use]
    pub fn image_size(&self) -> usize {
        self.parts.iter().map(|part| part.length).sum()
    }

    /// Whether `image` is this one, already put together from whole chips.
    pub(crate) fn matches(&self, image: &[u8]) -> bool {
        let mut rest = image;
        for part in self.parts {
            let Some((bytes, after)) = rest.split_at_checked(part.length) else {
                return false;
            };
            if part.length != part.size || sha1_hex(bytes) != part.sha1 {
                return false;
            }
            rest = after;
        }
        rest.is_empty()
    }

    /// The chips it is made from, such as `bas13.rom + extbas11.rom`.
    #[must_use]
    pub fn chips(&self) -> String {
        let mut names: Vec<_> = self.parts.iter().map(|part| part.chip).collect();
        names.dedup();
        names.join(" + ")
    }
}

/// An image a machine splits over pairs of chips, each holding alternate bytes
/// or words, such as an even and an odd ROM on a 16-bit bus.
///
/// Both forms are recognised: the separate chips, and the image they make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct InterleavedFirmware {
    /// The id, and the chips in address order: the first chip of a pair holds
    /// the image's first byte or word. Pairs follow one another.
    pub image: KnownFirmware,
    /// How many bytes come from one chip before the other's turn.
    pub unit: usize,
    /// Whether the dumps have the two bytes of each word the other way round.
    pub swapped: bool,
}

impl InterleavedFirmware {
    /// Pairs of 8-bit chips holding alternate bytes.
    #[must_use]
    pub const fn bytes(id: &'static str, chips: &'static [DumpPart]) -> Self {
        Self {
            image: KnownFirmware::new(id, chips),
            unit: 1,
            swapped: false,
        }
    }

    /// Pairs of 16-bit chips holding alternate words, dumped low byte first.
    #[must_use]
    pub const fn swapped_words(id: &'static str, chips: &'static [DumpPart]) -> Self {
        Self {
            image: KnownFirmware::new(id, chips),
            unit: 2,
            swapped: true,
        }
    }

    /// The image `chips`, one after another, make once woven together, or
    /// `None` if they do not fill it.
    fn weave(&self, chips: &[u8]) -> Option<Vec<u8>> {
        let mut image = Vec::with_capacity(chips.len());
        let mut rest = chips;
        for pair in self.pairs()? {
            let (first, after) = rest.split_at_checked(pair)?;
            let (second, after) = after.split_at_checked(pair)?;
            rest = after;
            for (a, b) in first
                .chunks_exact(self.unit)
                .zip(second.chunks_exact(self.unit))
            {
                self.push(&mut image, a);
                self.push(&mut image, b);
            }
        }
        (rest.is_empty() && image.len() == chips.len()).then_some(image)
    }

    /// Whether `image` is this one, already woven together.
    fn matches(&self, image: &[u8]) -> bool {
        let Some(pairs) = self.pairs() else {
            return false;
        };
        let mut chips = Vec::with_capacity(image.len());
        let mut rest = image;
        for pair in pairs {
            let Some((both, after)) = rest.split_at_checked(pair * 2) else {
                return false;
            };
            rest = after;
            for lane in 0..2 {
                for unit in both.chunks_exact(self.unit).skip(lane).step_by(2) {
                    self.push(&mut chips, unit);
                }
            }
        }
        rest.is_empty() && self.image.matches(&chips)
    }

    /// The size of one chip of each pair; `None` if the chips do not pair up.
    fn pairs(&self) -> Option<Vec<usize>> {
        let (pairs, left) = self.image.parts.as_chunks::<2>();
        if !left.is_empty() {
            return None;
        }
        pairs
            .iter()
            .map(|[a, b]| (a.length == b.length).then_some(a.length))
            .collect()
    }

    fn push(&self, to: &mut Vec<u8>, unit: &[u8]) {
        if self.swapped {
            to.extend(unit.iter().rev());
        } else {
            to.extend_from_slice(unit);
        }
    }
}

/// Everything a model's family knows about its firmware.
#[derive(Clone, Copy)]
pub(crate) struct Dumps {
    pub(crate) known: &'static [KnownFirmware],
    pub(crate) interleaved: &'static [InterleavedFirmware],
}

impl Dumps {
    fn known(self, id: &str) -> impl Iterator<Item = &'static KnownFirmware> {
        self.known.iter().filter(move |entry| entry.id == id)
    }

    fn interleaved(self, id: &str) -> impl Iterator<Item = &'static InterleavedFirmware> {
        self.interleaved
            .iter()
            .filter(move |entry| entry.image.id == id)
    }

    /// Every form of the image `id`, the whole ones first.
    pub(crate) fn forms(self, id: &str) -> impl Iterator<Item = &'static KnownFirmware> {
        self.known(id)
            .chain(self.interleaved(id).map(|entry| &entry.image))
    }

    /// The sizes of the dumps `id` is made from.
    pub(crate) fn dump_sizes(self, id: &str) -> BTreeSet<usize> {
        self.forms(id)
            .flat_map(|entry| entry.parts.iter().map(|part| part.size))
            .collect()
    }

    /// The sizes the finished image `id` may be.
    pub(crate) fn image_sizes(self, id: &str) -> BTreeSet<usize> {
        self.forms(id).map(KnownFirmware::image_size).collect()
    }

    /// The first form of `id` whose every chip is in `pool`.
    pub(crate) fn assemble(
        self,
        id: &str,
        pool: &Pool,
    ) -> Option<(&'static KnownFirmware, Assembled)> {
        pool.assemble(self.known(id)).or_else(|| {
            self.interleaved(id).find_map(|entry| {
                let (known, chips) = pool.assemble([&entry.image])?;
                let bytes = entry.weave(&chips.bytes)?;
                Some((known, Assembled { bytes, ..chips }))
            })
        })
    }

    /// The form of `id` that `image` already is.
    pub(crate) fn recognise(self, id: &str, image: &[u8]) -> Option<&'static KnownFirmware> {
        self.known(id)
            .find(|entry| entry.matches(image))
            .or_else(|| {
                self.interleaved(id)
                    .find(|entry| entry.matches(image))
                    .map(|entry| &entry.image)
            })
    }
}

/// The files a dump may be found among, read only when their size fits.
#[derive(Default)]
pub(crate) struct Pool {
    files: Vec<PooledFile>,
}

struct PooledFile {
    origin: String,
    bytes: Vec<u8>,
    sha1: String,
}

/// An image assembled from recognised dumps.
pub(crate) struct Assembled {
    pub(crate) bytes: Vec<u8>,
    pub(crate) origin: String,
}

impl Pool {
    /// Adds one file, or every member of one zip, that has one of `sizes`.
    /// A file that cannot be read is left out: the pool may hold files that
    /// have nothing to do with the machine.
    pub(crate) fn add(&mut self, path: &Path, sizes: &BTreeSet<usize>) {
        let Ok(mut file) = File::open(path) else {
            return;
        };
        let is_zip = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"));
        if !is_zip {
            let fits = file
                .metadata()
                .is_ok_and(|meta| meta.is_file() && holds(sizes, meta.len()));
            let mut bytes = Vec::new();
            if fits && file.read_to_end(&mut bytes).is_ok() {
                self.push(path.display().to_string(), bytes);
            }
            return;
        }
        let Ok(mut archive) = ZipArchive::new(file) else {
            return;
        };
        for index in 0..archive.len() {
            let Ok(member) = archive.by_index(index) else {
                continue;
            };
            let size = member.size();
            if !member.is_file() || !holds(sizes, size) {
                continue;
            }
            let Ok(name) = member.name() else {
                continue;
            };
            let origin = format!("{}#{name}", path.display());
            let mut bytes = Vec::new();
            // The size a zip states is not to be trusted with memory.
            if member.take(size).read_to_end(&mut bytes).is_ok() {
                self.push(origin, bytes);
            }
        }
    }

    /// Adds the files directly inside `dir`, in name order.
    pub(crate) fn add_dir(&mut self, dir: &Path, sizes: &BTreeSet<usize>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            self.add(&path, sizes);
        }
    }

    fn push(&mut self, origin: String, bytes: Vec<u8>) {
        let sha1 = sha1_hex(&bytes);
        self.files.push(PooledFile {
            origin,
            bytes,
            sha1,
        });
    }

    /// The first of `known` whose every part is here.
    pub(crate) fn assemble<'k>(
        &self,
        known: impl IntoIterator<Item = &'k KnownFirmware>,
    ) -> Option<(&'k KnownFirmware, Assembled)> {
        known.into_iter().find_map(|entry| {
            let mut bytes = Vec::with_capacity(entry.image_size());
            let mut origins: Vec<&str> = Vec::new();
            for part in entry.parts {
                let file = self
                    .files
                    .iter()
                    .find(|file| file.bytes.len() == part.size && file.sha1 == part.sha1)?;
                bytes.extend_from_slice(file.bytes.get(part.offset..part.offset + part.length)?);
                if origins.last() != Some(&file.origin.as_str()) {
                    origins.push(&file.origin);
                }
            }
            let origin = origins.join(" + ");
            Some((entry, Assembled { bytes, origin }))
        })
    }
}

/// The entries of `known` that `images` are the pieces of: images cut from one
/// chip, which match its dump once they are put back in order.
pub(crate) fn match_pieces<'k>(
    known: &'k [KnownFirmware],
    images: &[(&str, &[u8])],
) -> Vec<&'k KnownFirmware> {
    let piece = |entry: &'k KnownFirmware| match entry.parts {
        [part] if part.length < part.size => Some((entry, part)),
        _ => None,
    };
    let mut chips: Vec<&str> = known
        .iter()
        .filter_map(piece)
        .map(|(_, p)| p.sha1)
        .collect();
    chips.dedup();
    let mut matched = Vec::new();
    for sha1 in chips {
        let mut pieces: Vec<_> = known
            .iter()
            .filter_map(piece)
            .filter(|(_, part)| part.sha1 == sha1)
            .collect();
        pieces.sort_by_key(|(_, part)| part.offset);
        let mut chip = Vec::new();
        for (entry, part) in &pieces {
            if let Some((_, bytes)) = images.iter().find(|(id, _)| *id == entry.id)
                && part.offset == chip.len()
                && part.length == bytes.len()
            {
                chip.extend_from_slice(bytes);
            }
        }
        if pieces
            .first()
            .is_some_and(|(_, part)| part.size == chip.len())
            && sha1_hex(&chip) == sha1
        {
            matched.extend(pieces.iter().map(|(entry, _)| *entry));
        }
    }
    matched
}

fn holds(sizes: &BTreeSet<usize>, size: u64) -> bool {
    usize::try_from(size).is_ok_and(|size| sizes.contains(&size))
}

/// SHA-1 (FIPS 180-4) in lower-case hex. It identifies published dumps, which
/// MAME and TOSEC list by SHA-1; nothing here relies on it for security.
fn sha1_hex(bytes: &[u8]) -> String {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let (blocks, rest) = bytes.as_chunks::<64>();
    for block in blocks {
        sha1_block(&mut state, block);
    }
    // The tail: the bytes left over, a 1 bit, zeros, and the length in bits.
    let mut tail = [0; 128];
    tail[..rest.len()].copy_from_slice(rest);
    tail[rest.len()] = 0x80;
    let end = if rest.len() < 56 { 64 } else { 128 };
    tail[end - 8..end].copy_from_slice(&(bytes.len() as u64 * 8).to_be_bytes());
    for block in tail[..end].as_chunks::<64>().0 {
        sha1_block(&mut state, block);
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}

fn sha1_block(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut words = [0; 80];
    for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*bytes);
    }
    for i in 16..80 {
        words[i] = (words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (i, word) in words.iter().enumerate() {
        let (f, k) = match i {
            0..20 => ((b & c) | (!b & d), 0x5A82_7999),
            20..40 => (b ^ c ^ d, 0x6ED9_EBA1),
            40..60 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
            _ => (b ^ c ^ d, 0xCA62_C1D6),
        };
        let next = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(*word);
        (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
    }
    for (total, value) in state.iter_mut().zip([a, b, c, d, e]) {
        *total = total.wrapping_add(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_of_chips_weave_into_the_image_that_is_recognised() {
        const fn chip(sha1: &'static str) -> DumpPart {
            DumpPart::whole("chip", 4, sha1)
        }
        // SHA-1s of `ace1`, `bdf2`, `gik3` and `hjl4`, made with `shasum`.
        const BYTES: &[DumpPart] = &[chip(ACE), chip(BDF), chip(GIK), chip(HJL)];
        const WORDS: &[DumpPart] = &[chip(ACE), chip(BDF)];
        let bytes = InterleavedFirmware::bytes("x", BYTES);
        assert_eq!(
            bytes.weave(b"ace1bdf2gik3hjl4").expect("woven"),
            b"abcdef12ghijkl34"
        );
        assert!(bytes.matches(b"abcdef12ghijkl34"));
        assert!(!bytes.matches(b"abcdef12ghijkl35"));
        assert!(!bytes.matches(b"abcdef12"));
        let words = InterleavedFirmware::swapped_words("x", WORDS);
        assert_eq!(words.weave(b"ace1bdf2").expect("woven"), b"cadb1e2f");
        assert!(words.matches(b"cadb1e2f"));
        // An odd chip out is no image at all.
        const ODD: &[DumpPart] = &[chip(ACE)];
        let odd = InterleavedFirmware::bytes("x", ODD);
        assert!(odd.weave(b"ace1").is_none() && !odd.matches(b"ace1"));
    }

    const ACE: &str = "63858547c5c7ec07c436f0d94a6dc611ba19853d";
    const BDF: &str = "88298b288ec602ba4c742bdb80f574d783c38d52";
    const GIK: &str = "22215c18fa7b86ae78775358493baeee0d3803f6";
    const HJL: &str = "bbe9afb8af6a5707597d45cea5536633bae28463";

    #[test]
    fn sha1_matches_the_published_examples() {
        // FIPS 180-4's worked examples, and the empty and million-`a`
        // messages from NIST's test vectors.
        for (message, digest) in [
            (vec![], "da39a3ee5e6b4b0d3255bfef95601890afd80709"),
            (b"abc".to_vec(), "a9993e364706816aba3e25717850c26c9cd0d89d"),
            (
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq".to_vec(),
                "84983e441c3bd26ebaae4aa1f95129e5e54670f1",
            ),
            (
                vec![b'a'; 1_000_000],
                "34aa973cd4c4daa4f61eeb2bdbad27316534016f",
            ),
        ] {
            assert_eq!(sha1_hex(&message), digest, "{} bytes", message.len());
        }
    }
}
