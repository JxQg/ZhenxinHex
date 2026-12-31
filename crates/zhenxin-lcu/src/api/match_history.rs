use super::get_current_summoner;
use crate::http::{get, LcuError};
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct History {
    #[serde(default)]
    platform_id: String,
    games: Games,
}

#[derive(Deserialize)]
struct Games {
    games: Vec<Game>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Game {
    game_id: i64,
    #[serde(default)]
    platform_id: String,
}

async fn page(puuid: &str, start: usize) -> Result<History, LcuError> {
    let path = format!(
        "lol-match-history/v1/products/lol/{}/matches?begIndex={start}&endIndex={}",
        urlencoding::encode(puuid),
        start.saturating_add(49)
    );
    get(&path).await
}

fn platform(h: &History) -> String {
    h.games
        .games
        .first()
        .map(|g| &g.platform_id)
        .filter(|s| !s.is_empty())
        .unwrap_or(&h.platform_id)
        .clone()
}

pub async fn get_current_platform_id() -> Result<String, LcuError> {
    let me = get_current_summoner().await?;
    let id = platform(&page(&me.puuid, 0).await?);
    if id.is_empty() {
        return Err(LcuError::Invalid("战绩中没有平台 ID".into()));
    }
    Ok(id)
}

pub async fn get_recent_game_ids(
    puuid: &str,
    max_pages: usize,
) -> Result<(String, Vec<i64>), LcuError> {
    let mut region = String::new();
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for i in 0..max_pages {
        let h = page(puuid, i.saturating_mul(50)).await?;
        if region.is_empty() {
            region = platform(&h);
        }
        let previous = ids.len();
        let count = h.games.games.len();
        // 某些版本忽略分页边界；补采两页时仍然最多选取 100 条。
        for game in h.games.games.into_iter().take(50) {
            if (game.platform_id.is_empty() || game.platform_id == region)
                && seen.insert(game.game_id)
            {
                ids.push(game.game_id);
            }
        }
        // The LCU can return the same cached window for every page.
        if count < 50 || previous == ids.len() {
            break;
        }
    }
    Ok((region, ids))
}
