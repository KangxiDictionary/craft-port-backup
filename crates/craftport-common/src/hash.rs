// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Hashing primitives shared by the launcher.
//!
//! Modrinth publishes `sha1`/`sha512`, CurseForge publishes `sha1`/`md5` and
//! identifies files by a `murmur2` fingerprint. Both verifying a download and
//! answering "which project is this local jar?" need the same primitives, so
//! they live here instead of being duplicated per platform.

use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};

/// Buffer size used when hashing files from disk.
const READ_BUFFER_SIZE: usize = 64 * 1024;

/// Returns the lowercase hex-encoded SHA-256 digest of the input bytes.
pub fn sha256_hex(input: impl AsRef<[u8]>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_ref());
    hex::encode(hasher.finalize())
}

/// Returns the lowercase hex-encoded SHA-1 digest of the input bytes.
pub fn sha1_hex(input: impl AsRef<[u8]>) -> String {
    let mut hasher = Sha1::new();
    hasher.update(input.as_ref());
    hex::encode(hasher.finalize())
}

pub fn is_valid_sha1(sha1: &str) -> bool {
    sha1.len() == 40 && sha1.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Algorithm used to describe or verify a resource file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HashAlgorithm {
    Sha1,
    Sha256,
    Sha512,
    Md5,
    /// CurseForge file fingerprint (whitespace-filtered MurmurHash2).
    Murmur2,
}

impl HashAlgorithm {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
            Self::Sha512 => "sha512",
            Self::Md5 => "md5",
            Self::Murmur2 => "murmur2",
        }
    }

    /// Parse an algorithm name as published by the platform APIs.
    ///
    /// Matching is case-insensitive and tolerates the `sha-1` spelling some
    /// manifests use.
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().replace('-', "").as_str() {
            "sha1" => Some(Self::Sha1),
            "sha256" => Some(Self::Sha256),
            "sha512" => Some(Self::Sha512),
            "md5" => Some(Self::Md5),
            "murmur2" => Some(Self::Murmur2),
            _ => None,
        }
    }

    /// Whether the digest is rendered as hexadecimal (everything but the fingerprint).
    pub const fn is_hex(self) -> bool {
        !matches!(self, Self::Murmur2)
    }
}

/// Hash an in-memory buffer.
pub fn hash_bytes(algorithm: HashAlgorithm, bytes: &[u8]) -> String {
    match algorithm {
        HashAlgorithm::Sha1 => hex::encode(Sha1::digest(bytes)),
        HashAlgorithm::Sha256 => hex::encode(Sha256::digest(bytes)),
        HashAlgorithm::Sha512 => hex::encode(Sha512::digest(bytes)),
        HashAlgorithm::Md5 => hex::encode(Md5::digest(bytes)),
        HashAlgorithm::Murmur2 => murmur2_curseforge(bytes).to_string(),
    }
}

/// Hash a file without loading it entirely into memory.
pub async fn hash_file(algorithm: HashAlgorithm, path: &Path) -> std::io::Result<String> {
    let owned = path.to_path_buf();

    tokio::task::spawn_blocking(move || hash_file_blocking(algorithm, &owned))
        .await
        .map_err(std::io::Error::other)?
}

/// Blocking form of [`hash_file`], for callers that are already on a worker
/// thread (for example directory scans).
pub fn hash_file_blocking(algorithm: HashAlgorithm, path: &Path) -> std::io::Result<String> {
    let open = || -> std::io::Result<BufReader<File>> {
        Ok(BufReader::with_capacity(
            READ_BUFFER_SIZE,
            File::open(path)?,
        ))
    };

    match algorithm {
        HashAlgorithm::Sha1 => copy_into(&mut open()?, Sha1::new()),
        HashAlgorithm::Sha256 => copy_into(&mut open()?, Sha256::new()),
        HashAlgorithm::Sha512 => copy_into(&mut open()?, Sha512::new()),
        HashAlgorithm::Md5 => copy_into(&mut open()?, Md5::new()),
        HashAlgorithm::Murmur2 => Ok(murmur2_reader(open()?, open()?)?.to_string()),
    }
}

