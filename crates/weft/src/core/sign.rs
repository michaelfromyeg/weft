//! The `signed` badge: an ed25519 signature over the lockfile's artifact set, and a
//! check that every recorded artifact on disk still matches its hash. Keys are PKCS#8
//! (private) and SPKI (public) PEM, as Node's crypto writes them.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::pkcs8::spki::der::pem::LineEnding;
use ed25519_dalek::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePublicKey};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};

use crate::core::diagnostics::{Error, Result};
use crate::core::lockfile::Lockfile;
use crate::core::place::sha256;

/// sha256 over the sorted `component\ttarget\thash` lines: the signature binds exactly
/// the compiled artifacts, in an order-independent way.
pub fn artifact_digest(lock: &Lockfile) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut lines: Vec<Vec<u16>> = lock
        .artifacts
        .iter()
        .map(|a| {
            format!("{}\t{}\t{}", a.component, a.target, a.hash)
                .encode_utf16()
                .collect()
        })
        .collect();
    // JavaScript sorts strings by UTF-16 code units.
    lines.sort();
    let joined: Vec<String> = lines.iter().map(|l| String::from_utf16_lossy(l)).collect();
    Sha256::digest(joined.join("\n").as_bytes()).to_vec()
}

pub fn generate_key() -> Result<SigningKey> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| Error::msg(e.to_string()))?;
    Ok(SigningKey::from_bytes(&seed))
}

/// PKCS#8 v1, without the public key, which is what Node writes (ed25519-dalek writes
/// v2). For ed25519 that's a fixed DER prefix followed by the 32-byte seed.
pub fn private_key_pem(key: &SigningKey) -> Result<String> {
    const V1_PREFIX: [u8; 16] = [
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    let mut der = V1_PREFIX.to_vec();
    der.extend_from_slice(&key.to_bytes());
    let body = STANDARD.encode(der);
    let lines: Vec<&str> = body
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).expect("base64 is ASCII"))
        .collect();
    Ok(format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        lines.join("\n")
    ))
}

pub fn public_key_pem(key: &SigningKey) -> Result<String> {
    key.verifying_key()
        .to_public_key_pem(LineEnding::LF)
        .map_err(|e| Error::msg(e.to_string()))
}

pub fn read_private_key(pem: &str) -> Result<SigningKey> {
    SigningKey::from_pkcs8_pem(pem).map_err(|e| Error::msg(format!("invalid private key: {e}")))
}

pub fn read_public_key(pem: &str) -> Result<VerifyingKey> {
    VerifyingKey::from_public_key_pem(pem)
        .map_err(|e| Error::msg(format!("invalid public key: {e}")))
}

/// The base64 signature over the lockfile's artifact digest.
pub fn sign_lock(lock: &Lockfile, key: &SigningKey) -> String {
    STANDARD.encode(key.sign(&artifact_digest(lock)).to_bytes())
}

pub fn verify_lock_signature(lock: &Lockfile, key: &VerifyingKey, signature: &str) -> bool {
    let Ok(bytes) = STANDARD.decode(signature) else {
        return false;
    };
    let Ok(sig) = Signature::from_slice(&bytes) else {
        return false;
    };
    key.verify(&artifact_digest(lock), &sig).is_ok()
}

pub struct VerifyResult {
    pub signature_valid: bool,
    /// Recorded artifact paths whose bytes no longer match the lock (or are gone).
    pub tampered: Vec<String>,
}

pub fn verify_artifacts(lock: &Lockfile, key: &VerifyingKey, signature: &str) -> VerifyResult {
    let tampered = lock
        .artifacts
        .iter()
        .filter(|a| std::fs::read(&a.path).map_or(true, |bytes| sha256(&bytes) != a.hash))
        .map(|a| a.path.clone())
        .collect();
    VerifyResult {
        signature_valid: verify_lock_signature(lock, key, signature),
        tampered,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIVATE: &str = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIArstuuVdchzeRxMErD5CvRV80PTTwp9Ao67fwrE7u8C\n-----END PRIVATE KEY-----\n";
    const PUBLIC: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEACWq0fkLkCvd2sKXfI+KcHq94+nj/TlYpORyhMYuCon4=\n-----END PUBLIC KEY-----\n";

    #[test]
    fn writes_the_public_key_as_node_does() {
        assert_eq!(
            public_key_pem(&read_private_key(PRIVATE).unwrap()).unwrap(),
            PUBLIC
        );
    }

    #[test]
    fn writes_the_private_key_as_node_does() {
        assert_eq!(
            private_key_pem(&read_private_key(PRIVATE).unwrap()).unwrap(),
            PRIVATE
        );
    }
}
