use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Compute the 16-hex-char project plan hash ID (`xxxx-xxxx-xxxx-xxxx`) from a canonicalized
/// absolute project path using the first 64 bits of SHA-256.
pub fn project_hash_id(project_path: &Path) -> String {
    let digest = sha256(project_path.as_os_str().as_encoded_bytes());
    format!(
        "{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    )
}

/// Root directory for all project plans inside a given home directory: `<home>/.pp/plans`.
pub(crate) fn plans_root_in(home: &Path) -> PathBuf {
    home.join(".pp/plans")
}

/// Project-scoped plan directory inside a given home directory: `<home>/.pp/plans/<hash_id>`.
pub fn project_plans_dir_in(home: &Path, project_path: &Path) -> PathBuf {
    plans_root_in(home).join(project_hash_id(project_path))
}

/// Compute the lowercase hex SHA-256 digest of plan content for matching a review report against
/// the current plan body without revision numbers.
pub fn content_hash(content: &str) -> String {
    let digest = sha256(content.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        write!(out, "{byte:02x}").expect("writing to String");
    }
    out
}

/// Compute the SHA-256 digest of an in-memory byte slice.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Stream a reader through SHA-256 using a fixed stack buffer without loading the entire source into memory.
pub fn sha256_reader(reader: &mut impl std::io::Read) -> std::io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(hasher.finalize().into()),
            Ok(n) => hasher.update(&buf[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            use std::fmt::Write;
            write!(out, "{byte:02x}").unwrap();
        }
        out
    }

    #[test]
    fn sha256_matches_standard_fips_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // Streaming reader must agree with one-shot sha256 across padding and block boundaries.
        struct SmallChunkReader<'a> {
            rest: &'a [u8],
            step: usize,
        }
        impl std::io::Read for SmallChunkReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.rest.len().min(buf.len()).min(self.step);
                buf[..n].copy_from_slice(&self.rest[..n]);
                self.rest = &self.rest[n..];
                Ok(n)
            }
        }
        for len in [0usize, 1, 55, 56, 63, 64, 65, 128, 1000] {
            let payload: Vec<u8> = (0..len)
                .map(|i| (i.wrapping_mul(31) & 0xff) as u8)
                .collect();
            let mut reader = SmallChunkReader {
                rest: &payload,
                step: 7,
            };
            assert_eq!(sha256_reader(&mut reader).unwrap(), sha256(&payload));
        }
    }

    #[test]
    fn project_hash_id_formats_16_hex_chars_in_four_groups() {
        let id = project_hash_id(Path::new("/Users/alice/work/repo"));
        let groups: Vec<&str> = id.split('-').collect();
        assert_eq!(id.len(), 19);
        assert_eq!(groups.len(), 4);
        for group in groups {
            assert_eq!(group.len(), 4);
            assert!(
                group
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            );
        }
        assert_eq!(id, project_hash_id(Path::new("/Users/alice/work/repo")));
        assert_ne!(id, project_hash_id(Path::new("/Users/alice/work/other")));
        assert_eq!(
            project_plans_dir_in(
                Path::new("/Users/alice"),
                Path::new("/Users/alice/work/repo")
            ),
            PathBuf::from(format!("/Users/alice/.pp/plans/{id}"))
        );
    }
}
