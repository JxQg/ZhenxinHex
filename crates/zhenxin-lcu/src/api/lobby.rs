use super::{
    get_phase, get_summoner_by_puuid,
    model::{de_null_or_default, valid_id},
    LobbyMember, Summoner,
};
use crate::http::{get, optional, LcuError};
use futures::{stream, StreamExt, TryStreamExt};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

/// 只接受 LCU 明示的自定义房间标记，队列、人数和昵称均不是证据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomLobbySource {
    GameConfigIsCustom,
    GameConfigIsCustomGame,
    LobbyIsCustomGame,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CustomLobbySnapshot {
    pub source: CustomLobbySource,
    pub phase: String,
    pub members: Vec<LobbyMember>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Lobby {
    game_config: GameConfig,
    is_custom_game: bool,
    members: Vec<Member>,
    local_member: Option<Member>,
}

impl Lobby {
    fn source(&self) -> Option<CustomLobbySource> {
        if self.game_config.is_custom {
            Some(CustomLobbySource::GameConfigIsCustom)
        } else if self.game_config.is_custom_game {
            Some(CustomLobbySource::GameConfigIsCustomGame)
        } else if self.is_custom_game {
            Some(CustomLobbySource::LobbyIsCustomGame)
        } else {
            None
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct GameConfig {
    is_custom: bool,
    is_custom_game: bool,
    #[serde(deserialize_with = "de_null_or_default")]
    custom_team100: Vec<Member>,
    #[serde(deserialize_with = "de_null_or_default")]
    custom_team200: Vec<Member>,
    #[serde(deserialize_with = "de_null_or_default")]
    custom_spectators: Vec<Member>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Member {
    #[serde(deserialize_with = "de_null_or_default")]
    puuid: String,
    summoner_id: Value,
    #[serde(deserialize_with = "de_null_or_default")]
    summoner_name: String,
    #[serde(deserialize_with = "de_null_or_default")]
    game_name: String,
    #[serde(deserialize_with = "de_null_or_default")]
    tag_line: String,
    is_bot: bool,
    bot_champion_id: Option<i32>,
    bot_difficulty: Option<String>,
    is_spectator: bool,
    is_observer: bool,
}

impl Member {
    fn id(&self) -> u64 {
        self.summoner_id
            .as_u64()
            .or_else(|| self.summoner_id.as_str()?.parse().ok())
            .unwrap_or(0)
    }

    fn same(&self, other: &Member) -> bool {
        (!self.puuid.is_empty() && self.puuid == other.puuid)
            || (self.id() != 0 && self.id() == other.id())
    }

    fn merge(&mut self, m: Member) -> Option<()> {
        if (!self.puuid.is_empty() && !m.puuid.is_empty() && self.puuid != m.puuid)
            || (self.id() != 0 && m.id() != 0 && self.id() != m.id())
        {
            return None;
        }
        self.is_bot |= m.is_bot;
        self.is_spectator |= m.is_spectator;
        if self.puuid.is_empty() {
            self.puuid = m.puuid;
        }
        if self.id() == 0 {
            self.summoner_id = m.summoner_id;
        }
        if self.summoner_name.is_empty() {
            self.summoner_name = m.summoner_name;
        }
        if self.game_name.is_empty() {
            self.game_name = m.game_name;
        }
        if self.tag_line.is_empty() {
            self.tag_line = m.tag_line;
        }
        Some(())
    }

    fn enrich_from(&mut self, s: Summoner) -> Result<(), LcuError> {
        if !valid_id(&s.puuid) || (!self.puuid.is_empty() && self.puuid != s.puuid) {
            return Err(LcuError::Invalid(
                "房间成员查询返回的账号无效或不一致".into(),
            ));
        }
        self.puuid = s.puuid;
        if !s.game_name.is_empty() {
            self.game_name = s.game_name;
        }
        if !s.tag_line.is_empty() {
            self.tag_line = s.tag_line;
        }
        Ok(())
    }
}

fn roster(lobby: Lobby) -> Option<(CustomLobbySource, Vec<Member>)> {
    let source = lobby.source()?;
    let cfg = lobby.game_config;
    let has_teams = !cfg.custom_team100.is_empty() || !cfg.custom_team200.is_empty();
    let mut members: Vec<(Member, Option<usize>)> = Vec::new();
    // 有分队表时，以席位为准；members/localMember 只能补齐已有席位，
    // 不能把围观者或尚未入队的玩家加回名单。
    for (index, (mut m, seated)) in cfg
        .custom_team100
        .into_iter()
        .chain(cfg.custom_team200)
        .map(|m| (m, true))
        .chain(lobby.members.into_iter().map(|m| (m, !has_teams)))
        .chain(lobby.local_member.into_iter().map(|m| (m, false)))
        .chain(cfg.custom_spectators.into_iter().map(|mut m| {
            m.is_spectator = true;
            (m, false)
        }))
        .enumerate()
    {
        m.is_spectator |= m.is_observer;
        m.is_bot |= m.bot_champion_id.is_some_and(|id| id > 0);
        m.is_bot |= m
            .bot_difficulty
            .as_deref()
            .is_some_and(|d| !d.is_empty() && !d.eq_ignore_ascii_case("none"));
        if !valid_id(&m.puuid) {
            m.puuid.clear();
        }
        if m.puuid.is_empty() && m.id() == 0 {
            continue;
        }
        // 任一成员可能同时连接 PUUID 与 summonerId；合并所有匹配项，
        // 不因补充记录靠前或先命中某一项而漏掉标记或冲突。
        let mut seat = seated.then_some(index);
        let mut i = 0;
        while i < members.len() {
            if !m.same(&members[i].0) {
                i += 1;
                continue;
            }
            let (mut old, old_seat) = members.remove(i);
            if seat.is_some() && old_seat.is_some() {
                return None;
            }
            old.merge(m)?;
            m = old;
            seat = seat.or(old_seat);
            i = 0;
        }
        members.push((m, seat));
    }
    members.retain(|(m, seat)| seat.is_some() && !m.is_bot && !m.is_spectator);
    members.sort_by_key(|(_, seat)| *seat);
    Some((source, members.into_iter().map(|(m, _)| m).collect()))
}

async fn enrich(mut m: Member) -> Result<LobbyMember, LcuError> {
    if m.puuid.is_empty() || m.game_name.is_empty() || m.tag_line.is_empty() {
        let result = if !m.puuid.is_empty() {
            get_summoner_by_puuid(&m.puuid).await
        } else if m.id() > 0 {
            get::<Summoner>(&format!("lol-summoner/v1/summoners/{}", m.id())).await
        } else {
            return Err(LcuError::Invalid("房间成员缺少稳定账号标识".into()));
        };
        match result {
            Ok(s) => m.enrich_from(s)?,
            Err(e) if m.puuid.is_empty() => return Err(e),
            Err(_) => {}
        }
    }
    if !valid_id(&m.puuid) {
        return Err(LcuError::Invalid("无法解析房间成员 PUUID".into()));
    }
    if let Some((name, tag)) = m.summoner_name.rsplit_once('#') {
        if m.game_name.is_empty() {
            m.game_name = name.into();
        }
        if m.tag_line.is_empty() {
            m.tag_line = tag.into();
        }
    } else if m.game_name.is_empty() {
        m.game_name = m.summoner_name;
    }
    Ok(LobbyMember {
        puuid: m.puuid,
        game_name: m.game_name,
        tag_line: m.tag_line,
    })
}

pub async fn get_custom_lobby_members() -> Result<Option<Vec<LobbyMember>>, LcuError> {
    Ok(get_custom_lobby_snapshot().await?.map(|s| s.members))
}

pub async fn get_custom_lobby_snapshot() -> Result<Option<CustomLobbySnapshot>, LcuError> {
    let Some(lobby) = optional::<Lobby>("lol-lobby/v2/lobby").await? else {
        return Ok(None);
    };
    let Some((source, members)) = roster(lobby) else {
        return Ok(None);
    };
    let resolved = stream::iter(members)
        .map(enrich)
        .buffered(3)
        .try_collect::<Vec<_>>()
        .await?;
    // 解析成员期间可能已经进入选人，完成后重新读取真实游戏阶段。
    Ok(snapshot(source, get_phase().await?, resolved))
}

fn snapshot(
    source: CustomLobbySource,
    phase: String,
    members: Vec<LobbyMember>,
) -> Option<CustomLobbySnapshot> {
    let mut seen = HashSet::new();
    if phase != "Lobby"
        || members.is_empty()
        || members
            .iter()
            .any(|m| !valid_id(&m.puuid) || !seen.insert(&m.puuid))
    {
        return None;
    }
    Some(CustomLobbySnapshot {
        source,
        phase,
        members,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merge_custom_slots() {
        let lobby = serde_json::from_value(json!({
            "gameConfig":{"isCustom":true,"customTeam100":[{"summonerId":"12"},{"puuid":"bot","isBot":true}],
                "customTeam200":[{"puuid":"b"}],"customSpectators":[{"summonerId":7}]},
            "members":[{"summonerId":12,"puuid":"a"},{"puuid":"bot"},{"summonerId":"7","puuid":"spec"}],
            "localMember":{"puuid":"a","gameName":"A","tagLine":"1"},"invitations":[{"puuid":"pending"}]
        })).unwrap();
        let (source, list) = roster(lobby).unwrap();
        assert_eq!(source, CustomLobbySource::GameConfigIsCustom);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].game_name, "A");
        assert_eq!(list[0].tag_line, "1");
        assert_eq!(list[1].puuid, "b");
        assert!(roster(Lobby::default()).is_none());
    }

    #[test]
    fn seated_players_only_and_no_nickname_identity() {
        let lobby = serde_json::from_value(json!({
            "gameConfig":{"isCustomGame":true,"customTeam100":[
                {"gameName":"name", "tagLine":"1"}, {"puuid":"a"},
                {"puuid":"cpu", "botChampionId":55}, {"puuid":"ai", "botDifficulty":"Hard"},
                {"puuid":"spec", "isObserver":true}, {"puuid":"observer", "isSpectator":true}
            ]},
            "members":[{"puuid":"outside", "gameName":"name", "tagLine":"1"}],
            "localMember":{"puuid":"unseated"}
        }))
        .unwrap();
        let (source, members) = roster(lobby).unwrap();
        assert_eq!(source, CustomLobbySource::GameConfigIsCustomGame);
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].puuid, "a");
    }

    #[test]
    fn explicit_lobby_flag_can_use_member_list_but_not_conflicting_ids() {
        let mut lobby: Lobby = serde_json::from_value(json!({
            "isCustomGame":true,
            "members":[{"puuid":"a", "summonerId":1}, {"puuid":"x", "isBot":true},
                       {"summonerName":"name#tag"}, {"puuid":"0"}, {"puuid":"spec"}],
            "gameConfig":{"customSpectators":[{"puuid":"spec"}]}
        }))
        .unwrap();
        lobby.local_member =
            Some(serde_json::from_value(json!({"puuid":"a", "summonerId":1})).unwrap());
        let (source, members) = roster(lobby).unwrap();
        assert_eq!(source, CustomLobbySource::LobbyIsCustomGame);
        assert_eq!(members.len(), 1);
        let conflict = serde_json::from_value(json!({
            "isCustomGame":true,"members":[{"puuid":"a", "summonerId":1}, {"puuid":"b", "summonerId":1}]
        })).unwrap();
        assert!(roster(conflict).is_none());
        let no_evidence = serde_json::from_value(
            json!({"gameConfig":{"queueId":3270,"customTeam100":[{"puuid":"a"}]}}),
        )
        .unwrap();
        assert!(roster(no_evidence).is_none());
    }

    #[test]
    fn resolves_all_aliases_before_excluding_spectators_or_checking_duplicate_seats() {
        let mut raw = json!({"isCustomGame":true,
            "gameConfig":{"customTeam100":[{"summonerId":12,"puuid":null},{"puuid":"b","tagLine":null}],"customSpectators":null},
            "members":[{"puuid":"a","isObserver":true},{"puuid":"a","summonerId":12}],
            "localMember":{"puuid":"outsider"}});
        for reverse in [false, true] {
            if reverse {
                raw["members"].as_array_mut().unwrap().reverse();
            }
            let (_, list) = roster(serde_json::from_value(raw.clone()).unwrap()).unwrap();
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].puuid, "b");
        }
        raw["gameConfig"]["customTeam200"] = json!([{"puuid":"a"}]);
        assert!(roster(serde_json::from_value(raw).unwrap()).is_none());
    }

    #[test]
    fn lookup_cannot_attach_display_fields_from_another_account() {
        let mut m = Member {
            puuid: "a".into(),
            ..Default::default()
        };
        let profile = |puuid: &str| Summoner {
            puuid: puuid.into(),
            game_name: "looked up".into(),
            ..Default::default()
        };
        assert!(m.enrich_from(profile("b")).is_err());
        assert!(m.enrich_from(profile("0")).is_err());
        assert!(m.game_name.is_empty());
        m.enrich_from(profile("a")).unwrap();
        assert_eq!(m.game_name, "looked up");
    }

    #[test]
    fn only_live_lobby_and_unique_accounts_are_accepted() {
        let source = CustomLobbySource::LobbyIsCustomGame;
        let member = LobbyMember {
            puuid: "a".into(),
            ..Default::default()
        };
        for phase in ["", "ChampSelect", "InProgress", "EndOfGame"] {
            assert!(snapshot(source, phase.into(), vec![member.clone()]).is_none());
        }
        assert!(snapshot(source, "Lobby".into(), vec![member.clone(), member.clone()]).is_none());
        assert!(snapshot(source, "Lobby".into(), vec![]).is_none());
        let live = snapshot(source, "Lobby".into(), vec![member]).unwrap();
        assert_eq!(live.phase, "Lobby");
        assert_eq!(live.source, source);
    }
}
