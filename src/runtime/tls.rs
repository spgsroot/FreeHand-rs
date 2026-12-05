use std::{env, fs, io};

use reqwest::Certificate;

/// Additional provider HTTP trust roots. Python uses this variable even on platforms where
/// native TLS reads the system store instead of the OpenSSL environment.
pub fn ca_certificates() -> io::Result<Vec<Certificate>> {
    let Some(path) = env::var_os("SSL_CERT_FILE").filter(|path| !path.is_empty()) else {
        return Ok(Vec::new());
    };
    let pem = fs::read(path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("SSL_CERT_FILE could not be read: {error}"),
        )
    })?;
    let certificates = Certificate::from_pem_bundle(&pem).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "SSL_CERT_FILE is not a valid PEM bundle",
        )
    })?;
    if certificates.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SSL_CERT_FILE contains no PEM certificates",
        ));
    }
    Ok(certificates)
}
