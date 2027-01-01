//! Unpacks a gzip file that holds one media image.
//!
//! A gzip member and a zip entry carry the same Deflate data and the same
//! CRC-32 (RFC 1952, "GZIP file format specification version 4.3", 1996;
//! PKWARE APPNOTE 6.3, 4.4.5 and 4.4.7). So the `zip` crate, which the shell
//! already uses, can unpack one behind a zip entry's header.

use std::io::{self, Read};

/// The largest image a gzip file may unpack to. Deflate can shrink data a
/// thousandfold, so a small file could otherwise fill the host's memory.
const MAX_UNPACKED: u32 = 32 * 1024 * 1024;

const MAGIC: [u8; 2] = [0x1F, 0x8B];
const DEFLATE: u8 = 8;
const FLAG_HEADER_CRC: u8 = 1 << 1;
const FLAG_EXTRA: u8 = 1 << 2;
const FLAG_NAME: u8 = 1 << 3;
const FLAG_COMMENT: u8 = 1 << 4;
const RESERVED_FLAGS: u8 = 0xE0;
/// The CRC-32 and the unpacked size, after the compressed data.
const TRAILER_LEN: usize = 8;

/// The name of the image inside a gzip file called `name`: `Game.adz` holds
/// `Game.adf`, and `Game.d64.gz` holds `Game.d64`. `None` when the name isn't
/// a gzip file's. Any folders in `name` are kept.
#[must_use]
pub fn gunzipped_name(name: &str) -> Option<String> {
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() || stem.ends_with(['/', '\\']) {
        return None;
    }
    if extension.eq_ignore_ascii_case("gz") {
        Some(stem.to_owned())
    } else if extension.eq_ignore_ascii_case("adz") {
        Some(format!("{stem}.adf"))
    } else {
        None
    }
}

/// Unpacks a gzip file held in memory, and checks it against the checksum and
/// size it carries.
///
/// # Errors
///
/// Returns [`io::ErrorKind::InvalidData`] when `bytes` is not one whole gzip
/// member, when its data is damaged, or when it unpacks to more than 32 MiB.
pub fn gunzip(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let (data, [c0, c1, c2, c3, s0, s1, s2, s3]) = split_member(bytes)?;
    let crc = [c0, c1, c2, c3];
    let size = u32::from_le_bytes([s0, s1, s2, s3]);

    let compressed_len = u32::try_from(data.len())
        .map_err(|_| invalid("the gzip file is too large to be a media image"))?;
    let header = zip_entry_header(crc, compressed_len);
    let mut source = header.as_slice().chain(data);
    let entry = zip::read::read_zipfile_from_stream(&mut source)
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("the gzip file holds no data"))?;

    let mut unpacked = Vec::new();
    let result = entry
        .take(u64::from(MAX_UNPACKED) + 1)
        .read_to_end(&mut unpacked);
    if unpacked.len() > MAX_UNPACKED as usize {
        return Err(invalid("the gzip file unpacks to more than 32 MiB"));
    }
    if unpacked.len() != size as usize {
        return Err(invalid("the gzip file is damaged or cut short"));
    }
    result
        .map_err(|_| invalid("the gzip file is damaged: its checksum does not match its data"))?;
    Ok(unpacked)
}

/// Splits a gzip member into its compressed data and its trailer.
fn split_member(bytes: &[u8]) -> io::Result<(&[u8], [u8; TRAILER_LEN])> {
    let rest = bytes
        .strip_prefix(&MAGIC)
        .ok_or_else(|| invalid("not a gzip file"))?;
    // The method, the flags, then a date, a speed and a system, which do not
    // matter here.
    let Some((&[method, flags, _, _, _, _, _, _], mut rest)) = rest.split_first_chunk() else {
        return Err(cut_short());
    };
    if method != DEFLATE || flags & RESERVED_FLAGS != 0 {
        return Err(invalid("the gzip file uses an unknown compression method"));
    }
    if flags & FLAG_EXTRA != 0 {
        let (len, after) = rest.split_first_chunk().ok_or_else(cut_short)?;
        rest = after
            .get(usize::from(u16::from_le_bytes(*len))..)
            .ok_or_else(cut_short)?;
    }
    for flag in [FLAG_NAME, FLAG_COMMENT] {
        if flags & flag != 0 {
            let end = rest.iter().position(|&b| b == 0).ok_or_else(cut_short)?;
            rest = &rest[end + 1..];
        }
    }
    if flags & FLAG_HEADER_CRC != 0 {
        rest = rest.get(2..).ok_or_else(cut_short)?;
    }
    let (data, trailer) = rest.split_last_chunk().ok_or_else(cut_short)?;
    Ok((data, *trailer))
}

/// A zip local file header for a nameless Deflate entry.
fn zip_entry_header(crc: [u8; 4], compressed_len: u32) -> Vec<u8> {
    let mut header = b"PK\x03\x04".to_vec();
    header.extend([20, 0]); // needs version 2.0, for Deflate
    header.extend([0, 0]); // flags
    header.extend([DEFLATE, 0]);
    header.extend([0, 0, 0x21, 0]); // midnight on 1 January 1980
    header.extend(crc);
    header.extend(compressed_len.to_le_bytes());
    // Not the size from the trailer: a file that was cut short has other
    // bytes there, and they must not pick the error.
    header.extend((MAX_UNPACKED + 1).to_le_bytes());
    header.extend([0, 0, 0, 0]); // no name, no extra field
    header
}

