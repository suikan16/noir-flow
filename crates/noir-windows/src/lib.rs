use std::fmt;

#[derive(Debug)]
pub struct StoreError;

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Не удалось прочитать или изменить вход в Windows Credential Manager.")
    }
}
impl std::error::Error for StoreError {}

pub struct TokenStore {
    #[cfg(windows)]
    entry: keyring_core::Entry,
}

impl TokenStore {
    pub fn yandex() -> Result<Self, StoreError> {
        Self::open("NoirFlow", "yandex-active")
    }

    #[cfg(windows)]
    fn open(service: &str, user: &str) -> Result<Self, StoreError> {
        use std::{collections::HashMap, sync::Arc};
        let native: Arc<keyring_core::api::CredentialStore> =
            windows_native_keyring_store::Store::new().map_err(|_| StoreError)?;
        let entry = keyring_core::Entry::new_in_store_with_modifiers(
            &native,
            service,
            user,
            &HashMap::from([("persistence", "Local")]),
        )
        .map_err(|_| StoreError)?;
        Ok(Self { entry })
    }
    #[cfg(not(windows))]
    fn open(_service: &str, _user: &str) -> Result<Self, StoreError> {
        Err(StoreError)
    }

    #[cfg(windows)]
    pub fn load(&self) -> Result<Option<String>, StoreError> {
        Ok(self.session()?.map(|(_, token)| token))
    }

    #[cfg(windows)]
    pub fn session(&self) -> Result<Option<(String, String)>, StoreError> {
        match self.entry.get_password() {
            Ok(value) => parse_session(&value).map(Some),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            _ => Err(StoreError),
        }
    }
    #[cfg(not(windows))]
    pub fn load(&self) -> Result<Option<String>, StoreError> {
        Err(StoreError)
    }

    #[cfg(windows)]
    pub fn save(&self, token: &str) -> Result<(), StoreError> {
        if !valid_token(token) {
            return Err(StoreError);
        }
        let profile = fastrand::u128(..);
        self.entry
            .set_password(&format!("nf1:{profile:032x}\n{token}"))
            .map_err(|_| StoreError)
    }
    #[cfg(not(windows))]
    pub fn save(&self, _token: &str) -> Result<(), StoreError> {
        Err(StoreError)
    }

    #[cfg(windows)]
    pub fn delete(&self) -> Result<(), StoreError> {
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            _ => Err(StoreError),
        }
    }
    #[cfg(not(windows))]
    pub fn delete(&self) -> Result<(), StoreError> {
        Err(StoreError)
    }
}

fn parse_session(value: &str) -> Result<(String, String), StoreError> {
    if valid_token(value) {
        return Ok((String::new(), value.to_owned()));
    }
    let (profile, token) = value
        .strip_prefix("nf1:")
        .and_then(|v| v.split_once('\n'))
        .ok_or(StoreError)?;
    if profile.len() != 32 || !profile.bytes().all(|b| b.is_ascii_hexdigit()) || !valid_token(token)
    {
        return Err(StoreError);
    }
    Ok((profile.to_owned(), token.to_owned()))
}

#[test]
fn legacy_and_isolated_credentials_reject_path_injection() {
    assert_eq!(
        parse_session("fixture").unwrap(),
        (String::new(), "fixture".into())
    );
    let name = "a".repeat(32);
    assert_eq!(
        parse_session(&format!("nf1:{name}\nfixture")).unwrap(),
        (name, "fixture".into())
    );
    for value in ["nf1:../\ntest", "nf1:bad\n", "\nsecret", "a\nb"] {
        assert!(parse_session(value).is_err());
    }
}

fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= 1280 && token.bytes().all(|b| b.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_tokens_never_reach_the_credential_store() {
        for token in [
            "".to_owned(),
            " ".to_owned(),
            "token\nsecret".to_owned(),
            "x".repeat(1281),
        ] {
            assert!(!valid_token(&token));
        }
        assert!(valid_token("a-valid-OAuth_token.123"));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "writes a temporary fake secret to native Credential Manager"]
    fn native_token_roundtrip_is_local_and_isolated() {
        let unique = format!(
            "test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let store = TokenStore::open("NoirFlow.Tests", &unique).unwrap();
        store.save("fake-test-token").unwrap();
        let loaded = store.load();
        let persistence = store
            .entry
            .get_attributes()
            .unwrap()
            .get("persistence")
            .cloned();
        store.delete().unwrap();
        assert!(loaded.unwrap().is_some_and(|s| s == "fake-test-token"));
        assert!(persistence.is_some_and(|p| p.eq_ignore_ascii_case("local")));
        assert!(store.load().unwrap().is_none());
    }
}
