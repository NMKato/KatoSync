// Created by NMKato Solutions
//! Device-bound QA credentials. Never select the mock backend or roam a Mesh identity.
//! The existing keyring 3 Windows backend uses Enterprise persistence. Use the
//! native store's Local modifier explicitly without changing the global store.
use keyring::{credential::CredentialApi, Entry, Error, Result};
use std::{any::Any, collections::HashMap, sync::Arc};
use windows_native_keyring_store::Store;

struct LocalCredential(keyring_core::Entry);

fn unavailable() -> Error {
    Error::PlatformFailure(Box::new(std::io::Error::other(
        "KatoSync local Windows credential store unavailable",
    )))
}

fn map_error(err: keyring_core::Error) -> Error {
    match err {
        keyring_core::Error::NoEntry => Error::NoEntry,
        _ => unavailable(),
    }
}

fn local_credential(service: &str, user: &str) -> Result<LocalCredential> {
    let store: Arc<keyring_core::CredentialStore> = Store::new().map_err(map_error)?;
    let target = format!("KatoSync.UX4.local.v1:{service}:{user}");
    let options = HashMap::from([("persistence", "Local"), ("target", target.as_str())]);
    keyring_core::Entry::new_in_store_with_modifiers(&store, service, user, &options)
        .map(LocalCredential)
        .map_err(map_error)
}

pub(crate) fn entry(service: &str, user: &str) -> Result<Entry> {
    Ok(Entry::new_with_credential(Box::new(local_credential(
        service, user,
    )?)))
}

impl LocalCredential {
    fn check_local(&self) -> Result<()> {
        let attributes = self.0.get_attributes().map_err(map_error)?;
        if attributes.get("persistence").map(String::as_str) != Some("Local") {
            return Err(unavailable());
        }
        Ok(())
    }
}

impl CredentialApi for LocalCredential {
    // The existing Entry API encodes passwords as UTF-8 bytes. Keep the
    // WinCred size check in the native store, and never truncate a record.
    fn set_secret(&self, bytes: &[u8]) -> Result<()> {
        match self.check_local() {
            Ok(()) | Err(Error::NoEntry) => {}
            Err(error) => return Err(error),
        }
        self.0.set_secret(bytes).map_err(map_error)?;
        self.check_local()
    }

    fn get_secret(&self) -> Result<Vec<u8>> {
        self.check_local()?;
        self.0.get_secret().map_err(map_error)
    }

    fn delete_credential(&self) -> Result<()> {
        self.check_local()?;
        self.0.delete_credential().map_err(map_error)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_qa_credential_survives_reopen_only_in_the_correct_namespace() {
        let id = uuid::Uuid::new_v4().to_string();
        let service = "com.nmkato.katosync.qa.synthetic";
        let initial = entry(service, &id).unwrap();
        assert!(matches!(initial.get_password(), Err(Error::NoEntry)));
        struct Cleanup(Entry);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = self.0.delete_credential();
            }
        }
        let guard = Cleanup(initial);
        guard.0.set_password("synthetic-v1").unwrap();
        let reopened = entry(service, &id).unwrap();
        assert_eq!(reopened.get_password().unwrap(), "synthetic-v1");
        assert!(matches!(
            entry("com.nmkato.katosync.qa.other", &id)
                .unwrap()
                .get_password(),
            Err(Error::NoEntry)
        ));
        assert!(reopened.set_secret(&[1; 2561]).is_err());
        assert_eq!(reopened.get_password().unwrap(), "synthetic-v1");
        reopened.delete_credential().unwrap();
        assert!(matches!(guard.0.get_password(), Err(Error::NoEntry)));
    }
}
