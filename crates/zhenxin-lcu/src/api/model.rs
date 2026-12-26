use serde::{Deserialize, Serialize};

/// 仅用于允许空值的展示字段和可缺省元数据。统计证据必须保留 Option。
pub(super) fn de_null_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Summoner {
    #[serde(deserialize_with = "de_null_or_default")]
    pub puuid: String,
    #[serde(deserialize_with = "de_null_or_default")]
    pub game_name: String,
    #[serde(deserialize_with = "de_null_or_default")]
    pub tag_line: String,
    #[serde(deserialize_with = "de_null_or_default")]
    pub display_name: String,
    pub summoner_level: i32,
    pub profile_icon_id: i32,
}

pub type LobbyMember = zhenxin_core::LobbyMemberQuery;

pub(crate) use zhenxin_core::valid_capture_account as valid_id;
