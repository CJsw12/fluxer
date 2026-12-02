use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use super::check_snowflake;
use crate::rest::client::{Auth, RestClient};
use crate::rest::error::RestError;
use crate::state::Snowflake;

const LIBRARY: &str = "/users/@me/entrance-sounds";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EntranceSoundScope {
    #[default]
    Global,
    Communities,
    DirectMessages,
    Community(Snowflake),
}

impl EntranceSoundScope {
    fn id(self) -> String {
        match self {
            Self::Global => "global".to_owned(),
            Self::Communities => "guilds".to_owned(),
            Self::DirectMessages => "dms".to_owned(),
            Self::Community(id) => format!("guild:{id}"),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct EntranceSound {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub content_type: String,
}

#[derive(Debug, Clone, Deserialize)]
struct EntranceSoundSelection {
    scope_id: String,
    sound_id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EntranceSoundLibrary {
    pub sounds: Vec<EntranceSound>,
    selections: Vec<EntranceSoundSelection>,
}

impl EntranceSoundLibrary {
    pub fn direct(&self, scope: EntranceSoundScope) -> Option<&EntranceSound> {
        let scope_id = scope.id();
        let selection = self.selections.iter().find(|selection| selection.scope_id == scope_id)?;
        self.sounds.iter().find(|sound| sound.id == selection.sound_id)
    }

    pub fn resolve(&self, scope: EntranceSoundScope) -> Option<&EntranceSound> {
        self.direct(scope).or_else(|| match scope {
            EntranceSoundScope::Community(_) => self.resolve(EntranceSoundScope::Communities),
            EntranceSoundScope::Communities | EntranceSoundScope::DirectMessages => self.direct(EntranceSoundScope::Global),
            EntranceSoundScope::Global => None,
        })
    }
}

impl RestClient {
    pub async fn list_entrance_sounds(&self) -> Result<EntranceSoundLibrary, RestError> {
        let value = self.request(Method::GET, LIBRARY, &[], None, Auth::Required).await?;
        serde_json::from_value(value).map_err(|err| RestError::Decode(format!("entrance sound library: {err}")))
    }

    pub async fn set_entrance_sound(
        &self,
        scope: EntranceSoundScope,
        sound_id: Option<&str>,
    ) -> Result<(), RestError> {
        if let Some(id) = sound_id {
            check_snowflake(id, "entrance sound id")?;
        }
        let body = json!({ "scope_id": scope.id(), "sound_id": sound_id });
        self.request(Method::PUT, "/users/@me/entrance-sound-selections", &[], Some(&body), Auth::Required)
            .await?;
        Ok(())
    }

    /// Uploads a clip to the entrance sound library (`audio` is the base64 file body).
    pub async fn upload_entrance_sound(&self, name: &str, audio_base64: &str) -> Result<EntranceSound, RestError> {
        let body = json!({ "name": name, "audio": audio_base64 });
        let value = self.request(Method::POST, LIBRARY, &[], Some(&body), Auth::Required).await?;
        serde_json::from_value(value).map_err(|err| RestError::Decode(format!("entrance sound: {err}")))
    }

    pub async fn rename_entrance_sound(&self, sound_id: &str, name: &str) -> Result<EntranceSound, RestError> {
        check_snowflake(sound_id, "entrance sound id")?;
        let path = format!("{LIBRARY}/{sound_id}");
        let body = json!({ "name": name });
        let value = self.request(Method::PATCH, &path, &[], Some(&body), Auth::Required).await?;
        serde_json::from_value(value).map_err(|err| RestError::Decode(format!("entrance sound: {err}")))
    }

    pub async fn delete_entrance_sound(&self, sound_id: &str) -> Result<(), RestError> {
        check_snowflake(sound_id, "entrance sound id")?;
        let path = format!("{LIBRARY}/{sound_id}");
        self.request(Method::DELETE, &path, &[], None, Auth::Required).await?;
        Ok(())
    }

    pub async fn play_entrance_sound(&self, channel_id: Snowflake, sound_id: &str) -> Result<(), RestError> {
        check_snowflake(sound_id, "entrance sound id")?;
        let path = format!("/voice/channels/{channel_id}/entrance-sound");
        let body = json!({ "sound_id": sound_id });
        self.request(Method::POST, &path, &[], Some(&body), Auth::Required).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_resolution_uses_guild_then_community_then_global() {
        let library: EntranceSoundLibrary = serde_json::from_value(json!({
            "sounds": [
                {"id": "1", "name": "Global", "url": ""},
                {"id": "2", "name": "Communities", "url": ""},
                {"id": "3", "name": "Specific", "url": ""}
            ],
            "selections": [
                {"scope_id": "global", "sound_id": "1"},
                {"scope_id": "guilds", "sound_id": "2"},
                {"scope_id": "guild:9", "sound_id": "3"}
            ]
        })).unwrap();
        assert_eq!(library.resolve(EntranceSoundScope::Community(Snowflake(9))).unwrap().id, "3");
        assert_eq!(library.resolve(EntranceSoundScope::Community(Snowflake(8))).unwrap().id, "2");
        assert_eq!(library.resolve(EntranceSoundScope::DirectMessages).unwrap().id, "1");
        assert!(library.direct(EntranceSoundScope::DirectMessages).is_none());
    }

    #[test]
    fn sound_parses_metadata_fields() {
        let sound: EntranceSound = serde_json::from_value(json!({
            "id": "1", "name": "A", "url": "u", "hash": "abc", "extension": "wav",
            "content_type": "audio/wav", "duration_ms": 1200, "size_bytes": 4096, "created_at": "x"
        })).unwrap();
        assert_eq!((sound.duration_ms, sound.size_bytes), (1200, 4096));
        assert_eq!(sound.hash, "abc");
    }
}
