use std::path::{Path, PathBuf};
use std::sync::Arc;

use obsidian_core::error::{VaultError, VaultResult};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose, PKCS_ED25519,
};
use rustls::RootCertStore;
use rustls::ServerConfig;
use rustls::server::WebPkiClientVerifier;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use serde::Serialize;
use tokio_rustls::TlsAcceptor;

use crate::daemon::{check_existing_secret_file, read_file_checked, write_secret_atomic};

const MAX_TLS_PEM_BYTES: u64 = 256 * 1024;

/// Paths for TLS 1.3 server termination and optional mTLS client CA verification.
#[derive(Clone, Debug)]
pub struct TlsServerFiles {
    pub cert_path: PathBuf,
    pub key_path: PathBuf,
    pub client_ca_path: Option<PathBuf>,
}

/// Generated private CA, server, and client PEM bundle paths for native mTLS.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MtlsBundlePaths {
    pub ca_cert: PathBuf,
    pub ca_key: PathBuf,
    pub server_cert: PathBuf,
    pub server_key: PathBuf,
    pub client_cert: PathBuf,
    pub client_key: PathBuf,
}

/// Default directory for generated TLS 1.3 / mTLS certificates (`~/.config/obsidian-mcp/tls`).
pub fn default_tls_dir() -> VaultResult<PathBuf> {
    if let Some(cfg) = dirs::config_dir() {
        return Ok(cfg.join("obsidian-mcp").join("tls"));
    }
    let home = dirs::home_dir().ok_or_else(|| {
        VaultError::not_found("Could not determine home/config directory for default TLS bundle")
    })?;
    Ok(home.join(".config").join("obsidian-mcp").join("tls"))
}

/// Build a TLS 1.3-only `tokio_rustls::TlsAcceptor` (with optional WebPKI mTLS client verifier).
pub fn build_tls_acceptor(files: &TlsServerFiles) -> VaultResult<TlsAcceptor> {
    let cert_bytes = read_file_checked(
        &files.cert_path,
        "TLS certificate",
        MAX_TLS_PEM_BYTES,
        false,
    )?;
    let key_bytes = read_file_checked(&files.key_path, "TLS private key", MAX_TLS_PEM_BYTES, true)?;

    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&cert_bytes)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| {
            VaultError::validation(format!(
                "Failed to parse TLS certificate PEM '{}': {err}",
                files.cert_path.display()
            ))
        })?;
    if certs.is_empty() {
        return Err(VaultError::validation(format!(
            "TLS certificate PEM '{}' contains no certificates",
            files.cert_path.display()
        )));
    }

    let private_key = PrivateKeyDer::from_pem_slice(&key_bytes).map_err(|err| {
        VaultError::validation(format!(
            "Failed to parse TLS private key PEM '{}': {err}",
            files.key_path.display()
        ))
    })?;

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|err| {
            VaultError::internal(format!(
                "Failed to configure TLS 1.3 protocol versions: {err}"
            ))
        })?;

    let server_config = match files.client_ca_path.as_deref() {
        Some(ca_path) => {
            let ca_bytes = read_file_checked(ca_path, "TLS client CA", MAX_TLS_PEM_BYTES, false)?;
            let ca_certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&ca_bytes)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|err| {
                    VaultError::validation(format!(
                        "Failed to parse TLS client CA PEM '{}': {err}",
                        ca_path.display()
                    ))
                })?;
            if ca_certs.is_empty() {
                return Err(VaultError::validation(format!(
                    "TLS client CA PEM '{}' contains no certificates",
                    ca_path.display()
                )));
            }
            let mut roots = RootCertStore::empty();
            for cert in ca_certs {
                roots.add(cert).map_err(|err| {
                    VaultError::validation(format!(
                        "Invalid CA certificate in '{}': {err}",
                        ca_path.display()
                    ))
                })?;
            }
            let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
                .build()
                .map_err(|err| {
                    VaultError::internal(format!("Failed to build mTLS client verifier: {err}"))
                })?;
            builder
                .with_client_cert_verifier(verifier)
                .with_single_cert(certs, private_key)
        }
        None => builder
            .with_no_client_auth()
            .with_single_cert(certs, private_key),
    }
    .map_err(|err| {
        VaultError::validation(format!("Failed to initialize TLS ServerConfig: {err}"))
    })?;

    Ok(TlsAcceptor::from(Arc::new(server_config)))
}

