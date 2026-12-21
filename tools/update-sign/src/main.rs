//! Offline Ed25519 signer for release executables. The private key never ships.
use ring::rand::SystemRandom;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use std::io::Write;
use std::path::{Path, PathBuf};

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 15) as usize] as char);
    }
    out
}

fn unhex(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) {
        return Err("public key must have an even number of hex digits".into());
    }
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    text.as_bytes()
        .chunks(2)
        .map(|pair| {
            let (high, low) = (
                digit(pair[0]).ok_or("invalid hex digit")?,
                digit(pair[1]).ok_or("invalid hex digit")?,
            );
            Ok((high << 4) | low)
        })
        .collect()
}

fn usage() -> ! {
    eprintln!(
        "usage:\n  noir-update-sign keygen <private-key.pk8>\n  noir-update-sign public <private-key.pk8>\n  noir-update-sign sign <private-key.pk8> <file> [signature]\n  noir-update-sign verify <public-key-hex> <file> <signature>"
    );
    std::process::exit(2)
}

fn args() -> Vec<String> {
    std::env::args().skip(1).collect()
}

fn load_private(path: &str) -> Result<Ed25519KeyPair, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("read private key: {error}"))?;
    Ed25519KeyPair::from_pkcs8(&bytes).map_err(|_| "invalid PKCS#8 Ed25519 private key".into())
}

fn keygen(path: &str) -> Result<(), String> {
    let rng = SystemRandom::new();
    let document = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "key generation failed")?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("create private key: {error}"))?;
    file.write_all(document.as_ref())
        .map_err(|error| format!("write private key: {error}"))?;
    let pair =
        Ed25519KeyPair::from_pkcs8(document.as_ref()).map_err(|_| "invalid generated key")?;
    println!("public key: {}", hex(pair.public_key().as_ref()));
    Ok(())
}

fn sign(key: &str, file: &str, output: Option<&str>) -> Result<(), String> {
    let pair = load_private(key)?;
    let bytes = std::fs::read(file).map_err(|error| format!("read file: {error}"))?;
    let signature = pair.sign(&bytes);
    let output = output
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("{file}.sig")));
    write_new(&output, signature.as_ref())?;
    println!("signature: {}", output.display());
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .map_err(|error| format!("open signature: {error}"))?;
    file.write_all(bytes)
        .map_err(|error| format!("write signature: {error}"))
}

fn verify(key: &str, file: &str, signature: &str) -> Result<(), String> {
    let key = unhex(key)?;
    let bytes = std::fs::read(file).map_err(|error| format!("read file: {error}"))?;
    let signature = std::fs::read(signature).map_err(|error| format!("read signature: {error}"))?;
    if signature.len() != 64 {
        return Err("signature must be 64 bytes".into());
    }
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&bytes, &signature)
        .map_err(|_| "signature mismatch".into())
}

fn main() {
    let args = args();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["keygen", path] => keygen(path),
        ["public", path] => load_private(path)
            .map(|pair| println!("public key: {}", hex(pair.public_key().as_ref()))),
        ["sign", key, file] => sign(key, file, None),
        ["sign", key, file, output] => sign(key, file, Some(output)),
        ["verify", key, file, signature] => verify(key, file, signature),
        _ => usage(),
    };
    if let Err(message) = result {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip_and_detached_signature_verification() {
        let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap();
        let public = hex(pair.public_key().as_ref());
        assert_eq!(unhex(&public).unwrap(), pair.public_key().as_ref());
        assert!(unhex("abc").is_err());
        assert!(unhex("zz").is_err());
        let signature = pair.sign(b"release executable");
        assert!(
            UnparsedPublicKey::new(&ED25519, unhex(&public).unwrap())
                .verify(b"release executable", signature.as_ref())
                .is_ok()
        );
        assert!(
            UnparsedPublicKey::new(&ED25519, unhex(&public).unwrap())
                .verify(b"tampered", signature.as_ref())
                .is_err()
        );
    }
}
