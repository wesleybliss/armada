use std::fs;
use std::path::Path;

use rcgen::{
    CertificateParams, DnType, ExtendedKeyUsagePurpose, KeyPair, KeyUsagePurpose, SanType,
    PKCS_ECDSA_P256_SHA256,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;
use x509_parser::parse_x509_certificate;

use crate::error::{ArmadaError, Result};

#[derive(Debug, Clone)]
pub struct DeviceIdentity {
    pub device_id: String,
    pub cert_der: Vec<u8>,
    pub cert_pem: String,
    pub key_der: Vec<u8>,
    pub key_pem: String,
    pub cert_fingerprint: String,
    pub spki_fingerprint: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct IdentityMetadata {
    device_id: String,
}

impl DeviceIdentity {
    pub fn load_or_create(data_dir: &Path) -> Result<Self> {
        fs::create_dir_all(data_dir)?;
        let id_path = data_dir.join("identity.json");
        let cert_path = data_dir.join("cert.pem");
        let key_path = data_dir.join("key.pem");

        if id_path.exists() && cert_path.exists() && key_path.exists() {
            let meta_bytes = fs::read(&id_path)?;
            let meta: IdentityMetadata = serde_json::from_slice(&meta_bytes)?;
            let cert_pem = fs::read_to_string(&cert_path)?;
            let key_pem = fs::read_to_string(&key_path)?;
            return Self::from_pem(&meta.device_id, &cert_pem, &key_pem);
        }

        let device_id = if id_path.exists() {
            let meta_bytes = fs::read(&id_path)?;
            let meta: IdentityMetadata = serde_json::from_slice(&meta_bytes)?;
            meta.device_id
        } else {
            Uuid::new_v4().to_string()
        };

        let identity = Self::generate(&device_id)?;
        identity.save_to_dir(data_dir)?;
        Ok(identity)
    }

    pub fn generate(device_id: &str) -> Result<Self> {
        let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|e| ArmadaError::Crypto(format!("failed to generate ECDSA P-256 key: {e}")))?;

        let dns_name = format!("{device_id}.armada.local");
        let mut params = CertificateParams::new(vec![dns_name.clone()])
            .map_err(|e| ArmadaError::Crypto(format!("failed to create cert params: {e}")))?;
        params.distinguished_name.push(DnType::CommonName, device_id);
        params.subject_alt_names = vec![
            SanType::DnsName(
                dns_name
                    .try_into()
                    .map_err(|e| ArmadaError::Crypto(format!("invalid DNS SAN: {e}")))?,
            ),
            SanType::URI(
                format!("urn:uuid:{device_id}")
                    .try_into()
                    .map_err(|e| ArmadaError::Crypto(format!("invalid URI SAN: {e}")))?,
            ),
        ];
        params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyEncipherment,
        ];
        params.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];
        let now = OffsetDateTime::now_utc();
        params.not_before = now - Duration::days(1);
        params.not_after = now + Duration::days(3650);

        let cert = params
            .self_signed(&key_pair)
            .map_err(|e| ArmadaError::Crypto(format!("failed to self-sign cert: {e}")))?;

        let cert_der = cert.der().to_vec();
        let cert_pem = cert.pem();
        let key_der = key_pair.serialize_der();
        let key_pem = key_pair.serialize_pem();

        Self::from_parts(device_id, cert_der, cert_pem, key_der, key_pem)
    }

    pub fn from_pem(device_id: &str, cert_pem: &str, key_pem: &str) -> Result<Self> {
        let parsed_cert = pem::parse(cert_pem)
            .map_err(|e| ArmadaError::Crypto(format!("invalid cert PEM: {e}")))?;
        let parsed_key = pem::parse(key_pem)
            .map_err(|e| ArmadaError::Crypto(format!("invalid key PEM: {e}")))?;

        Self::from_parts(
            device_id,
            parsed_cert.into_contents(),
            cert_pem.to_string(),
            parsed_key.into_contents(),
            key_pem.to_string(),
        )
    }

    fn from_parts(
        device_id: &str,
        cert_der: Vec<u8>,
        cert_pem: String,
        key_der: Vec<u8>,
        key_pem: String,
    ) -> Result<Self> {
        let cert_fingerprint = sha256_hex(&cert_der);
        let (_, x509) = parse_x509_certificate(&cert_der)
            .map_err(|e| ArmadaError::Crypto(format!("invalid X.509 cert DER: {e}")))?;
        let spki_fingerprint = sha256_hex(x509.tbs_certificate.subject_pki.raw);

        Ok(Self {
            device_id: device_id.to_string(),
            cert_der,
            cert_pem,
            key_der,
            key_pem,
            cert_fingerprint,
            spki_fingerprint,
        })
    }

    pub fn save_to_dir(&self, data_dir: &Path) -> Result<()> {
        fs::create_dir_all(data_dir)?;
        let id_path = data_dir.join("identity.json");
        let cert_path = data_dir.join("cert.pem");
        let key_path = data_dir.join("key.pem");

        let meta_json = serde_json::to_vec_pretty(&IdentityMetadata {
            device_id: self.device_id.clone(),
        })?;
        atomic_write(&id_path, &meta_json, false)?;
        atomic_write(&cert_path, self.cert_pem.as_bytes(), false)?;
        atomic_write(&key_path, self.key_pem.as_bytes(), true)?;
        Ok(())
    }

    pub fn fp_prefix(&self) -> String {
        self.cert_fingerprint.chars().take(16).collect()
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Deterministic 8-digit Short Authentication String (SAS) formatted as `XXXX-XXXX`.
pub fn compute_sas(fp_a: &str, fp_b: &str) -> String {
    let a = fp_a.to_ascii_lowercase();
    let b = fp_b.to_ascii_lowercase();
    let (first, second) = if a <= b { (a, b) } else { (b, a) };
    let input = format!("{first}:{second}");
    let digest = Sha256::digest(input.as_bytes());
    let num = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 100_000_000;
    format!("{:04}-{:04}", num / 10_000, num % 10_000)
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8], secret_0600: bool) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("armada"),
        Uuid::new_v4()
    );
    let tmp_path = parent.join(tmp_name);
    {
        use std::io::Write;
        let mut file = fs::File::create(&tmp_path)?;
        #[cfg(unix)]
        if secret_0600 {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp_path, path)?;
    Ok(())
}
