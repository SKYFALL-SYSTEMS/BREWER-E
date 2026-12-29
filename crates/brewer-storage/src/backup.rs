use anyhow::{Context, Result, ensure};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit, Nonce,
    aead::{Aead, Payload},
};

use crate::SavedState;

const MAGIC: &[u8; 5] = b"BRWB1";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const HEADER_LEN: usize = MAGIC.len() + SALT_LEN + NONCE_LEN;

/// Encrypts `SavedState` with Argon2id + ChaCha20-Poly1305 for portable cross-PC backup.
pub fn export_backup(state: &SavedState, passphrase: &str) -> Result<Vec<u8>> {
    ensure!(
        passphrase.len() >= 6,
        "Пароль резервной копии должен содержать не менее 6 символов"
    );
    let plaintext = serde_json::to_vec(state).context("Не удалось подготовить резервную копию")?;

    let mut salt = [0u8; SALT_LEN];
    let mut nonce_bytes = [0u8; NONCE_LEN];
    getrandom::fill(&mut salt).map_err(|e| anyhow::anyhow!("Ошибка генерации соли: {e}"))?;
    getrandom::fill(&mut nonce_bytes)
        .map_err(|e| anyhow::anyhow!("Ошибка генерации nonce: {e}"))?;

    let key = derive_key(passphrase, &salt)?;
    let cipher = ChaCha20Poly1305::new((&key).into());
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &plaintext,
                aad: MAGIC,
            },
        )
        .map_err(|_| anyhow::anyhow!("Не удалось зашифровать резервную копию"))?;

    let mut out = Vec::with_capacity(HEADER_LEN + ciphertext.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Decrypts a portable BREWER-E backup created by [`export_backup`].
pub fn import_backup(bytes: &[u8], passphrase: &str) -> Result<SavedState> {
    ensure!(
        bytes.len() > HEADER_LEN && &bytes[..MAGIC.len()] == MAGIC,
        "Файл не является резервной копией BREWER-E"
    );
    let salt = &bytes[MAGIC.len()..MAGIC.len() + SALT_LEN];
    let nonce = &bytes[MAGIC.len() + SALT_LEN..HEADER_LEN];
    let ciphertext = &bytes[HEADER_LEN..];

    let key = derive_key(passphrase, salt)?;
    let cipher = ChaCha20Poly1305::new((&key).into());
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad: MAGIC,
            },
        )
        .map_err(|_| anyhow::anyhow!("Неверный пароль или повреждённая резервная копия"))?;

    serde_json::from_slice(&plaintext).context("Некорректный формат данных внутри резервной копии")
}

fn derive_key(passphrase: &str, salt: &[u8]) -> Result<[u8; 32]> {
    let params = Params::new(19_456, 2, 1, Some(32))
        .map_err(|e| anyhow::anyhow!("Некорректные параметры Argon2id: {e}"))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = [0u8; 32];
    argon
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|e| anyhow::anyhow!("Ошибка деривации ключа: {e}"))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    #[test]
    fn backup_roundtrip_and_wrong_password_rejection() {
        let state = SavedState {
            settings: Settings {
                port: 3099,
                kill_switch: true,
                ..Settings::default()
            },
            ..SavedState::default()
        };
        let encrypted = export_backup(&state, "correct-horse-battery").expect("export");
        assert!(encrypted.starts_with(MAGIC));
        assert!(import_backup(&encrypted, "wrong-password").is_err());

        let restored = import_backup(&encrypted, "correct-horse-battery").expect("import");
        assert_eq!(restored.settings.port, 3099);
        assert!(restored.settings.kill_switch);
    }
}
