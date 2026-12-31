//! API keys and this computer's pairing identity, in Windows Credential
//! Manager. Each is a credential of its own, named after what it's for.

use std::io;

use ari_desktop_core::APP_ID;
use ari_desktop_core::secrets::{Answer, Secrets, SkillSecret};
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
    CredDeleteW, CredEnumerateW, CredFree, CredWriteW,
};

use crate::text::wide;

#[derive(Clone)]
pub struct CredentialManager {
    /// What the names of Ari's credentials start with.
    prefix: String,
}

impl Default for CredentialManager {
    fn default() -> Self {
        Self {
            prefix: APP_ID.to_string(),
        }
    }
}

impl CredentialManager {
    /// What the names of skills' secrets start with. The skill's id follows,
    /// and after a `/` the setting's key.
    fn skills(&self) -> String {
        format!("{}/skill/", self.prefix)
    }

    fn paired(&self) -> String {
        format!("{}/paired-devices", self.prefix)
    }
}

impl Secrets for CredentialManager {
    fn skill_secrets(&self) -> Answer<Vec<SkillSecret>> {
        let start = self.skills();
        Box::pin(async move {
            let kept = starting_with(&start).map_err(|error| error.to_string())?;
            Ok(kept
                .into_iter()
                .filter_map(|(name, value)| {
                    let (skill, key) = name.strip_prefix(&start)?.split_once('/')?;
                    Some(SkillSecret {
                        skill: skill.to_string(),
                        key: key.to_string(),
                        value,
                    })
                })
                .collect())
        })
    }

    fn keep_skill_secret(&self, secret: SkillSecret) -> Answer<()> {
        let name = format!("{}{}/{}", self.skills(), secret.skill, secret.key);
        Box::pin(async move { keep(&name, &secret.value).map_err(|error| error.to_string()) })
    }

    fn pairing(&self) -> Answer<Option<String>> {
        let name = self.paired();
        Box::pin(async move {
            let kept = starting_with(&name).map_err(|error| error.to_string())?;
            Ok(kept.into_iter().next().map(|(_, value)| value))
        })
    }

    fn keep_pairing(&self, state: String) -> Answer<()> {
        let name = self.paired();
        Box::pin(async move { keep(&name, &state).map_err(|error| error.to_string()) })
    }
}

/// The credentials whose names start with `start`, each with its secret.
#[allow(unsafe_code)]
fn starting_with(start: &str) -> io::Result<Vec<(String, String)>> {
    let filter = wide(&format!("{start}*"));
    let mut count = 0;
    let mut kept: *mut *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: Windows fills in `count` and `kept` when it succeeds.
    if unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut kept) } == 0 {
        // SAFETY: only reads why the call above failed.
        return match unsafe { GetLastError() } {
            ERROR_NOT_FOUND => Ok(Vec::new()),
            error => Err(io::Error::from_raw_os_error(error as i32)),
        };
    }
    // SAFETY: `kept` is `count` credentials, each with a name that ends in a
    // zero and a secret as long as it says, all until CredFree.
    unsafe {
        let found = std::slice::from_raw_parts(kept, count as usize)
            .iter()
            .map(|credential| {
                let credential = &**credential;
                let secret = if credential.CredentialBlob.is_null() {
                    &[][..]
                } else {
                    std::slice::from_raw_parts(
                        credential.CredentialBlob,
                        credential.CredentialBlobSize as usize,
                    )
                };
                (
                    terminated(credential.TargetName),
                    String::from_utf8_lossy(secret).into_owned(),
                )
            })
            .collect();
        CredFree(kept.cast());
        Ok(found)
    }
}

/// The text at `start`, up to its zero.
///
/// # Safety
///
/// `start` must point to UTF-16 that ends in a zero.
#[allow(unsafe_code)]
unsafe fn terminated(start: *const u16) -> String {
    // SAFETY: the caller's promise.
    unsafe {
        let length = (0..).take_while(|at| *start.add(*at) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(start, length))
    }
}

/// Keep `secret` as credential `name`, in place of the one there. An empty
/// one is forgotten.
#[allow(unsafe_code)]
fn keep(name: &str, secret: &str) -> io::Result<()> {
    let mut name = wide(name);
    if secret.is_empty() {
        // SAFETY: the name ends in a zero.
        if unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NOT_FOUND as i32) {
                return Err(error);
            }
        }
        return Ok(());
    }
    if secret.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!(
                "{} characters is more than the {CRED_MAX_CREDENTIAL_BLOB_SIZE} Windows Credential Manager keeps",
                secret.len()
            ),
        ));
    }
    let mut user = wide("Ari");
    let mut secret = secret.as_bytes().to_vec();
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: name.as_mut_ptr(),
        CredentialBlobSize: secret.len() as u32,
        CredentialBlob: secret.as_mut_ptr(),
        // On this computer only, never copied to the user's others.
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: user.as_mut_ptr(),
        ..Default::default()
    };
    // SAFETY: everything the credential points to lives until the call ends,
    // which copies it.
    if unsafe { CredWriteW(&credential, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::*;

    /// Runs `answer`, which never waits.
    fn now<T>(answer: Answer<T>) -> Result<T, String> {
        answer.now_or_never().expect("nothing to wait for")
    }

    fn secret(value: &str) -> SkillSecret {
        SkillSecret {
            skill: "dev.heyari.assistant.claude".to_string(),
            key: "api_key".to_string(),
            value: value.to_string(),
        }
    }

    /// Windows keeps no credentials for a session signed in with a key, as
    /// over SSH, so this runs on a desktop and in CI.
    #[test]
    fn a_secret_is_kept_replaced_and_forgotten() {
        let manager = CredentialManager {
            prefix: format!("{APP_ID}.test.{}", std::process::id()),
        };
        assert_eq!(now(manager.skill_secrets()), Ok(Vec::new()));

        now(manager.keep_skill_secret(secret("first"))).unwrap();
        now(manager.keep_skill_secret(secret("sécond"))).unwrap();
        assert_eq!(now(manager.skill_secrets()), Ok(vec![secret("sécond")]));
        // Pairing is apart from the skills'.
        assert_eq!(now(manager.pairing()), Ok(None));

        now(manager.keep_skill_secret(secret(""))).unwrap();
        assert_eq!(now(manager.skill_secrets()), Ok(Vec::new()));
        now(manager.keep_skill_secret(secret(""))).unwrap();
    }

    #[test]
    fn one_too_long_for_windows_is_an_error() {
        let manager = CredentialManager {
            prefix: format!("{APP_ID}.test.long"),
        };
        let long = "a".repeat(CRED_MAX_CREDENTIAL_BLOB_SIZE as usize + 1);
        assert!(now(manager.keep_skill_secret(secret(&long))).is_err());
    }
}
