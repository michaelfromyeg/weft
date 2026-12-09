//! `weft sign` and `weft verify`: sign the lockfile and check placed artifacts against it.

use serde_json::json;

use super::{exit, log};
use crate::core::diagnostics::{Error, Result};
use crate::core::lockfile::read_lock;
use crate::path;

pub(super) fn sign(dir: &str) -> Result<()> {
    use crate::core::sign::{
        generate_key, private_key_pem, public_key_pem, read_private_key, sign_lock,
    };
    let Some(lock) = read_lock(dir) else {
        log::error("no weft.lock found (run `weft install` first)");
        exit(1);
    };
    let io = |e: std::io::Error| Error::msg(e.to_string());
    let weft_dir = path::join2(dir, ".weft");
    std::fs::create_dir_all(&weft_dir).map_err(io)?;
    std::fs::write(path::join2(&weft_dir, ".gitignore"), "*\n").map_err(io)?;
    let key_path = path::join2(&weft_dir, "signing.key");
    let key = if crate::core::fsx::exists(&key_path) {
        read_private_key(&std::fs::read_to_string(&key_path).map_err(io)?)?
    } else {
        let key = generate_key()?;
        std::fs::write(&key_path, private_key_pem(&key)?).map_err(io)?;
        std::fs::write(path::join2(dir, "weft.pub"), public_key_pem(&key)?).map_err(io)?;
        key
    };
    std::fs::write(
        path::join2(dir, "weft.sig"),
        format!("{}\n", sign_lock(&lock, &key)),
    )
    .map_err(io)?;
    log::info(&format!(
        "Signed {} artifacts -> weft.sig (key kept in .weft/, public key in weft.pub)",
        lock.artifacts.len()
    ));
    Ok(())
}

pub(super) fn verify(dir: &str) -> Result<()> {
    use crate::core::sign::{read_public_key, verify_artifacts};
    let Some(lock) = read_lock(dir) else {
        log::error("no weft.lock found");
        exit(1);
    };
    let read = |name: &str| {
        let p = path::join2(dir, name);
        std::fs::read_to_string(&p).map_err(|e| Error::msg(format!("{e}, open '{p}'")))
    };
    let sig = read("weft.sig")?.trim().to_string();
    let key = read_public_key(&read("weft.pub")?)?;
    let res = verify_artifacts(&lock, &key, &sig);
    log::data(&json!({ "signatureValid": res.signature_valid, "tampered": res.tampered }));
    log::info(&format!(
        "signature: {}",
        if res.signature_valid {
            "valid"
        } else {
            "INVALID"
        }
    ));
    log::info(&format!("tampered artifacts: {}", res.tampered.len()));
    for p in &res.tampered {
        log::info(&format!("  ! {p}"));
    }
    if !res.signature_valid || !res.tampered.is_empty() {
        exit(1);
    }
    log::info("signed badge verified.");
    Ok(())
}
