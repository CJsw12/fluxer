use anyhow::{Context as _, Result, anyhow, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};

const PRODUCT: &str = "fluxer-client";
const PLATFORM: &str = std::env::consts::OS;

// Operational public key (base64 of the last 32 bytes of the SPKI DER). The matching
// private key stays outside the repo; scripts/sign_fluxer_update.cjs checks it against
// this constant. Setting FLUXER_UPDATE_PUBLIC_KEY at build time overrides it (test keys).
const UPDATE_PUBLIC_KEY: Option<&str> = Some("xDUoY//mIobJpVRpuxF3mzx/VoEeEmkIVQsI8ZqDDWQ=");
const BUILD_UPDATE_PUBLIC_KEY: Option<&str> = option_env!("FLUXER_UPDATE_PUBLIC_KEY");

fn configured_key(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|key| !key.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct SignedManifest {
    pub(crate) version: String,
    pub(crate) product: String,
    pub(crate) platform: String,
    pub(crate) sha256: String,
    pub(crate) signature: String,
}

impl SignedManifest {
    fn payload(&self) -> String {
        format!(
            "fluxer-update-v1\n{}\n{}\n{}\n{}\n",
            self.product, self.platform, self.version, self.sha256,
        )
    }

    pub(crate) fn verify(&self) -> Result<()> {
        self.verify_with_embedded_key(
            configured_key(BUILD_UPDATE_PUBLIC_KEY).or(configured_key(UPDATE_PUBLIC_KEY)),
        )
    }

    fn verify_with_embedded_key(&self, raw: Option<&str>) -> Result<()> {
        let key = configured_key(raw).context("No update signing public key is configured")?;
        let key = STANDARD
            .decode(key)
            .context("Invalid embedded update public key")?;
        self.verify_with_key(&key)
    }

    pub(crate) fn verify_with_key(&self, key: &[u8]) -> Result<()> {
        ensure!(
            self.product == PRODUCT,
            "Update product does not match this app"
        );
        ensure!(
            self.platform == format!("{PLATFORM}-{}", std::env::consts::ARCH),
            "Update platform does not match this app"
        );
        ensure!(
            self.version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
                && crate::updater::is_valid_version(&self.version),
            "Invalid update version"
        );
        ensure!(
            self.sha256.len() == 64
                && self
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "Invalid update SHA-256"
        );
        let signature = STANDARD
            .decode(&self.signature)
            .context("Invalid update signature encoding")?;
        UnparsedPublicKey::new(&ED25519, key)
            .verify(self.payload().as_bytes(), &signature)
            .map_err(|_| anyhow!("Update signature verification failed"))
    }

    #[cfg(test)]
    pub(crate) fn signed(
        version: &str,
        sha256: &str,
        key: &ring::signature::Ed25519KeyPair,
    ) -> Self {
        let mut manifest = Self {
            version: version.into(),
            product: PRODUCT.into(),
            platform: format!("{PLATFORM}-{}", std::env::consts::ARCH),
            sha256: sha256.into(),
            signature: String::new(),
        };
        manifest.signature = STANDARD.encode(key.sign(manifest.payload().as_bytes()).as_ref());
        manifest
    }
}

#[cfg(test)]
pub(crate) fn test_key() -> ring::signature::Ed25519KeyPair {
    use ring::{rand::SystemRandom, signature::Ed25519KeyPair};
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
}

#[cfg(test)]
#[test]
fn rejects_forged_signature_and_modified_manifest() {
    use ring::signature::KeyPair as _;
    let key = test_key();
    let good = SignedManifest::signed("0.2.0", &"ab".repeat(32), &key);
    let public = key.public_key().as_ref();
    good.verify_with_key(public).unwrap();
    assert!(
        good.verify_with_key(test_key().public_key().as_ref())
            .is_err()
    );
    let mut modified = good.clone();
    modified.version = "0.3.0".into();
    assert!(modified.verify_with_key(public).is_err());
    modified = good.clone();
    modified.sha256 = "cd".repeat(32);
    assert!(modified.verify_with_key(public).is_err());
    modified = good.clone();
    modified.product = "other".into();
    assert!(modified.verify_with_key(public).is_err());
    modified = good;
    modified.platform = "other".into();
    assert!(modified.verify_with_key(public).is_err());
}

#[cfg(test)]
#[test]
fn embedded_public_key_unset_blank_and_configured_paths() {
    use ring::signature::KeyPair as _;
    let key = test_key();
    let manifest = SignedManifest::signed("0.2.0", &"ab".repeat(32), &key);

    for raw in [None, Some(""), Some("  \n")] {
        let err = manifest.verify_with_embedded_key(raw).unwrap_err().to_string();
        assert!(err.contains("No update signing public key is configured"), "{err}");
    }
    let bad = manifest.verify_with_embedded_key(Some("not base64!")).unwrap_err().to_string();
    assert!(bad.contains("Invalid embedded update public key"), "{bad}");

    let encoded = STANDARD.encode(key.public_key().as_ref());
    manifest.verify_with_embedded_key(Some(&format!("{encoded}\n"))).unwrap();
    let other = STANDARD.encode(test_key().public_key().as_ref());
    assert!(manifest.verify_with_embedded_key(Some(&other)).is_err());
    assert_eq!(configured_key(Some(" abc ")), Some("abc"));
}

#[cfg(test)]
#[test]
fn operational_public_key_is_a_32_byte_ed25519_key() {
    let key = STANDARD.decode(configured_key(UPDATE_PUBLIC_KEY).unwrap()).unwrap();
    assert_eq!(key.len(), 32);
}