fn cut_short() -> io::Error {
    invalid("the gzip file is cut short")
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use std::io::{Cursor, Write};

    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    /// Packs `bytes` as a gzip member with `flags` and the optional fields
    /// `extra` that go with them, by moving a zip entry's data across.
    pub(crate) fn gzip_with(bytes: &[u8], flags: u8, extra: &[u8]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        writer.start_file("x", options).expect("zip entry starts");
        writer.write_all(bytes).expect("zip entry writes");
        let zipped = writer.finish().expect("zip finishes").into_inner();
        let mut archive = zip::ZipArchive::new(Cursor::new(&zipped)).expect("zip opens");
        let mut entry = archive.by_index_raw(0).expect("zip entry opens");
        let crc = entry.crc32();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).expect("raw data reads");

        let mut gzip = vec![0x1F, 0x8B, 8, flags, 0, 0, 0, 0, 0, 255];
        gzip.extend(extra);
        gzip.extend(data);
        gzip.extend(crc.to_le_bytes());
        gzip.extend(u32::try_from(bytes.len()).expect("size fits").to_le_bytes());
        gzip
    }

    pub(crate) fn gzip(bytes: &[u8]) -> Vec<u8> {
        gzip_with(bytes, 0, &[])
    }

    fn image() -> Vec<u8> {
        (0..100_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 27) as u8)
            .collect()
    }

    fn error(bytes: &[u8]) -> String {
        gunzip(bytes).expect_err("the file is refused").to_string()
    }

    #[test]
    fn a_gzip_file_unpacks_whatever_its_header_holds() {
        let image = image();
        assert_eq!(gunzip(&gzip(&image)).expect("plain"), image);
        // `printf hello | gzip -n`, not made by this crate.
        let hello = [
            0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 3, 0xCB, 0x48, 0xCD, 0xC9, 0xC9, 7, 0, 0x86, 0xA6,
            0x10, 0x36, 5, 0, 0, 0,
        ];
        assert_eq!(gunzip(&hello).expect("gzip's own"), b"hello");
        let fields = b"\x03\0abcGame.adf\0a comment\0\x12\x34";
        for (flags, fields) in [
            (FLAG_NAME, &b"Game.adf\0"[..]),
            (FLAG_EXTRA, b"\x03\0a\0c"),
            (
                FLAG_EXTRA | FLAG_NAME | FLAG_COMMENT | FLAG_HEADER_CRC,
                fields,
            ),
        ] {
            let packed = gzip_with(&image, flags, fields);
            assert_eq!(gunzip(&packed).expect("with fields"), image, "{flags}");
        }
        assert_eq!(gunzip(&gzip(b"")).expect("empty"), b"");
    }

    #[test]
    fn a_damaged_file_says_what_is_wrong() {
        let good = gzip(&image());
        let end = good.len();

        assert_eq!(error(b"DOS\0"), "not a gzip file");
        assert_eq!(error(b""), "not a gzip file");

        let mut wrong_checksum = good.clone();
        wrong_checksum[end - 8] ^= 1;
        assert_eq!(
            error(&wrong_checksum),
            "the gzip file is damaged: its checksum does not match its data"
        );

        let mut wrong_size = good.clone();
        wrong_size[end - 4] ^= 1;
        assert_eq!(error(&wrong_size), "the gzip file is damaged or cut short");

        let mut corrupt = good.clone();
        corrupt[end / 2..end / 2 + 64].fill(0xFF);
        assert!(error(&corrupt).contains("damaged"), "{}", error(&corrupt));

        let mut method = good;
        method[2] = 7;
        assert!(error(&method).contains("compression method"));
    }

    #[test]
    fn a_file_cut_short_anywhere_is_refused_as_that() {
        let good = gzip_with(&image(), FLAG_NAME, b"Game.adf\0");
        for len in (2..40).chain([good.len() / 2, good.len() - 9, good.len() - 1]) {
            assert!(
                error(&good[..len]).contains("cut short"),
                "{len}: {}",
                error(&good[..len])
            );
        }
    }

    #[test]
    fn a_file_that_unpacks_too_large_is_refused() {
        let limit = MAX_UNPACKED as usize;
        let mut packed = gzip(&vec![0; limit + 1]);
        assert!(packed.len() < 100_000, "the file itself is small");
        assert_eq!(error(&packed), "the gzip file unpacks to more than 32 MiB");
        // A size in the trailer that hides it changes nothing.
        let end = packed.len();
        packed[end - 4..].copy_from_slice(&901_120u32.to_le_bytes());
        assert_eq!(error(&packed), "the gzip file unpacks to more than 32 MiB");

        assert_eq!(
            gunzip(&gzip(&vec![0; limit])).expect("at the limit").len(),
            limit
        );
    }

    #[test]
    fn a_gzip_file_is_known_by_its_name() {
        for (name, inner) in [
            ("Game.adz", Some("Game.adf")),
            ("Game.ADZ", Some("Game.adf")),
            ("disks/Game.adf.gz", Some("disks/Game.adf")),
            ("Game.d64.GZ", Some("Game.d64")),
            ("Game.adf", None),
            ("Game.zip", None),
            ("adz", None),
            (".gz", None),
            ("disks/.gz", None),
        ] {
            assert_eq!(gunzipped_name(name).as_deref(), inner, "{name}");
        }
    }
}
