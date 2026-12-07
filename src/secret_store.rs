// SPDX-License-Identifier: GPL-3.0-or-later
//! Device-bound encrypted storage for RTSP URLs.
//!
//! The service can unlock this vault at boot without the Web Manager master password.
//! The key is readable only by the wallvision service account; this protects config
//! backups and accidental disclosure, not a fully compromised root account.

use std::fs;
#[cfg(not(unix))]
use std::fs::OpenOptions;
#[cfg(not(unix))]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use openssl::base64::{decode_block, encode_block};
use openssl::rand::rand_bytes;
use openssl::symm::{Cipher, Crypter, Mode};

const PREFIX: &str = "wv1:";
const AAD: &[u8] = b"wallvision-rtsp-credential-v1";
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const BACKUP_MAGIC: &[u8; 8] = b"WVBACK1\0";
const BACKUP_SALT_LEN: usize = 16;
const BACKUP_KDF_ROUNDS: usize = 600_000;
const MAX_BACKUP_SIZE: usize = 16 * 1024 * 1024;

fn key_path(config_path: &str) -> PathBuf {
    let path = Path::new(config_path);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if parent == Path::new("/etc/wallvision") {
        PathBuf::from("/var/lib/wallvision/credentials.key")
    } else {
        parent.join(".wallvision").join("credentials.key")
    }
}

/// Load the existing machine key or create it once with restrictive permissions.
pub(crate) fn load_or_create_key(config_path: &str) -> Result<[u8; KEY_LEN], std::io::Error> {
    let path = key_path(config_path);
    let config_parent = Path::new(config_path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if !config_parent.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "configuration directory does not exist",
        ));
    }

    #[cfg(unix)]
    {
        load_or_create_key_unix(&path)
    }
    #[cfg(not(unix))]
    {
        load_or_create_key_portable(&path)
    }
}

#[cfg(unix)]
fn load_or_create_key_unix(path: &Path) -> Result<[u8; KEY_LEN], std::io::Error> {
    use std::ffi::CString;
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;

    let dir = path.parent().expect("credential key always has a parent");
    fs::create_dir_all(dir)?;

    // Pin the directory with an fd and reject symlinks. All key operations below
    // are relative to this fd, so replacing a path component cannot redirect them.
    let dir_name = CString::new(dir.as_os_str().as_bytes()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid key directory path",
        )
    })?;
    let dir_fd = unsafe {
        libc::open(
            dir_name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if dir_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let dir_file = unsafe { std::fs::File::from_raw_fd(dir_fd) };
    let mut dir_stat = unsafe { std::mem::zeroed::<libc::stat>() };
    if unsafe { libc::fstat(dir_file.as_raw_fd(), &mut dir_stat) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if (dir_stat.st_mode & libc::S_IFMT) != libc::S_IFDIR
        || dir_stat.st_uid != unsafe { libc::geteuid() }
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "unsafe key directory owner or type",
        ));
    }
    if dir_stat.st_mode & 0o777 != 0o700
        && unsafe { libc::fchmod(dir_file.as_raw_fd(), 0o700) } != 0
    {
        return Err(std::io::Error::last_os_error());
    }

    let file_name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid key file name")
    })?;
    let file_name = CString::new(file_name.as_bytes()).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid key file name")
    })?;

    let mut key = [0u8; KEY_LEN];
    let existing_fd = unsafe {
        libc::openat(
            dir_file.as_raw_fd(),
            file_name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        )
    };
    if existing_fd >= 0 {
        let mut file = unsafe { std::fs::File::from_raw_fd(existing_fd) };
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o777 != 0o600
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "unsafe key file owner, type or permissions",
            ));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        if bytes.len() != KEY_LEN {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid key length",
            ));
        }
        key.copy_from_slice(&bytes);
        return Ok(key);
    }

    let open_error = std::io::Error::last_os_error();
    if open_error.kind() != std::io::ErrorKind::NotFound {
        return Err(open_error);
    }

    rand_bytes(&mut key).map_err(|_| std::io::Error::other("key generation failed"))?;
    let created_fd = unsafe {
        libc::openat(
            dir_file.as_raw_fd(),
            file_name.as_ptr(),
            libc::O_WRONLY
                | libc::O_CREAT
                | libc::O_EXCL
                | libc::O_CLOEXEC
                | libc::O_NOFOLLOW
                | libc::O_NONBLOCK,
            0o600 as libc::mode_t,
        )
    };
    if created_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut file = unsafe { std::fs::File::from_raw_fd(created_fd) };
    let write_result = (|| -> std::io::Result<()> {
        file.write_all(&key)?;
        file.sync_all()?;
        dir_file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        drop(file);
        unsafe {
            libc::unlinkat(dir_file.as_raw_fd(), file_name.as_ptr(), 0);
        }
        return Err(error);
    }
    Ok(key)
}

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

