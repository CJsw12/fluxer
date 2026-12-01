//! Guild stickers: the guild payload's `stickers` and GUILD_STICKERS_UPDATE
//! (`EmojiSticker` store; the list is replaced). Searching mirrors
//! `Sticker.searchWithChannel`: case-insensitive match on name, description and tags.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{id_field, parse_list};
use crate::state::client::{ClientState, StateChange};
use crate::state::ids::Snowflake;
use crate::state::model::null_default;

/// `GuildStickerResponse` (the uploader is not kept).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuildSticker {
    pub id: Snowflake,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub description: String,
    #[serde(default, deserialize_with = "null_default")]
    pub tags: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub animated: bool,
}

impl GuildSticker {
    /// Whether `query` (already trimmed and lowercased; empty matches all) hits name, description or a tag.
    pub fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || self.name.to_lowercase().contains(query)
            || self.description.to_lowercase().contains(query)
            || self.tags.iter().any(|tag| tag.to_lowercase().contains(query))
    }
}

impl ClientState {
    /// Replaces the guild's stickers when the payload carries a `stickers` array (the field is optional).
    pub(in crate::state) fn load_guild_stickers(&mut self, guild_id: Snowflake, g: &Value) {
        if g.get("stickers").is_none_or(Value::is_null) {
            return;
        }
        let stickers = parse_list::<GuildSticker>(g.get("stickers"), "guild.stickers");
        self.stickers.insert(guild_id, stickers);
    }

    pub(in crate::state) fn apply_guild_stickers_update(&mut self, d: &Value, out: &mut Vec<StateChange>) {
        let Some(guild_id) = id_field(d, "guild_id") else { return };
        if !self.guilds.contains_key(&guild_id) {
            return;
        }
        self.stickers.insert(guild_id, parse_list::<GuildSticker>(d.get("stickers"), "guild.stickers"));
        out.push(StateChange::EmojisChanged { guild_id });
    }

    /// The guild's stickers (empty if unknown).
    pub fn guild_stickers(&self, guild_id: Snowflake) -> &[GuildSticker] {
        self.stickers.get(&guild_id).map_or(&[], Vec::as_slice)
    }

    /// Stickers of every loaded guild matching `query`, as `(guild id, sticker)`; the `preferred`
    /// guild (the current channel's) comes first, the rest in guild id order.
    pub fn search_stickers(&self, query: &str, preferred: Option<Snowflake>) -> Vec<(Snowflake, &GuildSticker)> {
        let query = query.trim().to_lowercase();
        let mut hits: Vec<(Snowflake, &GuildSticker)> = self
            .stickers
            .iter()
            .flat_map(|(guild_id, list)| list.iter().filter(|s| s.matches(&query)).map(|s| (*guild_id, s)))
            .collect();
        hits.sort_by_key(|(guild_id, _)| Some(*guild_id) != preferred);
        hits
    }
}