/// Generate a pure-Rust Ed25519 private Root CA, server cert, and client mTLS cert bundle.
pub fn generate_mtls_bundle(
    out_dir: &Path,
    hosts: &[String],
    client_name: &str,
    force: bool,
) -> VaultResult<MtlsBundlePaths> {
    let client_cn = client_name.trim();
    if client_cn.is_empty() {
        return Err(VaultError::validation("client_name must not be empty"));
    }

    let paths = MtlsBundlePaths {
        ca_cert: out_dir.join("ca.crt"),
        ca_key: out_dir.join("ca.key"),
        server_cert: out_dir.join("server.crt"),
        server_key: out_dir.join("server.key"),
        client_cert: out_dir.join("client.crt"),
        client_key: out_dir.join("client.key"),
    };

    if !force {
        for p in [
            &paths.ca_cert,
            &paths.ca_key,
            &paths.server_cert,
            &paths.server_key,
            &paths.client_cert,
            &paths.client_key,
        ] {
            if check_existing_secret_file(p)? {
                return Err(VaultError::validation(format!(
                    "TLS bundle file '{}' already exists (pass --force to overwrite)",
                    p.display()
                )));
            }
        }
    }

    let ca_key = KeyPair::generate_for(&PKCS_ED25519).map_err(|err| {
        VaultError::internal(format!("Failed generating Ed25519 CA keypair: {err}"))
    })?;
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).map_err(|err| {
        VaultError::internal(format!("Failed initializing CA certificate params: {err}"))
    })?;
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let mut ca_dn = DistinguishedName::new();
    ca_dn.push(DnType::CommonName, "obsidian-mcp-hub Root CA");
    ca_params.distinguished_name = ca_dn;
    let ca_cert = ca_params.self_signed(&ca_key).map_err(|err| {
        VaultError::internal(format!("Failed self-signing Root CA certificate: {err}"))
    })?;

    let mut san_list = vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ];
    for raw in hosts {
        let trimmed = raw.trim().trim_matches(['[', ']']);
        if !trimmed.is_empty() && !san_list.iter().any(|existing| existing == trimmed) {
            san_list.push(trimmed.to_string());
        }
    }

    let server_key = KeyPair::generate_for(&PKCS_ED25519).map_err(|err| {
        VaultError::internal(format!("Failed generating Ed25519 server keypair: {err}"))
    })?;
    let mut server_params = CertificateParams::new(san_list).map_err(|err| {
        VaultError::validation(format!("Invalid server SAN host in TLS bundle: {err}"))
    })?;
    server_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let mut server_dn = DistinguishedName::new();
    server_dn.push(DnType::CommonName, "obsidian-mcp-hub");
    server_params.distinguished_name = server_dn;
    let server_cert = server_params
        .signed_by(&server_key, &ca_cert, &ca_key)
        .map_err(|err| VaultError::internal(format!("Failed signing server certificate: {err}")))?;

    let client_key = KeyPair::generate_for(&PKCS_ED25519).map_err(|err| {
        VaultError::internal(format!("Failed generating Ed25519 client keypair: {err}"))
    })?;
    let mut client_params = CertificateParams::new(Vec::<String>::new()).map_err(|err| {
        VaultError::internal(format!(
            "Failed initializing client certificate params: {err}"
        ))
    })?;
    client_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    client_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let mut client_dn = DistinguishedName::new();
    client_dn.push(DnType::CommonName, client_cn);
    client_params.distinguished_name = client_dn;
    let client_cert = client_params
        .signed_by(&client_key, &ca_cert, &ca_key)
        .map_err(|err| VaultError::internal(format!("Failed signing client certificate: {err}")))?;

    write_secret_atomic(&paths.ca_cert, ca_cert.pem().as_bytes(), 0o644)?;
    write_secret_atomic(&paths.ca_key, ca_key.serialize_pem().as_bytes(), 0o600)?;
    write_secret_atomic(&paths.server_cert, server_cert.pem().as_bytes(), 0o644)?;
    write_secret_atomic(
        &paths.server_key,
        server_key.serialize_pem().as_bytes(),
        0o600,
    )?;
    write_secret_atomic(&paths.client_cert, client_cert.pem().as_bytes(), 0o644)?;
    write_secret_atomic(
        &paths.client_key,
        client_key.serialize_pem().as_bytes(),
        0o600,
    )?;

    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn mtls_bundle_generation_permissions_and_acceptor_validation() {
        let tmp = TempDir::new().unwrap();
        let bundle = generate_mtls_bundle(
            tmp.path(),
            &["mac-mini.tail.ts.net".to_string()],
            "laptop-client",
            false,
        )
        .unwrap();

        // Refuses overwrite without force
        assert!(generate_mtls_bundle(tmp.path(), &[], "laptop-client", false).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for key_path in [&bundle.ca_key, &bundle.server_key, &bundle.client_key] {
                let mode = std::fs::metadata(key_path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "expected 0600 on {}", key_path.display());
            }
            for cert_path in [&bundle.ca_cert, &bundle.server_cert, &bundle.client_cert] {
                let mode = std::fs::metadata(cert_path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o644, "expected 0644 on {}", cert_path.display());
            }
        }

        // Acceptor succeeds without client CA
        let tls_only = TlsServerFiles {
            cert_path: bundle.server_cert.clone(),
            key_path: bundle.server_key.clone(),
            client_ca_path: None,
        };
        assert!(build_tls_acceptor(&tls_only).is_ok());

        // Acceptor succeeds with client CA (mTLS)
        let mtls = TlsServerFiles {
            cert_path: bundle.server_cert.clone(),
            key_path: bundle.server_key.clone(),
            client_ca_path: Some(bundle.ca_cert.clone()),
        };
        assert!(build_tls_acceptor(&mtls).is_ok());

        // Rejects group/world-readable server.key on Unix
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bundle.server_key, std::fs::Permissions::from_mode(0o644))
                .unwrap();
            let err = build_tls_acceptor(&mtls)
                .err()
                .expect("must reject 0644 key");
            assert!(
                err.message.contains("0644") || err.message.contains("0600"),
                "unexpected error: {err}"
            );
        }
    }
}
