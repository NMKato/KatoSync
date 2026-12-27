// Created by Nikolas Kato on 28.12.2026
//! Which projects a client may ask about again after KatoSync was restarted. The device
//! key signs the list, so nothing else on this computer can add a project to it.
use super::git_status::{ApprovedProject, MAX_PROJECTS};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};
use uuid::Uuid;

/// The device key also signs messages to the connector. Neither signature counts for the other.
const PURPOSE: &str = "katosync.remote-mcp.remembered.v1\n";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    owner_id: Uuid,
    client_id: Uuid,
    projects: Vec<ApprovedProject>,
}
#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Sealed {
    selection: String,
    signature: String,
}

/// As it stands in the file. Nothing may start from it before `proven` confirms it.
pub(super) struct Remembered {
    sealed: Sealed,
    selection: Selection,
}
impl Remembered {
    pub(super) fn projects(&self) -> &[ApprovedProject] {
        &self.selection.projects
    }
    /// Whether this device remembered exactly this for exactly this owner and client.
    pub(super) fn proven(&self, owner: Uuid, client: Uuid, key: &VerifyingKey) -> bool {
        let signature = URL_SAFE_NO_PAD.decode(&self.sealed.signature).ok();
        let signature = signature.and_then(|bytes| Signature::from_slice(&bytes).ok());
        let message = format!("{PURPOSE}{}", self.sealed.selection);
        self.selection.owner_id == owner
            && self.selection.client_id == client
            && self.selection.projects.len() <= MAX_PROJECTS
            && signature
                .is_some_and(|signature| key.verify_strict(message.as_bytes(), &signature).is_ok())
    }
}

/// A folder with one file for each client that is to connect again on its own.
pub(super) struct Store(pub(super) PathBuf);
impl Store {
    fn file(&self, client: Uuid) -> PathBuf {
        self.0.join(format!("{client}.json"))
    }
    pub(super) fn keep(
        &self,
        owner_id: Uuid,
        client_id: Uuid,
        projects: &[ApprovedProject],
        key: &SigningKey,
    ) -> io::Result<()> {
        let selection = serde_json::to_string(&Selection {
            owner_id,
            client_id,
            projects: projects.to_vec(),
        })?;
        let signature = key.sign(format!("{PURPOSE}{selection}").as_bytes());
        let sealed = serde_json::to_vec(&Sealed {
            signature: URL_SAFE_NO_PAD.encode(signature.to_bytes()),
            selection,
        })?;
        fs::create_dir_all(&self.0)?;
        // Written next to it first, so that an interrupted write leaves the old state.
        let unfinished = self.0.join(format!("{client_id}.new"));
        fs::write(&unfinished, sealed)?;
        fs::rename(unfinished, self.file(client_id))
    }
    pub(super) fn forget(&self, client: Uuid) {
        let file = self.file(client);
        // Another program may hold the file for a moment. Then it at least says nothing.
        if fs::remove_file(&file).is_err() && file.exists() {
            let _ = fs::write(file, "");
        }
    }
    pub(super) fn clients(&self) -> Vec<Uuid> {
        let entries = fs::read_dir(&self.0).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| {
                let name = entry.file_name();
                name.to_str()?.strip_suffix(".json")?.parse().ok()
            })
            .filter(|client| self.read(*client).is_some())
            .collect()
    }
    pub(super) fn read(&self, client: Uuid) -> Option<Remembered> {
        let sealed: Sealed = serde_json::from_slice(&fs::read(self.file(client)).ok()?).ok()?;
        let selection = serde_json::from_str(&sealed.selection).ok()?;
        Some(Remembered { sealed, selection })
    }
    /// Whether the owner has neither ended nor replaced it since it was read.
    pub(super) fn still_holds(&self, client: Uuid, remembered: &Remembered) -> bool {
        self.read(client)
            .is_some_and(|now| now.sealed == remembered.sealed)
    }
}

#[cfg(test)]
mod tests {
    use super::super::git_status::approve_projects;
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
    fn ids(remembered: &Remembered) -> Vec<&str> {
        let projects = remembered.projects().iter();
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
        assert_eq!(kept.projects()[0].root, projects(&["eins"])[0].root);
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
        let moved = store.read(other).unwrap();
        assert!(!moved.proven(owner, other, &key.verifying_key()));

        // A signature the key gave for the same text elsewhere does not count here.
        let mut sealed: Value = serde_json::from_str(&original).unwrap();
        let text = sealed["selection"].as_str().unwrap().to_owned();
        let elsewhere = key.sign(text.as_bytes()).to_bytes();
        sealed["signature"] = json!(URL_SAFE_NO_PAD.encode(elsewhere));
        fs::write(&path, sealed.to_string()).unwrap();
        let elsewhere = store.read(client).unwrap();
        assert!(!elsewhere.proven(owner, client, &key.verifying_key()));

        let many: Vec<String> = (0..=MAX_PROJECTS).map(|n| format!("p{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let many = [projects(&many[1..]), projects(&many[..1])].concat();
        store.keep(owner, client, &many, &key).unwrap();
        let many = store.read(client).unwrap();
        assert!(!many.proven(owner, client, &key.verifying_key()));
    }

    #[test]
    fn the_last_decision_counts_and_forgetting_leaves_nothing() {
        let (folder, store) = store();
        let (owner, client) = (Uuid::new_v4(), Uuid::new_v4());
        let key = SigningKey::from_bytes(&[9; 32]);
        assert!(store.clients().is_empty());
        assert!(store.read(client).is_none());
        store.forget(client);

        store.keep(owner, client, &[], &key).unwrap();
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
        assert_eq!(store.clients(), [client]);
        store.forget(client);
        assert!(store.clients().is_empty());
        assert!(!store.still_holds(client, &second));
        assert!(!folder.0.join(format!("{client}.json")).exists());
    }
}
