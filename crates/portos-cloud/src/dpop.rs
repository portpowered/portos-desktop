//! DPoP proofs (RFC 9449) with an Ed25519 key, in the form the Port OS
//! token service accepts: a compact JWS typed `dpop+jwt`, signed `EdDSA`,
//! carrying its public key as an OKP JWK and its RFC 7638 thumbprint as
//! `jkt`. Each device authorization gets a fresh key.

use std::fmt;
use std::time::SystemTime;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64URL};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// A DPoP signing key. `Debug` shows only the thumbprint.
#[derive(Clone)]
pub struct DpopKey(SigningKey);

impl DpopKey {
    /// A new key from the OS random source.
    pub fn generate() -> Result<Self, String> {
        Ok(Self(SigningKey::from_bytes(&random::<32>()?)))
    }

    #[must_use]
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(SigningKey::from_bytes(&seed))
    }

    #[must_use]
    pub fn seed(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    /// `device_pubkey` for device authorization: standard base64 of the raw
    /// public key.
    #[must_use]
    pub fn device_pubkey(&self) -> String {
        STANDARD.encode(self.0.verifying_key().as_bytes())
    }

    #[must_use]
    pub fn jwk(&self) -> Value {
        json!({"kty": "OKP", "crv": "Ed25519", "x": B64URL.encode(self.0.verifying_key().as_bytes())})
    }

    /// The RFC 7638 thumbprint the server binds tokens to (`cnf.jkt`).
    #[must_use]
    pub fn thumbprint(&self) -> String {
        thumbprint_of(&B64URL.encode(self.0.verifying_key().as_bytes()))
    }

    /// A proof for one request. Every proof has a fresh `jti`.
    pub fn proof(&self, method: &str, url: &str) -> Result<String, String> {
        let jti = B64URL.encode(random::<16>()?);
        Ok(self.proof_at(method, url, unix_now(), &jti))
    }

    fn proof_at(&self, method: &str, url: &str, iat: u64, jti: &str) -> String {
        let header = json!({"typ": "dpop+jwt", "alg": "EdDSA", "jwk": self.jwk()});
        let claims = json!({"htu": url, "htm": method, "iat": iat, "jti": jti, "jkt": self.thumbprint()});
        let input = format!("{}.{}", B64URL.encode(header.to_string()), B64URL.encode(claims.to_string()));
        let signature = self.0.sign(input.as_bytes());
        format!("{input}.{}", B64URL.encode(signature.to_bytes()))
    }
}

impl fmt::Debug for DpopKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DpopKey({})", self.thumbprint())
    }
}

/// The RFC 7638 thumbprint of an Ed25519 OKP key given its base64url `x`.
#[must_use]
pub fn thumbprint_of(x: &str) -> String {
    B64URL.encode(Sha256::digest(format!(r#"{{"crv":"Ed25519","kty":"OKP","x":"{x}"}}"#)))
}

/// Seconds since the Unix epoch. Used only for values the server reads
/// (`iat`) and for persisted expiry, never for local deadlines.
#[must_use]
pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| format!("no OS randomness: {e}"))?;
    Ok(bytes)
}
