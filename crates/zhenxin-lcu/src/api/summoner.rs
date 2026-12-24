use super::Summoner;
use crate::http::{get, LcuError};

pub async fn get_current_summoner() -> Result<Summoner, LcuError> {
    get("lol-summoner/v1/current-summoner").await
}

pub async fn get_summoner_by_name(name: &str) -> Result<Summoner, LcuError> {
    get(&format!(
        "lol-summoner/v1/summoners/?name={}",
        urlencoding::encode(name)
    ))
    .await
}

pub async fn get_summoner_by_puuid(puuid: &str) -> Result<Summoner, LcuError> {
    get(&format!(
        "lol-summoner/v2/summoners/puuid/{}",
        urlencoding::encode(puuid)
    ))
    .await
}
