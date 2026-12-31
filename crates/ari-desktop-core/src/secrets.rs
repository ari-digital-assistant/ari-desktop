//! Secrets, kept by each app where its system keeps them: the keyring on
//! Linux.

use futures_util::future::BoxFuture;

/// What a call comes to, or why it failed. Ari runs it on Tokio.
pub type Answer<T> = BoxFuture<'static, Result<T, String>>;

/// A skill's secret setting, such as an API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSecret {
    pub skill: String,
    pub key: String,
    pub value: String,
}

pub trait Secrets: Send + Sync {
    /// Every skill's secrets.
    fn skill_secrets(&self) -> Answer<Vec<SkillSecret>>;
    /// Keep `secret` in place of the one there. An empty one is forgotten.
    fn keep_skill_secret(&self, secret: SkillSecret) -> Answer<()>;
    /// This computer among the paired devices, which holds a private key.
    fn pairing(&self) -> Answer<Option<String>>;
    fn keep_pairing(&self, state: String) -> Answer<()>;
}

#[cfg(test)]
pub mod fake {
    use std::sync::{Arc, Mutex};

    use super::*;

    /// Secrets kept in memory.
    #[derive(Default, Clone)]
    pub struct InMemory {
        pub skills: Arc<Mutex<Vec<SkillSecret>>>,
        pub pairing: Arc<Mutex<Option<String>>>,
    }

    impl Secrets for InMemory {
        fn skill_secrets(&self) -> Answer<Vec<SkillSecret>> {
            let secrets = self.skills.lock().unwrap().clone();
            Box::pin(async move { Ok(secrets) })
        }

        fn keep_skill_secret(&self, secret: SkillSecret) -> Answer<()> {
            let mut skills = self.skills.lock().unwrap();
            skills.retain(|kept| (&kept.skill, &kept.key) != (&secret.skill, &secret.key));
            if !secret.value.is_empty() {
                skills.push(secret);
            }
            Box::pin(async { Ok(()) })
        }

        fn pairing(&self) -> Answer<Option<String>> {
            let pairing = self.pairing.lock().unwrap().clone();
            Box::pin(async move { Ok(pairing) })
        }

        fn keep_pairing(&self, state: String) -> Answer<()> {
            *self.pairing.lock().unwrap() = Some(state);
            Box::pin(async { Ok(()) })
        }
    }
}