fn copy_into<D: Digest, R: Read>(reader: &mut R, mut hasher: D) -> std::io::Result<String> {
    let mut buffer = vec![0u8; READ_BUFFER_SIZE];

    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex::encode(hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}

/// CurseForge file fingerprint.
///
/// This is the whitespace-filtered, size-seeded MurmurHash2 variant CurseForge
/// uses in its `/v1/fingerprints` endpoint.
pub fn murmur2_curseforge(bytes: &[u8]) -> u32 {
    let size = bytes.iter().filter(|b| !is_filtered(**b)).count();
    let mut state = Murmur2State::new(size);

    let mut pending = [0u8; 4];
    let mut index = 0usize;

    for &byte in bytes {
        if is_filtered(byte) {
            continue;
        }

        pending[index] = byte;
        index = (index + 1) % 4;

        if index == 0 {
            state.mix_four(&pending);
        }
    }

    state.mix_four(&pending);
    state.value()
}

/// Streaming form of [`murmur2_curseforge`].
///
/// `counter` must be a second reader over the same bytes as `data`; it is used
/// to count the non-filtered size first, because the algorithm seeds the hash
/// with `1 ^ size`.
fn murmur2_reader<C: Read, D: Read>(mut counter: C, mut data: D) -> std::io::Result<u32> {
    let mut buffer = vec![0u8; READ_BUFFER_SIZE];
    let mut size = 0usize;

    loop {
        let read = counter.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size = size.saturating_add(buffer[..read].iter().filter(|b| !is_filtered(**b)).count());
    }

    let mut state = Murmur2State::new(size);
    let mut pending = [0u8; 4];
    let mut index = 0usize;

    loop {
        let read = data.read(&mut buffer)?;
        if read == 0 {
            break;
        }

        for &byte in &buffer[..read] {
            if is_filtered(byte) {
                continue;
            }

            pending[index] = byte;
            index = (index + 1) % 4;

            if index == 0 {
                state.mix_four(&pending);
            }
        }
    }

    state.mix_four(&pending);

    Ok(state.value())
}

/// Bytes ignored by the CurseForge fingerprint: tab, newline, carriage return
/// and space.
const fn is_filtered(byte: u8) -> bool {
    matches!(byte, 0x09 | 0x0a | 0x0d | 0x20)
}

/// Incremental state of the modified MurmurHash2 used by CurseForge.
struct Murmur2State {
    hash: u32,
    remaining: u32,
}

impl Murmur2State {
    /// `size` is the number of bytes that survive filtering.
    fn new(size: usize) -> Self {
        let size = u32::try_from(size).unwrap_or(u32::MAX);
        Self {
            // The upstream implementation forces a seed of 1 XORed with the size.
            hash: 1 ^ size,
            remaining: size,
        }
    }

    fn mix_four(&mut self, bytes: &[u8; 4]) {
        const M: u32 = 0x5bd1_e995;
        const R: u32 = 24;

        if self.remaining >= 4 {
            let mut k = u32::from_le_bytes(*bytes);

            k = k.wrapping_mul(M);
            k ^= k >> R;
            k = k.wrapping_mul(M);

            self.hash = self.hash.wrapping_mul(M);
            self.hash ^= k;

            self.remaining -= 4;
            return;
        }

        // Handle the last few bytes with the "final mix" branch.
        if self.remaining == 3 {
            self.hash ^= u32::from(bytes[2]) << 16;
        }
        if self.remaining >= 2 {
            self.hash ^= u32::from(bytes[1]) << 8;
        }
        if self.remaining >= 1 {
            self.hash ^= u32::from(bytes[0]);
            self.hash = self.hash.wrapping_mul(M);
        }

        self.hash ^= self.hash >> 13;
        self.hash = self.hash.wrapping_mul(M);
        self.hash ^= self.hash >> 15;

        self.remaining = 0;
    }

    const fn value(&self) -> u32 {
        self.hash
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_sha256_hex_deterministic_and_known_vector() {
        let key1 = sha256_hex("https://example.com/icon.png");
        let key2 = sha256_hex("https://example.com/icon.png");
        let key3 = sha256_hex("https://example.com/other.png");

        assert_eq!(key1, key2);
        assert_ne!(key1, key3);
        assert_eq!(key1.len(), 64);
        assert!(
            key1.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        );

        // Known SHA-256 test vector for b"hello"
        assert_eq!(
            sha256_hex(b"hello"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn test_sha1_hex_deterministic_and_known_vector() {
        let key1 = sha1_hex("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json");
        let key2 = sha1_hex("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json");
        let key3 = sha1_hex("https://example.com/other.json");

        assert_eq!(key1, key2);
        assert_ne!(key1, key3);
        // SHA-1 is 40 lowercase hex chars
        assert_eq!(key1.len(), 40);
        assert!(
            key1.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        );

        // Known SHA-1 test vector for b"hello"
        assert_eq!(
            sha1_hex(b"hello"),
            "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d"
        );
    }

    #[test]
    fn test_is_valid_sha1() {
        assert!(is_valid_sha1("aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d"));
        assert!(is_valid_sha1("AAF4C61DDCC5E8A2DABEDE0F3B482CD9AEA9434D"));
        assert!(is_valid_sha1("0123456789abcdefABCDEF0123456789abcdef01"));

        for invalid in [
            "",
            "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434", // 39 chars
            "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434dd", // 41 chars
            "gaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d", // non-hex
            " aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434", // whitespace
            "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434 ", // trailing whitespace
        ] {
            assert!(!is_valid_sha1(invalid), "expected invalid: '{invalid}'");
        }
    }

    #[test]
    fn test_hash_bytes_known_vectors() {
        assert_eq!(
            hash_bytes(HashAlgorithm::Sha1, b"hello"),
            "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d"
        );
        assert_eq!(
            hash_bytes(HashAlgorithm::Sha256, b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hash_bytes(HashAlgorithm::Md5, b"abc"),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            hash_bytes(HashAlgorithm::Sha512, b"abc"),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
    }

    #[test]
    fn test_parse_algorithm_aliases() {
        assert_eq!(HashAlgorithm::parse("SHA1"), Some(HashAlgorithm::Sha1));
        assert_eq!(HashAlgorithm::parse("sha-512"), Some(HashAlgorithm::Sha512));
        assert_eq!(
            HashAlgorithm::parse("MURMUR2"),
            Some(HashAlgorithm::Murmur2)
        );
        assert_eq!(HashAlgorithm::parse("crc32"), None);
        assert!(!HashAlgorithm::Murmur2.is_hex());
        assert!(HashAlgorithm::Sha1.is_hex());
    }

    #[test]
    fn test_murmur2_empty_input_is_just_the_seed_avalanche() {
        // hash = 1 ^ 0, then the final avalanche: h ^= h >> 13; h *= m; h ^= h >> 15
        assert_eq!(murmur2_curseforge(b""), 0x5bd1_5e36);
    }

    #[test]
    fn test_murmur2_filters_whitespace_bytes() {
        // Filtering must not change the result, only which bytes survive.
        assert_eq!(
            murmur2_curseforge(b"ab\ncd\t ef\r"),
            murmur2_curseforge(b"abcdef")
        );

        // ...but the size still changes the seed, so different content differs.
        assert_ne!(murmur2_curseforge(b"abc"), murmur2_curseforge(b"abcd"));
    }

    #[test]
    fn test_murmur2_matches_independent_reference() {
        // Independent formulation: strip the filtered bytes first, then consume
        // whole 4-byte chunks and finally the remainder. This is the same
        // algorithm written without the incremental state machine.
        fn reference(bytes: &[u8]) -> u32 {
            const M: u32 = 0x5bd1_e995;

            let filtered: Vec<u8> = bytes.iter().copied().filter(|b| !is_filtered(*b)).collect();

            let size = u32::try_from(filtered.len()).expect("test input fits in u32");
            let mut hash = 1 ^ size;

            let full = filtered.len() - filtered.len() % 4;
            for chunk in filtered[..full].as_chunks::<4>().0 {
                let mut k = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                k = k.wrapping_mul(M);
                k ^= k >> 24;
                k = k.wrapping_mul(M);
                hash = hash.wrapping_mul(M);
                hash ^= k;
            }

            let remainder = &filtered[full..];
            match remainder {
                [a, b, c] => {
                    hash ^= u32::from(*c) << 16;
                    hash ^= u32::from(*b) << 8;
                    hash ^= u32::from(*a);
                    hash = hash.wrapping_mul(M);
                }
                [a, b] => {
                    hash ^= u32::from(*b) << 8;
                    hash ^= u32::from(*a);
                    hash = hash.wrapping_mul(M);
                }
                [a] => {
                    hash ^= u32::from(*a);
                    hash = hash.wrapping_mul(M);
                }
                _ => {}
            }

            hash ^= hash >> 13;
            hash = hash.wrapping_mul(M);
            hash ^= hash >> 15;

            hash
        }

        for sample in [
            &b""[..],
            b"a",
            b"ab",
            b"abc",
            b"abcd",
            b"abcde",
            b"abcdefgh",
            b"the quick brown fox jumps over the lazy dog",
        ] {
            assert_eq!(murmur2_curseforge(sample), reference(sample), "{sample:?}");
        }
    }

    #[tokio::test]
    async fn test_hash_file_matches_hash_bytes() {
        let dir = temp_dir("hash_file");
        let path: PathBuf = dir.join("payload.bin");
        let payload: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &payload).expect("write payload");

        for algorithm in [
            HashAlgorithm::Sha1,
            HashAlgorithm::Sha256,
            HashAlgorithm::Sha512,
            HashAlgorithm::Md5,
            HashAlgorithm::Murmur2,
        ] {
            assert_eq!(
                hash_file(algorithm, &path).await.expect("hash file"),
                hash_bytes(algorithm, &payload),
                "{algorithm:?}"
            );
            assert_eq!(
                hash_file_blocking(algorithm, &path).expect("hash file blocking"),
                hash_bytes(algorithm, &payload),
                "{algorithm:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_hash_file_reports_missing_file() {
        let dir = temp_dir("hash_missing");
        let path: PathBuf = dir.join("nope.bin");

        assert!(hash_file(HashAlgorithm::Sha1, &path).await.is_err());
        assert!(hash_file_blocking(HashAlgorithm::Sha1, &path).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "craftport-hash-{}-{}-{name}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }
}