#[cfg(not(unix))]
fn load_or_create_key_portable(path: &Path) -> Result<[u8; KEY_LEN], std::io::Error> {
    let dir = path.parent().expect("credential key always has a parent");
    fs::create_dir_all(dir)?;
    if fs::symlink_metadata(dir)?.file_type().is_symlink()
        || fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "unsafe key path",
        ));
    }
    match OpenOptions::new().read(true).open(path) {
        Ok(mut file) => {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            if bytes.len() != KEY_LEN {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "invalid key length",
                ));
            }
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(&bytes);
            Ok(key)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut key = [0u8; KEY_LEN];
            rand_bytes(&mut key).map_err(|_| std::io::Error::other("key generation failed"))?;
            let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
            file.write_all(&key)?;
            file.sync_all()?;
            fs::File::open(dir)?.sync_all()?;
            Ok(key)
        }
        Err(error) => Err(error),
    }
}

/// Encrypt a portable backup payload with a user-supplied backup passphrase.
/// The backup passphrase is independent of the Web Manager master password and
/// the device-local vault key. The payload is authenticated before it is returned.
pub(crate) fn encrypt_backup(
    plaintext: &[u8],
    passphrase: &str,
) -> Result<Vec<u8>, openssl::error::ErrorStack> {
    use openssl::hash::MessageDigest;
    use openssl::pkcs5::pbkdf2_hmac;

    if !(12..=1024).contains(&passphrase.len()) || plaintext.len() > MAX_BACKUP_SIZE {
        return Err(openssl::error::ErrorStack::get());
    }

    let mut salt = [0u8; BACKUP_SALT_LEN];
    let mut nonce = [0u8; NONCE_LEN];
    let mut key = [0u8; KEY_LEN];
    rand_bytes(&mut salt)?;
    rand_bytes(&mut nonce)?;
    pbkdf2_hmac(
        passphrase.as_bytes(),
        &salt,
        BACKUP_KDF_ROUNDS,
        MessageDigest::sha256(),
        &mut key,
    )?;

    let mut crypter = Crypter::new(Cipher::aes_256_gcm(), Mode::Encrypt, &key, Some(&nonce))?;
    crypter.aad_update(BACKUP_MAGIC)?;
    let mut ciphertext = vec![0; plaintext.len() + Cipher::aes_256_gcm().block_size()];
    let mut count = crypter.update(plaintext, &mut ciphertext)?;
    count += crypter.finalize(&mut ciphertext[count..])?;
    ciphertext.truncate(count);
    let mut tag = [0u8; TAG_LEN];
    crypter.get_tag(&mut tag)?;

    let mut backup = Vec::with_capacity(
        BACKUP_MAGIC.len() + BACKUP_SALT_LEN + NONCE_LEN + TAG_LEN + ciphertext.len(),
    );
    backup.extend_from_slice(BACKUP_MAGIC);
    backup.extend_from_slice(&salt);
    backup.extend_from_slice(&nonce);
    backup.extend_from_slice(&tag);
    backup.extend_from_slice(&ciphertext);
    Ok(backup)
}

