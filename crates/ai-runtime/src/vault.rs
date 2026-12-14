use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultEntry {
    pub key: String,
    pub label: String,
    pub value: String,
    pub sensitive: bool,
}

/// Bóveda personal 100% local. Los valores sensibles (`dni_nif`, `iban`, etc.) nunca se envían
/// a APIs externas ni se escriben en claro en los logs de auditoría.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalVault {
    pub entries: Vec<VaultEntry>,
}

impl LocalVault {
    pub fn demo_profile() -> Self {
        Self {
            entries: vec![
                VaultEntry {
                    key: "full_name".to_string(),
                    label: "Nombre y Apellidos".to_string(),
                    value: "Elena García Martínez".to_string(),
                    sensitive: false,
                },
                VaultEntry {
                    key: "dni_nif".to_string(),
                    label: "DNI / NIF".to_string(),
                    value: "12345678Z".to_string(),
                    sensitive: true,
                },
                VaultEntry {
                    key: "iban".to_string(),
                    label: "IBAN Cuenta Bancaria".to_string(),
                    value: "ES9121000418450200051332".to_string(),
                    sensitive: true,
                },
                VaultEntry {
                    key: "email".to_string(),
                    label: "Correo electrónico".to_string(),
                    value: "elena.garcia@ejemplo.local".to_string(),
                    sensitive: false,
                },
                VaultEntry {
                    key: "phone".to_string(),
                    label: "Teléfono".to_string(),
                    value: "+34 612 345 678".to_string(),
                    sensitive: false,
                },
                VaultEntry {
                    key: "address".to_string(),
                    label: "Dirección postal".to_string(),
                    value: "Calle Mayor 42, 3º B".to_string(),
                    sensitive: false,
                },
                VaultEntry {
                    key: "postal_code".to_string(),
                    label: "Código Postal".to_string(),
                    value: "28013".to_string(),
                    sensitive: false,
                },
                VaultEntry {
                    key: "city".to_string(),
                    label: "Ciudad / Localidad".to_string(),
                    value: "Madrid".to_string(),
                    sensitive: false,
                },
            ],
        }
    }

    pub fn get(&self, key: &str) -> Option<&VaultEntry> {
        self.entries.iter().find(|e| e.key == key)
    }

    pub fn set(
        &mut self,
        key: impl Into<String>,
        label: impl Into<String>,
        value: impl Into<String>,
        sensitive: bool,
    ) {
        let key_str = key.into();
        if let Some(existing) = self.entries.iter_mut().find(|e| e.key == key_str) {
            existing.label = label.into();
            existing.value = value.into();
            existing.sensitive = sensitive;
        } else {
            self.entries.push(VaultEntry {
                key: key_str,
                label: label.into(),
                value: value.into(),
                sensitive,
            });
        }
    }

    pub fn masked_value(entry: &VaultEntry) -> String {
        if !entry.sensitive {
            return entry.value.clone();
        }
        let chars: Vec<char> = entry.value.chars().collect();
        if chars.len() <= 4 {
            "••••".to_string()
        } else {
            let tail: String = chars[chars.len() - 4..].iter().collect();
            format!("••••{tail}")
        }
    }

    /// Serializa y cifra la bóveda en local con un stream autenticado derivado de `passphrase`.
    pub fn encrypt_to_hex(&self, passphrase: &str) -> Result<String> {
        if passphrase.is_empty() {
            return Err(anyhow!("passphrase cannot be empty"));
        }
        let plaintext = serde_json::to_vec(self)?;
        let tag = compute_mac(passphrase.as_bytes(), &plaintext);
        let mut cipher = Vec::with_capacity(8 + plaintext.len());
        cipher.extend_from_slice(&tag.to_le_bytes());

        let keystream = derive_keystream(passphrase.as_bytes(), plaintext.len());
        for (b, k) in plaintext.iter().zip(keystream.iter()) {
            cipher.push(b ^ k);
        }
        Ok(to_hex(&cipher))
    }

    /// Descifra y verifica integridad de una bóveda local cifrada.
    pub fn decrypt_from_hex(hex_blob: &str, passphrase: &str) -> Result<Self> {
        let bytes = from_hex(hex_blob)?;
        if bytes.len() < 8 {
            return Err(anyhow!("corrupt local vault payload"));
        }
        let expected_tag = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        let encrypted = &bytes[8..];
        let keystream = derive_keystream(passphrase.as_bytes(), encrypted.len());
        let plaintext: Vec<u8> = encrypted
            .iter()
            .zip(keystream.iter())
            .map(|(b, k)| b ^ k)
            .collect();
        let actual_tag = compute_mac(passphrase.as_bytes(), &plaintext);
        if actual_tag != expected_tag {
            return Err(anyhow!("invalid vault passphrase or tampered data"));
        }
        Ok(serde_json::from_slice(&plaintext)?)
    }
}

fn fnv1a_64(seed: u64, data: &[u8]) -> u64 {
    let mut hash = seed;
    for &b in data {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn compute_mac(key: &[u8], data: &[u8]) -> u64 {
    let h1 = fnv1a_64(0xcbf2_9ce4_8422_2325, key);
    let h2 = fnv1a_64(h1 ^ 0x9e37_79b9_7f4a_7c15, data);
    fnv1a_64(h2, key)
}

fn derive_keystream(key: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut state = fnv1a_64(0xcbf2_9ce4_8422_2325, key);
    let mut counter: u64 = 1;
    while out.len() < len {
        state = fnv1a_64(state ^ counter.rotate_left(13), key);
        state ^= state >> 33;
        state = state.wrapping_mul(0xff51_afd7_ed55_8ccd);
        state ^= state >> 33;
        out.extend_from_slice(&state.to_le_bytes());
        counter = counter.wrapping_add(1);
    }
    out.truncate(len);
    out
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn from_hex(hex: &str) -> Result<Vec<u8>> {
    let trimmed = hex.trim();
    if !trimmed.len().is_multiple_of(2) {
        return Err(anyhow!("invalid hex length"));
    }
    let mut out = Vec::with_capacity(trimmed.len() / 2);
    for chunk in trimmed.as_bytes().as_chunks::<2>().0 {
        let s = std::str::from_utf8(chunk)?;
        let val = u8::from_str_radix(s, 16)?;
        out.push(val);
    }
    Ok(out)
}
