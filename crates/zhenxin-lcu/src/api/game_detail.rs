use super::model::{de_null_or_default, valid_id};
use crate::http::{get, LcuError};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use zhenxin_core::{
    CaptureInfo, FieldQuality, IngestParticipant, MatchIngestPayload, COLLECTOR_VERSION,
};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameDetail {
    #[serde(default, deserialize_with = "de_null_or_default")]
    pub platform_id: String,
    #[serde(default)]
    pub game_id: i64,
    #[serde(default)]
    pub game_creation: i64,
    #[serde(default, deserialize_with = "de_null_or_default")]
    pub game_creation_date: String,
    pub game_duration: i32,
    pub game_mode: String,
    #[serde(default, deserialize_with = "de_null_or_default")]
    pub game_type: String,
    #[serde(default)]
    pub queue_id: i32,
    #[serde(default)]
    pub map_id: i32,
    #[serde(default, deserialize_with = "de_null_or_default")]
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
    #[serde(deserialize_with = "de_null_or_default")]
    puuid: String,
    #[serde(deserialize_with = "de_null_or_default")]
    game_name: String,
    #[serde(deserialize_with = "de_null_or_default")]
    tag_line: String,
    #[serde(deserialize_with = "de_null_or_default")]
    summoner_name: String,
    #[serde(deserialize_with = "de_null_or_default")]
    platform_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Participant {
    participant_id: i32,
    team_id: i32,
    champion_id: i32,
    #[serde(default, deserialize_with = "de_null_or_default")]
    spell1_id: i32,
    #[serde(default, deserialize_with = "de_null_or_default")]
    spell2_id: i32,
    stats: Option<Stats>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Stats {
    win: Option<bool>,
    #[serde(deserialize_with = "de_null_or_default")]
    champ_level: i32,
    game_ended_in_early_surrender: Option<bool>,
    kills: Option<i32>,
    deaths: Option<i32>,
    assists: Option<i32>,
    gold_earned: Option<i32>,
    total_damage_dealt_to_champions: Option<i32>,
    total_damage_taken: Option<i32>,
    total_heal: Option<i32>,
    damage_dealt_to_turrets: Option<i32>,
    total_minions_killed: Option<i32>,
    neutral_minions_killed: Option<i32>,
    total_heals_on_teammates: Option<i32>,
    total_damage_shielded_on_teammates: Option<i32>,
    #[serde(rename = "timeCCingOthers")]
    time_ccing_others: Option<i32>,
    total_time_crowd_control_dealt: Option<i32>,
    #[serde(deserialize_with = "de_null_or_default")]
    item0: i32,
    #[serde(deserialize_with = "de_null_or_default")]
    item1: i32,
    #[serde(deserialize_with = "de_null_or_default")]
    item2: i32,
    #[serde(deserialize_with = "de_null_or_default")]
    item3: i32,
    #[serde(deserialize_with = "de_null_or_default")]
    item4: i32,
    #[serde(deserialize_with = "de_null_or_default")]
    item5: i32,
    #[serde(deserialize_with = "de_null_or_default")]
    item6: i32,
    #[serde(deserialize_with = "de_null_or_default", alias = "augment1")]
    player_augment1: i32,
    #[serde(deserialize_with = "de_null_or_default", alias = "augment2")]
    player_augment2: i32,
    #[serde(deserialize_with = "de_null_or_default", alias = "augment3")]
    player_augment3: i32,
    #[serde(deserialize_with = "de_null_or_default", alias = "augment4")]
    player_augment4: i32,
    #[serde(deserialize_with = "de_null_or_default", alias = "augment5")]
    player_augment5: i32,
    #[serde(deserialize_with = "de_null_or_default", alias = "augment6")]
    player_augment6: i32,
}

impl Stats {
    fn capture(&self) -> CaptureInfo {
        fn quality(value: Option<i32>) -> FieldQuality {
            match value {
                Some(n) if n < 0 => FieldQuality::Conflict,
                Some(_) => FieldQuality::Verified,
                None => FieldQuality::Missing,
            }
        }
        CaptureInfo {
            win: quality(self.win.map(i32::from)),
            early_surrender: quality(self.game_ended_in_early_surrender.map(i32::from)),
            kills: quality(self.kills),
            deaths: quality(self.deaths),
            assists: quality(self.assists),
            gold_earned: quality(self.gold_earned),
            total_damage_to_champions: quality(self.total_damage_dealt_to_champions),
            total_damage_taken: quality(self.total_damage_taken),
            damage_to_turrets: quality(self.damage_dealt_to_turrets),
            total_heal: quality(self.total_heal),
            total_minions_killed: quality(self.total_minions_killed),
            neutral_minions_killed: quality(self.neutral_minions_killed),
            // 这些可选字段没有单独的质量状态，负数不作为可补传的证据。
            total_heals_on_teammates: self.total_heals_on_teammates.filter(|&v| v >= 0),
            total_damage_shielded_on_teammates: self
                .total_damage_shielded_on_teammates
                .filter(|&v| v >= 0),
            time_ccing_others: self.time_ccing_others.filter(|&v| v >= 0),
            total_time_crowd_control_dealt: self.total_time_crowd_control_dealt.filter(|&v| v >= 0),
        }
    }
}

impl GameDetail {
    pub fn into_payload(
        self,
        game_id: i64,
        fallback_platform: &str,
    ) -> Result<MatchIngestPayload, LcuError> {
        if game_id <= 0 || (self.game_id != 0 && self.game_id != game_id) {
            return Err(LcuError::Invalid("返回的对局 ID 不一致".into()));
        }
        if !(1..=86_400).contains(&self.game_duration)
            || !(1..=32).contains(&self.participants.len())
        {
            return Err(LcuError::Invalid("对局时长或人数无效".into()));
        }
        // 玩家所属平台可能与对局平台不同，不能用第一位玩家决定去重键。
        let platform_id = if self.platform_id.trim().is_empty() {
            fallback_platform
        } else {
            &self.platform_id
        }
        .trim()
        .to_ascii_uppercase();
        if !(1..=32).contains(&platform_id.len())
            || !platform_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(LcuError::Invalid("无效的对局平台".into()));
        }
        let mut identities = HashMap::new();
        for identity in self.participant_identities {
            if identity.participant_id <= 0
                || identities
                    .insert(identity.participant_id, identity.player)
                    .is_some()
            {
                return Err(LcuError::Invalid("对局身份槽位无效或重复".into()));
            }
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
        if !(1..=chrono::Utc::now().timestamp_millis() + 300_000).contains(&game_creation_ms) {
            return Err(LcuError::Invalid("无效的对局时间".into()));
        }
        let mut accounts = HashSet::new();
        let mut participants = Vec::with_capacity(self.participants.len());
        let mut slots = HashSet::new();
        for p in self.participants {
            if p.participant_id <= 0 || !slots.insert(p.participant_id) {
                return Err(LcuError::Invalid("对局参赛槽位无效或重复".into()));
            }
            let mut who = identities
                .remove(&p.participant_id)
                .flatten()
                .unwrap_or_default();
            if !valid_id(&who.puuid) {
                who.puuid.clear();
            } else if !accounts.insert(who.puuid.clone()) {
                return Err(LcuError::Invalid("对局参赛账号重复".into()));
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
            let s = p.stats.unwrap_or_default();
            participants.push(IngestParticipant {
                capture: s.capture(),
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
                win: s.win.unwrap_or_default(),
                early_surrender: s.game_ended_in_early_surrender.unwrap_or_default(),
                kills: s.kills.unwrap_or_default(),
                deaths: s.deaths.unwrap_or_default(),
                assists: s.assists.unwrap_or_default(),
                gold_earned: s.gold_earned.unwrap_or_default(),
                total_damage_to_champions: s.total_damage_dealt_to_champions.unwrap_or_default(),
                total_damage_taken: s.total_damage_taken.unwrap_or_default(),
                total_heal: s.total_heal.unwrap_or_default(),
                damage_to_turrets: s.damage_dealt_to_turrets.unwrap_or_default(),
                total_minions_killed: s.total_minions_killed.unwrap_or_default(),
                neutral_minions_killed: s.neutral_minions_killed.unwrap_or_default(),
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
        if !identities.is_empty() {
            return Err(LcuError::Invalid("对局身份槽位与参赛表不匹配".into()));
        }
        Ok(MatchIngestPayload {
            collector_version: COLLECTOR_VERSION,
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

    fn with_stats(stats: serde_json::Value) -> MatchIngestPayload {
        let detail: GameDetail = serde_json::from_value(json!({
            "gameCreation":1000,"gameDuration":600,"gameMode":"KIWI",
            "participants":[{"participantId":1,"teamId":100,"championId":1,"stats":stats}]
        }))
        .unwrap();
        detail.into_payload(1, "CN").unwrap()
    }

    #[test]
    fn captures_zeroes_and_distinct_raw_teammate_and_control_stats() {
        let g = with_stats(json!({
            "win":false,"gameEndedInEarlySurrender":false,
            "kills":0,"deaths":0,"assists":0,"goldEarned":0,
            "totalDamageDealtToChampions":0,"totalDamageTaken":0,"damageDealtToTurrets":0,
            "totalHeal":1300,"totalHealsOnTeammates":0,"totalDamageShieldedOnTeammates":20,
            "timeCCingOthers":12,"totalTimeCrowdControlDealt":96,
            "champLevel":null,"augment1":1,"playerAugment2":null
        }));
        let p = &g.participants[0];
        let c = &p.capture;
        assert_eq!(g.collector_version, 2);
        assert_eq!(p.augments, [1, 0, 0, 0, 0, 0]);
        assert_eq!(c.kills, FieldQuality::Verified);
        assert!(c.outcome_available() && c.critical_available() && c.turrets_available());
        assert_eq!(c.total_heals_on_teammates, Some(0));
        assert_eq!(c.total_damage_shielded_on_teammates, Some(20));
        assert_eq!(c.time_ccing_others, Some(12));
        assert_eq!(c.total_time_crowd_control_dealt, Some(96));
        let encoded = serde_json::to_value(&g).unwrap();
        assert_eq!(encoded["participants"][0]["capture"]["timeCCingOthers"], 12);
        assert_eq!(
            serde_json::from_value::<MatchIngestPayload>(encoded).unwrap(),
            g
        );
    }

    #[test]
    fn absent_null_invalid_and_legacy_evidence() {
        for stats in [
            json!(null),
            json!({"win":null, "kills":null, "totalHeal":100}),
        ] {
            let g = with_stats(stats);
            let c = &g.participants[0].capture;
            assert_eq!(c.kills, FieldQuality::Missing);
            assert_eq!(c.total_heals_on_teammates, None);
            assert!(!c.critical_available() && !c.turrets_available() && !c.outcome_available());
        }
        let g = with_stats(json!({"deaths":-1, "totalHealsOnTeammates":-1, "timeCCingOthers":0}));
        assert_eq!(g.participants[0].capture.deaths, FieldQuality::Conflict);
        assert_eq!(g.participants[0].capture.total_heals_on_teammates, None);
        assert_eq!(g.participants[0].capture.time_ccing_others, Some(0));
        let mut old = serde_json::to_value(&g).unwrap();
        old.as_object_mut().unwrap().remove("collectorVersion");
        old["participants"][0]
            .as_object_mut()
            .unwrap()
            .remove("capture");
        let legacy = serde_json::from_value::<MatchIngestPayload>(old).unwrap();
        assert_eq!(legacy.collector_version, 0);
        assert_eq!(legacy.participants[0].capture, CaptureInfo::default());
        let partial: CaptureInfo = serde_json::from_value(json!({"deaths":"verified"})).unwrap();
        assert_eq!(partial.kills, FieldQuality::Missing);
        assert_eq!(partial.deaths, FieldQuality::Verified);
    }

    #[test]
    fn ambiguous_identity_does_not_silently_replace_first_account() {
        let detail: GameDetail = serde_json::from_value(json!({
            "gameCreation":1000,"gameDuration":600,"gameMode":"KIWI",
            "participants":[{"participantId":1,"teamId":100,"championId":1}],
            "participantIdentities":[{"participantId":1,"player":{"puuid":"a"}},
                                     {"participantId":1,"player":{"puuid":"b"}}]
        }))
        .unwrap();
        assert!(detail.into_payload(1, "CN").is_err());
    }

    #[test]
    fn rejects_bad_batch_entries_and_keeps_missing_evidence() {
        let raw = json!({"gameCreation":1000,"gameDuration":600,"gameMode":"KIWI","platformId":null,"gameType":null,
            "participantIdentities":[{"participantId":1,"player":{"puuid":"a","platformId":"TJ100","tagLine":null}}, {"participantId":2,"player":{"puuid":null}}],
            "participants":[{"participantId":1,"teamId":100,"championId":1,"spell1Id":null,"stats":{"item0":null,"win":false}},
                {"participantId":2,"teamId":200,"championId":2}]});
        let parse = |v| {
            serde_json::from_value::<GameDetail>(v)
                .unwrap()
                .into_payload(1, "hn1")
        };
        let g = parse(raw.clone()).unwrap();
        assert_eq!(g.platform_id, "HN1");
        assert_eq!(g.participants[0].capture.win, FieldQuality::Verified);
        assert_eq!(g.participants[1].capture, CaptureInfo::missing());
        assert!(g.participants[1].puuid.is_empty());
        for (key, value) in [
            ("gameDuration", json!(0)),
            ("participants", json!([])),
            ("gameCreationDate", json!("invalid")),
        ] {
            let mut v = raw.clone();
            if key == "gameCreationDate" {
                v["gameCreation"] = json!(0);
            }
            v[key] = value;
            assert!(parse(v).is_err());
        }
        for slot in [0, 1, 3] {
            let mut v = raw.clone();
            v["participantIdentities"][1]["participantId"] = json!(slot);
            assert!(parse(v).is_err());
        }
        let mut v = raw;
        v["participantIdentities"][1]["player"] = json!({"puuid":"a"});
        assert!(parse(v).is_err());
    }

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