/// Decrypt and authenticate a portable backup before parsing or writing any data.
pub(crate) fn decrypt_backup(
    backup: &[u8],
    passphrase: &str,
) -> Result<Vec<u8>, openssl::error::ErrorStack> {
    use openssl::hash::MessageDigest;
    use openssl::pkcs5::pbkdf2_hmac;

    let header_len = BACKUP_MAGIC.len() + BACKUP_SALT_LEN + NONCE_LEN + TAG_LEN;
    if !(12..=1024).contains(&passphrase.len())
        || backup.len() < header_len
        || backup.len() > MAX_BACKUP_SIZE + header_len
        || &backup[..BACKUP_MAGIC.len()] != BACKUP_MAGIC
    {
        return Err(openssl::error::ErrorStack::get());
    }

    let salt_start = BACKUP_MAGIC.len();
    let nonce_start = salt_start + BACKUP_SALT_LEN;
    let tag_start = nonce_start + NONCE_LEN;
    let ciphertext_start = tag_start + TAG_LEN;
    let salt = &backup[salt_start..nonce_start];
    let nonce = &backup[nonce_start..tag_start];
    let tag = &backup[tag_start..ciphertext_start];
    let ciphertext = &backup[ciphertext_start..];

    let mut key = [0u8; KEY_LEN];
    pbkdf2_hmac(
        passphrase.as_bytes(),
        salt,
        BACKUP_KDF_ROUNDS,
        MessageDigest::sha256(),
        &mut key,
    )?;
    let mut crypter = Crypter::new(Cipher::aes_256_gcm(), Mode::Decrypt, &key, Some(nonce))?;
    crypter.aad_update(BACKUP_MAGIC)?;
    crypter.set_tag(tag)?;
    let mut plaintext = vec![0; ciphertext.len() + Cipher::aes_256_gcm().block_size()];
    let mut count = crypter.update(ciphertext, &mut plaintext)?;
    count += crypter.finalize(&mut plaintext[count..])?;
    plaintext.truncate(count);
    Ok(plaintext)
}

pub(crate) fn encrypt_url(
    value: &str,
    key: &[u8; KEY_LEN],
) -> Result<String, openssl::error::ErrorStack> {
    let cipher = Cipher::aes_256_gcm();
    let mut nonce = [0u8; NONCE_LEN];
    rand_bytes(&mut nonce)?;
    let mut crypter = Crypter::new(cipher, Mode::Encrypt, key, Some(&nonce))?;
    crypter.aad_update(AAD)?;
    let mut ciphertext = vec![0; value.len() + cipher.block_size()];
    let mut count = crypter.update(value.as_bytes(), &mut ciphertext)?;
    count += crypter.finalize(&mut ciphertext[count..])?;
    ciphertext.truncate(count);
    let mut tag = [0u8; TAG_LEN];
    crypter.get_tag(&mut tag)?;
    let mut envelope = Vec::with_capacity(NONCE_LEN + TAG_LEN + ciphertext.len());
    envelope.extend_from_slice(&nonce);
    envelope.extend_from_slice(&tag);
    envelope.extend_from_slice(&ciphertext);
    Ok(format!("{PREFIX}{}", encode_block(&envelope)))
}

