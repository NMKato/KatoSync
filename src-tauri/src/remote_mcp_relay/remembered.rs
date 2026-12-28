// Created by Nikolas Kato on 28.12.2026
//! What the owner allowed a client on this device for longer than one start of the app: the
//! projects it may ask about again and the commands it may run. The device key signs each
//! list, so nothing else on this computer can add an entry.
use super::git_status::{ApprovedProject, MAX_PROJECTS};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{fs, io, path::PathBuf};
use uuid::Uuid;

/// One kind of list. The device key also signs messages to the connector, and a signature
/// for one purpose never counts for another.
pub(super) trait Entry: Clone + DeserializeOwned + Serialize {
    const PURPOSE: &'static str;
    const ENDING: &'static str;
    const MAX: usize;
}
impl Entry for ApprovedProject {
    const PURPOSE: &'static str = "katosync.remote-mcp.remembered.v1\n";
    const ENDING: &'static str = "json";
    const MAX: usize = MAX_PROJECTS;
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct List<T> {
    owner_id: Uuid,
    client_id: Uuid,
    entries: Vec<T>,
}
#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Sealed {
    list: String,
    signature: String,
}

/// As it stands in the file. Nothing may start from it before `proven` confirms it.
pub(super) struct Remembered<T> {
    sealed: Sealed,
    list: List<T>,
}
impl<T: Entry> Remembered<T> {
    pub(super) fn entries(&self) -> &[T] {
        &self.list.entries
    }
    /// Whether this device remembered exactly this for exactly this owner and client.
    pub(super) fn proven(&self, owner: Uuid, client: Uuid, key: &VerifyingKey) -> bool {
        let signature = URL_SAFE_NO_PAD.decode(&self.sealed.signature).ok();
        let signature = signature.and_then(|bytes| Signature::from_slice(&bytes).ok());
        let message = format!("{}{}", T::PURPOSE, self.sealed.list);
        self.list.owner_id == owner
            && self.list.client_id == client
            && self.list.entries.len() <= T::MAX
            && signature
                .is_some_and(|signature| key.verify_strict(message.as_bytes(), &signature).is_ok())
    }
}

/// A folder with one file for each client and kind.
pub(super) struct Store(pub(super) PathBuf);
impl Store {
    fn file<T: Entry>(&self, client: Uuid) -> PathBuf {
        self.0.join(format!("{client}.{}", T::ENDING))
    }
    pub(super) fn keep<T: Entry>(
        &self,
        owner_id: Uuid,
        client_id: Uuid,
        entries: &[T],
        key: &SigningKey,
    ) -> io::Result<()> {
        let list = serde_json::to_string(&List {
            owner_id,
            client_id,
            entries: entries.to_vec(),
        })?;
        let signature = key.sign(format!("{}{list}", T::PURPOSE).as_bytes());
        let sealed = serde_json::to_vec(&Sealed {
            signature: URL_SAFE_NO_PAD.encode(signature.to_bytes()),
            list,
        })?;
        fs::create_dir_all(&self.0)?;
        // Written next to it first, so that an interrupted write leaves the old state.
        let file = self.file::<T>(client_id);
        let unfinished = file.with_extension("new");
        fs::write(&unfinished, sealed)?;
        fs::rename(unfinished, file)
    }
    pub(super) fn forget<T: Entry>(&self, client: Uuid) {
        let file = self.file::<T>(client);
        // Another program may hold the file for a moment. Then it at least says nothing.
        if fs::remove_file(&file).is_err() && file.exists() {
            let _ = fs::write(file, "");
        }
    }
    pub(super) fn clients<T: Entry>(&self) -> Vec<Uuid> {
        let entries = fs::read_dir(&self.0).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| {
                let name = entry.file_name();
                let (client, ending) = name.to_str()?.split_once('.')?;
                (ending == T::ENDING).then(|| client.parse().ok())?
            })
            .filter(|client| self.read::<T>(*client).is_some())
            .collect()
    }
    pub(super) fn read<T: Entry>(&self, client: Uuid) -> Option<Remembered<T>> {
        let sealed = fs::read(self.file::<T>(client)).ok()?;
        let sealed: Sealed = serde_json::from_slice(&sealed).ok()?;
        let list = serde_json::from_str(&sealed.list).ok()?;
        Some(Remembered { sealed, list })
    }
    /// Whether the owner has neither ended nor replaced it since it was read.
    pub(super) fn still_holds<T: Entry>(&self, client: Uuid, remembered: &Remembered<T>) -> bool {
        self.read::<T>(client)
            .is_some_and(|now| now.sealed == remembered.sealed)
    }
}

