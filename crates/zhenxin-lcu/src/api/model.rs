use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Summoner {
    pub puuid: String,
    pub game_name: String,
    pub tag_line: String,
    pub display_name: String,
    pub summoner_level: i32,
    pub profile_icon_id: i32,
}

pub type LobbyMember = zhenxin_core::LobbyMemberQuery;

pub(crate) fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id != "00000000-0000-0000-0000-000000000000"
}