pub(crate) fn decrypt_url(
    value: &str,
    key: &[u8; KEY_LEN],
) -> Result<(String, bool), openssl::error::ErrorStack> {
    let Some(encoded) = value.strip_prefix(PREFIX) else {
        return Ok((value.to_string(), true));
    };
    let envelope = decode_block(encoded).map_err(|_| openssl::error::ErrorStack::get())?;
    if envelope.len() < NONCE_LEN + TAG_LEN {
        return Err(openssl::error::ErrorStack::get());
    }
    let nonce = &envelope[..NONCE_LEN];
    let tag = &envelope[NONCE_LEN..NONCE_LEN + TAG_LEN];
    let ciphertext = &envelope[NONCE_LEN + TAG_LEN..];
    let cipher = Cipher::aes_256_gcm();
    let mut crypter = Crypter::new(cipher, Mode::Decrypt, key, Some(nonce))?;
    crypter.aad_update(AAD)?;
    crypter.set_tag(tag)?;
    let mut plaintext = vec![0; ciphertext.len() + cipher.block_size()];
    let mut count = crypter.update(ciphertext, &mut plaintext)?;
    count += crypter.finalize(&mut plaintext[count..])?;
    plaintext.truncate(count);
    let text = String::from_utf8(plaintext).map_err(|_| openssl::error::ErrorStack::get())?;
    Ok((text, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_backup_round_trip_and_randomized_salt() {
        let payload = b"validated WallVision configuration with credentials";
        let first = encrypt_backup(payload, "a-long-backup-passphrase").unwrap();
        let second = encrypt_backup(payload, "a-long-backup-passphrase").unwrap();
        assert_ne!(first, second);
        assert_eq!(
            decrypt_backup(&first, "a-long-backup-passphrase").unwrap(),
            payload
        );
    }

    #[test]
    fn encrypted_backup_rejects_wrong_passphrase_and_tampering() {
        let mut backup = encrypt_backup(b"secret config", "a-long-backup-passphrase").unwrap();
        assert!(decrypt_backup(&backup, "another-long-passphrase").is_err());
        let last = backup.len() - 1;
        backup[last] ^= 1;
        assert!(decrypt_backup(&backup, "a-long-backup-passphrase").is_err());
    }

    #[test]
    fn encrypted_backup_rejects_short_passphrase_and_invalid_envelope() {
        assert!(encrypt_backup(b"config", "short").is_err());
        assert!(decrypt_backup(b"WVBACK1\0", "a-long-backup-passphrase").is_err());
    }

    #[test]
    fn aes_gcm_round_trip_and_randomized_envelopes() {
        let key = [7u8; KEY_LEN];
        let first = encrypt_url("rtsp://operator:secret@camera/live", &key).unwrap();
        let second = encrypt_url("rtsp://operator:secret@camera/live", &key).unwrap();
        assert_ne!(first, second);
        assert!(first.starts_with(PREFIX));
        assert_eq!(
            decrypt_url(&first, &key).unwrap().0,
            "rtsp://operator:secret@camera/live"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_key_file() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("wallvision.yaml");
        let key_dir = dir.path().join(".wallvision");
        fs::create_dir(&key_dir).unwrap();
        let outside = dir.path().join("outside.key");
        fs::write(&outside, [9u8; KEY_LEN]).unwrap();
        symlink(&outside, key_dir.join("credentials.key")).unwrap();

        assert!(load_or_create_key(config.to_str().unwrap()).is_err());
        assert_eq!(fs::read(outside).unwrap(), [9u8; KEY_LEN]);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_key_directory() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("wallvision.yaml");
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, dir.path().join(".wallvision")).unwrap();

        assert!(load_or_create_key(config.to_str().unwrap()).is_err());
        assert!(!outside.join("credentials.key").exists());
    }

    #[test]
    fn plaintext_with_vault_prefix_is_still_encrypted() {
        let key = [5u8; KEY_LEN];
        let value = "wv1:this-is-ordinary-plaintext";
        let encrypted = encrypt_url(value, &key).unwrap();
        assert_ne!(encrypted, value);
        assert_eq!(decrypt_url(&encrypted, &key).unwrap().0, value);
    }

    #[test]
    fn authentication_rejects_tampering_and_wrong_key() {
        let key = [3u8; KEY_LEN];
        let encrypted = encrypt_url("rtsp://u:p@host/live", &key).unwrap();
        let mut bytes = decode_block(encrypted.trim_start_matches(PREFIX)).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        let tampered = format!("{PREFIX}{}", encode_block(&bytes));
        assert!(decrypt_url(&tampered, &key).is_err());
        assert!(decrypt_url(&encrypted, &[4u8; KEY_LEN]).is_err());
    }

    #[test]
    fn key_file_is_created_with_private_mode() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("wallvision.yaml");
        let key = load_or_create_key(config.to_str().unwrap()).unwrap();
        assert_eq!(key.len(), KEY_LEN);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = key_path(config.to_str().unwrap());
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
    }
}
