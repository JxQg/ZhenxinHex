use super::model::valid_id;
use crate::http::{get, LcuError};
use serde::Deserialize;
use std::collections::HashMap;
use zhenxin_core::{IngestParticipant, MatchIngestPayload};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameDetail {
    #[serde(default)]
    pub platform_id: String,
    #[serde(default)]
    pub game_id: i64,
    #[serde(default)]
    pub game_creation: i64,
    #[serde(default)]
    pub game_creation_date: String,
    pub game_duration: i32,
    pub game_mode: String,
    #[serde(default)]
    pub game_type: String,
    #[serde(default)]
    pub queue_id: i32,
    #[serde(default)]
    pub map_id: i32,
    #[serde(default)]
    participant_identities: Vec<Identity>,
    participants: Vec<Participant>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Identity {
    participant_id: i32,
    player: Option<Player>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Player {
    puuid: String,
    game_name: String,
    tag_line: String,
    summoner_name: String,
    platform_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Participant {
    participant_id: i32,
    team_id: i32,
    champion_id: i32,
    #[serde(default)]
    spell1_id: i32,
    #[serde(default)]
    spell2_id: i32,
    stats: Stats,
}

fn de_i32_or_default<'de, D>(deserializer: D) -> Result<i32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<i32>::deserialize(deserializer)?.unwrap_or(0))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Stats {
    win: bool,
    #[serde(deserialize_with = "de_i32_or_default")]
    champ_level: i32,
    game_ended_in_early_surrender: bool,
    kills: i32,
    deaths: i32,
    assists: i32,
    gold_earned: i32,
    total_damage_dealt_to_champions: i32,
    total_damage_taken: i32,
    total_heal: i32,
    damage_dealt_to_turrets: i32,
    total_minions_killed: i32,
    neutral_minions_killed: i32,
    item0: i32,
    item1: i32,
    item2: i32,
    item3: i32,
    item4: i32,
    item5: i32,
    item6: i32,
    #[serde(deserialize_with = "de_i32_or_default", alias = "augment1")]
    player_augment1: i32,
    #[serde(deserialize_with = "de_i32_or_default", alias = "augment2")]
    player_augment2: i32,
    #[serde(deserialize_with = "de_i32_or_default", alias = "augment3")]
    player_augment3: i32,
    #[serde(deserialize_with = "de_i32_or_default", alias = "augment4")]
    player_augment4: i32,
    #[serde(deserialize_with = "de_i32_or_default", alias = "augment5")]
    player_augment5: i32,
    #[serde(deserialize_with = "de_i32_or_default", alias = "augment6")]
    player_augment6: i32,
}

impl GameDetail {
    pub fn into_payload(
        self,
        game_id: i64,
        fallback_platform: &str,
    ) -> Result<MatchIngestPayload, LcuError> {
        if self.game_id != 0 && self.game_id != game_id {
            return Err(LcuError::Invalid("返回的对局 ID 不一致".into()));
        }
        let mut identities = HashMap::new();
        let mut platform_id = self.platform_id;
        for identity in self.participant_identities {
            if let Some(player) = identity.player {
                if platform_id.is_empty() {
                    platform_id.clone_from(&player.platform_id);
                }
                identities.insert(identity.participant_id, player);
            }
        }
        if platform_id.is_empty() {
            platform_id = fallback_platform.to_string();
        }
        let game_creation_ms = if self.game_creation > 0 {
            self.game_creation
        } else {
            chrono::DateTime::parse_from_rfc3339(&self.game_creation_date)
                .or_else(|_| {
                    chrono::DateTime::parse_from_str(
                        &self.game_creation_date,
                        "%Y-%m-%dT%H:%M:%S%.f%z",
                    )
                })
                .map_err(|_| LcuError::Invalid("无效的对局时间".into()))?
                .timestamp_millis()
        };
        let mut participants = Vec::with_capacity(self.participants.len());
        for p in self.participants {
            let mut who = identities.remove(&p.participant_id).unwrap_or_default();
            if !valid_id(&who.puuid) {
                who.puuid.clear();
            }
            if who.game_name.is_empty() {
                if let Some((name, tag)) = who.summoner_name.rsplit_once('#') {
                    who.game_name = name.into();
                    if who.tag_line.is_empty() {
                        who.tag_line = tag.into();
                    }
                } else {
                    who.game_name = who.summoner_name;
                }
            }
            let s = p.stats;
            participants.push(IngestParticipant {
                participant_id: p.participant_id,
                team_id: p.team_id,
                puuid: who.puuid,
                platform_id: who.platform_id,
                game_name: who.game_name,
                tag_line: who.tag_line,
                champion_id: p.champion_id,
                champ_level: s.champ_level,
                spell1_id: p.spell1_id,
                spell2_id: p.spell2_id,
                win: s.win,
                early_surrender: s.game_ended_in_early_surrender,
                kills: s.kills,
                deaths: s.deaths,
                assists: s.assists,
                gold_earned: s.gold_earned,
                total_damage_to_champions: s.total_damage_dealt_to_champions,
                total_damage_taken: s.total_damage_taken,
                total_heal: s.total_heal,
                damage_to_turrets: s.damage_dealt_to_turrets,
                total_minions_killed: s.total_minions_killed,
                neutral_minions_killed: s.neutral_minions_killed,
                items: [
                    s.item0, s.item1, s.item2, s.item3, s.item4, s.item5, s.item6,
                ],
                augments: [
                    s.player_augment1,
                    s.player_augment2,
                    s.player_augment3,
                    s.player_augment4,
                    s.player_augment5,
                    s.player_augment6,
                ],
            });
        }
        Ok(MatchIngestPayload {
            platform_id,
            game_id,
            game_creation_ms,
            game_duration: self.game_duration,
            game_mode: self.game_mode,
            game_type: self.game_type,
            queue_id: self.queue_id,
            map_id: self.map_id,
            participants,
        })
    }
}

pub async fn get_match_ingest_payload(
    game_id: i64,
    fallback_platform: &str,
) -> Result<MatchIngestPayload, LcuError> {
    let detail: GameDetail = get(&format!("lol-match-history/v1/games/{game_id}")).await?;
    detail.into_payload(game_id, fallback_platform)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn join_by_slot_not_array_position() {
        let players: Vec<_> = (1..=10).map(|i| json!({"participantId":i,"teamId":if i <= 5 {100} else {200},
            "championId":i,"spell1Id":4,"spell2Id":7,"stats":{"win":i<=5,"kills":i,
            "totalDamageDealtToChampions":9000,"damageDealtToTurrets":321,"gameEndedInEarlySurrender":true,
            "totalDamageTaken":12000,"totalHeal":2400,"item0":11,"item6":77}})).collect();
        let identities: Vec<_> = (1..=10)
            .rev()
            .map(|i| {
                json!({"participantId":i,"player":{
            "puuid":format!("id-{i}"),"gameName":"abc","tagLine":"CN"}})
            })
            .collect();
        let detail: GameDetail =
            serde_json::from_value(json!({"gameCreationDate":"2020-01-01T00:00:00Z",
            "gameDuration":1200,"gameMode":"CLASSIC","queueId":0,"mapId":11,
            "participants":players,"participantIdentities":identities}))
            .unwrap();
        let g = detail.into_payload(123, "CN").unwrap();
        assert_eq!(g.game_creation_ms, 1_577_836_800_000);
        assert_eq!(g.game_id, 123);
        assert_eq!(g.platform_id, "CN");
        assert_eq!(g.participants.len(), 10);
        let p = &g.participants[0];
        assert_eq!(p.puuid, "id-1");
        assert!(p.early_surrender && p.win);
        assert_eq!(p.total_damage_to_champions, 9000);
        assert_eq!(p.total_damage_taken, 12000);
        assert_eq!(p.total_heal, 2400);
        assert_eq!(p.damage_to_turrets, 321);
        assert_eq!(p.items, [11, 0, 0, 0, 0, 0, 77]);
        assert_eq!(p.augments, [0; 6]);
    }

    #[test]
    fn parses_player_augments_when_present() {
        let detail: GameDetail = serde_json::from_value(json!({
            "gameId": 456,
            "gameCreation": 1_700_000_000_000_i64,
            "gameDuration": 900,
            "gameMode": "CHERRY",
            "participants": [{
                "participantId": 1,
                "teamId": 100,
                "championId": 103,
                "stats": {
                    "win": true,
                    "champLevel": 18,
                    "playerAugment1": 101,
                    "playerAugment2": 202,
                    "playerAugment3": 303,
                    "playerAugment4": 404,
                    "playerAugment5": 505,
                    "playerAugment6": 606
                }
            }],
            "participantIdentities": [{
                "participantId": 1,
                "player": {
                    "puuid": "p-1",
                    "gameName": "Alice",
                    "tagLine": "CN"
                }
            }]
        }))
        .unwrap();
        let g = detail.into_payload(456, "HN1").unwrap();
        assert_eq!(g.participants[0].champ_level, 18);
        assert_eq!(g.participants[0].augments, [101, 202, 303, 404, 505, 606]);
    }

    #[test]
    fn preserves_participant_platform_id() {
        let detail: GameDetail = serde_json::from_value(json!({
            "platformId": "HN1",
            "gameId": 789,
            "gameCreation": 1_700_000_000_000_i64,
            "gameDuration": 900,
            "gameMode": "CLASSIC",
            "participants": [
                { "participantId": 1, "teamId": 100, "championId": 103, "stats": { "win": true } },
                { "participantId": 2, "teamId": 200, "championId": 1, "stats": { "win": false } }
            ],
            "participantIdentities": [
                { "participantId": 1, "player": { "puuid": "p-1", "platformId": "TJ100", "gameName": "A", "tagLine": "1" } },
                { "participantId": 2, "player": { "puuid": "p-2", "gameName": "B", "tagLine": "2" } }
            ]
        }))
        .unwrap();
        let g = detail.into_payload(789, "CN").unwrap();
        assert_eq!(g.platform_id, "HN1");
        assert_eq!(g.participants[0].platform_id, "TJ100");
        assert_eq!(g.participants[1].platform_id, "");
    }
}