#[cfg(test)]
mod tests {
    use super::super::git_status::approve_projects;
    use super::super::project_commands::ApprovedCommand;
    use super::*;
    use serde_json::{json, Value};

    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn store() -> (Folder, Store) {
        let folder = std::env::temp_dir().join(format!("katosync-remembered-{}", Uuid::new_v4()));
        (Folder(folder.clone()), Store(folder))
    }
    fn projects(ids: &[&str]) -> Vec<ApprovedProject> {
        let row = |id: &&str| json!({"id":id,"rootPath":std::env::temp_dir(),"focus":{"status":"active"}});
        let rows: Vec<Value> = ids.iter().map(row).collect();
        let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        approve_projects(&json!({"schemaVersion":1,"projects":rows}), &ids).unwrap()
    }
    type Kept = Remembered<ApprovedProject>;
    fn ids(remembered: &Kept) -> Vec<&str> {
        let projects = remembered.entries().iter();
        projects.map(|project| project.id.as_str()).collect()
    }

    #[test]
    fn only_what_this_device_remembered_for_this_owner_and_client_counts() {
        let (folder, store) = store();
        let (owner, client, other) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let key = SigningKey::from_bytes(&[7; 32]);
        store
            .keep(owner, client, &projects(&["eins", "zwei"]), &key)
            .unwrap();
        let kept = store.read(client).unwrap();
        assert_eq!(ids(&kept), ["eins", "zwei"]);
        assert_eq!(kept.entries()[0], projects(&["eins"])[0]);
        assert!(kept.proven(owner, client, &key.verifying_key()));
        assert!(!kept.proven(other, client, &key.verifying_key()));
        assert!(!kept.proven(owner, other, &key.verifying_key()));
        let stranger = SigningKey::from_bytes(&[8; 32]);
        assert!(!kept.proven(owner, client, &stranger.verifying_key()));

        // Neither a changed list nor the file of another client passes.
        let path = folder.0.join(format!("{client}.json"));
        let original = fs::read_to_string(&path).unwrap();
        fs::write(&path, original.replace("zwei", "drei")).unwrap();
        let changed = store.read(client).unwrap();
        assert_eq!(ids(&changed), ["eins", "drei"]);
        assert!(!changed.proven(owner, client, &key.verifying_key()));
        fs::write(folder.0.join(format!("{other}.json")), &original).unwrap();
        let moved: Kept = store.read(other).unwrap();
        assert!(!moved.proven(owner, other, &key.verifying_key()));

        // A signature the key gave for the same text elsewhere does not count here.
        let mut sealed: Value = serde_json::from_str(&original).unwrap();
        let text = sealed["list"].as_str().unwrap().to_owned();
        let elsewhere = key.sign(text.as_bytes()).to_bytes();
        sealed["signature"] = json!(URL_SAFE_NO_PAD.encode(elsewhere));
        fs::write(&path, sealed.to_string()).unwrap();
        let elsewhere: Kept = store.read(client).unwrap();
        assert!(!elsewhere.proven(owner, client, &key.verifying_key()));

        let many: Vec<String> = (0..=MAX_PROJECTS).map(|n| format!("p{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let many = [projects(&many[1..]), projects(&many[..1])].concat();
        store.keep(owner, client, &many, &key).unwrap();
        let many: Kept = store.read(client).unwrap();
        assert!(!many.proven(owner, client, &key.verifying_key()));
    }

    #[test]
    fn the_last_decision_counts_and_forgetting_leaves_nothing() {
        let (folder, store) = store();
        let (owner, client) = (Uuid::new_v4(), Uuid::new_v4());
        let key = SigningKey::from_bytes(&[9; 32]);
        assert!(store.clients::<ApprovedProject>().is_empty());
        assert!(store.read::<ApprovedProject>(client).is_none());
        store.forget::<ApprovedProject>(client);

        store.keep(owner, client, &projects(&[]), &key).unwrap();
        let first = store.read(client).unwrap();
        assert!(ids(&first).is_empty());
        assert!(first.proven(owner, client, &key.verifying_key()));
        assert!(store.still_holds(client, &first));
        store
            .keep(owner, client, &projects(&["eins"]), &key)
            .unwrap();
        assert!(!store.still_holds(client, &first));
        let second = store.read(client).unwrap();
        assert_eq!(ids(&second), ["eins"]);

        // Leftovers and foreign files are not clients.
        fs::write(folder.0.join("notiz.json"), "{}").unwrap();
        fs::write(folder.0.join(format!("{owner}.json")), "").unwrap();
        fs::write(folder.0.join(format!("{owner}.new")), "{}").unwrap();
        // The commands of a client are a list of their own.
        store
            .keep::<ApprovedCommand>(owner, client, &[], &key)
            .unwrap();
        assert_eq!(store.clients::<ApprovedProject>(), [client]);
        store.forget::<ApprovedProject>(client);
        assert!(store.clients::<ApprovedProject>().is_empty());
        assert_eq!(store.clients::<ApprovedCommand>(), [client]);
        assert!(!store.still_holds(client, &second));
        assert!(!folder.0.join(format!("{client}.json")).exists());
    }
}
