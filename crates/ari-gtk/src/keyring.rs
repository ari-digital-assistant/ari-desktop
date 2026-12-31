//! Ari's secrets in the keyring: the Secret portal inside Flatpak, the
//! Secret Service outside it.

use std::collections::HashMap;
use std::sync::Arc;

use ari_desktop_core::APP_ID;
use ari_desktop_core::secrets::{Answer, Secrets, SkillSecret};
use tokio::sync::OnceCell;
use tracing::warn;

/// How this computer's pairing is found.
const PAIRING: [(&str, &str); 2] = [("application", APP_ID), ("device", "identity")];

#[derive(Clone, Default)]
pub struct Keyring(Arc<OnceCell<oo7::Keyring>>);

impl Keyring {
    async fn open(&self) -> oo7::Result<&oo7::Keyring> {
        let keyring = self.0.get_or_try_init(oo7::Keyring::new).await?;
        keyring.unlock().await?;
        Ok(keyring)
    }
}

impl Secrets for Keyring {
    fn skill_secrets(&self) -> Answer<Vec<SkillSecret>> {
        let this = self.clone();
        answer(async move {
            let keyring = this.open().await?;
            let items = keyring
                .search_items(&HashMap::from([("application", APP_ID)]))
                .await?;
            let mut secrets = Vec::new();
            for item in items {
                match skill_secret(&item).await {
                    Ok(Some(secret)) => secrets.push(secret),
                    // The pairing, or the connection to Loft.
                    Ok(None) => {}
                    Err(error) => warn!(%error, "couldn't read one of the keyring's secrets"),
                }
            }
            Ok(secrets)
        })
    }

    fn keep_skill_secret(&self, secret: SkillSecret) -> Answer<()> {
        let this = self.clone();
        answer(async move {
            let SkillSecret { skill, key, value } = &secret;
            let keyring = this.open().await?;
            let attributes =
                HashMap::from([("application", APP_ID), ("skill", skill), ("key", key)]);
            if value.is_empty() {
                return keyring.delete(&attributes).await;
            }
            keyring
                .create_item(
                    &format!("Ari: {skill} {key}"),
                    &attributes,
                    oo7::Secret::text(value),
                    true,
                )
                .await
        })
    }

    fn pairing(&self) -> Answer<Option<String>> {
        let this = self.clone();
        answer(async move {
            let keyring = this.open().await?;
            let items = keyring.search_items(&HashMap::from(PAIRING)).await?;
            match items.first() {
                Some(item) => Ok(Some(text(item).await?)),
                None => Ok(None),
            }
        })
    }

    fn keep_pairing(&self, state: String) -> Answer<()> {
        let this = self.clone();
        answer(async move {
            this.open()
                .await?
                .create_item(
                    "Ari: this computer's pairing",
                    &HashMap::from(PAIRING),
                    oo7::Secret::text(state),
                    true,
                )
                .await
        })
    }
}

fn answer<T>(call: impl Future<Output = oo7::Result<T>> + Send + 'static) -> Answer<T> {
    Box::pin(async move { call.await.map_err(|error| error.to_string()) })
}

/// The skill's secret `item` is, or None when it's something else of Ari's.
async fn skill_secret(item: &oo7::Item) -> oo7::Result<Option<SkillSecret>> {
    let attributes = item.attributes().await?;
    let (Some(skill), Some(key)) = (attributes.get("skill"), attributes.get("key")) else {
        return Ok(None);
    };
    Ok(Some(SkillSecret {
        skill: skill.clone(),
        key: key.clone(),
        value: text(item).await?,
    }))
}

async fn text(item: &oo7::Item) -> oo7::Result<String> {
    let secret = item.secret().await?;
    Ok(String::from_utf8_lossy(secret.as_bytes()).into_owned())
}
